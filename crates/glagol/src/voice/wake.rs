//! Waits for its name, like a smart speaker. The microphone is read on this computer only,
//! and a few last seconds live in memory: words without the name are forgotten at once.
//! In silence nothing is recognized at all.

use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Result, bail};

use super::Sound;
use super::listen::{CANCEL, Chunks, Ear, FINISH, FRAMES_PER_SECOND, Level, Listening, open};

/// The name fits here together with a word before it.
const WINDOW: usize = FRAMES_PER_SECOND * 5 / 2;
/// How often new words are recognized while somebody speaks.
const STEP: usize = FRAMES_PER_SECOND / 2;
const SHORTEST: usize = FRAMES_PER_SECOND / 4;
/// A pause that ends the request.
const PAUSE: usize = FRAMES_PER_SECOND;
/// Music hides the pause, but then the words stop changing.
const SAME: usize = FRAMES_PER_SECOND * 2;
/// How long to wait for the request after the name.
const PATIENCE: usize = FRAMES_PER_SECOND * 6;
const LONGEST: usize = FRAMES_PER_SECOND * 30;
const RETRY: Duration = Duration::from_secs(5);

pub enum Wanted {
    /// Answer to this name.
    Name(String),
    /// Forget what was heard and wait, for example while the assistant says its own name.
    Deaf,
    /// Close the microphone.
    Off,
    /// The program is over.
    Never,
}

pub enum Event {
    /// The name was heard, the request goes on.
    Called(Listening),
    /// The request so far, without the name.
    Words(String),
    /// The whole request. Empty when there was only the name.
    Said(Listening, String),
    /// The microphone does not work, or works again.
    Problem(Option<String>),
}

pub struct Wake<W, H, E> {
    pub level: Level,
    pub wanted: W,
    pub hear: H,
    pub on: E,
}

impl<W: Fn() -> Wanted, H: FnMut(Sound) -> Result<String>, E: Fn(Event)> Wake<W, H, E> {
    pub fn start(mut self)
    where
        Self: Send + 'static,
    {
        std::thread::spawn(move || {
            let mut had_problem = false;
            loop {
                match (self.wanted)() {
                    Wanted::Never => return,
                    Wanted::Off => std::thread::sleep(Duration::from_millis(500)),
                    _ => {
                        let result = open().and_then(|(stream, chunks, rate)| {
                            cpal::traits::StreamTrait::play(&stream)?;
                            if std::mem::take(&mut had_problem) {
                                (self.on)(Event::Problem(None));
                            }
                            self.watch(&chunks, rate)
                        });
                        if let Err(error) = result {
                            had_problem = true;
                            (self.on)(Event::Problem(Some(format!("{error:#}"))));
                            std::thread::sleep(RETRY);
                        }
                    }
                }
            }
        });
    }

    /// Works until the name is not wanted any more.
    fn watch(&mut self, chunks: &Chunks, rate: u32) -> Result<()> {
        let mut ear = Ear::new(rate);
        let mut fresh = 0;
        loop {
            let name = match (self.wanted)() {
                Wanted::Name(name) => Some(name),
                Wanted::Deaf => None,
                Wanted::Off | Wanted::Never => return Ok(()),
            };
            let Some(chunk) = next(chunks)? else { continue };
            let before = ear.checked;
            ear.hear(&chunk);
            fresh += ear.checked - before;
            let Some(name) = name else {
                ear.forget(0);
                (ear.speech, fresh) = (0, 0);
                continue;
            };
            ear.forget(WINDOW);
            if ear.silence > PAUSE {
                ear.forget(FRAMES_PER_SECOND / 5);
                ear.speech = 0;
            }
            // Once more after the last word, so the name is never cut.
            if ear.speech < SHORTEST || fresh < STEP || ear.silence > STEP + STEP / 5 {
                continue;
            }
            fresh = 0;
            if after_name(&(self.hear)(ear.sound.clone())?, &name).is_some() {
                self.request(chunks, &mut ear, &name)?;
                ear = Ear::new(rate);
            }
        }
    }

    fn request(&mut self, chunks: &Chunks, ear: &mut Ear, name: &str) -> Result<()> {
        let listening = Listening::hands_free_from_start();
        (self.on)(Event::Called(listening.clone()));
        let mut result = self.collect(chunks, ear, name, &listening);
        self.level.set(0.0);
        // Always release the engine, including on microphone and recognition errors.
        let words = match &mut result {
            Ok(words) if listening.state() != CANCEL && self.enabled(name) => std::mem::take(words),
            _ => {
                listening.cancel();
                String::new()
            }
        };
        (self.on)(Event::Said(listening, words));
        result.map(|_| ())
    }

