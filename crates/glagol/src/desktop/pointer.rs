//! The assistant's own pointer. Windows has only one real cursor and it belongs
//! to the user, so this one is a picture in a window that lets clicks through.
//! It only shows where the assistant acts and never makes an action wait.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST,
    MonitorFromPoint, SelectObject,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_TOPMOST, MSG, PM_REMOVE, PeekMessageW, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

/// The square the pointer is drawn in and the place of its tip there, at the usual scale of the screen.
const SIDE: f32 = 88.0;
const TIP: f32 = 32.0;
const FRAME: Duration = Duration::from_millis(12);
/// How long it stays after the last action.
const REST: Duration = Duration::from_secs(3);
const APPEAR: f32 = 0.14;
const LEAVE: f32 = 0.3;
/// The circle at the place of an action.
const PULSE: f32 = 0.45;
/// From the tip to the tail, the colours of the sphere.
const COLORS: [[f32; 3]; 3] = [[92.0, 205.0, 255.0], [58.0, 130.0, 255.0], [126.0, 92.0, 255.0]];
/// The arrow, counted from its tip. The corners get rounded.
const ARROW: [(f32, f32); 4] = [(3.2, 3.2), (10.2, 24.6), (14.4, 14.4), (24.6, 10.2)];
const ROUND: f32 = 2.4;
const EDGE: f32 = 1.9;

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
            let _ = self.0.send(POINT { x: (area.left + area.right) / 2, y: (area.top + area.bottom) / 2 });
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
    // Places come in real pixels, also when the screen is scaled.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let layer = Layer(unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("Static"),
            w!(""),
            WS_POPUP,
            first.x,
            first.y,
            1,
            1,
            None,
            None,
            None,
            None,
        )
    }?);
    let born = Instant::now();
    let mut scale = scale_at(first);
    let mut canvas = Canvas::new(scale)?;
    canvas.show(layer.0, first, &Look { pulse: None, opacity: 0.0 })?;
    let _ = unsafe { ShowWindow(layer.0, SW_SHOWNOACTIVATE) };
    let (mut from, mut to, mut start) = (first, first, Instant::now());
    loop {
        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        let way = travel(from, to);
        let since = start.elapsed().as_secs_f32();
        let now = between(from, to, (since / way).min(1.0));
        let left = way + REST.as_secs_f32() - since;
        let pulse = Some((since - way) / PULSE).filter(|share| (0.0..1.0).contains(share));
        let look = Look { pulse, opacity: (born.elapsed().as_secs_f32() / APPEAR).min(left / LEAVE).clamp(0.0, 1.0) };
        if scale_at(now) != scale {
            scale = scale_at(now);
            canvas = Canvas::new(scale)?;
        }
        canvas.show(layer.0, now, &look)?;
        // Other windows can become topmost too.
        unsafe { SetWindowPos(layer.0, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE) }?;
        let still = since > way + PULSE && look.opacity == 1.0 && left > LEAVE + 0.1;
        match places.recv_timeout(if still { Duration::from_millis(100) } else { FRAME }) {
            Ok(next) => (from, to, start) = (now, next, Instant::now()),
            Err(RecvTimeoutError::Timeout) if left > 0.0 => {}
            Err(_) => return Ok(()),
        }
    }
}

