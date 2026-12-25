//! Moves windows between monitors and halves of a screen without taking the focus.

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
    MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, GetWindowRect, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, IsZoomed,
    SW_MAXIMIZE, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetForegroundWindow, SetWindowPos, ShowWindow, WS_EX_TOPMOST, WS_THICKFRAME,
};
use windows::core::BOOL;

pub const PLACES: [&str; 11] =
    ["same", "full", "left", "right", "top", "bottom", "center", "minimize", "restore", "front", "back"];
/// Said instead of "done" when nothing has moved.
pub const ALREADY: &str = "окно уже там, ничего не изменилось";

/// Where a window was, to put it back.
#[derive(Clone, Copy)]
pub struct Spot {
    area: RECT,
    is_full: bool,
}

impl Spot {
    pub fn of(window: HWND) -> Self {
        let mut area = RECT::default();
        let _ = unsafe { GetWindowRect(window, &mut area) };
        Self { area, is_full: unsafe { IsZoomed(window) }.as_bool() }
    }

    pub fn put_back(self, window: HWND) -> Result<String> {
        let before = Self::of(window);
        let area = self.area;
        let handle = unsafe { MonitorFromRect(&area, MONITOR_DEFAULTTONEAREST) };
        let monitor = monitors().iter().position(|monitor| monitor.handle == handle).context("этого монитора нет")?;
        let done = arrange(window, monitor + 1, if self.is_full { "full" } else { "same" })?;
        if !self.is_full {
            let (width, height) = (area.right - area.left, area.bottom - area.top);
            unsafe { SetWindowPos(window, None, area.left, area.top, width, height, SWP_NOZORDER | SWP_NOACTIVATE) }
                .context("окно не даёт себя двигать")?;
        }
        let actual = Self::of(window);
        if actual.is_full != self.is_full || (!self.is_full && actual.area != area) {
            bail!("окно не вернулось на прежнее место");
        }
        if done.starts_with(ALREADY) && (before.area != actual.area || before.is_full != actual.is_full) {
            return Ok(format!("окно возвращено на монитор {}", monitor + 1));
        }
        Ok(done)
    }
}

/// The part of a monitor that the taskbar leaves free.
struct Monitor {
    handle: HMONITOR,
    work: RECT,
    is_main: bool,
}

/// People call the main one the first. The others go from left to right.
fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(monitor) };
        true.into()
    }
    let mut handles = Vec::new();
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut handles as isize)) };
    let mut monitors: Vec<_> = handles
        .into_iter()
        .filter_map(|handle| {
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool().then_some(Monitor {
                handle,
                work: info.rcWork,
                is_main: info.dwFlags & 1 != 0,
            })
        })
        .collect();
    monitors.sort_by_key(|monitor| (!monitor.is_main, monitor.work.left, monitor.work.top));
    monitors
}

fn number_of(monitors: &[Monitor], window: HWND) -> usize {
    let handle = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
    monitors.iter().position(|monitor| monitor.handle == handle).unwrap_or(0)
}

/// The number of the monitor under the window. `None` when there is nothing to choose from.
pub fn monitor_of(window: isize) -> Option<usize> {
    let monitors = monitors();
    (monitors.len() > 1).then(|| number_of(&monitors, HWND(window as _)) + 1)
}

/// The number for "main", "other", "left" or "right" as seen from this window. Empty means the present one.
pub fn monitor_called(window: isize, screen: &str) -> Result<usize> {
    let monitors = monitors();
    let now = number_of(&monitors, HWND(window as _));
    let found = match screen {
        "" => return Ok(0),
        "main" => monitors.iter().position(|monitor| monitor.is_main),
        "other" if monitors.len() == 2 => Some(1 - now),
        "left" | "right" => {
            let edge = |at: usize| monitors[at].work.left;
            let others = (0..monitors.len()).filter(|at| match screen {
                "left" => edge(*at) < edge(now),
                _ => edge(*at) > edge(now),
            });
            others.min_by_key(|at| (edge(*at) - edge(now)).abs())
        }
        _ => None,
    };
    Ok(found.context("непонятно, какой это монитор")? + 1)
}

