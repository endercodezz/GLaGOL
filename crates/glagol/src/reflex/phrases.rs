//! Reads `phrases.toml` and matches requests with its templates.
//! There are no words of people here, only the rules of the templates.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use super::sound::{closest, distance};
use super::{Media, Target, count};

const OWN: &str = include_str!("../../phrases.toml");
/// The file of the user, next to the settings.
const FILE: &str = "phrases.toml";
/// Longer than any request that is understood here.
const LONGEST: usize = 24;

/// Words with commas between them.
type List = String;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Words {
    fillers: List,
    calls: List,
    calls_answer: String,
    kinds: List,
    its: List,
    joins: List,
    not_windows: List,
    not_queries: List,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Do {
    Media,
    NowPlaying,
    Louder,
    Volume,
    Timer,
    CancelTimers,
    Say,
    Count,
    NewChat,
    Search,
    OpenLink,
    OpenApp,
    CloseApp,
    Arrange,
    Scroll,
    Press,
}

/// What to do and what is already known about it. The rest comes from the request.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    #[serde(rename = "do")]
    pub action: Do,
    say: Vec<String>,
    pub key: Option<Media>,
    pub percent: Option<i32>,
    pub text: Option<String>,
    pub engine: Option<String>,
    pub address: Option<String>,
    pub answer: Option<String>,
    pub place: Option<String>,
    pub app: Option<String>,
    #[serde(default)]
    pub buttons: List,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Site {
    #[serde(default)]
    pub id: String,
    say: List,
    pub name: String,
    pub address: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    words: Words,
    sets: BTreeMap<String, List>,
    values: BTreeMap<String, BTreeMap<String, List>>,
    nicknames: BTreeMap<String, List>,
    commands: Vec<Command>,
    engines: Vec<Site>,
    sites: Vec<Site>,
}

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Word(String),
    Set(String),
    Slot(Slot),
    Maybe(Vec<Part>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    App,
    Window,
    Site,
    Engine,
    Address,
    Query,
    Text,
    Time,
    Number,
    Sum,
    Screen,
    Place,
    Direction,
    Amount,
}

const SLOTS: [(&str, Slot); 14] = [
    ("app", Slot::App),
    ("window", Slot::Window),
    ("site", Slot::Site),
    ("engine", Slot::Engine),
    ("address", Slot::Address),
    ("query", Slot::Query),
    ("text", Slot::Text),
    ("time", Slot::Time),
    ("number", Slot::Number),
    ("sum", Slot::Sum),
    ("screen", Slot::Screen),
    ("place", Slot::Place),
    ("direction", Slot::Direction),
    ("amount", Slot::Amount),
];

/// What was found in the places of a template.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub app: Option<String>,
    pub window: Option<Target>,
    /// What to call it and where it is.
    pub site: Option<(String, String)>,
    pub engine: Option<String>,
    pub text: String,
    pub seconds: Option<u64>,
    pub number: Option<f64>,
    pub sum: String,
    pub screen: String,
    pub place: String,
    pub direction: String,
    pub amount: String,
}

type Phrase = Vec<String>;

pub struct Phrases {
    fillers: Vec<Phrase>,
    calls: Vec<Phrase>,
    pub calls_answer: String,
    kinds: Vec<Phrase>,
    its: Vec<Phrase>,
    joins: Vec<Phrase>,
    not_windows: Vec<Phrase>,
    not_queries: Vec<Phrase>,
    sets: BTreeMap<String, Vec<Phrase>>,
    values: BTreeMap<String, Vec<(String, Phrase)>>,
    nicknames: Vec<(String, String)>,
    commands: Vec<(Vec<Part>, Arc<Command>)>,
    engines: Vec<(Vec<Phrase>, Site)>,
    sites: Vec<(Vec<Phrase>, Site)>,
}

fn plain(text: &str) -> String {
    text.to_lowercase().replace('ё', "е")
}

fn list(words: &str) -> Vec<Phrase> {
    let phrases = words.split(',').map(|phrase| plain(phrase).split_whitespace().map(str::to_owned).collect());
    phrases.filter(|phrase: &Phrase| !phrase.is_empty()).collect()
}

fn has(list: &[Phrase], word: &str) -> bool {
    list.iter().any(|phrase| matches!(phrase.as_slice(), [known] if known == word))
}

fn is_all(phrase: &[String], words: &[&str]) -> bool {
    phrase.len() == words.len() && phrase.iter().zip(words).all(|(known, word)| known == word)
}

