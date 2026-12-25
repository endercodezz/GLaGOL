//! What was asked, who did it, by which steps and how long it took. It shows what to make faster.
//!
//! The journal stays on this computer until the user gives the file to somebody. Texts from windows,
//! typed texts, answers, passwords, sound and pictures never get here.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local, NaiveDate};
use serde::Serialize;

const KEEP_DAYS: i64 = 60;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    #[default]
    Typing,
    Key,
    Name,
}

/// One answer of the model.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Thought {
    pub ms: u64,
    pub worked: bool,
}

/// One action. Only what kind of thing it was, never what is written there.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Step {
    /// After how many answers of the model it was done.
    pub after: usize,
    pub tool: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub about: String,
    pub ms: u64,
    /// A part of `ms`: how long the user thought about the permission.
    #[serde(skip_serializing_if = "is_zero")]
    pub asked_ms: u64,
    pub worked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

fn is_zero(number: &u64) -> bool {
    *number == 0
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Record {
    pub at: DateTime<Local>,
    pub version: &'static str,
    pub request_chars: usize,
    pub by: By,
    /// Turning the sound into words after the end of speech.
    pub hearing_ms: Option<u64>,
    /// Empty when it was done without a model.
    pub model: String,
    pub thoughts: Vec<Thought>,
    pub steps: Vec<Step>,
    /// From the request to the first sound of the answer.
    pub voice_ms: Option<u64>,
    /// From the request to the end of all the work.
    pub ms: u64,
    /// done, stopped, failed or nobody.
    pub end: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

impl Record {
    pub fn new(request: &str, by: By) -> Self {
        Self {
            at: Local::now(),
            version: env!("CARGO_PKG_VERSION"),
            request_chars: request.chars().count(),
            by,
            hearing_ms: None,
            model: String::new(),
            thoughts: Vec::new(),
            steps: Vec::new(),
            voice_ms: None,
            ms: 0,
            end: "done",
            why: None,
        }
    }
}

/// The request that is being done now. The tools write their steps here from any path to them.
#[derive(Clone, Default)]
pub struct Now(Arc<Mutex<Option<Record>>>);

impl Now {
    fn change(&self, change: impl FnOnce(&mut Record)) {
        if let Some(record) = self.0.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            change(record);
        }
    }

    pub fn begin(&self, record: Option<Record>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = record;
    }

    pub fn thought(&self, model: &str, took: Duration, worked: bool) {
        self.change(|record| {
            record.model = model.into();
            record.thoughts.push(Thought { ms: ms(took), worked });
        });
    }

    pub fn step(&self, mut step: Step) {
        self.change(|record| {
            step.after = record.thoughts.len();
            record.steps.push(step);
        });
    }

    pub fn end(&self) -> Option<Record> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

pub fn ms(time: Duration) -> u64 {
    time.as_millis() as u64
}

pub struct Journal(PathBuf);

impl Journal {
    pub fn new(data: &Path) -> Self {
        Self(data.join("journal"))
    }

    /// One line for one request, one file for one day.
    pub fn write(&self, record: &Record) -> Result<()> {
        std::fs::create_dir_all(&self.0)?;
        let place = self.0.join(format!("{}.jsonl", record.at.format("%Y-%m-%d")));
        let line = serde_json::to_string(record)? + "\n";
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(place)?;
        file.write_all(line.as_bytes()).context("Не удалось записать журнал")
    }

    /// Oldest first. Only files that the journal made itself.
    fn days(&self) -> Vec<(NaiveDate, PathBuf)> {
        let files = std::fs::read_dir(&self.0).into_iter().flatten().flatten().map(|file| file.path());
        let day = |path: &Path| {
            let name = path.file_name()?.to_str()?.strip_suffix(".jsonl")?.to_owned();
            NaiveDate::parse_from_str(&name, "%Y-%m-%d").ok()
        };
        let mut days: Vec<_> = files.filter_map(|path| Some((day(&path)?, path))).collect();
        days.sort();
        days
    }

    pub fn forget_old(&self) {
        let today = Local::now().date_naive();
        for (day, path) in self.days() {
            if (today - day).num_days() > KEEP_DAYS {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    pub fn clear(&self) -> Result<()> {
        for (_, path) in self.days() {
            std::fs::remove_file(path).context("Не удалось удалить журнал")?;
        }
        Ok(())
    }

    /// Puts all days into one text file that is easy to look through and to send.
    pub fn collect(&self, folder: &Path) -> Result<PathBuf> {
        let mut text = String::new();
        for (_, path) in self.days() {
            text += &std::fs::read_to_string(path)?;
        }
        if text.is_empty() {
            bail!("Журнал пока пуст");
        }
        let about = "Журнал GLaGOL: одна строка — одна просьба. Посмотри перед отправкой и удали строки, \
                     которыми не хочешь делиться. Файл открытый, в публичные места его не выкладывай.\n\n";
        let name = format!("GLaGOL журнал {}.txt", Local::now().format("%Y-%m-%d %H-%M-%S"));
        let place = folder.join(name);
        std::fs::write(&place, format!("{about}{text}"))
            .with_context(|| format!("Не удалось сохранить {}", place.display()))?;
        Ok(place)
    }
}

/// Errors from services and desktop applications can include arbitrary private text.
pub fn reason(error: &anyhow::Error) -> String {
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        return format!("io_{:?}", io.kind());
    }
    if let Some(http) = error.downcast_ref::<reqwest::Error>() {
        if let Some(status) = http.status() {
            return format!("http_{}", status.as_u16());
        }
        return if http.is_timeout() { "timeout" } else { "network" }.into();
    }
    "failed".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::Folder;

    #[test]
    fn neither_requests_nor_external_errors_supply_journal_text() {
        let mut record = Record::new("введи пример", By::Typing);
        record.why = Some(reason(&anyhow::anyhow!("пример")));
        assert_eq!(record.request_chars, 12);
        assert!(!serde_json::to_string(&record).unwrap().contains("пример"));
    }

    #[test]
    fn keeps_days_apart_collects_them_and_forgets() {
        let folder = Folder::new();
        let journal = Journal::new(&folder.0);
        assert!(journal.collect(&folder.0).is_err());
        let now = Now::default();
        now.step(Step::default());
        assert!(now.end().is_none(), "nothing is written without a request");
        now.begin(Some(Record::new("сделай потише", By::Name)));
        now.thought("terra", Duration::from_millis(1500), true);
        now.step(Step { tool: "press".into(), app: "Spotify".into(), ms: 40, worked: true, ..Step::default() });
        let record = now.end().unwrap();
        assert_eq!((record.steps[0].after, record.thoughts[0].ms), (1, 1500));
        journal.write(&record).unwrap();
        let mut old = record.clone();
        old.at = Local::now() - chrono::Duration::days(KEEP_DAYS + 2);
        journal.write(&old).unwrap();
        std::fs::write(folder.0.join("journal/notes.txt"), "mine").unwrap();

        let text = std::fs::read_to_string(journal.collect(&folder.0).unwrap()).unwrap();
        let lines: Vec<serde_json::Value> =
            text.lines().filter(|line| line.starts_with('{')).map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!((&lines[1]["by"], &lines[1]["steps"][0]["app"]), (&"name".into(), &"Spotify".into()));
        journal.forget_old();
        assert_eq!(journal.days().len(), 1);
        journal.clear().unwrap();
        assert!(journal.days().is_empty() && folder.0.join("journal/notes.txt").exists());
    }
}
