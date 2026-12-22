//! Says phrases one after another and falls silent at once when asked.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Stream, StreamConfig};

use super::Sound;
use super::listen::Level;
use super::parts::{Part, Parts};
use super::supertonic::Supertonic;
use crate::settings::{Engine, Voice};

/// The voice model takes memory, so it goes away when nobody needs it.
const KEEP_VOICE: Duration = Duration::from_secs(180);

enum Job {
    Say(Phrase),
    /// Load the voice, somebody will speak soon.
    Prepare(Voice),
}

struct Phrase {
    text: String,
    voice: Voice,
    turn: u64,
}

pub struct Speaker {
    jobs: mpsc::Sender<Job>,
    shared: Arc<Shared>,
}

struct Shared {
    /// Grows with every stop: phrases from older turns are not said.
    turn: AtomicU64,
    waiting: AtomicU64,
    playing: AtomicBool,
    buffer: Mutex<VecDeque<f32>>,
    level: Level,
    /// What is being said now.
    said: Mutex<String>,
    /// When the first sound of the answer was ready.
    started: Mutex<Option<Instant>>,
}

impl Shared {
    fn buffer(&self) -> std::sync::MutexGuard<'_, VecDeque<f32>> {
        self.buffer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_current(&self, turn: u64) -> bool {
        self.turn.load(Ordering::SeqCst) == turn
    }
}

impl Speaker {
    /// `changed` is called when the voice falls silent, `failed` when it cannot speak.
    pub fn new(
        parts: Parts,
        level: Level,
        changed: impl Fn() + Send + 'static,
        failed: impl Fn(anyhow::Error) + Send + 'static,
    ) -> Self {
        let (jobs, queue) = mpsc::channel();
        let shared = Arc::new(Shared {
            turn: AtomicU64::new(0),
            waiting: AtomicU64::new(0),
            playing: AtomicBool::new(false),
            buffer: Mutex::default(),
            level,
            said: Mutex::default(),
            started: Mutex::default(),
        });
        let state = shared.clone();
        std::thread::spawn(move || {
            let synthesizer = Synthesizer::new(parts);
            Mouth { synthesizer, shared: state, player: None }.work(&queue, changed, failed);
        });
        Self { jobs, shared }
    }

    pub fn say(&self, text: String, voice: &Voice) {
        {
            let mut said = self.shared.said.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.is_speaking() {
                said.clear();
                *self.shared.started.lock().unwrap_or_else(PoisonError::into_inner) = None;
            }
            said.push_str(&text);
            said.push(' ');
        }
        self.shared.waiting.fetch_add(1, Ordering::SeqCst);
        let turn = self.shared.turn.load(Ordering::SeqCst);
        let _ = self.jobs.send(Job::Say(Phrase { text, voice: voice.clone(), turn }));
    }

    /// The first phrase starts sooner when the model is already in memory.
    pub fn prepare(&self, voice: &Voice) {
        let _ = self.jobs.send(Job::Prepare(voice.clone()));
    }

    pub fn stop(&self) {
        self.shared.turn.fetch_add(1, Ordering::SeqCst);
        self.shared.buffer().clear();
    }

