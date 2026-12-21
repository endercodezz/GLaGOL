//! Dialogs on the user's computer, one readable file each. Only what was said
//! is saved: contents of other windows never get here.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::storage::{read_json, write_json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub author: Author,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    pub updated: DateTime<Local>,
    pub lines: Vec<Line>,
}

impl Chat {
    pub fn new() -> Self {
        let now = Local::now();
        let id = format!("{}-{:04x}", now.format("%Y%m%d-%H%M%S"), fastrand::u16(..));
        Self { id, updated: now, lines: Vec::new() }
    }

    pub fn title(&self) -> String {
        let first = self.lines.iter().find(|line| line.author == Author::User);
        crate::safety::clean(first.map_or("Без слов", |line| &line.text), 60)
    }

    pub fn push(&mut self, author: Author, text: &str) {
        self.updated = Local::now();
        self.lines.push(Line { author, text: text.trim().to_owned() });
    }
}

impl Default for Chat {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub updated: DateTime<Local>,
}

pub struct History(PathBuf);

impl History {
    pub fn new(data: &Path) -> Self {
        Self(data.join("chats"))
    }

    fn file(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            bail!("Неверный номер диалога");
        }
        Ok(self.0.join(format!("{id}.json")))
    }

    pub fn save(&self, chat: &Chat) -> Result<()> {
        write_json(&self.file(&chat.id)?, chat)
    }

    pub fn load(&self, id: &str) -> Result<Chat> {
        match read_json(&self.file(id)?)? {
            Some(chat) => Ok(chat),
            None => bail!("Диалог не найден"),
        }
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        Ok(std::fs::remove_file(self.file(id)?)?)
    }

    /// Newest first. A damaged file is skipped and stays where it is.
    pub fn list(&self) -> Vec<Entry> {
        let files = std::fs::read_dir(&self.0).into_iter().flatten().flatten().map(|file| file.path());
        let mut list: Vec<_> = files
            .filter(|path| path.extension().is_some_and(|e| e == "json"))
            .filter_map(|path| read_json::<Chat>(&path).ok().flatten())
            .map(|chat| Entry { title: chat.title(), id: chat.id, updated: chat.updated })
            .collect();
        list.sort_by_key(|entry| std::cmp::Reverse(entry.updated));
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::Folder;

    #[test]
    fn keeps_dialogs_between_starts() {
        let folder = Folder::new();
        let history = History::new(&folder.0);
        assert!(history.list().is_empty());
        let mut old = Chat::new();
        old.push(Author::User, "первый");
        history.save(&old).unwrap();
        let mut new = Chat::new();
        new.push(Author::User, " второй\nвопрос ");
        new.push(Author::Assistant, "ответ");
        history.save(&new).unwrap();
        std::fs::write(folder.0.join("chats/broken.json"), "{").unwrap();

        let titles: Vec<_> = history.list().into_iter().map(|e| e.title).collect();
        assert_eq!(titles, ["второй вопрос", "первый"]);
        assert_eq!(history.load(&new.id).unwrap(), new);
        history.remove(&new.id).unwrap();
        assert!(history.load(&new.id).is_err());
        assert!(history.load("../settings").is_err());
    }
}
