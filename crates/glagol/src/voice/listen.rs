//! The microphone while the user talks to the assistant. `wake` waits for the name.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};

use super::Sound;

/// How loud it is now, from 0 to 1. The window shows it.
#[derive(Clone, Default)]
pub struct Level(Arc<AtomicU32>);

impl Level {
    pub fn set(&self, value: f32) {
        self.0.store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

const HELD: u8 = 0;
const FREE: u8 = 1;
pub(super) const FINISH: u8 = 2;
pub(super) const CANCEL: u8 = 3;

/// A conversation with the microphone from another thread.
#[derive(Clone)]
pub struct Listening(Arc<AtomicU8>);

impl Listening {
    /// For a request that begins with the name: there is no key to let go.
    pub(super) fn hands_free_from_start() -> Self {
        Self(Arc::new(AtomicU8::new(FREE)))
    }

    pub(super) fn state(&self) -> u8 {
        self.0.load(Ordering::Relaxed)
    }

    pub fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The user let the key go quickly: a pause in speech will end the recording.
    pub fn hands_free(&self) {
        let _ = self.0.compare_exchange(HELD, FREE, Ordering::Relaxed, Ordering::Relaxed);
    }

    pub fn finish(&self) {
        self.0.store(FINISH, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.state() == CANCEL
    }

    pub fn cancel(&self) {
        self.0.store(CANCEL, Ordering::Relaxed);
    }
}

/// Records until the user stops talking or lets the key go. `done` gets
/// nothing if nobody spoke or the recording was cancelled.
/// `so_far` gets the sound from the beginning a few times a second.
pub fn listen(
    level: Level,
    so_far: impl Fn(Sound) + Send + 'static,
    done: impl FnOnce(Result<Option<Sound>>) + Send + 'static,
) -> Listening {
    let listening = Listening(Arc::new(AtomicU8::new(HELD)));
    let state = listening.0.clone();
    std::thread::spawn(move || {
        let result = record(&state, &level, &so_far);
        level.set(0.0);
        done(result);
    });
    listening
}

fn record(state: &AtomicU8, level: &Level, so_far: &impl Fn(Sound)) -> Result<Option<Sound>> {
    let (stream, chunks, rate) = open()?;
    stream.play().context("Микрофон не включился")?;
    let mut ear = Ear::new(rate);
    let mut shared = 0;
    loop {
        match chunks.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                let verdict = ear.hear(&chunk?);
                level.set(ear.loudness);
                // Long speech is not worth recognizing again and again.
                if ear.speech >= SHORTEST && ear.silence < SHARE && (shared + SHARE..LIVE).contains(&ear.checked) {
                    shared = ear.checked;
                    so_far(ear.sound.clone());
                }
                let free = state.load(Ordering::Relaxed) == FREE;
                if matches!(verdict, Verdict::Nobody | Verdict::TooLong) || (verdict == Verdict::Finished && free) {
                    return Ok(ear.finish());
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("Микрофон отключился"),
        }
        match state.load(Ordering::Relaxed) {
            FINISH => return Ok(ear.finish()),
            CANCEL => return Ok(None),
            _ => {}
        }
    }
}

pub(super) type Chunks = mpsc::Receiver<Result<Vec<f32>>>;

pub(super) fn open() -> Result<(Stream, Chunks, u32)> {
    let device = cpal::default_host().default_input_device().context("Микрофон не найден")?;
    let config = device
        .default_input_config()
        .map_err(|error| anyhow!("Микрофон недоступен. Разрешён ли доступ к нему в настройках Windows? ({error})"))?;
    let (sender, chunks) = mpsc::channel();
    let rate = config.sample_rate();
    let settings: StreamConfig = config.into();
    let stream = match config.sample_format() {
        SampleFormat::F32 => stream::<f32>(&device, settings, sender),
        SampleFormat::I16 => stream::<i16>(&device, settings, sender),
        SampleFormat::I32 => stream::<i32>(&device, settings, sender),
        SampleFormat::U8 => stream::<u8>(&device, settings, sender),
        other => bail!("Микрофон отдаёт звук в неизвестном виде: {other}"),
    }?;
    Ok((stream, chunks, rate))
}

fn stream<T: SizedSample>(
    device: &cpal::Device,
    config: StreamConfig,
    sender: mpsc::Sender<Result<Vec<f32>>>,
) -> Result<Stream>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels).max(1);
    let errors = sender.clone();
    let on_data = move |data: &[T], _: &cpal::InputCallbackInfo| {
        let mono = data
            .chunks(channels)
            .map(|frame| frame.iter().map(|sample| f32::from_sample(*sample)).sum::<f32>() / frame.len() as f32);
        let _ = sender.send(Ok(mono.collect()));
    };
    let on_error = move |error: cpal::Error| {
        // A lost moment of sound is not worth stopping for.
        if !matches!(
            error.kind(),
            cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged
        ) {
            let _ = errors.send(Err(anyhow!("Микрофон отключился ({error})")));
        }
    };
    device
        .build_input_stream(config, on_data, on_error, None)
        .map_err(|error| anyhow!("Микрофон не включился ({error})"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Waiting for speech or hearing it.
    Listening,
    /// There was speech, and then a pause.
    Finished,
    Nobody,
    TooLong,
}

/// Decides by loudness when speech begins and ends.
pub(super) struct Ear {
    pub sound: Sound,
    frame: usize,
    pub checked: usize,
    /// How loud the last seconds were: the quietest of them is the noise of the room.
    recent: VecDeque<f32>,
    pub speech: usize,
    pub silence: usize,
    pub loudness: f32,
}

pub(super) const FRAMES_PER_SECOND: usize = 50;
/// Speech shorter than this is a click or a cough.
const SHORTEST: usize = FRAMES_PER_SECOND / 5;
const PAUSE: usize = FRAMES_PER_SECOND * 6 / 5;
/// How often the words said so far are shown, and until when.
const SHARE: usize = FRAMES_PER_SECOND / 2;
const LIVE: usize = FRAMES_PER_SECOND * 25;
const PATIENCE: usize = FRAMES_PER_SECOND * 8;
const LONGEST: usize = FRAMES_PER_SECOND * 120;

impl Ear {
    pub fn new(rate: u32) -> Self {
        let frame = (rate as usize / FRAMES_PER_SECOND).max(1);
        let sound = Sound { samples: Vec::new(), rate };
        Self { sound, frame, checked: 0, recent: VecDeque::new(), speech: 0, silence: 0, loudness: 0.0 }
    }

    /// Keeps only this many of the last frames.
    pub fn forget(&mut self, keep: usize) {
        let extra = self.checked.saturating_sub(keep);
        self.sound.samples.drain(..extra * self.frame);
        self.checked -= extra;
    }

    pub fn hear(&mut self, chunk: &[f32]) -> Verdict {
        self.sound.samples.extend_from_slice(chunk);
        while self.sound.samples.len() >= (self.checked + 1) * self.frame {
            let frame = &self.sound.samples[self.checked * self.frame..][..self.frame];
            let power = (frame.iter().map(|s| s * s).sum::<f32>() / self.frame as f32).sqrt();
            self.checked += 1;
            // Nobody speaks for so long without a gap between words.
            if self.recent.len() == FRAMES_PER_SECOND * 3 {
                self.recent.pop_front();
            }
            self.recent.push_back(power);
            let noise = self.recent.iter().copied().fold(f32::MAX, f32::min);
            if power > (noise * 3.0).max(0.004) {
                self.speech += 1;
                self.silence = 0;
            } else {
                self.silence += 1;
                if self.speech < SHORTEST && self.silence > FRAMES_PER_SECOND / 4 {
                    self.speech = 0;
                }
            }
            self.loudness = self.loudness * 0.6 + (power * 8.0).min(1.0) * 0.4;
        }
        if self.checked > LONGEST {
            Verdict::TooLong
        } else if self.speech >= SHORTEST {
            if self.silence > PAUSE { Verdict::Finished } else { Verdict::Listening }
        } else if self.checked > PATIENCE {
            Verdict::Nobody
        } else {
            Verdict::Listening
        }
    }

    fn finish(self) -> Option<Sound> {
        (self.speech >= SHORTEST).then_some(self.sound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 16_000;

    fn noise(seconds: f32, volume: f32) -> Vec<f32> {
        let mut random = fastrand::Rng::with_seed(1);
        (0..(seconds * RATE as f32) as usize).map(|_| (random.f32() * 2.0 - 1.0) * volume).collect()
    }

    /// Feeds the sound as a microphone would and returns the first decision.
    fn decide(sound: &[f32]) -> (Verdict, f32) {
        let mut ear = Ear::new(RATE);
        for (index, chunk) in sound.chunks(480).enumerate() {
            let verdict = ear.hear(chunk);
            if verdict != Verdict::Listening {
                return (verdict, index as f32 * 0.03);
            }
        }
        (Verdict::Listening, 0.0)
    }

    #[test]
    fn a_pause_after_speech_ends_the_recording() {
        for room in [0.0, 0.004, 0.02] {
            let sound =
                [noise(1.0, room), noise(1.0, 0.3), noise(0.6, room), noise(1.0, 0.3), noise(3.0, room)].concat();
            let (verdict, time) = decide(&sound);
            assert_eq!(verdict, Verdict::Finished, "{room}");
            assert!((4.6..5.2).contains(&time), "{room}: {time}");
        }
    }

    #[test]
    fn a_click_is_not_speech() {
        let sound = [noise(1.0, 0.002), noise(0.06, 0.5), noise(9.0, 0.002)].concat();
        assert_eq!(decide(&sound).0, Verdict::Nobody);
    }

    #[test]
    fn long_speech_is_not_taken_for_noise() {
        let word = [noise(0.8, 0.2), noise(0.1, 0.003)].concat();
        let sound = [noise(0.5, 0.003), word.repeat(20)].concat();
        assert_eq!(decide(&sound).0, Verdict::Listening);
    }
}
