//! Keys that work in any program.

use std::str::FromStr;

use anyhow::{Result, anyhow};
use eframe::egui;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::settings::Hotkeys;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Talk,
    Show,
    Stop,
}

impl Action {
    pub const ALL: [Self; 3] = [Self::Talk, Self::Show, Self::Stop];

    pub fn keys(self, hotkeys: &Hotkeys) -> &String {
        match self {
            Self::Talk => &hotkeys.talk,
            Self::Show => &hotkeys.show,
            Self::Stop => &hotkeys.stop,
        }
    }

    pub fn keys_mut(self, hotkeys: &mut Hotkeys) -> &mut String {
        match self {
            Self::Talk => &mut hotkeys.talk,
            Self::Show => &mut hotkeys.show,
            Self::Stop => &mut hotkeys.stop,
        }
    }
}

pub struct Keyboard {
    manager: Option<GlobalHotKeyManager>,
    registered: Vec<(Action, HotKey)>,
}

impl Keyboard {
    /// `pressed` is called for every key event and must be quick.
    pub fn new(pressed: impl Fn(GlobalHotKeyEvent) + Send + Sync + 'static) -> Self {
        GlobalHotKeyEvent::set_event_handler(Some(pressed));
        Self { manager: GlobalHotKeyManager::new().ok(), registered: Vec::new() }
    }

    pub fn clear(&mut self) {
        if let Some(manager) = &self.manager {
            for (_, key) in self.registered.drain(..) {
                let _ = manager.unregister(key);
            }
        }
    }

    /// Takes the keys from the settings and returns what did not work.
    pub fn set(&mut self, hotkeys: &Hotkeys) -> Vec<(Action, String)> {
        self.clear();
        let mut problems = Vec::new();
        for action in Action::ALL {
            let keys = action.keys(hotkeys);
            if keys.is_empty() {
                continue;
            }
            match self.register(keys) {
                Ok(key) => self.registered.push((action, key)),
                Err(error) => problems.push((action, error.to_string())),
            }
        }
        problems
    }

    fn register(&self, keys: &str) -> Result<HotKey> {
        let manager = self.manager.as_ref().ok_or_else(|| anyhow!("Система не даёт общие сочетания клавиш"))?;
        let key = HotKey::from_str(keys).map_err(|_| anyhow!("Непонятное сочетание"))?;
        if self.registered.iter().any(|(_, other)| other.id() == key.id()) {
            return Err(anyhow!("Уже выбрано для другого действия"));
        }
        manager.register(key).map_err(|_| anyhow!("Занято другой программой"))?;
        Ok(key)
    }

    /// The action and whether its key went down.
    pub fn action(&self, event: GlobalHotKeyEvent) -> Option<(Action, bool)> {
        let (action, _) = self.registered.iter().find(|(_, key)| key.id() == event.id())?;
        Some((*action, event.state() == HotKeyState::Pressed))
    }
}

/// The combination the user presses in the settings, as text.
pub fn typed(input: &egui::InputState) -> Option<String> {
    input.events.iter().find_map(|event| {
        let egui::Event::Key { key, physical_key, pressed: true, modifiers, .. } = event else { return None };
        // The place of the key matters: the letter depends on the language.
        combination(physical_key.unwrap_or(*key), *modifiers)
    })
}

fn combination(key: egui::Key, modifiers: egui::Modifiers) -> Option<String> {
    let mut text = String::new();
    for (held, name) in [(modifiers.ctrl, "Ctrl+"), (modifiers.alt, "Alt+"), (modifiers.shift, "Shift+")] {
        if held {
            text.push_str(name);
        }
    }
    let name = key.name();
    let is_function = name.starts_with('F') && name.len() > 1 && name[1..].chars().all(|c| c.is_ascii_digit());
    // One letter as a global key would break typing everywhere.
    if !(modifiers.ctrl || modifiers.alt || is_function) {
        return None;
    }
    text.push_str(name);
    HotKey::from_str(&text).is_ok().then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Key, Modifiers};

    #[test]
    fn default_keys_are_understood() {
        let hotkeys = Hotkeys::default();
        for action in Action::ALL {
            assert!(HotKey::from_str(action.keys(&hotkeys)).is_ok());
        }
    }

    #[test]
    fn accepts_only_safe_combinations() {
        let both = Modifiers { ctrl: true, alt: true, ..Modifiers::NONE };
        assert_eq!(combination(Key::Space, both).as_deref(), Some("Ctrl+Alt+Space"));
        assert_eq!(combination(Key::F8, Modifiers::NONE).as_deref(), Some("F8"));
        assert_eq!(combination(Key::F, Modifiers::NONE), None);
        assert_eq!(combination(Key::G, Modifiers::SHIFT), None);
        for key in [Key::ArrowUp, Key::Num1, Key::Backspace, Key::Home, Key::Comma] {
            assert!(combination(key, Modifiers::CTRL).is_some(), "{key:?}");
        }
    }
}
