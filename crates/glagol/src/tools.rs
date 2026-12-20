//! What the assistant can do, as the model sees it.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::apps;
use crate::desktop::{Confirm, Desktop, Window, windows};
use crate::safety::is_risky_name;

pub trait Tools {
    /// Definitions in the Responses API format.
    fn definitions(&self) -> Value;
    /// Runs a tool and returns a short result for the model.
    fn call(&mut self, name: &str, arguments: &Value) -> Result<String>;
}

pub struct WindowsTools {
    desktop: Option<Desktop>,
    confirm: Box<dyn FnMut(&str) -> bool>,
}

/// English names of programs that every Windows has, whatever its language.
const SYSTEM_APPS: [(&str, &str); 4] = [
    ("notepad", r"System32\notepad.exe"),
    ("calculator", r"System32\calc.exe"),
    ("paint", r"System32\mspaint.exe"),
    ("explorer", "explorer.exe"),
];

fn system_app(app: &str) -> Option<PathBuf> {
    let (_, relative) = SYSTEM_APPS.iter().find(|(name, _)| app.eq_ignore_ascii_case(name))?;
    Some(PathBuf::from(std::env::var_os("SystemRoot")?).join(relative))
}

/// Only programs from the Start menu, so the model cannot run a command of its own.
fn start(app: &str, confirm: Confirm) -> Result<String> {
    if let Some(path) = system_app(app) {
        std::process::Command::new(path).spawn().context("программа не запустилась")?;
        return Ok(app.into());
    }
    let installed = apps::installed()?;
    let Some(found) = apps::pick(&installed, app) else {
        let names: Vec<_> = installed.iter().map(|app| app.name.as_str()).filter(|name| !is_risky_name(name)).collect();
        bail!("программы «{app}» нет в меню «Пуск». Есть: {}", names.join("; "));
    };
    if is_risky_name(&found.name) && !confirm(&format!("Запустить «{}»?", found.name)) {
        bail!("пользователь не разрешил это действие, не повторяй его и не ищи обход");
    }
    apps::start(found)?;
    Ok(found.name.clone())
}

/// Starts a program and waits for its window, so the model can read it at once.
fn open_app(app: &str, confirm: Confirm) -> Result<String> {
    let active = |list: &[Window]| list.iter().find(|w| w.active).map(|w| w.id);
    let before = windows();
    let name = start(app, confirm)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) {
        std::thread::sleep(Duration::from_millis(100));
        let now = windows();
        let is_new = |w: &&Window| before.iter().all(|old| old.id != w.id);
        // A program that was already open only comes to the front.
        let came_forward = |w: &&Window| w.active && active(&before) != Some(w.id);
        if let Some(window) = now.iter().find(is_new).or_else(|| now.iter().find(came_forward)) {
            return Ok(format!("{name}: открыто окно {} «{}» ({})", window.id, window.title, window.process));
        }
    }
    Ok(format!("{name}: запуск прошёл, но новое окно не появилось. Открытые окна:\n{}", list(&windows())))
}

pub fn list(windows: &[Window]) -> String {
    if windows.is_empty() {
        return "Открытых окон нет".into();
    }
    let line = |w: &Window| {
        let active = if w.active { ", активное" } else { "" };
        format!("{}: «{}» ({}){active}", w.id, w.title, w.process)
    };
    windows.iter().map(line).collect::<Vec<_>>().join("\n")
}

impl WindowsTools {
    /// `confirm` shows a question to the user and returns true only for a "yes".
    pub fn new(confirm: impl FnMut(&str) -> bool + 'static) -> Self {
        Self { desktop: None, confirm: Box::new(confirm) }
    }

    fn desktop(&mut self) -> Result<(&mut Desktop, Confirm<'_>)> {
        if self.desktop.is_none() {
            self.desktop = Some(Desktop::new()?);
        }
        Ok((self.desktop.as_mut().context("no desktop")?, &mut *self.confirm))
    }

    pub fn read(&mut self, window: isize) -> Result<String> {
        self.desktop()?.0.read(window)
    }
}

fn number<T: TryFrom<i64>>(arguments: &Value, key: &str) -> Result<T> {
    let number = arguments[key].as_i64().and_then(|n| T::try_from(n).ok());
    number.with_context(|| format!("{key} is missing or wrong"))
}

fn function(name: &str, description: &str, properties: Value) -> Value {
    let required: Vec<_> = properties.as_object().into_iter().flat_map(|p| p.keys()).collect();
    json!({
        "type": "function",
        "name": name,
        "description": description,
        "strict": true,
        "parameters": {
            "type": "object",
            "required": required,
            "properties": properties,
            "additionalProperties": false
        }
    })
}

