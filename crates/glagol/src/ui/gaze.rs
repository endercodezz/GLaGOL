//! The eyes follow the mouse over the whole screen and turn smoothly.

#[cfg(windows)]
use std::sync::mpsc;
use std::time::Duration;

use eframe::egui::{self, Pos2, Ui, Vec2, vec2};

use super::look::Mood;

/// The bigger, the faster the eyes turn.
const QUICKNESS: f32 = 13.0;
/// How far from the sphere the mouse has to be for the eyes to turn halfway.
const HALFWAY: f32 = 70.0;

pub struct Gaze {
    shift: Vec2,
    /// Nobody sees the eyes of a hidden window, so the mouse is not watched then.
    visible: bool,
    #[cfg(windows)]
    visibility: mpsc::Sender<bool>,
}

impl Gaze {
    pub fn new(ctx: &egui::Context) -> Self {
        #[cfg(windows)]
        let visibility = {
            let (send, receive) = mpsc::channel::<bool>();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                while let Ok(visible) = receive.recv() {
                    if !visible {
                        continue;
                    }
                    let mut last = None;
                    let mut delay = 25;
                    loop {
                        let now = mouse();
                        if now != last {
                            last = now;
                            delay = 25;
                            ctx.request_repaint();
                        } else {
                            delay = (delay * 2).min(100);
                        }
                        match receive.recv_timeout(Duration::from_millis(delay)) {
                            Ok(false) => break,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                            _ => {}
                        }
                    }
                }
            });
            send
        };
        #[cfg(not(windows))]
        let _ = ctx;
        Self {
            shift: Vec2::ZERO,
            visible: false,
            #[cfg(windows)]
            visibility,
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            #[cfg(windows)]
            let _ = self.visibility.send(visible);
        }
    }

    /// Where the eyes are now, in parts of the radius of the sphere.
    pub fn shift(&mut self, ui: &Ui, center: Pos2, mood: Mood, time: f64) -> Vec2 {
        let wanted = if mood == Mood::Thinking {
            let turn = (time * 2.4 % std::f64::consts::TAU) as f32;
            vec2(turn.cos() * 0.16, -0.08 + turn.sin() * 0.1)
        } else {
            place(ui.ctx()).map_or(Vec2::ZERO, |mouse| toward(mouse - center))
        };
        let passed = ui.input(|input| input.stable_dt).min(0.05);
        self.shift = turn(self.shift, wanted, passed);
        if self.shift != wanted {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
        self.shift
    }
}

/// Far away only the direction matters, near the sphere the eyes come back to the middle without a jump.
fn toward(way: Vec2) -> Vec2 {
    way / (way.length() + HALFWAY) * 0.2
}

fn turn(now: Vec2, wanted: Vec2, passed: f32) -> Vec2 {
    let next = now + (wanted - now) * (1.0 - (-passed * QUICKNESS).exp());
    if (wanted - next).length() < 0.001 { wanted } else { next }
}

/// The mouse in the coordinates of the window, also when it is far outside.
fn place(ctx: &egui::Context) -> Option<Pos2> {
    #[cfg(windows)]
    {
        let corner = ctx.input(|input| input.viewport().inner_rect)?.min;
        let (x, y) = mouse()?;
        let scale = ctx.pixels_per_point();
        Some(relative(x, y, corner, scale))
    }
    #[cfg(not(windows))]
    ctx.input(|input| input.pointer.latest_pos())
}

#[cfg(any(windows, test))]
fn relative(x: i32, y: i32, corner: Pos2, scale: f32) -> Pos2 {
    (egui::pos2(x as f32, y as f32) / scale - corner).to_pos2()
}

/// In real pixels of the screen. Nothing while the screen is locked.
#[cfg(windows)]
fn mouse() -> Option<(i32, i32)> {
    let mut point = windows::Win32::Foundation::POINT::default();
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) }.ok()?;
    Some((point.x, point.y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_window_scale_even_across_the_screen_boundary() {
        let corner = egui::pos2(-800.0, -100.0);
        assert_eq!(relative(-1230, -120, corner, 1.5), egui::pos2(-20.0, 20.0));
        assert_eq!(relative(300, 150, corner, 1.5), egui::pos2(1000.0, 200.0));
    }

    #[test]
    fn the_eyes_turn_without_jumps_and_arrive() {
        let (far, other) = (toward(vec2(3000.0, 200.0)), toward(vec2(-3000.0, 50.0)));
        assert!(far.x > 0.15 && far.length() < 0.2);
        assert!(toward(vec2(1.0, 0.0)).length() < 0.01);
        let mut now = far;
        for frame in 0..60 {
            let next = turn(now, other, 0.016);
            assert!((next - now).length() < 0.09, "a jump in frame {frame}");
            now = next;
        }
        assert_eq!(now, other);
    }
}
