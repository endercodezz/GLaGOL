//! Keys for one chosen window. They go to its message queue, not through the
//! keyboard, so the user can keep typing somewhere else.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardState, MAPVK_VK_TO_VSC, MapVirtualKeyW, SetKeyboardState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, PostMessageW, WA_ACTIVE,
    WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// Beyond this the window's queue could overflow and lose letters.
const TYPING_LIMIT: usize = 2000;

pub struct Key {
    pub name: &'static str,
    code: u16,
    extended: bool,
    /// Can send, press a button or delete.
    pub risky: bool,
}

const fn key(name: &'static str, code: u16, extended: bool, risky: bool) -> Key {
    Key { name, code, extended, risky }
}

const DELETE: Key = key("delete", 0x2e, true, true);

pub const KEYS: [Key; 13] = [
    key("enter", 0x0d, false, true),
    key("space", 0x20, false, true),
    DELETE,
    key("escape", 0x1b, false, false),
    key("tab", 0x09, false, false),
    key("left", 0x25, true, false),
    key("up", 0x26, true, false),
    key("right", 0x27, true, false),
    key("down", 0x28, true, false),
    key("home", 0x24, true, false),
    key("end", 0x23, true, false),
    key("page_up", 0x21, true, false),
    key("page_down", 0x22, true, false),
];

/// Chromium runs Discord, Slack, browsers and many other programs.
pub fn is_chromium(window: HWND) -> bool {
    super::class_name(window).starts_with("Chrome_WidgetWin")
}

/// Presses a key in the element. The result shows only in the window itself.
pub fn press(window: HWND, element: &IUIAutomationElement, key: &Key) -> Result<()> {
    if is_chromium(window) {
        let _active = Active::pretend(window)?;
        focus(element)?;
        return post_key(window, key);
    }
    // Old programs have a separate window for every field.
    let own = unsafe { element.CurrentNativeWindowHandle() }.ok().filter(|own| !own.is_invalid());
    post_key(own.unwrap_or(window), key)
}

/// Types letter by letter instead of the old text. Editors in Chromium do not
/// notice text that was set at once. Returns false if it has to be set at once.
pub fn retype(window: HWND, element: &IUIAutomationElement, text: &str, is_empty: bool) -> Result<bool> {
    // A new line would be Enter, and Enter can send the message.
    if !is_chromium(window) || text.encode_utf16().count() > TYPING_LIMIT || text.contains(char::is_control) {
        return Ok(false);
    }
    let _active = Active::pretend(window)?;
    focus(element)?;
    if !is_empty {
        let pattern = unsafe { element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) };
        let Ok(pattern) = pattern else { return Ok(false) };
        unsafe { pattern.DocumentRange()?.Select() }?;
        let selected = || unsafe {
            let ranges = pattern.GetSelection()?;
            if ranges.Length()? == 0 { Ok(0) } else { ranges.GetElement(0)?.GetText(1).map(|text| text.len()) }
        };
        // Otherwise the new text would be added to the old one.
        if !wait(Duration::from_secs(1), || selected().is_ok_and(|length: usize| length > 0)) {
            bail!("не удалось выделить старый текст");
        }
        if text.is_empty() {
            post_key(window, &DELETE)?;
        }
    }
    for unit in text.encode_utf16() {
        unsafe { PostMessageW(Some(window), WM_CHAR, WPARAM(unit.into()), LPARAM(1)) }?;
    }
    Ok(true)
}

fn post_key(window: HWND, key: &Key) -> Result<()> {
    let scan = unsafe { MapVirtualKeyW(key.code.into(), MAPVK_VK_TO_VSC) };
    let down = 1 | scan << 16 | u32::from(key.extended) << 24;
    let up = down | 1 << 30 | 1 << 31;
    unsafe {
        PostMessageW(Some(window), WM_KEYDOWN, WPARAM(key.code.into()), LPARAM(down as isize))?;
        PostMessageW(Some(window), WM_KEYUP, WPARAM(key.code.into()), LPARAM(up as isize))?;
    }
    Ok(())
}

