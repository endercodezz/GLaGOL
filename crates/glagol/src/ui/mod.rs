//! The window: a sphere and black glass above other programs, only as much as needed now.

mod app;
mod gaze;
mod hotkeys;
mod icon;
mod look;
mod pages;
mod shown;
#[cfg(any(windows, target_os = "macos"))]
mod tray;

use std::path::PathBuf;

use anyhow::{Result, anyhow};
use eframe::egui::{IconData, ViewportBuilder};

/// `hidden` starts the program near the clock, without its window.
pub fn run(folder: PathBuf, hidden: bool, summons: impl FnOnce(Box<dyn Fn() + Send>) + 'static) -> Result<()> {
    let size = 64;
    let icon = IconData { rgba: icon::pixels(size), width: size, height: size };
    let viewport = ViewportBuilder::default()
        .with_title("GLaGOL")
        .with_app_id("GLaGOL")
        .with_icon(icon)
        .with_inner_size(look::WINDOW)
        .with_decorations(false)
        .with_transparent(true)
        .with_has_shadow(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false);
    // The first moment of a hidden start happens outside of the screen.
    let viewport = if hidden { viewport.with_position([-9000.0, -9000.0]).with_active(false) } else { viewport };
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let create = move |context: &eframe::CreationContext| -> std::result::Result<Box<dyn eframe::App>, _> {
        Ok(Box::new(app::Window::new(context, &folder, hidden, summons)?))
    };
    eframe::run_native("GLaGOL", options, Box::new(create)).map_err(|error| anyhow!("Окно не открылось: {error}"))
}
