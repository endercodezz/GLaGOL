//! Needs a real desktop, so it runs by hand: `cargo test -- --ignored`.

use std::process::{Child, Command};

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, SW_SHOWMINNOACTIVE};

use super::*;

struct Fixture(Child);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(title: &str) -> isize {
    for _ in 0..100 {
        if let Some(window) = super::windows().iter().find(|w| w.title == title) {
            return window.id;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("no window {title}");
}

fn id(text: &str, label: &str) -> u32 {
    let line = text.lines().find(|line| line.contains(label)).unwrap_or_else(|| panic!("no {label} in\n{text}"));
    line.split(':').next().unwrap().parse().unwrap()
}

/// The user can move the mouse during the test. An action by the assistant
/// would put the cursor over the test window or bring that window to the front.
fn quietly<T>(window: isize, action: impl FnOnce() -> T) -> T {
    let hwnd = HWND(window as _);
    let cursor = || {
        let mut point = POINT::default();
        unsafe { GetCursorPos(&mut point) }.unwrap();
        (point.x, point.y)
    };
    let before = cursor();
    assert_ne!(unsafe { GetForegroundWindow() }, hwnd, "the test window must open in the background");
    let result = action();
    let after = cursor();
    let mut area = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut area) }.unwrap();
    let inside = (area.left..area.right).contains(&after.0) && (area.top..area.bottom).contains(&after.1);
    assert!(before == after || !inside, "the mouse moved to the test window");
    assert_ne!(unsafe { GetForegroundWindow() }, hwnd, "the test window came to the front");
    result
}

#[test]
#[ignore = "opens a window"]
fn reads_and_acts_without_the_mouse() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/src/desktop/fixture.ps1");
    let fixture = Fixture(
        Command::new("powershell").args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script]).spawn().unwrap(),
    );
    let window = wait_for(&format!("GLaGOL test {}", fixture.0.id()));
    let mut desktop = Desktop::new().unwrap();
    let mut never = |question: &str| -> bool { panic!("unexpected question: {question}") };

    let text = desktop.read(window).unwrap();
    assert!(text.contains("status: idle") && text.contains("user text"), "{text}");
    assert!(!text.contains("hunter2"), "{text}");
    assert!(text.contains("пароль, не читаю"), "{text}");

    quietly(window, || desktop.press(id(&text, "Press me"), &mut never)).unwrap();
    quietly(window, || desktop.press(id(&text, "Option"), &mut never)).unwrap();
    quietly(window, || desktop.set_text(id(&text, "Empty field"), "привет", &mut never)).unwrap();
    assert!(desktop.set_text(id(&text, "Login code"), "x", &mut never).is_err());

    let mut questions = Vec::new();
    let mut refuse = |question: &str| {
        questions.push(question.to_owned());
        false
    };
    assert!(desktop.press(id(&text, "Delete all"), &mut refuse).is_err());
    assert!(desktop.set_text(id(&text, "Full field"), "new", &mut refuse).is_err());
    assert_eq!(questions.len(), 2);

    let old = id(&text, "Press me");
    let text = desktop.read(window).unwrap();
    assert!(text.contains("status: pressed"), "{text}");
    assert!(text.contains("«Option», включено"), "{text}");
    assert!(text.contains("«Empty field» = «привет»"), "{text}");
    assert!(text.contains("«Full field» = «user text»"), "{text}");
    assert!(desktop.press(old, &mut never).is_err(), "old numbers must not work");

    desktop.set_text(id(&text, "Full field"), "new", &mut |_| true).unwrap();
    desktop.press(id(&text, "Delete all"), &mut |_| true).unwrap();
    let text = desktop.read(window).unwrap();
    assert!(text.contains("status: deleted") && text.contains("«Full field» = «new»"), "{text}");

    let _ = unsafe { ShowWindow(HWND(window as _), SW_SHOWMINNOACTIVE) };
    let found = quietly(window, || desktop.find(window, "PRESS")).unwrap();
    assert!(found.contains("«Press me»") && !found.contains("Delete"), "{found}");
    assert!(!unsafe { IsIconic(HWND(window as _)) }.as_bool(), "the window must be shown again");

    // The question about sending must show what is being sent.
    let mut asked = String::new();
    let refuse = &mut |question: &str| {
        asked = question.to_owned();
        false
    };
    desktop.set_text(id(&text, "Empty field"), "секретный план", &mut |_| true).unwrap();
    assert!(desktop.press(id(&text, "Delete all"), refuse).is_err());
    assert!(asked.contains("секретный план"), "{asked}");

    // A modal dialog keeps the button busy; the assistant must not hang.
    let start = Instant::now();
    desktop.press(id(&text, "Open dialog"), &mut never).unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    let dialog = wait_for(&format!("GLaGOL dialog {}", fixture.0.id()));
    let text = desktop.read(dialog).unwrap();
    assert!(text.contains("hello"), "{text}");
    desktop.press(id(&text, "кнопка «"), &mut |_| true).unwrap();
    let is_open = || super::windows().iter().any(|w| w.id == dialog);
    let start = Instant::now();
    while is_open() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!is_open(), "the dialog must close");
}
