//! Keys for one chosen window. They go to its message queue, not through the
//! keyboard, so the user can keep typing somewhere else.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, PostMessageW, WA_ACTIVE, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_KEYDOWN, WM_KEYUP,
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
struct Active(Option<HWND>);

impl Active {
    fn pretend(window: HWND) -> Result<Self> {
        if unsafe { GetForegroundWindow() } == window {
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