/// A template as parts. `end` closes the part in brackets that is being read.
fn parts(text: &mut &str, end: Option<char>) -> Result<Vec<Part>> {
    let mut parts = Vec::new();
    loop {
        *text = text.trim_start();
        let Some(first) = text.chars().next() else {
            ensure!(end.is_none(), "скобка не закрыта");
            return Ok(parts);
        };
        if Some(first) == end {
            *text = &text[1..];
            return Ok(parts);
        }
        let mut until = |close: char| {
            let (inside, rest) = text[1..].split_once(close).context("скобка не закрыта")?;
            *text = rest;
            anyhow::Ok(inside.trim())
        };
        parts.push(match first {
            '[' => {
                *text = &text[1..];
                Part::Maybe(self::parts(text, Some(']'))?)
            }
            '(' => Part::Set(until(')')?.into()),
            '{' => {
                let name = until('}')?;
                let slot = SLOTS.iter().find(|(known, _)| *known == name);
                Part::Slot(slot.with_context(|| format!("места {{{name}}} не бывает"))?.1)
            }
            ']' | ')' | '}' => bail!("лишняя скобка"),
            _ => {
                let length = text.find(|c: char| c.is_whitespace() || "[](){}".contains(c)).unwrap_or(text.len());
                let (word, rest) = text.split_at(length);
                *text = rest;
                Part::Word(plain(word))
            }
        });
    }
}

fn check(parts: &[Part], sets: &BTreeMap<String, Vec<Phrase>>) -> Result<()> {
    for part in parts {
        match part {
            Part::Set(name) => ensure!(sets.contains_key(name), "нет набора ({name})"),
            Part::Maybe(inside) => check(inside, sets)?,
            _ => {}
        }
    }
    Ok(())
}

impl Phrases {
    /// The words of the user are added to ours, and their commands are tried first.
    fn new(own: &str, of_user: Option<&str>) -> Result<Self> {
        let mut file: File = toml::from_str(own)?;
        if let Some(text) = of_user {
            let more: File = toml::from_str(text)?;
            let add = |to: &mut List, more: List| {
                to.push(',');
                to.push_str(&more);
            };
            let (words, new) = (&mut file.words, more.words);
            for (to, more) in [
                (&mut words.fillers, new.fillers),
                (&mut words.calls, new.calls),
                (&mut words.kinds, new.kinds),
                (&mut words.its, new.its),
                (&mut words.joins, new.joins),
                (&mut words.not_windows, new.not_windows),
                (&mut words.not_queries, new.not_queries),
            ] {
                add(to, more);
            }
            if !new.calls_answer.is_empty() {
                words.calls_answer = new.calls_answer;
            }
            for (name, more) in more.sets {
                add(file.sets.entry(name).or_default(), more);
            }
            for (name, more) in more.nicknames {
                add(file.nicknames.entry(name).or_default(), more);
            }
            for (name, values) in more.values {
                for (value, more) in values {
                    add(file.values.entry(name.clone()).or_default().entry(value).or_default(), more);
                }
            }
            file.commands.splice(0..0, more.commands);
            file.engines.splice(0..0, more.engines);
            file.sites.splice(0..0, more.sites);
        }
        let sets: BTreeMap<_, _> = file.sets.iter().map(|(name, words)| (name.clone(), list(words))).collect();
        let mut commands = Vec::new();
        for command in file.commands {
            let command = Arc::new(command);
            for say in &command.say {
                let template = parts(&mut say.as_str(), None).and_then(|parts| check(&parts, &sets).map(|()| parts));
                commands.push((template.with_context(|| format!("Фраза «{say}»"))?, command.clone()));
            }
        }
        let values = file.values.into_iter().map(|(name, values)| {
            let phrases = |(value, words): (String, List)| list(&words).into_iter().map(move |p| (value.clone(), p));
            (name, values.into_iter().flat_map(phrases).collect())
        });
        let nicknames = file.nicknames.into_iter().flat_map(|(real, words)| {
            list(&words).into_iter().map(move |nickname| (nickname.join(" "), real.to_lowercase()))
        });
        let sites = |sites: Vec<Site>| sites.into_iter().map(|site| (list(&site.say), site)).collect();
        Ok(Self {
            fillers: list(&file.words.fillers),
            calls: list(&file.words.calls),
            calls_answer: file.words.calls_answer,
            kinds: list(&file.words.kinds),
            its: list(&file.words.its),
            joins: list(&file.words.joins),
            not_windows: list(&file.words.not_windows),
            not_queries: list(&file.words.not_queries),
            values: values.collect(),
            nicknames: nicknames.collect(),
            engines: sites(file.engines),
            sites: sites(file.sites),
            sets,
            commands,
        })
    }

    pub fn real_name(&self, nickname: &str) -> Option<&str> {
        self.nicknames.iter().find(|(known, _)| known == nickname).map(|(_, real)| real.as_str())
    }