    fn enabled(&self, name: &str) -> bool {
        matches!((self.wanted)(), Wanted::Name(current) if current == name)
    }

    fn collect(&mut self, chunks: &Chunks, ear: &mut Ear, name: &str, listening: &Listening) -> Result<String> {
        let (mut words, mut fresh, mut same, mut waited) = (String::new(), STEP, 0, 0);
        loop {
            let state = listening.state();
            if state == CANCEL || !self.enabled(name) {
                listening.cancel();
                break;
            }
            let quiet = if words.is_empty() { waited > PATIENCE } else { ear.silence > PAUSE || same > SAME };
            if state == FINISH || quiet || waited > LONGEST {
                // The last word could be cut in what was shown.
                if fresh > ear.silence || words.is_empty() {
                    words = self.words(ear, name, words)?;
                }
                break;
            }
            let Some(chunk) = next(chunks)? else { continue };
            let before = ear.checked;
            ear.hear(&chunk);
            self.level.set(ear.loudness);
            let new = ear.checked - before;
            (fresh, same, waited) = (fresh + new, same + new, waited + new);
            if fresh >= STEP && ear.silence < STEP + STEP / 5 {
                fresh = 0;
                let now = self.words(ear, name, words.clone())?;
                if now != words {
                    (words, same) = (now, 0);
                    (self.on)(Event::Words(words.clone()));
                }
            }
        }
        Ok(words)
    }

    /// With more words around it the name can sound different. Then what was heard before stays.
    fn words(&mut self, ear: &Ear, name: &str, before: String) -> Result<String> {
        Ok(after_name(&(self.hear)(ear.sound.clone())?, name).unwrap_or(before))
    }
}

fn next(chunks: &Chunks) -> Result<Option<Vec<f32>>> {
    match chunks.recv_timeout(Duration::from_millis(100)) {
        Ok(chunk) => chunk.map(Some),
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
        Err(mpsc::RecvTimeoutError::Disconnected) => bail!("Микрофон отключился"),
    }
}

/// Names shorter than this must sound exactly right: too many words are similar to them.
const FORGIVING: usize = 6;

/// What was said after the name, or nothing if nobody called.
pub fn after_name(text: &str, name: &str) -> Option<String> {
    let name: Vec<&str> = split(name).map(|(_, word)| word).collect();
    let words: Vec<(usize, &str)> = split(text).collect();
    if name.is_empty() {
        return None;
    }
    let plain = |words: &[&str]| words.concat().to_lowercase().replace('ё', "е");
    let (whole, wanted) = (plain(&name), sound_of(&name.concat()));
    // The name can be heard as one word more or less than it has.
    let sizes = [name.len(), name.len() + 1, name.len() - 1];
    for start in 0..words.len() {
        for size in sizes.into_iter().filter(|size| *size > 0 && start + size <= words.len()) {
            let part: Vec<&str> = words[start..start + size].iter().map(|(_, word)| *word).collect();
            let heard = plain(&part);
            // "Показал Говоруна другу": they talk about it, not to it.
            if heard.len() > whole.len() && heard.starts_with(&whole) {
                continue;
            }
            let sound = sound_of(&heard);
            let mistakes = usize::from(wanted.chars().count() >= FORGIVING);
            if distance(&sound, &wanted) <= mistakes {
                let (at, last) = words[start + size - 1];
                let rest = text[at + last.len()..].trim_start_matches(|c: char| !c.is_alphanumeric());
                return Some(rest.to_owned());
            }
        }
    }
    None
}

fn split(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let start = text.as_ptr() as usize;
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(move |word| (word.as_ptr() as usize - start, word))
}

/// The same for words that sound alike: "говорун" and "гаварун", "Jarvis" and "Джарвис".
fn sound_of(word: &str) -> String {
    let mut word = word.to_lowercase();
    for (from, to) in [("sh", "ш"), ("ch", "ч"), ("zh", "ж"), ("th", "т"), ("ph", "ф"), ("ya", "я"), ("yu", "ю")]
    {
        word = word.replace(from, to);
    }
    let mut sound = String::new();
    for c in word.replace('j', "дж").replace('x', "кс").replace("дж", "ж").chars() {
        let c = match c {
            'о' | 'a' | 'o' => 'а',
            'е' | 'ё' | 'э' | 'ы' | 'й' | 'e' | 'i' | 'y' => 'и',
            'б' | 'b' | 'p' => 'п',
            'в' | 'v' | 'w' | 'f' => 'ф',
            'г' | 'g' | 'k' | 'c' | 'q' => 'к',
            'д' | 'd' | 't' => 'т',
            'з' | 'z' | 's' => 'с',
            'ж' => 'ш',
            'h' => 'х',
            'l' => 'л',
            'm' => 'м',
            'n' => 'н',
            'r' => 'р',
            'u' => 'у',
            'ь' | 'ъ' => continue,
            c => c,
        };
        if !sound.ends_with(c) {
            sound.push(c);
        }
    }
    sound
}

