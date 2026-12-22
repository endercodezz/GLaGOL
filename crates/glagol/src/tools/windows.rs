//! Tools for Windows.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE,
    VK_MEDIA_PREV_TRACK, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP, keybd_event,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL, WM_CLOSE};
use windows::core::{HSTRING, PCWSTR, w};

use crate::apps;
use crate::desktop::{Confirm, Desktop, Window, windows};
use crate::llm::ToolSpec;
use crate::reflex::closest;
use crate::safety::is_risky_name;

#[derive(Default)]
pub struct WindowsTools {
    desktop: Option<Desktop>,
    /// The model has read a window in this dialog, so its next wishes can come from there.
    has_read: bool,
    /// The window of the last action. The model has not seen what changed there.
    acted: Option<isize>,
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
fn open_app(app: &str, confirm: Confirm) -> Result<(String, Option<isize>)> {
    let active = |list: &[Window]| list.iter().find(|w| w.active).map(|w| w.id);
    let before = windows();
    let name = start(app, confirm)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) {
        std::thread::sleep(Duration::from_millis(100));
        let now = windows();
        let is_new = |w: &&Window| before.iter().all(|old| old.id != w.id);
        // A program that was already open only comes to the front. Another window can get there too,
        // for example when something closes, so a stranger has to stay in front for a while.
        let is_named = |w: &Window| {
            let name = name.to_lowercase();
            w.title.to_lowercase().contains(&name) || w.process.to_lowercase().contains(&name)
        };
        let came_forward = |w: &&Window| {
            w.active && active(&before) != Some(w.id) && (is_named(w) || start.elapsed() > Duration::from_secs(2))
        };
        if let Some(window) = now.iter().find(is_new).or_else(|| now.iter().find(came_forward)) {
            let text = format!("{name}: открыто окно {} «{}» ({})", window.id, window.title, window.process);
            return Ok((text, Some(window.id)));
        }
    }
    Ok((format!("{name}: запуск прошёл, но новое окно не появилось. Открытые окна:\n{}", list(&windows())), None))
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

fn number<T: TryFrom<i64>>(arguments: &Value, key: &str) -> Result<T> {
    let number = arguments[key].as_i64().and_then(|n| T::try_from(n).ok());
    number.with_context(|| format!("{key} is missing or wrong"))
}

fn tool(name: &'static str, description: &'static str, properties: Value) -> ToolSpec {
    let required: Vec<_> = properties.as_object().into_iter().flat_map(|p| p.keys()).collect();
    let parameters = json!({
        "type": "object",
        "required": required,
        "properties": properties,
        "additionalProperties": false
    });
    ToolSpec { name, description, parameters }
}

/// The user's mouse is not used by any of them.
pub fn specs() -> Vec<ToolSpec> {
    let window = json!({ "type": "integer", "description": "Window id." });
    let element = json!({ "type": "integer", "description": "Element number from the last reading." });
    vec![
        tool(
            "open_app",
            "Open any installed program for the user. The result shows its window. \
             If the program is already in list_windows, read that window instead.",
            json!({ "app": {
                "type": "string",
                "description": "Name as in the Start menu, for example Telegram. Also: notepad, calculator, paint, explorer."
            } }),
        ),
        tool(
            "open_link",
            "Open a web page in the user's browser. For a search open the results page of the right site, \
             for example https://www.youtube.com/results?search_query=...",
            json!({ "url": { "type": "string", "description": "Full https address." } }),
        ),
        tool(
            "media",
            "Control music, video and the volume of the computer. One volume step is 2 percent.",
            json!({
                "action": {
                    "type": "string",
                    "enum": ["play", "pause", "next", "previous", "volume_up", "volume_down", "mute"]
                },
                "times": { "type": "integer", "description": "How many times, usually 1; for the volume up to 50." }
            }),
        ),
        tool(
            "set_volume",
            "Set the volume of the computer.",
            json!({ "percent": { "type": "integer", "description": "From 0 to 100." } }),
        ),
        tool("now_playing", "Tell what music or video is playing now.", json!({})),
        tool(
            "close_app",
            "Close the windows of a program as the user would. The program itself asks about unsaved work.",
            json!({ "app": { "type": "string", "description": "Name of the program." } }),
        ),
        tool("list_windows", "List open windows from front to back, with ids.", json!({})),
        tool(
            "read_window",
            "Read a window as text. Elements you can act on have numbers. After your actions the window is shown \
             by itself with new numbers, so read it again only if it was still loading.",
            json!({ "window": window }),
        ),
        tool(
            "find_in_window",
            "Find elements by a part of their text in the whole window, also outside the visible part. \
             Good for long lists, such as chats.",
            json!({ "window": window, "text": { "type": "string" } }),
        ),
        tool(
            "press",
            "Press a button, link, menu item, checkbox or list row by its number. \
             Send all presses you already know together, in one answer; they run in order and it is much faster.",
            json!({ "element": element }),
        ),
        tool(
            "set_text",
            "Put text into a field by its number. It replaces the whole text of the field.",
            json!({ "element": element, "text": { "type": "string" } }),
        ),
        tool(
            "press_key",
            "Press a key in an element, usually Enter in a text field. Use it to send or search \
             when the window has no button for that. Prefer press for buttons.",
            json!({ "element": element, "key": { "type": "string", "enum": Desktop::key_names() } }),
        ),
    ]
}

fn open_link(url: &str, has_read: bool, confirm: Confirm) -> Result<String> {
    let parsed = reqwest::Url::parse(url).ok().filter(|url| url.scheme() == "https" && url.has_host());
    let url = parsed.context("нужен полный адрес, который начинается с https://")?;
    // Text from a window could ask to carry something to another site.
    if has_read && !confirm(&format!("Открыть в браузере {url}?")) {
        bail!("пользователь не разрешил это действие, не повторяй его и не ищи обход");
    }
    let target = HSTRING::from(url.as_str());
    let result = unsafe { ShellExecuteW(None, w!("open"), &target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    // Values up to 32 are error codes.
    if result.0 as isize <= 32 {
        bail!("браузер не открылся");
    }
    Ok("страница открывается в браузере".into())
}

/// The keys that keyboards have for music. They do not touch the active window.
fn media(action: &str, times: i64) -> Result<String> {
    // The keyboard has one key for both, so first the player is asked by name.
    if ["play", "pause"].contains(&action)
        && let Ok(session) = player()
    {
        let done = if action == "play" { session.TryPlayAsync() } else { session.TryPauseAsync() };
        if done.and_then(|done| done.join()).unwrap_or(false) {
            return Ok("готово".into());
        }
    }
    let key = match action {
        "pause" => bail!("сейчас ничего не играет"),
        "play" => VK_MEDIA_PLAY_PAUSE,
        "next" => VK_MEDIA_NEXT_TRACK,
        "previous" => VK_MEDIA_PREV_TRACK,
        "volume_up" => VK_VOLUME_UP,
        "volume_down" => VK_VOLUME_DOWN,
        "mute" => VK_VOLUME_MUTE,
        _ => bail!("unknown action"),
    };
    let limit = if action.starts_with("volume") { 50 } else { 1 };
    for _ in 0..times.clamp(1, limit) {
        for flags in [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP] {
            unsafe { keybd_event(key.0 as u8, 0, KEYEVENTF_EXTENDEDKEY | flags, 0) };
        }
    }
    Ok("команда отправлена; узнать, играет ли что-то, нельзя".into())
}

/// The program that plays now or played last.
fn player() -> Result<GlobalSystemMediaTransportControlsSession> {
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.join()?;
    manager.GetCurrentSession().context("сейчас ничего не играет")
}

fn now_playing() -> Result<String> {
    let about = player()?.TryGetMediaPropertiesAsync()?.join()?;
    let (title, artist) = (about.Title()?.to_string_lossy(), about.Artist()?.to_string_lossy());
    match (title.trim(), artist.trim()) {
        ("", _) => bail!("сейчас ничего не играет"),
        (title, "") => Ok(title.into()),
        (title, artist) => Ok(format!("{artist} — {title}")),
    }
}

fn set_volume(percent: i64) -> Result<String> {
    if !(0..=100).contains(&percent) {
        bail!("громкость бывает от 0 до 100");
    }
    // A second start in the same thread is not an error.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let volume: IAudioEndpointVolume = unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?
    };
    unsafe {
        volume.SetMasterVolumeLevelScalar(percent as f32 / 100.0, std::ptr::null())?;
        volume.SetMute(false, std::ptr::null())?;
    }
    Ok(format!("громкость {percent} %"))
}

/// Asks the windows of the program to close, as the cross in the corner does.
fn close_app(app: &str) -> Result<String> {
    let open = windows();
    // The name of a program is at the end of the title: "Письмо — Блокнот".
    let title = |window: &Window| window.title.rsplit(['-', '—', '–']).next().unwrap_or_default().trim().to_owned();
    let names: Vec<_> = open.iter().flat_map(|window| [window.process.clone(), title(window)]).collect();
    let found = closest(names.iter().map(String::as_str), app)
        .with_context(|| format!("программа «{app}» не открыта. Открытые окна:\n{}", list(&open)))?;
    let of_app = open.iter().filter(|window| window.process == found || title(window) == found).collect::<Vec<_>>();
    for window in &of_app {
        unsafe { PostMessageW(Some(HWND(window.id as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) }?;
    }
    Ok(format!("{found}: окон закрывается — {}", of_app.len()))
}

impl WindowsTools {
    fn desktop(&mut self) -> Result<&mut Desktop> {
        if self.desktop.is_none() {
            self.desktop = Some(Desktop::new()?);
        }
        self.desktop.as_mut().context("no desktop")
    }

    pub fn new_dialog(&mut self) {
        self.has_read = false;
    }

    /// The words of the user cannot carry a trap from a window, so there is nothing to ask about.
    pub fn call_for_user(&mut self, name: &str, arguments: &Value, confirm: Confirm) -> Result<String> {
        match (name, arguments["app"].as_str(), arguments["url"].as_str()) {
            ("open_app", Some(app), _) => start(app, confirm),
            ("open_link", _, Some(url)) => open_link(url, false, confirm),
            _ => self.call(name, arguments, confirm),
        }
    }

    pub fn call(&mut self, name: &str, arguments: &Value, confirm: Confirm) -> Result<String> {
        let text = |key: &str| arguments[key].as_str().with_context(|| format!("{key} is missing"));
        match name {
            "open_app" => {
                let (opened, window) = open_app(text("app")?, confirm)?;
                self.acted = window;
                Ok(opened)
            }
            "open_link" => open_link(text("url")?, self.has_read, confirm),
            "media" => media(text("action")?, arguments["times"].as_i64().unwrap_or(1)),
            "set_volume" => set_volume(number(arguments, "percent")?),
            "now_playing" => now_playing(),
            "close_app" => close_app(text("app")?),
            "list_windows" => {
                self.has_read = true;
                Ok(list(&windows()))
            }
            "read_window" => {
                self.has_read = true;
                self.acted = None;
                self.desktop()?.read(number(arguments, "window")?)
            }
            "find_in_window" => {
                self.has_read = true;
                self.desktop()?.find(number(arguments, "window")?, text("text")?)
            }
            "press" | "press_key" | "set_text" => {
                let element = number(arguments, "element")?;
                let desktop = self.desktop()?;
                let window = desktop.window_of(element);
                let done = match name {
                    "press" => desktop.press(element, confirm),
                    "press_key" => desktop.press_key(element, text("key")?, confirm),
                    _ => desktop.set_text(element, text("text")?, confirm),
                }?;
                self.acted = window;
                Ok(done)
            }
            _ => bail!("unknown tool"),
        }
    }

    /// The window of the last action as it is now. Numbers from before stop working.
    pub fn look(&mut self) -> Option<String> {
        let window = self.acted.take()?;
        self.has_read = true;
        match self.desktop().ok()?.read_settled(window) {
            Ok(text) => Some(format!("Окно после действия, номера новые:\n{text}")),
            // The button could close it or open another one.
            Err(_) => Some(format!("Это окно больше не прочитать. Открытые окна:\n{}", list(&windows()))),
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
        let mut tools = WindowsTools::default();
        for (name, arguments) in [
            ("open_app", json!({})),
            ("delete_files", json!({})),
            ("press", json!({ "element": -1 })),
            ("open_link", json!({ "url": "file:///C:/Windows/System32/cmd.exe" })),
            ("open_link", json!({ "url": "ms-settings:privacy" })),
            ("media", json!({ "action": "x", "times": 1 })),
        ] {
            assert!(tools.call(name, &arguments, &mut |_| true).is_err(), "{name}");
        }
    }

    #[test]
    fn asks_about_links_after_reading_windows() {
        let mut asked = String::new();
        let refuse = &mut |question: &str| {
            asked = question.into();
            false
        };
        assert!(open_link("https://example.com/?q=1", true, refuse).is_err());
        assert!(asked.contains("https://example.com/?q=1"));
    }

    #[test]
    fn notepad_resolves_to_the_system_folder() {
        assert!(system_app("Notepad").unwrap().is_file());
    }

    /// Opens a real calculator: `cargo test -- --ignored`.
    #[test]
    #[ignore = "opens the calculator"]
    fn calculates_in_the_calculator() {
        let mut tools = WindowsTools::default();
        let mut call = |name: &str, arguments: Value| {
            tools.call(name, &arguments, &mut |question| panic!("unexpected question: {question}")).unwrap()
        };
        let installed = apps::installed().unwrap();
        let app = ["Калькулятор", "Calculator"].into_iter().find(|name| installed.iter().any(|a| a.name == *name));
        let opened = call("open_app", json!({ "app": app }));
        let window: isize = opened.split("окно ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
        let text = call("read_window", json!({ "window": window }));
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
            call("press", json!({ "element": element }));
        }
        let text = tools.look().unwrap();
        assert!(text.contains("84"), "{text}");
        assert!(tools.look().is_none());
        let close = text.lines().find(|line| line.contains("«Закрыть") || line.contains("«Close"));
        if let Some(element) = close.and_then(|line| line.split(':').next()?.parse::<u32>().ok()) {
            tools.call("press", &json!({ "element": element }), &mut |_| true).unwrap();
        }
    }
}