fn scale_at(place: POINT) -> f32 {
    let (mut dpi, mut same) = (96, 96);
    unsafe {
        let monitor = MonitorFromPoint(place, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
    }
    dpi as f32 / 96.0
}

/// Seconds on the way. A long way takes a little longer, or the eye loses the arrow.
fn travel(from: POINT, to: POINT) -> f32 {
    let far = ((to.x - from.x) as f32).hypot((to.y - from.y) as f32);
    if far < 1.0 { 0.0 } else { (0.16 + far * 0.00012).min(0.34) }
}

/// Fast at first, slow at the end and a little to the side, like a hand.
fn between(from: POINT, to: POINT, share: f32) -> POINT {
    let eased = 1.0 - (1.0 - share).powi(3);
    let (dx, dy) = ((to.x - from.x) as f32, (to.y - from.y) as f32);
    let bend = if share >= 1.0 { 0.0 } else { (eased * std::f32::consts::PI).sin() * 0.07 };
    POINT { x: from.x + (dx * eased + dy * bend).round() as i32, y: from.y + (dy * eased - dx * bend).round() as i32 }
}

struct Look {
    /// From 0 to 1 while the circle grows.
    pulse: Option<f32>,
    opacity: f32,
}

struct Canvas {
    context: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    side: i32,
    scale: f32,
}

impl Canvas {
    fn new(scale: f32) -> Result<Self> {
        let side = (SIDE * scale).ceil() as i32;
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            // Rows from top to bottom.
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        unsafe {
            let context = CreateCompatibleDC(None);
            match CreateDIBSection(Some(context), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bits.is_null() => {
                    let old = SelectObject(context, bitmap.into());
                    Ok(Self { context, bitmap, old, bits: bits.cast(), side, scale })
                }
                _ => {
                    let _ = DeleteDC(context);
                    bail!("no picture")
                }
            }
        }
    }

    /// Draws the pointer with its tip at this place of the screen.
    fn show(&mut self, window: HWND, tip: POINT, look: &Look) -> Result<()> {
        let picture = picture(self.side, self.scale, look.pulse);
        let shift = (TIP * self.scale).round() as i32;
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (look.opacity * 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            // The bitmap has exactly side * side pixels of four bytes.
            std::ptr::copy_nonoverlapping(picture.as_ptr(), self.bits, picture.len());
            UpdateLayeredWindow(
                window,
                None,
                Some(&POINT { x: tip.x - shift, y: tip.y - shift }),
                Some(&SIZE { cx: self.side, cy: self.side }),
                Some(self.context),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
        .context("no picture")
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.context, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.context);
        }
    }
}

/// A rounded arrow with a white edge, a soft shadow and, at the moment of an action, a circle around the tip.
/// Windows wants BGRA with the colour already multiplied by alpha.
fn picture(side: i32, scale: f32, pulse: Option<f32>) -> Vec<u8> {
    // The arrow is pressed a little together with the circle.
    let size = 1.0 - 0.14 * pulse.map_or(0.0, |share| (share.min(0.5) * 2.0 * std::f32::consts::PI).sin());
    let tip = (TIP * scale).round();
    // Edges are one real pixel soft at any scale.
    let cover = |far: f32| (0.5 - far * scale).clamp(0.0, 1.0);
    let mut pixels = Vec::with_capacity((side * side * 4) as usize);
    for row in 0..side {
        for column in 0..side {
            let (x, y) = ((column as f32 + 0.5 - tip) / scale, (row as f32 + 0.5 - tip) / scale);
            let mut pixel = [0.0; 4];
            if let Some(share) = pulse {
                let grown = 1.0 - (1.0 - share).powi(3);
                let far = x.hypot(y) - (4.0 + 22.0 * grown);
                let faded = (1.0 - share).powi(2);
                over(&mut pixel, COLORS[1], cover(far) * 0.22 * faded);
                over(&mut pixel, COLORS[0], cover(far.abs() - 1.2) * 0.9 * faded);
            }
            let (x, y) = (x / size, y / size);
            let shadow = (1.0 - (distance(x - 0.8, y - 2.6) - ROUND) / 7.0).clamp(0.0, 1.0);
            over(&mut pixel, [12.0, 20.0, 60.0], 0.34 * shadow * shadow);
            let far = distance(x, y) - ROUND;
            over(&mut pixel, [255.0; 3], cover(far - EDGE));
            over(&mut pixel, gradient((x + y) / 34.0), cover(far));
            pixels.extend([pixel[2], pixel[1], pixel[0], pixel[3] * 255.0].map(|part| part.round() as u8));
        }
    }
    pixels
}

/// Puts a colour on top. The colour of the pixel stays multiplied by its alpha.
fn over(pixel: &mut [f32; 4], color: [f32; 3], alpha: f32) {
    for (part, new) in pixel.iter_mut().zip([color[0], color[1], color[2], 1.0]) {
        *part = new * alpha + *part * (1.0 - alpha);
    }
}

fn gradient(share: f32) -> [f32; 3] {
    let share = share.clamp(0.0, 1.0) * 2.0;
    let (from, to) = if share < 1.0 { (COLORS[0], COLORS[1]) } else { (COLORS[1], COLORS[2]) };
    let part = share.fract().max((share - 1.0).floor());
    std::array::from_fn(|at| from[at] + (to[at] - from[at]) * part)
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
        for scale in [1.0, 1.5] {
            let side = (SIDE * scale) as i32;
            let picture = picture(side, scale, None);
            // Counted from the tip.
            let pixel = |x: f32, y: f32| {
                let at = |part: f32| ((TIP + part) * scale) as i32;
                let start = ((at(y) * side + at(x)) * 4) as usize;
                <[u8; 4]>::try_from(&picture[start..start + 4]).unwrap()
            };
            let [blue, green, red, alpha] = pixel(10.0, 10.0);
            assert_eq!((blue, alpha), (255, 255));
            assert!(red < 120 && green > 100, "{red} {green}");
            assert!(picture.chunks(4).any(|pixel| pixel == [255; 4]), "no white edge");
            assert_eq!(pixel(-20.0, -20.0), [0; 4]);
            // The tip shows the place, so it has to be there.
            assert!(pixel(1.5, 1.5)[3] > 200 && pixel(-3.0, -3.0)[3] < 60);
        }
    }

    #[test]
    fn the_colour_never_gets_brighter_than_its_alpha() {
        for share in [0.0, 0.3, 0.9] {
            let picture = picture(SIDE as i32, 1.0, Some(share));
            assert!(picture.chunks(4).all(|pixel| pixel[..3].iter().all(|part| *part <= pixel[3])));
        }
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
                pid == std::process::id() && area.left < 410 && area.top < 310 && (area.right, area.bottom) > (410, 310)
            })
        };
        let window = find().expect("the pointer must be at the new place");
        assert!(unsafe { IsWindowVisible(window) }.as_bool());
        // The click goes to the window under it.
        assert_ne!(unsafe { WindowFromPoint(POINT { x: 415, y: 322 }) }, window);
        assert_ne!(unsafe { GetForegroundWindow() }, window);
        std::thread::sleep(REST + Duration::from_millis(400));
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
