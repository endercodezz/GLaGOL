//! Shows and hides the window. The usual way to show a window on Windows also
//! takes the keyboard from the program the user works in, so here it is done directly.

use eframe::egui;

#[cfg(windows)]
pub struct Shown {
    window: Option<windows::Win32::Foundation::HWND>,
    parts: Vec<(egui::Rect, f32)>,
}

#[cfg(windows)]
impl Shown {
    pub fn new(context: &eframe::CreationContext) -> Self {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let window = match context.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => {
                Some(windows::Win32::Foundation::HWND(handle.hwnd.get() as *mut std::ffi::c_void))
            }
            _ => None,
        };
        if let Some(window) = window {
            // The function stays for the whole life of the window and needs no data.
            let _ = unsafe { windows::Win32::UI::Shell::SetWindowSubclass(window, Some(without_frame), 1, 0) };
        }
        Self { window, parts: Vec::new() }
    }

    pub fn show(&self, _: &egui::Context, focus: bool) {
        use windows::Win32::UI::WindowsAndMessaging::{SW_SHOW, SW_SHOWNOACTIVATE};
        self.set(if focus { SW_SHOW } else { SW_SHOWNOACTIVATE });
    }

    pub fn hide(&self, _: &egui::Context) {
        self.set(windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
    }

    /// The window exists only where something is drawn: a click between the parts
    /// goes to the program behind. Every part is a place with round corners.
    pub fn shape(&mut self, ctx: &egui::Context, parts: Vec<(egui::Rect, f32)>) {
        use windows::Win32::Graphics::Gdi::{
            CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, RGN_OR, SetWindowRgn,
        };
        let Some(window) = self.window.filter(|_| self.parts != parts) else { return };
        let scale = ctx.pixels_per_point();
        // The region belongs to the system after it is given to the window.
        unsafe {
            let whole = CreateRectRgn(0, 0, 0, 0);
            for (place, radius) in &parts {
                // The same corners as the glass has, and a little more place for smooth edges.
                let bend = (radius.min(place.height() / 2.0) * 2.0 * scale) as i32;
                let place = place.expand(1.5) * scale;
                let part = CreateRoundRectRgn(
                    place.left().floor() as i32,
                    place.top().floor() as i32,
                    place.right().ceil() as i32 + 1,
                    place.bottom().ceil() as i32 + 1,
                    bend,
                    bend,
                );
                CombineRgn(Some(whole), Some(whole), Some(part), RGN_OR);
                let _ = DeleteObject(part.into());
            }
            SetWindowRgn(window, Some(whole), true);
        }
        self.parts = parts;
    }

    fn set(&self, state: windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD) {
        if let Some(window) = self.window {
            // The window belongs to this thread and lives as long as the program.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::ShowWindow(window, state) };
        }
    }
}

/// A window with a shape gets the old frame of Windows, and pieces of its title
/// would flash above the sphere. Nobody draws the frame here.
#[cfg(windows)]
unsafe extern "system" fn without_frame(
    window: windows::Win32::Foundation::HWND,
    message: u32,
    first: windows::Win32::Foundation::WPARAM,
    second: windows::Win32::Foundation::LPARAM,
    _: usize,
    _: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::{LPARAM, LRESULT};
    use windows::Win32::UI::WindowsAndMessaging::{WM_NCACTIVATE, WM_NCPAINT};
    /// Sent by the themes of Windows and absent from its documentation.
    const DRAW_CAPTION: u32 = 0xae;
    const DRAW_FRAME: u32 = 0xaf;
    let second = match message {
        WM_NCPAINT | DRAW_CAPTION | DRAW_FRAME => return LRESULT(0),
        // This value asks to change the state and not to draw it.
        WM_NCACTIVATE => LPARAM(-1),
        _ => second,
    };
    unsafe { windows::Win32::UI::Shell::DefSubclassProc(window, message, first, second) }
}

#[cfg(not(windows))]
pub struct Shown(f32);

#[cfg(not(windows))]
impl Shown {
    pub fn new(_: &eframe::CreationContext) -> Self {
        Self(0.0)
    }

    pub fn show(&self, ctx: &egui::Context, _: bool) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    }

    pub fn hide(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    /// Here the window itself is as tall as its contents.
    pub fn shape(&mut self, ctx: &egui::Context, parts: Vec<(egui::Rect, f32)>) {
        let bottom = parts.iter().map(|(place, _)| place.bottom()).fold(0.0, f32::max).ceil();
        if (bottom - self.0).abs() >= 1.0 {
            self.0 = bottom;
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(super::look::WINDOW.x, bottom)));
        }
    }
}
