//! What the user can change. Keys are not here, see `secrets`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::storage::{read_json, write_json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Sign in with ChatGPT, no key needed.
    ChatGpt,
    /// Any service with an OpenAI-compatible API.
    Compatible,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    /// Never changes: the key in the system store is found by it.
    pub id: String,
    pub name: String,
    pub kind: Kind,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
}

impl Provider {
    pub fn chatgpt() -> Self {
        Self {
            id: "chatgpt".into(),
            name: "ChatGPT".into(),
            kind: Kind::ChatGpt,
            base_url: String::new(),
            model: String::new(),
        }
    }

    pub fn compatible(name: &str, base_url: &str) -> Self {
        Self {
            id: format!("{:016x}", fastrand::u64(..)),
            name: name.into(),
            kind: Kind::Compatible,
            base_url: base_url.into(),
            model: String::new(),
        }
    }
}

pub struct Preset {
    pub name: &'static str,
    pub base_url: &'static str,
    pub needs_key: bool,
}

const fn preset(name: &'static str, base_url: &'static str, needs_key: bool) -> Preset {
    Preset { name, base_url, needs_key }
}

pub const PRESETS: [Preset; 5] = [
    preset("OpenAI", "https://api.openai.com/v1", true),
    preset("OpenRouter", "https://openrouter.ai/api/v1", true),
    preset("DeepSeek", "https://api.deepseek.com/v1", true),
    preset("Ollama", "http://localhost:11434/v1", false),
    preset("LM Studio", "http://localhost:1234/v1", false),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// The voice that comes with the system.
    System,
    /// Supertonic, downloaded once. Until then the voice of the system speaks.
    Neural,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Voice {
    pub speak: bool,
    pub engine: Engine,
    /// A voice of the neural engine.
    pub style: String,
    pub speed: f32,
}

impl Default for Voice {
    fn default() -> Self {
        Self { speak: true, engine: Engine::Neural, style: "M1".into(), speed: 1.15 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    pub talk: String,
    pub show: String,
    pub stop: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self { talk: "Ctrl+Alt+V".into(), show: "Ctrl+Alt+G".into(), stop: "Ctrl+Alt+S".into() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// What the user calls the assistant.
    pub name: String,
    /// What the user wants from the assistant, in their own words. The model gets it with every request.
    pub rules: String,
    /// Simple requests are done at once, without the model.
    pub reflexes: bool,
    /// The microphone waits for the name, on this computer only.
    pub answers_to_name: bool,
    /// Requests, steps and times are written on this computer, see `journal`.
    pub journal: bool,
    pub providers: Vec<Provider>,
    /// The provider that answers now.
    pub active: String,
    pub voice: Voice,
    pub hotkeys: Hotkeys,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: "Говорун".into(),
            rules: String::new(),
            reflexes: true,
            answers_to_name: true,
            journal: true,
            providers: Vec::new(),
            active: String::new(),
            voice: Voice::default(),
            hotkeys: Hotkeys::default(),
        }
    }
}

impl Settings {
    fn file(folder: &Path) -> PathBuf {
        folder.join("settings.json")
    }

    /// A damaged file is set aside, not lost: the second value tells the user about it.
    pub fn load(folder: &Path) -> (Self, Option<String>) {
        let file = Self::file(folder);
        match read_json::<Self>(&file) {
            Ok(settings) => (settings.unwrap_or_default().repaired(), None),
            Err(error) => {
                let aside = folder.join("settings.damaged.json");
                let _ = std::fs::rename(&file, &aside);
                (Self::default(), Some(format!("{error:#}. Настройки сброшены, старый файл: {}", aside.display())))
            }
        }
    }

    pub fn save(&self, folder: &Path) -> Result<()> {
        write_json(&Self::file(folder), self)
    }

    fn repaired(mut self) -> Self {
        if self.current().is_none() {
            self.active = self.providers.first().map(|p| p.id.clone()).unwrap_or_default();
        }
        if !self.voice.speed.is_finite() {
            self.voice.speed = 1.0;
        }
        self.voice.speed = self.voice.speed.clamp(0.7, 1.6);
        self
    }

    pub fn current(&self) -> Option<&Provider> {
        self.providers.iter().find(|p| p.id == self.active)
    }

    pub fn add(&mut self, provider: Provider) {
        self.active = provider.id.clone();
        self.providers.push(provider);
    }

    /// ChatGPT comes first in the list. It is never there twice: all of them would share one sign-in.
    pub fn use_chatgpt(&mut self) {
        let chatgpt = match self.providers.iter().position(|p| p.kind == Kind::ChatGpt) {
            Some(place) => self.providers.remove(place),
            None => Provider::chatgpt(),
        };
        self.active = chatgpt.id.clone();
        self.providers.insert(0, chatgpt);
    }

    pub fn remove(&mut self, id: &str) {
        self.providers.retain(|p| p.id != id);
        if self.active == id {
            self.active = self.providers.first().map(|p| p.id.clone()).unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::Folder;

    #[test]
    fn survives_a_restart() {
        let folder = Folder::new();
        let mut settings = Settings::load(&folder.0).0;
        assert_eq!(settings, Settings::default());
        settings.add(Provider::compatible("Ollama", "http://localhost:11434/v1"));
        settings.name = "Жорж".into();
        settings.save(&folder.0).unwrap();
        assert_eq!(Settings::load(&folder.0), (settings, None));
    }

    #[test]
    fn sets_a_damaged_file_aside() {
        let folder = Folder::new();
        std::fs::write(folder.0.join("settings.json"), "{\"name\":").unwrap();
        let (settings, notice) = Settings::load(&folder.0);
        assert_eq!(settings, Settings::default());
        assert!(notice.unwrap().contains("settings.damaged.json"));
        assert!(folder.0.join("settings.damaged.json").is_file());
    }

    #[test]
    fn an_older_file_gets_the_missing_values() {
        let folder = Folder::new();
        std::fs::write(folder.0.join("settings.json"), r#"{"name":"Жорж","voice":{"speed":99}}"#).unwrap();
        let settings = Settings::load(&folder.0).0;
        assert_eq!(settings.name, "Жорж");
        assert_eq!(settings.voice.speed, 1.6);
        assert_eq!(settings.hotkeys, Hotkeys::default());
    }

    #[test]
    fn chatgpt_comes_first_and_only_once() {
        let mut settings = Settings::default();
        settings.add(Provider::compatible("Ollama", ""));
        settings.use_chatgpt();
        settings.providers[0].model = "luna".into();
        settings.active = settings.providers[1].id.clone();
        settings.use_chatgpt();
        assert_eq!(settings.providers.len(), 2);
        assert_eq!(settings.current().unwrap().model, "luna");
        assert_eq!(settings.providers[0].id, settings.active);
    }

    #[test]
    fn switches_when_the_active_provider_is_removed() {
        let mut settings = Settings::default();
        settings.add(Provider::chatgpt());
        settings.add(Provider::compatible("Ollama", ""));
        let id = settings.active.clone();
        settings.remove(&id);
        assert_eq!(settings.active, "chatgpt");
        settings.remove("chatgpt");
        assert!(settings.current().is_none());
    }
}