    pub fn engine(&self, id: &str) -> Option<&Site> {
        self.engines.iter().map(|(_, engine)| engine).find(|engine| engine.id == id)
    }

    pub fn joins(&self, word: &str) -> bool {
        word == "," || has(&self.joins, word)
    }

    fn is_filler(&self, word: &str) -> bool {
        word == "," || has(&self.fillers, word)
    }

    /// The user only called and said nothing else.
    pub fn is_call(&self, words: &[&str]) -> bool {
        words.iter().all(|word| self.is_filler(word)) && words.iter().any(|word| has(&self.calls, word))
    }

    /// The first command where every word has its place.
    pub fn find(&self, words: &[&str], apps: &[String]) -> Option<(Arc<Command>, Found)> {
        self.commands.iter().find_map(|(template, command)| {
            let template: Vec<&Part> = template.iter().collect();
            Some((command.clone(), self.fits(&template, words, &Found::default(), apps)?))
        })
    }

    fn fits(&self, parts: &[&Part], words: &[&str], found: &Found, apps: &[String]) -> Option<Found> {
        let Some((part, rest)) = parts.split_first() else {
            let mut words = words;
            while let Some(after) = self.skip(words) {
                words = after;
            }
            return words.is_empty().then(|| found.clone());
        };
        let here = match part {
            Part::Word(known) => {
                let (word, after) = words.split_first()?;
                (word == known).then(|| self.fits(rest, after, found, apps)).flatten()
            }
            Part::Set(name) => self.sets[name].iter().find_map(|phrase| {
                let (start, after) = words.split_at_checked(phrase.len())?;
                let same = is_all(phrase, start) || matches!(start, [word] if self.is_misheard(name, phrase, word));
                same.then(|| self.fits(rest, after, found, apps)).flatten()
            }),
            Part::Maybe(inside) => {
                let with: Vec<&Part> = inside.iter().chain(rest.iter().copied()).collect();
                return self.fits(&with, words, found, apps).or_else(|| self.fits(rest, words, found, apps));
            }
            Part::Slot(slot) => (1..=words.len().min(LONGEST)).rev().find_map(|length| {
                let (inside, after) = words.split_at(length);
                let found = self.fill(*slot, inside, found, apps)?;
                self.fits(rest, after, &found, apps)
            }),
        };
        here.or_else(|| self.fits(parts, self.skip(words)?, found, apps))
    }