impl Tools for WindowsTools {
    fn definitions(&self) -> Value {
        json!([{
            "type": "namespace",
            "name": "windows",
            "description": "See and control programs on the user's Windows computer. The user's mouse is not used.",
            "tools": [
                function(
                    "open_app",
                    "Open any installed program for the user and get its window id. \
                     If the program is already in list_windows, read that window instead.",
                    json!({ "app": {
                        "type": "string",
                        "description": "Name as in the Start menu, for example Telegram. Also: notepad, calculator, paint, explorer."
                    } })
                ),
                function("list_windows", "List open windows from front to back, with ids.", json!({})),
                function(
                    "read_window",
                    "Read a window as text. Elements you can act on have numbers. Read again to see what changed; \
                     old numbers of that window stop working.",
                    json!({ "window": { "type": "integer", "description": "Window id." } })
                ),
                function(
                    "find_in_window",
                    "Find elements by a part of their text in the whole window, also outside the visible part. \
                     Good for long lists, such as chats.",
                    json!({ "window": { "type": "integer" }, "text": { "type": "string" } })
                ),
                function(
                    "press",
                    "Press a button, link, menu item, checkbox or list row by its number. \
                     Several presses in a row can be sent together; they run in order.",
                    json!({ "element": { "type": "integer" } })
                ),
                function(
                    "set_text",
                    "Put text into a field by its number. It replaces the whole text of the field.",
                    json!({ "element": { "type": "integer" }, "text": { "type": "string" } })
                ),
                function(
                    "press_key",
                    "Press a key in an element, usually Enter in a text field. Use it to send or search \
                     when the window has no button for that. Prefer press for buttons.",
                    json!({
                        "element": { "type": "integer" },
                        "key": { "type": "string", "enum": Desktop::key_names() }
                    })
                )
            ]
        }])
    }

    fn call(&mut self, name: &str, arguments: &Value) -> Result<String> {
        match name {
            "open_app" => open_app(arguments["app"].as_str().context("app is missing")?, &mut *self.confirm),
            "list_windows" => Ok(list(&windows())),
            "read_window" => self.read(number(arguments, "window")?),
            "find_in_window" => {
                let text = arguments["text"].as_str().context("text is missing")?;
                self.desktop()?.0.find(number(arguments, "window")?, text)
            }
            "press" => {
                let element = number(arguments, "element")?;
                let (desktop, confirm) = self.desktop()?;
                desktop.press(element, confirm)
            }
            "press_key" => {
                let element = number(arguments, "element")?;
                let key = arguments["key"].as_str().context("key is missing")?;
                let (desktop, confirm) = self.desktop()?;
                desktop.press_key(element, key, confirm)
            }
            "set_text" => {
                let element = number(arguments, "element")?;
                let text = arguments["text"].as_str().context("text is missing")?;
                let (desktop, confirm) = self.desktop()?;
                desktop.set_text(element, text, confirm)
            }
            _ => bail!("unknown tool"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_programs_outside_the_start_menu() {
        for app in [r"C:\Windows\System32\cmd.exe", r"..\System32\cmd.exe", "https://example.com", ""] {
            assert!(start(app, &mut |_| true).is_err(), "{app}");
        }
        let mut tools = WindowsTools::new(|_| false);
        assert!(tools.call("open_app", &json!({})).is_err());
        assert!(tools.call("delete_files", &json!({})).is_err());
        assert!(tools.call("press", &json!({ "element": -1 })).is_err());
    }

    #[test]
    fn notepad_resolves_to_the_system_folder() {
        assert!(system_app("Notepad").unwrap().is_file());
    }

    /// Opens a real calculator: `cargo test -- --ignored`.
    #[test]
    #[ignore = "opens the calculator"]
    fn calculates_in_the_calculator() {
        let mut tools = WindowsTools::new(|question| panic!("unexpected question: {question}"));
        let installed = apps::installed().unwrap();
        let app = ["Калькулятор", "Calculator"].into_iter().find(|name| installed.iter().any(|a| a.name == *name));
        let opened = tools.call("open_app", &json!({ "app": app })).unwrap();
        let window: isize = opened.split("окно ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
        let text = tools.read(window).unwrap();
        for names in [
            ["«Один»", "«One»"],
            ["«Два»", "«Two»"],
            ["«Умножить на»", "«Multiply by»"],
            ["«Семь»", "«Seven»"],
            ["«Равно»", "«Equals»"],
        ] {
            let line = text.lines().find(|line| names.iter().any(|name| line.contains(name)));
            let element: u32 =
                line.unwrap_or_else(|| panic!("no {names:?} in\n{text}")).split(':').next().unwrap().parse().unwrap();
            tools.call("press", &json!({ "element": element })).unwrap();
        }
        let text = tools.read(window).unwrap();
        assert!(text.contains("84"), "{text}");
        let close = text.lines().find(|line| line.contains("«Закрыть") || line.contains("«Close"));
        if let Some(element) = close.and_then(|line| line.split(':').next()?.parse::<u32>().ok()) {
            tools.call("press", &json!({ "element": element })).unwrap();
        }
    }
}