/// How many letters to change, add or remove.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let changed = corner + usize::from(x != *y);
            corner = row[j + 1];
            row[j + 1] = changed.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn hears_the_name_and_what_follows() {
        for (text, name, rest) in [
            ("Говорун, открой Spotify.", "Говорун", "открой Spotify."),
            ("Эй, говорон! Сделай потише.", "Говорун", "Сделай потише."),
            ("Говорун.", "Говорун", ""),
            ("Гово рун, привет", "Говорун", "привет"),
            ("жордж который час", "Жорж", "который час"),
            ("Джарвис, включи свет", "Jarvis", "включи свет"),
            ("Железный человек, лети", "Железный Человек", "лети"),
        ] {
            assert_eq!(after_name(text, name).as_deref(), Some(rest), "{text}");
        }
    }

    #[test]
    fn other_words_are_not_the_name() {
        for text in [
            "Я вчера показывал Говоруна другу",
            "говорю тебе, он говорил и говорит",
            "говоруны говорят",
            "мы говорим, вы говорите, они говорят",
            "этот разговор не про то",
            "",
        ] {
            assert_eq!(after_name(text, "Говорун"), None, "{text}");
        }
        assert_eq!(after_name("жор ушёл в коржик", "Жорж"), None);
        assert_eq!(after_name("что угодно", ""), None);
    }

    /// Plays the sound to the watcher as a microphone would. The "recognizer" says what the last loud part means.
    fn play(parts: &[(f32, f32)], texts: &'static [&'static str]) -> (Vec<String>, usize) {
        const RATE: u32 = 16_000;
        let (sender, chunks) = mpsc::channel();
        let mut random = fastrand::Rng::with_seed(1);
        for (seconds, volume) in parts {
            for _ in 0..(seconds * 50.0) as usize {
                sender.send(Ok((0..RATE / 50).map(|_| (random.f32() * 2.0 - 1.0) * volume).collect())).unwrap();
            }
        }
        drop(sender);
        let events = Arc::new(Mutex::new(Vec::new()));
        let (log, asked) = (events.clone(), Arc::new(Mutex::new(0)));
        let count = asked.clone();
        let mut wake = Wake {
            level: Level::default(),
            wanted: || Wanted::Name("Говорун".into()),
            hear: move |_| {
                let mut count = count.lock().unwrap();
                *count += 1;
                Ok(texts[(*count - 1).min(texts.len() - 1)].to_owned())
            },
            on: move |event| {
                log.lock().unwrap().push(match event {
                    Event::Called(_) => "called".into(),
                    Event::Words(words) => format!("words {words}"),
                    Event::Said(_, words) => format!("said {words}"),
                    Event::Problem(_) => "problem".into(),
                });
            },
        };
        assert!(wake.watch(&chunks, RATE).is_err(), "the sound is over");
        let events = events.lock().unwrap().clone();
        let asked = *asked.lock().unwrap();
        (events, asked)
    }

    #[test]
    fn silence_costs_nothing_and_strangers_are_ignored() {
        assert_eq!(play(&[(20.0, 0.002)], &["Говорун"]), (vec![], 0));
        let (events, asked) = play(&[(1.0, 0.002), (2.0, 0.3), (3.0, 0.002)], &["просто разговор"]);
        assert!(events.is_empty() && (3..8).contains(&asked), "{events:?} {asked}");
    }

    #[test]
    fn disabling_or_losing_the_microphone_releases_the_engine() {
        for disable in [false, true] {
            let enabled = std::cell::Cell::new(true);
            let ended = std::cell::Cell::new(false);
            let mut wake = Wake {
                level: Level::default(),
                wanted: || if enabled.get() { Wanted::Name("Имя".into()) } else { Wanted::Off },
                hear: |_| panic!("no more recognition"),
                on: |event| match event {
                    Event::Called(_) => enabled.set(!disable),
                    Event::Said(listening, words) => {
                        assert_eq!(listening.state(), CANCEL);
                        assert!(words.is_empty());
                        ended.set(true);
                    }
                    _ => panic!("unexpected event"),
                },
            };
            let (sender, chunks) = mpsc::channel();
            drop(sender);
            assert_eq!(wake.request(&chunks, &mut Ear::new(16000), "Имя").is_ok(), disable);
            assert!(ended.get());
        }
    }

    #[test]
    fn a_pause_ends_the_request() {
        let (events, _) = play(
            &[(1.0, 0.002), (2.5, 0.3), (3.0, 0.002)],
            &["ну", "Говорун", "Говорун, открой", "Говорун, открой почту"],
        );
        assert_eq!(events, ["called", "words открой", "words открой почту", "said открой почту"]);
    }

    #[test]
    fn music_does_not_hold_the_request_forever() {
        let (events, _) = play(&[(1.0, 0.002), (12.0, 0.3)], &["Говорун, открой почту"]);
        assert_eq!(events[..3], ["called", "words открой почту", "said открой почту"]);
    }

    #[test]
    fn only_the_name_waits_for_the_request_and_gives_up() {
        let (events, _) = play(&[(1.0, 0.002), (0.6, 0.3), (9.0, 0.002)], &["Говорун."]);
        assert_eq!(events, ["called", "said "]);
    }

    /// Real recognition of a synthesized voice: `cargo test --release --lib wake -- --ignored --nocapture`.
    #[test]
    #[cfg(windows)]
    #[ignore = "needs the downloaded speech model"]
    fn is_called_only_by_name() {
        use crate::settings::{Engine, Voice};
        let parts = crate::voice::parts::Parts::new(&crate::storage::data_dir().unwrap());
        let mut recognizer = crate::voice::recognize::Recognizer::open(&parts).unwrap();
        let mut voice = crate::voice::speak::Synthesizer::new(parts);
        let settings = Voice { engine: Engine::System, ..Voice::default() };
        let mut say = |text: &str| voice.say(text, &settings).unwrap().resampled(48_000).samples;
        let other = say("Потом мы поехали в магазин, купили хлеб и молоко, а вечером смотрели длинный фильм про море.");
        let mut spent = Duration::ZERO;
        let mut heard = |speech: Vec<f32>, music: f32| {
            let mut random = fastrand::Rng::with_seed(7);
            let quiet = |seconds: usize| vec![0.0; 48_000 * seconds];
            let mut sound = [quiet(1), speech, quiet(4)].concat();
            for (index, sample) in sound.iter_mut().enumerate() {
                let time = index as f32 / 48_000.0 * std::f32::consts::TAU;
                let chord = [220.0, 277.2, 329.6].iter().map(|tone| (tone * time).sin()).sum::<f32>() / 3.0;
                *sample += (random.f32() - 0.5) * 0.002 + chord * music;
            }
            let (sender, chunks) = mpsc::channel();
            sound.chunks(480).for_each(|chunk| sender.send(Ok(chunk.to_vec())).unwrap());
            drop(sender);
            let said = Arc::new(Mutex::new(Vec::new()));
            let log = said.clone();
            let start = std::time::Instant::now();
            let mut wake = Wake {
                level: Level::default(),
                wanted: || Wanted::Name("Говорун".into()),
                hear: |sound| recognizer.text(sound),
                on: move |event| {
                    if let Event::Said(_, words) = event {
                        log.lock().unwrap().push(words);
                    }
                },
            };
            let _ = wake.watch(&chunks, 48_000);
            spent += start.elapsed();
            println!("{:.1} s of sound in {:.2?}", sound.len() as f32 / 48_000.0, start.elapsed());
            said.lock().unwrap().clone()
        };
        for music in [0.0, 0.05] {
            for (speech, wanted) in [
                ("Говорун, открой браузер", "браузер"),
                ("Говорун, сделай потише", "потише"),
                ("Слушай, Говорун, какая завтра погода в Москве?", "погода"),
            ] {
                let said = heard(say(speech), music);
                println!("{speech} + music {music}: {said:?}");
                assert!(said.len() == 1 && said[0].contains(wanted), "{speech}, {music}: {said:?}");
                assert!(!said[0].to_lowercase().contains("говорун"));
            }
        }
        assert_eq!(heard(other, 0.0), Vec::<String>::new());
        for text in ["Он говорил, что мы говорим слишком громко.", "Вчера показывал Говоруна другу, ему понравилось."]
        {
            assert_eq!(heard(say(text), 0.0), Vec::<String>::new(), "{text}");
        }
        println!("everything: {spent:.1?}");
    }
}