    /// What is left without the filler at the beginning.
    fn skip<'a>(&self, words: &'a [&'a str]) -> Option<&'a [&'a str]> {
        if words.first() == Some(&",") {
            return Some(&words[1..]);
        }
        let length = self.fillers.iter().find(|filler| is_all(filler, &words[..filler.len().min(words.len())]))?.len();
        Some(&words[length..])
    }

    /// One wrong letter in a long word, if it cannot be a word of another set.
    fn is_misheard(&self, set: &str, phrase: &[String], word: &str) -> bool {
        let [known] = phrase else { return false };
        let others = || self.sets.iter().filter(|(name, _)| *name != set).flat_map(|(_, list)| list);
        word.chars().count() >= 5
            && known.chars().count() >= 6
            && distance(known, word) == 1
            && !self.is_filler(word)
            && !others().any(|other| matches!(other.as_slice(), [other] if distance(other, word) <= 1))
    }

    fn fill(&self, slot: Slot, raw: &[&str], found: &Found, apps: &[String]) -> Option<Found> {
        let words: Vec<&str> = raw.iter().copied().filter(|word| !self.is_filler(word)).collect();
        let line = words.join(" ");
        let mut found = found.clone();
        let value = |name: &str| {
            let (value, _) = self.values.get(name)?.iter().find(|(_, phrase)| is_all(phrase, &words))?;
            Some(value.clone())
        };
        match slot {
            Slot::App | Slot::Site | Slot::Address => {
                let start = words.iter().take_while(|word| has(&self.kinds, word)).count();
                let words = &words[start..];
                let line = words.join(" ");
                if !(1..=5).contains(&words.len()) {
                    return None;
                }
                match slot {
                    Slot::App => found.app = Some(closest(apps.iter().map(String::as_str), &line)?.into()),
                    Slot::Site => {
                        let is_it = |names: &[Phrase]| names.iter().any(|name| is_all(name, words));
                        let (_, site) = self.sites.iter().find(|(names, _)| is_it(names))?;
                        found.site = Some((site.name.clone(), site.address.clone()));
                    }
                    _ => found.site = Some((line.clone(), address(&line)?)),
                }
            }
            Slot::Window => {
                let name: Vec<&str> = words.iter().copied().filter(|word| !has(&self.kinds, word)).collect();
                found.window = Some(match name.as_slice() {
                    [] if words.is_empty() => return None,
                    [] => Target::Front,
                    [its] if has(&self.its, its) => Target::Last,
                    name if name.len() > 3 => return None,
                    name if name.iter().any(|word| has(&self.its, word) || has(&self.not_windows, word)) => {
                        return None;
                    }
                    name => Target::Named(name.join(" ")),
                });
            }
            Slot::Engine => {
                let (_, engine) = self.engines.iter().find(|(names, _)| names.iter().any(|n| is_all(n, &words)))?;
                found.engine = Some(engine.id.clone());
            }
            Slot::Query | Slot::Text => {
                let acts = |word: &&str| {
                    has(&self.not_queries, word) || ["open", "close"].iter().any(|set| has(&self.sets[*set], word))
                };
                if words.is_empty() || (slot == Slot::Query && raw.iter().any(acts)) {
                    return None;
                }
                found.text = raw.join(" ").replace(" ,", ",").trim_matches([',', ' ']).into();
            }
            Slot::Time => {
                let (unit, amount) = words.split_last()?;
                let amount = if amount.is_empty() { 1.0 } else { count::number(amount)? };
                let seconds = (amount * count::unit(unit)? as f64).round();
                found.seconds = Some((1.0..=86_400.0).contains(&seconds).then_some(seconds as u64)?);
            }
            Slot::Number => {
                let words: Vec<_> = words.iter().map(|word| word.trim_end_matches('%')).collect();
                found.number = Some(count::number(&words)?);
            }
            Slot::Sum => found.sum = count::solve(&words)?,
            Slot::Screen => found.screen = value("screen")?,
            Slot::Place => found.place = value("place")?,
            Slot::Direction => found.direction = value("direction")?,
            Slot::Amount => found.amount = value("amount")?,
        }
        // An empty name would fit everything.
        (!line.is_empty()).then_some(found)
    }
}

/// "habr.com", said or typed. Program files look like addresses too.
fn address(wanted: &str) -> Option<String> {
    let is_address = wanted.rsplit_once('.').is_some_and(|(name, zone)| {
        !name.is_empty() && zone.len() > 1 && zone.chars().all(|c| c.is_ascii_alphabetic())
    }) && wanted.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    let is_file = [".exe", ".bat", ".cmd", ".txt", ".msi", ".zip"].iter().any(|end| wanted.ends_with(end));
    (is_address && !is_file).then(|| format!("https://{wanted}/"))
}

static NOW: LazyLock<RwLock<Arc<Phrases>>> =
    LazyLock::new(|| RwLock::new(Arc::new(Phrases::new(OWN, None).expect("phrases.toml is broken"))));

pub fn now() -> Arc<Phrases> {
    NOW.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Adds the phrases of the user, if there are any. With a mistake in them ours work as before.
pub fn load(folder: &Path) -> Result<()> {
    let path = folder.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("Не удалось открыть {}", path.display())),
    };
    let phrases = Phrases::new(OWN, Some(&text)).with_context(|| format!("Ошибка в {}", path.display()))?;
    *NOW.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(phrases);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_adds_phrases_without_code() {
        let more = r#"
            [sets]
            open = "отвори"
            [nicknames]
            "spotify" = "спотик"
            [[commands]]
            do = "press"
            app = "discord"
            buttons = "Заглушить"
            answer = "Молчу"
            say = ["заткни меня [в дискорде]"]
        "#;
        let phrases = Phrases::new(OWN, Some(more)).unwrap();
        let apps = ["Spotify".to_owned()];
        let (command, _) = phrases.find(&["заткни", "меня"], &apps).unwrap();
        assert_eq!((command.action, command.answer.as_deref()), (Do::Press, Some("Молчу")));
        assert_eq!(phrases.real_name("спотик"), Some("spotify"));
        let (command, found) = phrases.find(&["отвори", "спотифай"], &apps).unwrap();
        assert_eq!((command.action, found.app.as_deref()), (Do::OpenApp, Some("Spotify")));
        assert!(phrases.find(&["открой", "спотифай"], &apps).is_some(), "ours stay");
    }

    #[test]
    fn mistakes_in_the_file_are_named() {
        for (say, problem) in
            [("(нету) окно", "нет набора"), ("[открой", "не закрыта"), ("{кто}", "не бывает"), ("а)", "лишняя")]
        {
            let text = format!("[[commands]]\ndo = \"count\"\nsay = [\"{say}\"]");
            let error = format!("{:#}", Phrases::new(OWN, Some(&text)).err().unwrap());
            assert!(error.contains(problem) && error.contains(say), "{error}");
        }
        assert!(Phrases::new(OWN, Some("[[commands]]\ndo = \"format_disk\"\nsay = []")).is_err());
    }
}
