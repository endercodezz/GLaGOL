//! Tools for Windows.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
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

use super::{About, Output};
use crate::apps;
use crate::desktop::place;
use crate::desktop::{Confirm, Desktop, Window, windows};
use crate::llm::ToolSpec;
use crate::reflex::{closest, closest_in_any_case};
use crate::safety::is_risky_name;

#[derive(Default)]
pub struct WindowsTools {
    desktop: Option<Desktop>,
    /// The model has read a window in this dialog, so its next wishes can come from there.
    has_read: bool,
    /// The window of the last action. The model has not seen what changed there.
    acted: Option<isize>,
    /// That action was made by a picture, so a new one is needed.
    by_picture: bool,
    last: Option<Last>,
    moves: Moves,
}

#[derive(Clone)]
struct Movement {
    window: isize,
    from: usize,
    to: usize,
    place: String,
}

#[derive(Clone, Default)]
pub(super) struct Moves(Arc<Mutex<VecDeque<Movement>>>);

impl Moves {
    fn remember(&self, movement: Movement) {
        let mut moves = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        moves.push_front(movement);
        moves.truncate(5);
    }

    fn destination(&self) -> Result<Movement> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|m| !matches!(m.place.as_str(), "back" | "minimize" | "front"))
            .cloned()
            .context("неизвестно, куда переносить")
    }

    pub(super) fn summary(&self) -> String {
        let moves = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        moves
            .iter()
            .rev()
            .map(|m| format!(". Окно {} ({}): монитор {} → {}", m.window, m.place, m.from, m.to))
            .collect()
    }
}

/// What "его" means.
enum Last {
    /// A program that was only started: its window can still be on the way.
    Opened(String, Instant),
    Window(isize),
}

/// How long a program may take to show its window.
const STARTING: Duration = Duration::from_secs(15);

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
        // Its window was there before and nothing new comes: waiting longer is of no use.
        let was_open = |w: &&Window| start.elapsed() > Duration::from_millis(1200) && is_named(w);
        let found = now.iter().find(is_new).or_else(|| now.iter().find(came_forward));
        if let Some(window) = found.or_else(|| now.iter().find(was_open)) {
            let text = format!("{name}: открыто окно {} «{}» ({})", window.id, window.title, window.process);
            return Ok((text, Some(window.id)));
        }
    }
    Ok((format!("{name}: запуск прошёл, но новое окно не появилось. Открытые окна:\n{}", list(&windows())), None))
}

/// Numbers, programs and monitors, so the model does not spend a whole answer on asking.
/// No titles: they are written by strangers and can be private.
pub fn around() -> Option<String> {
    let line = |w: &Window| {
        let active = if w.active { ", активное" } else { "" };
        let monitor = place::monitor_of(w.id).map(|number| format!(", монитор {number}")).unwrap_or_default();
        format!("{} {}{monitor}{active}", w.id, w.process)
    };
    let open = windows().iter().take(30).map(line).collect::<Vec<_>>().join("; ");
    (!open.is_empty()).then(|| format!("{}. Открытые окна спереди назад: {open}", place::describe_monitors()))
}

/// The name of a program is at the end of the title: "Письмо — Блокнот".
fn title_end(window: &Window) -> &str {
    window.title.rsplit(['-', '—', '–']).next().unwrap_or_default().trim()
}

/// The front window of the program that the user named.
fn window_called<'a>(open: &'a [Window], app: &str) -> Option<&'a Window> {
    let names = open.iter().flat_map(|window| [window.process.as_str(), title_end(window)]);
    let found = closest_in_any_case(names, app)?;
    open.iter().find(|window| window.process == found || title_end(window) == found)
}