/// These only look, move around, select or copy. Everything else is asked about.
const HARMLESS: [&str; 27] = [
    "ctrl+a",
    "ctrl+c",
    "ctrl+f",
    "ctrl+g",
    "ctrl+k",
    "ctrl+l",
    "ctrl+n",
    "ctrl+r",
    "ctrl+t",
    "ctrl+w",
    "ctrl+y",
    "ctrl+z",
    "ctrl+tab",
    "ctrl+shift+tab",
    "ctrl+shift+t",
    "ctrl+home",
    "ctrl+end",
    "ctrl+plus",
    "ctrl+minus",
    "ctrl+0",
    "ctrl+page_up",
    "ctrl+page_down",
    "alt+left",
    "alt+right",
    "f5",
    "f11",
    "f3",
];

const SHIFT: u16 = 0x10;
const CTRL: u16 = 0x11;
const ALT: u16 = 0x12;

#[derive(Debug, PartialEq)]
pub struct Shortcut {
    name: String,
    held: Vec<u16>,
    code: u16,
    extended: bool,
}

impl Shortcut {
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.to_lowercase().replace(' ', "");
        let mut parts: Vec<&str> = text.split('+').collect();
        let last = parts.pop().unwrap_or_default();
        let mut held = Vec::new();
        // One order of names, so `shift+ctrl+t` is the same as `ctrl+shift+t`.
        let mut name = String::new();
        for (word, code) in [("ctrl", CTRL), ("alt", ALT), ("shift", SHIFT)] {
            if parts.contains(&word) {
                held.push(code);
                name += word;
                name.push('+');
            }
        }
        if held.len() != parts.len() {
            bail!("такого сочетания нет, можно ctrl, alt и shift с одной клавишей");
        }
        let (code, extended) = match last {
            "plus" => (0xbb, false),
            "minus" => (0xbd, false),
            key if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => {
                (key.as_bytes()[0].to_ascii_uppercase().into(), false)
            }
            key => match key.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()).filter(|n| (1..=12).contains(n)) {
                Some(number) => (0x6f + number, false),
                None => match KEYS.iter().find(|known| known.name == key) {
                    Some(known) => (known.code, known.extended),
                    None => bail!("такой клавиши нет"),
                },
            },
        };
        Ok(Self { name: name + last, held, code, extended })
    }

    pub fn is_harmless(&self) -> bool {
        HARMLESS.contains(&self.name.as_str())
    }

    /// The program asks Windows which keys are held, so for a moment its own
    /// table of keys, separate from the user's keyboard, says that ctrl is down.
    pub fn press(&self, window: HWND) -> Result<()> {
        let _active = Active::pretend(window)?;
        let thread = unsafe { GetWindowThreadProcessId(window, None) };
        let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let _ = unsafe { GetGUIThreadInfo(thread, &mut info) };
        let target = if info.hwndFocus.is_invalid() { window } else { info.hwndFocus };
        let _joined = Joined::to(thread)?;
        let mut old = [0; 256];
        unsafe { GetKeyboardState(&mut old) }?;
        let mut new = old;
        for code in [SHIFT, CTRL, ALT] {
            new[usize::from(code)] = if self.held.contains(&code) { 0x80 } else { 0 };
        }
        unsafe { SetKeyboardState(&new) }?;
        let result = self.send(target);
        // The window must read the keys before the table changes back, and it does not say when it has.
        std::thread::sleep(Duration::from_millis(120));
        let _ = unsafe { SetKeyboardState(&old) };
        result
    }

    fn send(&self, target: HWND) -> Result<()> {
        let with_alt = self.held.contains(&ALT) && !self.held.contains(&CTRL);
        let scan = unsafe { MapVirtualKeyW(self.code.into(), MAPVK_VK_TO_VSC) };
        let down = 1 | scan << 16 | u32::from(self.extended) << 24 | u32::from(with_alt) << 29;
        let up = down | 1 << 30 | 1 << 31;
        let (press, release) = if with_alt { (WM_SYSKEYDOWN, WM_SYSKEYUP) } else { (WM_KEYDOWN, WM_KEYUP) };
        unsafe {
            PostMessageW(Some(target), press, WPARAM(self.code.into()), LPARAM(down as isize))?;
            PostMessageW(Some(target), release, WPARAM(self.code.into()), LPARAM(up as isize))?;
        }
        Ok(())
    }
}