/// Splash screens and small dialogs do not.
pub fn changes_size(window: isize) -> bool {
    unsafe { GetWindowLongPtrW(HWND(window as _), GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0 }
}

pub fn is_minimized(window: isize) -> bool {
    unsafe { IsIconic(HWND(window as _)) }.as_bool()
}

pub fn describe_monitors() -> String {
    let monitors = monitors();
    let main = monitors.iter().find(|monitor| monitor.is_main).map_or(0, |monitor| monitor.work.left);
    let line = |(index, monitor): (usize, &Monitor)| {
        let side = match monitor.work.left - main {
            _ if monitor.is_main => ", основной",
            ..0 => ", слева от основного",
            0 => "",
            1.. => ", справа от основного",
        };
        let (width, height) = (monitor.work.right - monitor.work.left, monitor.work.bottom - monitor.work.top);
        format!("{}: {width}×{height}{side}", index + 1)
    };
    format!("Мониторы: {}", monitors.iter().enumerate().map(line).collect::<Vec<_>>().join("; "))
}

/// `monitor` 0 means the one where the window is now.
pub fn arrange(window: HWND, monitor: usize, place: &str) -> Result<String> {
    if !PLACES.contains(&place) {
        bail!("такого места нет");
    }
    let monitors = monitors();
    let now = number_of(&monitors, window);
    let target = if monitor == 0 { now } else { monitor - 1 };
    let to = monitors.get(target).with_context(|| format!("такого монитора нет. {}", describe_monitors()))?;
    let from = monitors.get(now).context("нет мониторов")?;
    let was_full = unsafe { IsZoomed(window) }.as_bool();
    let was_minimized = unsafe { IsIconic(window) }.as_bool();
    if place == "minimize" {
        let _ = unsafe { ShowWindow(window, SW_SHOWMINNOACTIVE) };
        if !unsafe { IsIconic(window) }.as_bool() {
            bail!("окно не свернулось");
        }
        return Ok("окно свёрнуто".into());
    }
    // A maximized or minimized window does not move.
    if was_full || was_minimized {
        let _ = unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
    }
    let mut old = RECT::default();
    unsafe { GetWindowRect(window, &mut old) }?;
    let resizable = unsafe { GetWindowLongPtrW(window, GWL_STYLE) } as u32 & WS_THICKFRAME.0 != 0;
    let place = if place == "same" && was_full { "full" } else { place };
    let halves = ["left", "right", "top", "bottom"].contains(&place);
    if halves && !resizable {
        bail!("это окно не меняет размер, его можно только передвинуть");
    }
    let new = put(old, from.work, to.work, place);
    // A window has invisible edges, without them halves would leave gaps.
    let new = if halves { with_edges(window, old, new) } else { new };
    // Moving to another monitor can change the scale and with it the size, so the second time is exact.
    for _ in 0..2 {
        let (width, height) = (new.right - new.left, new.bottom - new.top);
        unsafe { SetWindowPos(window, None, new.left, new.top, width, height, SWP_NOZORDER | SWP_NOACTIVATE) }
            .context("окно не даёт себя двигать")?;
    }
    if place == "full" {
        let _ = unsafe { ShowWindow(window, SW_MAXIMIZE) };
    }
    if place == "front" {
        raise(window)?;
        // Windows can refuse to give the keyboard, but the window is already seen.
        let _ = unsafe { SetForegroundWindow(window) };
    }
    let arrived = number_of(&monitors, window);
    if arrived != target {
        bail!("окно осталось на мониторе {}", arrived + 1);
    }
    let mut area = RECT::default();
    unsafe { GetWindowRect(window, &mut area) }?;
    let is_full = unsafe { IsZoomed(window) }.as_bool();
    if arrived == now && !was_minimized && place != "front" && is_full == was_full && (area == old || is_full) {
        return Ok(format!("{ALREADY}: монитор {}", now + 1));
    }
    let main = if monitors[arrived].is_main { ", это основной" } else { "" };
    Ok(format!("готово, окно было на мониторе {}, теперь на мониторе {}{main}", now + 1, arrived + 1))
}

/// Puts the window above the others. The keyboard stays with the window that has it.
pub fn raise(window: HWND) -> Result<()> {
    let is_topmost = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 != 0;
    // Windows ignores a plain request from the background, but not a visit to the layer above all.
    let layers = if is_topmost { &[HWND_TOPMOST][..] } else { &[HWND_TOPMOST, HWND_NOTOPMOST] };
    for layer in layers {
        unsafe { SetWindowPos(window, Some(*layer), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }
            .context("окно не даёт себя поднять")?;
    }
    Ok(())
}

/// Where the window has to be. On another monitor it keeps its size, if it fits.
fn put(old: RECT, from: RECT, to: RECT, place: &str) -> RECT {
    let (full_width, full_height) = (to.right - to.left, to.bottom - to.top);
    let (half_width, half_height) = (full_width / 2, full_height / 2);
    let at = |left: i32, top: i32, width: i32, height: i32| RECT {
        left: to.left + left,
        top: to.top + top,
        right: to.left + left + width,
        bottom: to.top + top + height,
    };
    let width = (old.right - old.left).min(full_width);
    let height = (old.bottom - old.top).min(full_height);
    match place {
        "left" => at(0, 0, half_width, full_height),
        "right" => at(half_width, 0, full_width - half_width, full_height),
        "top" => at(0, 0, full_width, half_height),
        "bottom" => at(0, half_height, full_width, full_height - half_height),
        "center" => at((full_width - width) / 2, (full_height - height) / 2, width, height),
        _ => at(
            (old.left - from.left).clamp(0, full_width - width),
            (old.top - from.top).clamp(0, full_height - height),
            width,
            height,
        ),
    }
}

fn with_edges(window: HWND, outer: RECT, new: RECT) -> RECT {
    let mut seen = RECT::default();
    let size = size_of::<RECT>() as u32;
    let known =
        unsafe { DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut seen).cast(), size) }.is_ok();
    if !known {
        return new;
    }
    RECT {
        left: new.left - (seen.left - outer.left),
        top: new.top - (seen.top - outer.top),
        right: new.right + (outer.right - seen.right),
        bottom: new.bottom + (outer.bottom - seen.bottom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn a_window_fits_on_another_monitor() {
        let (big, small) = (rect(0, 0, 2560, 1400), rect(-1280, 100, 0, 1100));
        assert_eq!(put(rect(100, 50, 900, 650), big, small, "same"), rect(-1180, 150, -380, 750));
        assert_eq!(put(rect(2000, 900, 2500, 1300), big, small, "same"), rect(-500, 700, 0, 1100));
        assert_eq!(put(rect(0, 0, 2560, 1400), big, small, "same"), small);
        assert_eq!(put(rect(0, 0, 100, 100), big, small, "right"), rect(-640, 100, 0, 1100));
        assert_eq!(put(rect(0, 0, 280, 200), big, small, "center"), rect(-780, 500, -500, 700));
    }
}