    /// The microphone hears the speakers too, so its own words must not call the assistant.
    pub fn is_saying(&self, what: impl Fn(&str) -> bool) -> bool {
        self.is_speaking() && what(&self.shared.said.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn started(&self) -> Option<Instant> {
        *self.shared.started.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_speaking(&self) -> bool {
        self.shared.waiting.load(Ordering::SeqCst) > 0 || self.shared.playing.load(Ordering::SeqCst)
    }
}

enum Loaded {
    #[cfg(windows)]
    System(super::system::System),
    Neural(Box<Supertonic>),
}

/// Turns text into sound with the engine from the settings.
pub struct Synthesizer {
    parts: Parts,
    loaded: Option<Loaded>,
}

impl Synthesizer {
    pub fn new(parts: Parts) -> Self {
        Self { parts, loaded: None }
    }

    /// Loads the engine if it is not in memory yet.
    pub fn prepare(&mut self, voice: &Voice) -> Result<()> {
        let engine = match voice.engine {
            // The answer must be heard at once, not after the download.
            Engine::Neural if cfg!(windows) && !self.parts.has(Part::Voice) => Engine::System,
            engine => engine,
        };
        match engine {
            #[cfg(windows)]
            Engine::System => {
                if !matches!(self.loaded, Some(Loaded::System(_))) {
                    self.loaded = Some(Loaded::System(super::system::System::open()?));
                }
            }
            #[cfg(not(windows))]
            Engine::System => return Err(anyhow!("Здесь есть только нейронный голос, выбери его в настройках")),
            Engine::Neural => {
                if !matches!(self.loaded, Some(Loaded::Neural(_))) {
                    self.loaded = Some(Loaded::Neural(Box::new(Supertonic::open(&self.parts, &voice.style)?)));
                }
            }
        }
        Ok(())
    }

    pub fn say(&mut self, text: &str, voice: &Voice) -> Result<Sound> {
        self.prepare(voice)?;
        match self.loaded.as_mut().context("no voice")? {
            #[cfg(windows)]
            Loaded::System(system) => system.say(text, voice.speed),
            Loaded::Neural(model) => model.say(text, &voice.style, voice.speed),
        }
    }
}

struct Mouth {
    synthesizer: Synthesizer,
    shared: Arc<Shared>,
    player: Option<Player>,
}

impl Mouth {
    fn work(mut self, queue: &mpsc::Receiver<Job>, changed: impl Fn(), failed: impl Fn(anyhow::Error)) {
        let mut used = Instant::now();
        let mut failed_turn = None;
        loop {
            // While something plays, look often to notice the end.
            let playing = self.player.is_some();
            let wait = match (playing, self.synthesizer.loaded.is_some()) {
                (true, _) => Duration::from_millis(50),
                (false, true) => KEEP_VOICE,
                (false, false) => Duration::from_secs(u64::from(u32::MAX)),
            };
            match queue.recv_timeout(wait) {
                Ok(Job::Prepare(voice)) => {
                    // If something is wrong, the phrase itself will tell.
                    let _ = self.synthesizer.prepare(&voice);
                    used = Instant::now();
                }
                Ok(Job::Say(phrase)) => {
                    if self.shared.is_current(phrase.turn) && failed_turn != Some(phrase.turn) {
                        self.shared.playing.store(true, Ordering::SeqCst);
                        if let Err(error) = self.say(&phrase) {
                            // One message is enough for the whole answer.
                            failed_turn = Some(phrase.turn);
                            failed(error);
                        }
                        used = Instant::now();
                    }
                    self.shared.waiting.fetch_sub(1, Ordering::SeqCst);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            if self.shared.waiting.load(Ordering::SeqCst) == 0 && self.shared.buffer().is_empty() {
                if self.shared.playing.swap(false, Ordering::SeqCst) {
                    self.shared.level.set(0.0);
                    changed();
                }
                // The sound card still holds the last moment of the phrase.
                if self.player.as_ref().is_some_and(|player| player.quiet_since() > Duration::from_millis(500)) {
                    self.player = None;
                }
            }
            if used.elapsed() >= KEEP_VOICE {
                self.synthesizer.loaded = None;
            }
        }
    }

    fn say(&mut self, phrase: &Phrase) -> Result<()> {
        let sound = self.synthesizer.say(&phrase.text, &phrase.voice)?;
        if !self.shared.is_current(phrase.turn) {
            return Ok(());
        }
        if self.player.as_ref().is_none_or(Player::is_broken) {
            self.player = Some(Player::open(self.shared.clone())?);
        }
        let rate = self.player.as_ref().context("no player")?.rate;
        let sound = sound.resampled(rate);
        let mut buffer = self.shared.buffer();
        if self.shared.is_current(phrase.turn) {
            self.shared.started.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(Instant::now);
            buffer.extend(sound.samples);
            // A short breath between phrases.
            buffer.extend(std::iter::repeat_n(0.0, rate as usize / 8));
        }
        Ok(())
    }
}

struct Player {
    _stream: Stream,
    rate: u32,
    broken: Arc<AtomicBool>,
    last_sound: Arc<Mutex<Instant>>,
}

impl Player {
    fn open(shared: Arc<Shared>) -> Result<Self> {
        let device = cpal::default_host().default_output_device().context("Колонки или наушники не найдены")?;
        let config = device.default_output_config().map_err(|error| anyhow!("Звук недоступен ({error})"))?;
        let (rate, channels) = (config.sample_rate(), usize::from(config.channels()).max(1));
        let settings: StreamConfig = config.into();
        let broken = Arc::new(AtomicBool::new(false));
        let last_sound = Arc::new(Mutex::new(Instant::now()));
        let (is_broken, last) = (broken.clone(), last_sound.clone());
        let on_data = move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
            let mut buffer = shared.buffer();
            let mut power = 0.0;
            let heard = !buffer.is_empty();
            for frame in data.chunks_mut(channels) {
                let sample = buffer.pop_front().unwrap_or(0.0);
                power += sample * sample;
                frame.fill(sample);
            }
            drop(buffer);
            if heard {
                *last.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
                let loudness = (power / (data.len() / channels).max(1) as f32).sqrt();
                shared.level.set(shared.level.get() * 0.6 + (loudness * 5.0).min(1.0) * 0.4);
            }
        };
        let on_error = move |error: cpal::Error| {
            if !matches!(error.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied) {
                is_broken.store(true, Ordering::SeqCst);
            }
        };
        let stream = device
            .build_output_stream(settings, on_data, on_error, None)
            .map_err(|error| anyhow!("Звук не включился ({error})"))?;
        stream.play().map_err(|error| anyhow!("Звук не включился ({error})"))?;
        Ok(Self { _stream: stream, rate, broken, last_sound })
    }

    fn is_broken(&self) -> bool {
        self.broken.load(Ordering::SeqCst)
    }

    fn quiet_since(&self) -> Duration {
        self.last_sound.lock().unwrap_or_else(PoisonError::into_inner).elapsed()
    }
}
