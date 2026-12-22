//! The assistant's own pointer. Windows has only one real cursor and it belongs
//! to the user, so this one is a picture in a window that lets clicks through.
//! It only shows where the assistant acts and never makes an action wait.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_TOPMOST, MSG, PM_REMOVE, PeekMessageW, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOSIZE, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

const SIZE_PX: i32 = 40;
const FRAME: Duration = Duration::from_millis(16);
const TRAVEL: Duration = Duration::from_millis(180);
/// How long it stays after the last action.
const REST: Duration = Duration::from_secs(3);
/// The colour of the sphere.
const FILL: [f32; 3] = [58.0, 146.0, 255.0];
/// The arrow, in pixels.
const TIP: i32 = 3;
const ARROW: [(f32, f32); 7] =
    [(3.0, 3.0), (3.0, 28.0), (9.5, 22.0), (14.0, 32.0), (19.0, 30.0), (14.5, 20.0), (23.0, 20.0)];

pub struct Pointer(Sender<POINT>);

impl Pointer {
    pub fn new() -> Self {
        let (sender, places) = channel();
        std::thread::spawn(move || {
            // The picture is not worth an error: without it everything still works.
            while let Ok(first) = places.recv() {
                if show(first, &places).is_err() {
                    return;
                }
            }
        });
        Self(sender)
    }

    /// Sends the pointer to the middle of this place and returns at once.
    pub fn go(&self, area: RECT) {
        if area.right > area.left && area.bottom > area.top {
            // The tip has to be there, not the corner of the picture.
            let middle = |from: i32, to: i32| (from + to) / 2 - TIP;
            let _ = self.0.send(POINT { x: middle(area.left, area.right), y: middle(area.top, area.bottom) });
        }
    }
}

struct Layer(HWND);

impl Drop for Layer {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// Lives from the first action to the pause after the last one, so at rest there is no window at all.
fn show(first: POINT, places: &Receiver<POINT>) -> Result<()> {
    let layer = Layer(unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("Static"),
            w!(""),
            WS_POPUP,
            first.x,
            first.y,
            SIZE_PX,
            SIZE_PX,
            None,
            None,
            None,
            None,
        )
    }?);
    paint(layer.0, first)?;
    let _ = unsafe { ShowWindow(layer.0, SW_SHOWNOACTIVATE) };
    let (mut from, mut to, mut start) = (first, first, Instant::now());
    loop {
        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        let share = (start.elapsed().as_secs_f32() / TRAVEL.as_secs_f32()).min(1.0);
        let now = between(from, to, share);
        unsafe { SetWindowPos(layer.0, Some(HWND_TOPMOST), now.x, now.y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE) }?;
        match places.recv_timeout(if share < 1.0 { FRAME } else { Duration::from_millis(100) }) {
            Ok(next) => (from, to, start) = (now, next, Instant::now()),
            Err(RecvTimeoutError::Timeout) if start.elapsed() < TRAVEL + REST => {}
            Err(_) => return Ok(()),
        }
    }
}

/// Fast at first, slow at the end, like a hand.
fn between(from: POINT, to: POINT, share: f32) -> POINT {
    let eased = 1.0 - (1.0 - share).powi(3);
    let at = |a: i32, b: i32| a + ((b - a) as f32 * eased).round() as i32;
    POINT { x: at(from.x, to.x), y: at(from.y, to.y) }
}

fn paint(window: HWND, place: POINT) -> Result<()> {
    unsafe {
        let canvas = CreateCompatibleDC(None);
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE_PX,
            // Rows from top to bottom.
            biHeight: -SIZE_PX,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(canvas), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) if !bits.is_null() => bitmap,
            _ => {
                let _ = DeleteDC(canvas);
                bail!("no picture");
            }
        };
        let picture = picture();
        std::ptr::copy_nonoverlapping(picture.as_ptr(), bits.cast::<u8>(), picture.len());
        let old = SelectObject(canvas, bitmap.into());
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let size = SIZE { cx: SIZE_PX, cy: SIZE_PX };
        let shown = UpdateLayeredWindow(
            window,
            None,
            Some(&place),
            Some(&size),
            Some(canvas),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(canvas, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(canvas);
        shown.context("no picture")
    }
}

