//! Clicks and the wheel for one chosen window. They go to its message queue,
//! so the user's mouse stays where it is and the window can be behind others.

use std::time::{Duration, Instant};

use anyhow::Result;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx, GA_ROOT, GetAncestor,
    GetForegroundWindow, PostMessageW, SetForegroundWindow, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WindowFromPoint,
};

const LEFT_HELD: usize = 1;
const RIGHT_HELD: usize = 2;
/// One notch of a real wheel.
const NOTCH: i32 = 120;

fn pack(x: i32, y: i32) -> LPARAM {
    LPARAM(((y as u16 as u32) << 16 | x as u16 as u32) as isize)
}

fn inside(window: HWND, at: POINT) -> POINT {
    let mut point = at;
    let _ = unsafe { ScreenToClient(window, &mut point) };
    point
}

/// Old programs have a separate window for every control.
fn deepest(window: HWND, at: POINT) -> HWND {
    let mut found = window;
    // Chromium listens in the main window, its inner one only looks like a page.
    if super::keys::is_chromium(window) {
        return found;
    }
    for _ in 0..32 {
        let flags = CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT;
        let next = unsafe { ChildWindowFromPointEx(found, inside(found, at), flags) };
        if next.is_invalid() || next == found {
            break;
        }
        found = next;
    }
    found
}

/// No other window covers this place.
pub fn is_seen(window: HWND, at: POINT) -> bool {
    unsafe { GetAncestor(WindowFromPoint(at), GA_ROOT) == window }
}

/// How long a window can think before it comes to the front after a click.
pub const RISES: Duration = Duration::from_millis(700);

fn last_input() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    let _ = unsafe { GetLastInputInfo(&mut info) };
    info.dwTime
}

/// Chromium asks to be in front a moment after a click. Windows refuses while the user works,
/// but allows it when nobody has touched the computer for a while. Then the front goes back.
fn keep_behind(window: HWND) {
    let (user, touched) = (unsafe { GetForegroundWindow() }, last_input());
    if user == window || user.is_invalid() {
        return;
    }
    let (window, user) = (window.0 as isize, user.0 as isize);
    std::thread::spawn(move || {
        let start = Instant::now();
        // If the user touches anything, the user decides what is in front.
        while start.elapsed() < RISES && last_input() == touched {
            if unsafe { GetForegroundWindow() } == HWND(window as _) {
                let _ = unsafe { SetForegroundWindow(HWND(user as _)) };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

pub fn click(window: HWND, at: POINT, button: &str) -> Result<()> {
    keep_behind(window);
    let menu = super::menu_at(window, at);
    let active = super::keys::Active::pretend(window)?;
    let target = deepest(menu.unwrap_or(window), at);
    let point = inside(target, at);
    let place = pack(point.x, point.y);
    let send = |message: u32, held: usize| unsafe { PostMessageW(Some(target), message, WPARAM(held), place) };
    send(WM_MOUSEMOVE, 0)?;
    // Buttons that light up under the mouse need a moment to notice it.
    std::thread::sleep(Duration::from_millis(30));
    if button == "right" {
        send(WM_RBUTTONDOWN, RIGHT_HELD)?;
        send(WM_RBUTTONUP, 0)?;
        // Many programs close their menus as soon as they stop being active. The next action ends this.
        std::mem::forget(active);
        return Ok(());
    }
    send(WM_LBUTTONDOWN, LEFT_HELD)?;
    send(WM_LBUTTONUP, 0)?;
    if button == "double" {
        send(WM_LBUTTONDBLCLK, LEFT_HELD)?;
        send(WM_LBUTTONUP, 0)?;
    }
    Ok(())
}

/// Positive goes down, as people say it. The wheel wants coordinates of the screen.
pub fn wheel(window: HWND, at: POINT, notches: i32) -> Result<()> {
    let _active = super::keys::Active::pretend(window)?;
    let target = deepest(window, at);
    let point = inside(target, at);
    unsafe { PostMessageW(Some(target), WM_MOUSEMOVE, WPARAM(0), pack(point.x, point.y)) }?;
    let turn = ((-NOTCH as i16 as i32 * notches.signum()) as i16 as u16 as usize) << 16;
    for _ in 0..notches.unsigned_abs() {
        unsafe { PostMessageW(Some(target), WM_MOUSEWHEEL, WPARAM(turn), pack(at.x, at.y)) }?;
        std::thread::sleep(Duration::from_millis(8));
    }
    Ok(())
}
