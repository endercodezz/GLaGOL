//! What the assistant can do, as the model sees it.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::desktop::{Confirm, Desktop, Window, windows};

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

const APPS: [(&str, &str); 4] = [
    ("notepad", r"System32\notepad.exe"),
    ("calculator", r"System32\calc.exe"),
    ("paint", r"System32\mspaint.exe"),
    ("explorer", "explorer.exe"),
];

/// Only listed programs, by full path: the model cannot start anything else.
fn app_path(app: &str) -> Result<PathBuf> {
    let Some((_, relative)) = APPS.iter().find(|(name, _)| *name == app) else {
        bail!("unknown app");
    };
    let root = std::env::var_os("SystemRoot").context("SystemRoot is not set")?;
    Ok(PathBuf::from(root).join(relative))
}

/// Starts a program and waits for its window, so the model can read it at once.
fn open_app(app: &str) -> Result<String> {
    let path = app_path(app)?;
    let before: HashSet<_> = windows().iter().map(|w| w.id).collect();
    std::process::Command::new(path).spawn().context("could not start the app")?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(window) = windows().iter().find(|w| !before.contains(&w.id)) {
            return Ok(format!("{app} запущен, новое окно {}: «{}»", window.id, window.title));
        }
    }
    Ok(format!("{app} запущен, новое окно не появилось: возможно, открылось в старом"))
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
                    "Open a Windows program for the user. Returns its new window id.",
                    json!({ "app": { "type": "string", "enum": APPS.map(|(name, _)| name) } })
                ),
                function("list_windows", "List open windows from front to back, with ids.", json!({})),
                function(
                    "read_window",
                    "Read a window as text. Elements you can act on have numbers. Read again to see what changed; \
                     old numbers of that window stop working.",
                    json!({ "window": { "type": "integer", "description": "Window id." } })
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
                )
            ]
        }])
    }

    fn call(&mut self, name: &str, arguments: &Value) -> Result<String> {
        match name {
            "open_app" => open_app(arguments["app"].as_str().context("app is missing")?),
            "list_windows" => Ok(list(&windows())),
            "read_window" => self.read(number(arguments, "window")?),
            "press" => {
                let element = number(arguments, "element")?;
                let (desktop, confirm) = self.desktop()?;
                desktop.press(element, confirm)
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
    fn refuses_programs_outside_the_list() {
        for app in ["cmd", "notepad.exe", r"..\System32\cmd.exe", ""] {
            assert!(app_path(app).is_err(), "{app}");
        }
        let mut tools = WindowsTools::new(|_| false);
        assert!(tools.call("open_app", &json!({})).is_err());
        assert!(tools.call("delete_files", &json!({})).is_err());
        assert!(tools.call("press", &json!({ "element": -1 })).is_err());
    }

    #[test]
    fn notepad_resolves_to_the_system_folder() {
        assert!(app_path("notepad").unwrap().is_file());
    }

    /// Opens a real calculator: `cargo test -- --ignored`.
    #[test]
    #[ignore = "opens the calculator"]
    fn calculates_in_the_calculator() {
        let mut tools = WindowsTools::new(|question| panic!("unexpected question: {question}"));
        let opened = tools.call("open_app", &json!({ "app": "calculator" })).unwrap();
        let window: isize = opened.split("окно ").nth(1).unwrap().split(':').next().unwrap().parse().unwrap();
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