pub fn list(windows: &[Window]) -> String {
    if windows.is_empty() {
        return "Открытых окон нет".into();
    }
    let line = |w: &Window| {
        let active = if w.active { ", активное" } else { "" };
        let monitor = place::monitor_of(w.id).map(|number| format!(", монитор {number}")).unwrap_or_default();
        format!("{}: «{}» ({}){monitor}{active}", w.id, w.title, w.process)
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
             If the program already has a window, use that window instead.",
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
        tool(
            "list_windows",
            "List open windows again, with titles. The list at the beginning has the same ids.",
            json!({}),
        ),
        tool(
            "sequence",
            "Run 1–12 ordered steps in one window. Each waits for a visible match. Stops on error. Use alone.",
            json!({ "window": window, "steps": { "type":"array", "items":{
                "type":"object", "additionalProperties":false,
                "required":["action","kind","name","position","value"],
                "properties":{
                    "action":{"type":"string","enum":["press","right","set_text","press_key","wait"]},
                    "kind":{"type":"string","description":"Russian role, e.g. строка, кнопка, поле, пункт меню. Empty for any."},
                    "name":{"type":"string","description":"Exact label, case insensitive. Empty for any of the specified kind."},
                    "position":{"type":"string","enum":["unique","first","last"]},
                    "value":{"type":"string","description":"Text or key for set_text or press_key, otherwise empty."}
                }
            }}}),
        ),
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
        tool(
            "arrange_window",
            "Move a window to another monitor, to a half of the screen, make it full, minimize it \
             or bring it to the front. \"same\" keeps the size, \"back\" returns the window \
             where it was before the last move.",
            json!({
                "window": window,
                "monitor": { "type": "integer", "description": "Number of the monitor, 0 for the present one." },
                "place": { "type": "string", "enum": place::PLACES }
            }),
        ),
        tool(
            "look_at_window",
            "See a picture of a window. Use it when read_window says too little: drawings, video, maps, games, \
             buttons without names. Reading is faster when there is text.",
            json!({ "window": window }),
        ),
        tool(
            "click",
            "Click a place in the last picture of the window. Prefer press when the element has a number. \
             After the right button the menu is in the next picture: choose there with the left one.",
            json!({
                "window": window,
                "x": { "type": "integer", "description": "Pixels from the left of the picture." },
                "y": { "type": "integer", "description": "Pixels from the top of the picture." },
                "button": { "type": "string", "enum": ["left", "double", "right"] },
                "what": { "type": "string", "description": "What is there, in the words of the user's language." }
            }),
        ),
        tool(
            "scroll",
            "Turn the mouse wheel over a window.",
            json!({
                "window": window,
                "x": { "type": "integer", "description": "Place in the last picture, -1 for the middle." },
                "y": { "type": "integer", "description": "Place in the last picture, -1 for the middle." },
                "notches": { "type": "integer", "description": "Down is positive, up is negative. A page is about 6." }
            }),
        ),
        tool(
            "shortcut",
            "Press keys together in a window, for example ctrl+t for a new tab, ctrl+l for the address, alt+left to go \
             back, ctrl+f to search.",
            json!({ "window": window, "keys": { "type": "string" } }),
        ),
        tool(
            "wait",
            "Wait for something that loads. The window is not shown after it, read it yourself.",
            json!({ "seconds": { "type": "integer", "description": "From 1 to 10." } }),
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
    let names = open.iter().flat_map(|window| [window.process.as_str(), title_end(window)]);
    let found = closest(names, app)
        .with_context(|| format!("программа «{app}» не открыта. Открытые окна:\n{}", list(&open)))?;
    let of_app = open.iter().filter(|window| window.process == found || title_end(window) == found).collect::<Vec<_>>();
    for window in &of_app {
        unsafe { PostMessageW(Some(HWND(window.id as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) }?;
    }
    Ok(format!("{found}: окон закрывается — {}", of_app.len()))
}

impl WindowsTools {
    pub(super) fn with_moves(moves: Moves) -> Self {
        Self { moves, ..Self::default() }
    }

    fn arrange(&mut self, window: isize, monitor: usize, place: &str) -> Result<String> {
        let from = place::monitor_of(window).unwrap_or(1);
        let done = self.desktop()?.arrange(window, monitor, place)?;
        let to = place::monitor_of(window).unwrap_or(1);
        if monitor != 0 && monitor != to && place != "back" {
            bail!("окно не оказалось на нужном мониторе");
        }
        if !done.starts_with(place::ALREADY) && place != "front" {
            self.moves.remember(Movement { window, from, to, place: place.into() });
        }
        Ok(done)
    }

    fn another(&self, previous: isize) -> Result<isize> {
        let open = windows();
        let process = &open.iter().find(|w| w.id == previous).context("прежнего окна нет")?.process;
        let mut other = open.iter().filter(|w| w.id != previous && &w.process == process);
        let window = other.next().context("второго окна нет")?;
        if other.next().is_some() {
            bail!("у программы несколько других окон");
        }
        Ok(window.id)
    }

    fn desktop(&mut self) -> Result<&mut Desktop> {
        if self.desktop.is_none() {
            self.desktop = Some(Desktop::new()?);
        }
        self.desktop.as_mut().context("no desktop")
    }

    pub fn new_dialog(&mut self) {
        self.has_read = false;
        self.last = None;
        self.acted = None;
        self.moves.0.lock().unwrap_or_else(PoisonError::into_inner).clear();
        if let Some(desktop) = &mut self.desktop {
            desktop.forget_trust();
        }
    }

    /// The words of the user cannot carry a trap from a window, so there is nothing to ask about.
    pub fn call_for_user(&mut self, name: &str, arguments: &Value, confirm: Confirm) -> Result<String> {
        match (name, arguments["app"].as_str(), arguments["url"].as_str()) {
            ("open_app", Some(app), _) => {
                let name = start(app, confirm)?;
                self.last = Some(Last::Opened(name.clone(), Instant::now()));
                Ok(name)
            }
            ("open_link", _, Some(url)) => open_link(url, false, confirm),
            ("arrange_app", app, _) => {
                let requested = arguments["place"].as_str().context("place is missing")?;
                let screen = arguments["screen"].as_str().unwrap_or_default();
                let (window, monitor, place) = match requested {
                    "there" | "repeat" | "another" | "correct" => {
                        let previous = self.moves.destination()?;
                        let window = match requested {
                            "there" => self.window_for(app, arguments["last"] == true)?,
                            "another" => self.another(previous.window)?,
                            _ => previous.window,
                        };
                        let to =
                            if requested == "correct" { place::monitor_called(window, "other")? } else { previous.to };
                        (window, to, previous.place)
                    }
                    _ => {
                        let window = self.window_for(app, arguments["last"] == true)?;
                        (window, place::monitor_called(window, screen)?, requested.to_owned())
                    }
                };
                let done = self.arrange(window, monitor, &place)?;
                // Whoever moves a window wants to see it.
                if place != "minimize" {
                    place::raise(HWND(window as _))?;
                }
                self.last = Some(Last::Window(window));
                Ok(done)
            }
            ("scroll_app", app, _) => {
                let window = self.window_for(app, arguments["last"] == true).or_else(|error| {
                    // Nothing was touched yet, so it is the window before the eyes.
                    if app.is_none() { self.window_for(None, false) } else { Err(error) }
                })?;
                let done = self.desktop()?.scroll(window, None, number(arguments, "notches")?)?;
                self.last = Some(Last::Window(window));
                Ok(done)
            }
            ("press_in_app", Some(app), _) => {
                let buttons = arguments["buttons"].as_array().context("buttons are missing")?;
                let buttons: Vec<&str> = buttons.iter().filter_map(Value::as_str).collect();
                let open = windows().into_iter().filter(|w| w.process.to_lowercase().starts_with(app));
                let mut result = Err(anyhow::anyhow!("программа «{app}» не открыта"));
                for window in open {
                    result = self.desktop()?.press_called(window.id, &buttons, confirm);
                    if result.is_ok() {
                        break;
                    }
                }
                result
            }
            _ => self.call(name, arguments, confirm).map(|output| output.text),
        }
    }

    /// The window that the user means. A program that was just started gets time to show it.
    fn window_for(&self, app: Option<&str>, last: bool) -> Result<isize> {
        let opened = match &self.last {
            Some(Last::Opened(name, at)) if at.elapsed() < STARTING => {
                let same = |app| closest_in_any_case(std::iter::once(name.as_str()), app).is_some();
                (last || app.is_some_and(same)).then_some((name.as_str(), *at))
            }
            _ => None,
        };
        if let Some((name, at)) = opened {
            let ready = || {
                let open = windows();
                let window = window_called(&open, name)?;
                // At first many programs show only a picture with their name.
                (place::changes_size(window.id) || at.elapsed() > STARTING / 2).then_some(window.id)
            };
            if let Some(window) = ready() {
                return Ok(window);
            }
            while at.elapsed() < STARTING {
                std::thread::sleep(Duration::from_millis(100));
                if let Some(window) = ready() {
                    // A new window puts itself where it was the last time, so it goes first.
                    std::thread::sleep(Duration::from_millis(600));
                    return Ok(window);
                }
            }
            bail!("окно программы «{name}» не появилось");
        }
        let open = windows();
        if last {
            return match &self.last {
                Some(Last::Window(id)) if open.iter().any(|w| w.id == *id) => Ok(*id),
                Some(Last::Opened(name, _)) => Ok(window_called(&open, name).context("этого окна уже нет")?.id),
                _ => bail!("непонятно, о каком окне речь"),
            };
        }
        match app {
            Some(app) => Ok(window_called(&open, app).with_context(|| format!("окно «{app}» не открыто"))?.id),
            None => Ok(open.iter().find(|w| !place::is_minimized(w.id)).context("открытых окон нет")?.id),
        }
    }

    /// For the journal: texts that are typed, looked for or read are only counted.
    pub(super) fn about(&self, name: &str, arguments: &Value) -> About {
        let text = |key: &str| arguments[key].as_str().unwrap_or_default();
        let length = |key: &str| format!("{} симв.", text(key).chars().count());
        let element = arguments["element"].as_u64().and_then(|id| u32::try_from(id).ok());
        let desktop = self.desktop.as_ref();
        let window = arguments["window"].as_i64().and_then(|id| isize::try_from(id).ok());
        let window = window.or_else(|| desktop?.window_of(element?));
        let process = window.and_then(|id| windows().into_iter().find(|window| window.id == id)).map(|w| w.process);
        let thing = element.and_then(|id| desktop?.thing(id)).unwrap_or_default();
        let thing = match name {
            "find_in_window" => length("text"),
            "set_text" => format!("{thing}, {}", length("text")),
            "arrange_app" | "arrange_window" => {
                place::PLACES.iter().find(|&&place| place == text("place")).copied().unwrap_or_default().into()
            }
            "scroll" | "scroll_app" => arguments["notches"].as_i64().map(|n| n.to_string()).unwrap_or_default(),
            _ => thing,
        };
        About { app: process.unwrap_or_default(), thing }
    }

    pub(super) fn named_step(
        &mut self,
        arguments: &Value,
        stop: &tokio_util::sync::CancellationToken,
        confirm: Confirm,
    ) -> Result<String> {
        let window = number(arguments, "window")?;
        self.has_read = true;
        (self.acted, self.by_picture) = (Some(window), false);
        let step = serde_json::from_value(arguments["step"].clone())?;
        let done = self.desktop()?.named_step(window, &step, stop, confirm)?;
        self.last = Some(Last::Window(window));
        Ok(done)
    }

    pub fn call(&mut self, name: &str, arguments: &Value, confirm: Confirm) -> Result<Output> {
        if name == "look_at_window" {
            self.has_read = true;
            self.acted = None;
            let (text, picture) = self.desktop()?.shoot(number(arguments, "window")?)?;
            return Ok(Output { text, picture: Some(picture) });
        }
        let done = self.act(name, arguments, confirm).map(Output::from);
        // "Ещё ниже" after the work of the model is about the same window.
        let window = arguments["window"].as_i64().and_then(|id| isize::try_from(id).ok());
        if let Some(window) = window.or(self.acted).filter(|_| done.is_ok()) {
            self.last = Some(Last::Window(window));
        }
        done
    }

    fn act(&mut self, name: &str, arguments: &Value, confirm: Confirm) -> Result<String> {
        let text = |key: &str| arguments[key].as_str().with_context(|| format!("{key} is missing"));
        match name {
            "open_app" => {
                let (opened, window) = open_app(text("app")?, confirm)?;
                (self.acted, self.by_picture) = (window, false);
                Ok(opened)
            }
            "open_link" => open_link(text("url")?, self.has_read, confirm),
            "media" => media(text("action")?, arguments["times"].as_i64().unwrap_or(1)),
            "set_volume" => set_volume(number(arguments, "percent")?),
            "now_playing" => now_playing(),
            "close_app" => close_app(text("app")?),
            "list_windows" => {
                self.has_read = true;
                Ok(format!("{}\n{}", place::describe_monitors(), list(&windows())))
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
                (self.acted, self.by_picture) = (window, false);
                Ok(done)
            }
            "arrange_window" => {
                self.arrange(number(arguments, "window")?, number(arguments, "monitor")?, text("place")?)
            }
            "click" | "scroll" | "shortcut" => {
                let window = number(arguments, "window")?;
                let desktop = self.desktop()?;
                let point = || Ok::<_, anyhow::Error>((number(arguments, "x")?, number(arguments, "y")?));
                let done = match name {
                    "click" => desktop.click(window, point()?, text("button")?, text("what")?, confirm),
                    "scroll" => {
                        let place = Some(point()?).filter(|(x, y)| *x >= 0 && *y >= 0);
                        desktop.scroll(window, place, number::<i32>(arguments, "notches")?.clamp(-50, 50))
                    }
                    _ => desktop.shortcut(window, text("keys")?, confirm),
                }?;
                let by_picture = desktop.was_shot(window);
                (self.acted, self.by_picture) = (Some(window), by_picture);
                Ok(done)
            }
            "wait" => {
                std::thread::sleep(Duration::from_secs(number::<u64>(arguments, "seconds")?.clamp(1, 10)));
                Ok("подождал".into())
            }
            _ => bail!("unknown tool"),
        }
    }

    /// The window of the last action as it is now. Numbers from before stop working.
    pub fn look(&mut self) -> Option<Output> {
        let window = self.acted.take()?;
        self.has_read = true;
        let by_picture = self.by_picture;
        let desktop = self.desktop().ok()?;
        match desktop.read_settled(window) {
            Ok(text) => {
                let picture = by_picture.then(|| desktop.shoot(window).ok()).flatten().map(|(_, picture)| picture);
                Some(Output {
                    text: format!("Окно после действия, номера новые:\n{text}"), picture
                })
            }
            // The button could close it or open another one.
            Err(_) => Some(format!("Это окно больше не прочитать. Открытые окна:\n{}", list(&windows())).into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_preserves_the_destination_only_in_this_dialog() {
        let mut tools = WindowsTools::default();
        let moves = tools.moves.clone();
        assert!(moves.destination().is_err());
        moves.remember(Movement { window: 10, from: 1, to: 2, place: "same".into() });
        moves.remember(Movement { window: 10, from: 2, to: 1, place: "back".into() });
        assert_eq!(moves.destination().unwrap().to, 2);
        assert!(moves.summary().contains("2 → 1"));
        tools.new_dialog();
        assert!(moves.destination().is_err() && moves.summary().is_empty());
    }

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
            tools.call(name, &arguments, &mut |question| panic!("unexpected question: {question}")).unwrap().text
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
        let text = tools.look().unwrap().text;
        assert!(text.contains("84"), "{text}");
        assert!(tools.look().is_none());
        let close = text.lines().find(|line| line.contains("«Закрыть") || line.contains("«Close"));
        if let Some(element) = close.and_then(|line| line.split(':').next()?.parse::<u32>().ok()) {
            tools.call("press", &json!({ "element": element }), &mut |_| true).unwrap();
        }
    }
}