/// While joined, this thread shares the table of keys with the thread of the window.
struct Joined(u32);

impl Joined {
    fn to(thread: u32) -> Result<Self> {
        if !unsafe { AttachThreadInput(GetCurrentThreadId(), thread, true) }.as_bool() {
            bail!("окно не принимает сочетания клавиш");
        }
        Ok(Self(thread))
    }
}

impl Drop for Joined {
    fn drop(&mut self) {
        let _ = unsafe { AttachThreadInput(GetCurrentThreadId(), self.0, false) };
    }
}

fn focus(element: &IUIAutomationElement) -> Result<()> {
    const TAKE_FOCUS: i32 = 1;
    let focused = || unsafe { element.CurrentHasKeyboardFocus() }.is_ok_and(|b| b.as_bool());
    if focused() {
        return Ok(());
    }
    let pattern: IUIAutomationLegacyIAccessiblePattern =
        unsafe { element.GetCurrentPatternAs(UIA_LegacyIAccessiblePatternId) }?;
    // A window that has just become active can miss the first request.
    for _ in 0..12 {
        unsafe { pattern.Select(TAKE_FOCUS) }?;
        if wait(Duration::from_millis(150), focused) {
            return Ok(());
        }
    }
    // Without the focus the keys could land in another field.
    bail!("не удалось выбрать это поле")
}

fn wait(limit: Duration, done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// Chromium ignores keys while its window is in the background. This tells
/// that one window it is active; for Windows and the user nothing changes.
pub struct Active(Option<HWND>);

impl Active {
    pub fn pretend(window: HWND) -> Result<Self> {
        if unsafe { GetForegroundWindow() } == window {
            return Ok(Self(None));
        }
        // It was told already when the menu was opened. Qt closes the menu if it hears that again.
        if !is_chromium(window) && !super::menus(window).is_empty() {
            return Ok(Self(None));
        }
        unsafe { PostMessageW(Some(window), WM_ACTIVATE, WPARAM(WA_ACTIVE as usize), LPARAM(0)) }?;
        Ok(Self(Some(window)))
    }
}

impl Drop for Active {
    /// The message waits behind the keys, so they still reach an active window.
    fn drop(&mut self) {
        if let Some(window) = self.0
            && unsafe { GetForegroundWindow() } != window
        {
            let _ = unsafe { PostMessageW(Some(window), WM_ACTIVATE, WPARAM(WA_INACTIVE as usize), LPARAM(0)) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_shortcuts() {
        let tab = Shortcut::parse("Shift + Ctrl + Tab").unwrap();
        assert_eq!((tab.name.as_str(), tab.held.as_slice(), tab.code), ("ctrl+shift+tab", &[CTRL, SHIFT][..], 9));
        assert!(tab.is_harmless());
        assert_eq!(Shortcut::parse("f5").unwrap().code, 0x74);
        for risky in ["ctrl+enter", "ctrl+s", "alt+f4", "ctrl+v", "delete", "shift+delete", "enter"] {
            assert!(!Shortcut::parse(risky).unwrap().is_harmless(), "{risky}");
        }
        for wrong in ["win+r", "ctrl+", "ctrl", "ctrl+a+b", "f13", "", "ctrl+ctrl+a"] {
            assert!(Shortcut::parse(wrong).is_err(), "{wrong}");
        }
    }
}
