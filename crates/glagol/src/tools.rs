//! What the assistant can do. Stage 0 has one safe tool.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

pub trait Tools {
    /// Definitions in the Responses API format.
    fn definitions(&self) -> Value;
    /// Runs a tool and returns a short result for the model.
    fn call(&mut self, name: &str, arguments: &Value) -> Result<String>;
}

pub struct WindowsTools;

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

impl Tools for WindowsTools {
    fn definitions(&self) -> Value {
        json!([{
            "type": "namespace",
            "name": "windows",
            "description": "Actions on the user's Windows computer.",
            "tools": [{
                "type": "function",
                "name": "open_app",
                "description": "Open a Windows program for the user.",
                "strict": true,
                "parameters": {
                    "type": "object",
                    "properties": {
                        "app": { "type": "string", "enum": APPS.map(|(name, _)| name) }
                    },
                    "required": ["app"],
                    "additionalProperties": false
                }
            }]
        }])
    }

    fn call(&mut self, name: &str, arguments: &Value) -> Result<String> {
        match name {
            "open_app" => {
                let app = arguments["app"].as_str().context("app is missing")?;
                std::process::Command::new(app_path(app)?).spawn().context("could not start the app")?;
                Ok(format!("{app} started"))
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
        assert!(WindowsTools.call("open_app", &json!({})).is_err());
        assert!(WindowsTools.call("delete_files", &json!({})).is_err());
    }

    #[test]
    fn notepad_resolves_to_the_system_folder() {
        assert!(app_path("notepad").unwrap().is_file());
    }
}