/// A blue arrow with a white edge. Windows wants BGRA with the colour already multiplied by alpha.
fn picture() -> Vec<u8> {
    let mut pixels = Vec::with_capacity((SIZE_PX * SIZE_PX * 4) as usize);
    for y in 0..SIZE_PX {
        for x in 0..SIZE_PX {
            let far = distance(x as f32 + 0.5, y as f32 + 0.5);
            let alpha = (2.0 - far).clamp(0.0, 1.0);
            let white = (far + 0.5).clamp(0.0, 1.0);
            for color in [FILL[2], FILL[1], FILL[0]] {
                pixels.push(((color + (255.0 - color) * white) * alpha) as u8);
            }
            pixels.push((255.0 * alpha) as u8);
        }
    }
    pixels
}

/// From this point to the edge of the arrow, negative inside.
fn distance(x: f32, y: f32) -> f32 {
    let mut nearest = f32::MAX;
    let mut inside = false;
    for (index, &(ax, ay)) in ARROW.iter().enumerate() {
        let (bx, by) = ARROW[(index + 1) % ARROW.len()];
        let (dx, dy) = (bx - ax, by - ay);
        let along = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        nearest = nearest.min((x - ax - along * dx).hypot(y - ay - along * dy));
        if (ay > y) != (by > y) && x < ax + (y - ay) / dy * dx {
            inside = !inside;
        }
    }
    if inside { -nearest } else { nearest }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, WindowFromPoint,
    };

    #[test]
    fn the_arrow_is_blue_with_a_white_edge_and_clear_around() {
        let picture = picture();
        let pixel = |x: i32, y: i32| {
            let at = ((y * SIZE_PX + x) * 4) as usize;
            [picture[at], picture[at + 1], picture[at + 2], picture[at + 3]]
        };
        assert_eq!(pixel(8, 16), [255, 146, 58, 255]);
        assert_eq!(pixel(2, 16)[3], 255);
        assert!(pixel(2, 16)[2] > 200);
        assert_eq!(pixel(39, 39), [0; 4]);
    }

    #[test]
    #[ignore = "shows the pointer on the screen"]
    fn shows_itself_and_leaves_the_mouse_to_the_user() {
        let pointer = Pointer::new();
        pointer.go(RECT { left: 100, top: 100, right: 120, bottom: 120 });
        std::thread::sleep(Duration::from_millis(300));
        pointer.go(RECT { left: 400, top: 300, right: 420, bottom: 320 });
        std::thread::sleep(Duration::from_millis(500));
        let find = || {
            super::super::top_windows().into_iter().find(|window| {
                let (mut pid, mut area) = (0, RECT::default());
                unsafe {
                    GetWindowThreadProcessId(*window, Some(&mut pid));
                    let _ = GetWindowRect(*window, &mut area);
                }
                pid == std::process::id() && (area.left, area.top) == (410 - TIP, 310 - TIP)
            })
        };
        let window = find().expect("the pointer must be at the new place");
        assert!(unsafe { IsWindowVisible(window) }.as_bool());
        // The click goes to the window under it.
        assert_ne!(unsafe { WindowFromPoint(POINT { x: 415, y: 322 }) }, window);
        assert_ne!(unsafe { GetForegroundWindow() }, window);
        std::thread::sleep(REST);
        assert!(find().is_none(), "it must go away by itself");
    }

    #[test]
    fn it_arrives_exactly() {
        let (from, to) = (POINT { x: -100, y: 5 }, POINT { x: 900, y: 700 });
        assert_eq!(between(from, to, 0.0), from);
        assert_eq!(between(from, to, 1.0), to);
        assert!(between(from, to, 0.5).x > 400);
    }
}
