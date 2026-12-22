//! Needs a real desktop, so it runs by hand: `cargo test -- --ignored`.

use std::process::{Child, Command};

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, SW_MINIMIZE, SW_SHOWMINNOACTIVE, SetForegroundWindow,
};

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

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(5), "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_text(desktop: &mut Desktop, window: isize, wanted: &str) -> String {
    let start = Instant::now();
    loop {
        let text = desktop.read(window).unwrap();
        if text.contains(wanted) {
            return text;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "no {wanted} in\n{text}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Edge has the same engine as Discord and comes with Windows.
#[test]
#[ignore = "opens a window"]
fn types_and_sends_in_a_background_chromium_window() {
    let page = concat!(env!("CARGO_MANIFEST_DIR"), "/src/desktop/fixture.html").replace('\\', "/");
    let profile = std::env::temp_dir().join(format!("glagol-test-{}", std::process::id()));
    let edge = std::path::Path::new(&std::env::var_os("ProgramFiles(x86)").unwrap())
        .join(r"Microsoft\Edge\Application\msedge.exe");
    let user = unsafe { GetForegroundWindow() };
    let browser = Fixture(
        Command::new(edge)
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--no-first-run",
                // A window covered by others completely takes no keys, and here anything can cover it.
                "--disable-features=CalculateNativeWinOcclusion",
                "--window-size=400,300",
                "--window-position=0,0",
                &format!("--app=file:///{page}"),
            ])
            .spawn()
            .unwrap(),
    );
    let window = wait_for("GLaGOL keys");
    let hwnd = HWND(window as _);
    let mut desktop = Desktop::new().unwrap();
    let text = wait_text(&mut desktop, window, "«Editor»");
    // Edge opens in front. Give the place back to the user.
    let give_back = || {
        let _ = unsafe { SetForegroundWindow(user) };
        until("the test window goes to the back", || {
            ![hwnd, HWND::default()].contains(&unsafe { GetForegroundWindow() })
        });
    };
    give_back();
    let mut never = |question: &str| -> bool { panic!("unexpected question: {question}") };
    assert!(!text.contains("hunter2"), "{text}");
    let mut sent = String::from("GLaGOL keys");
    for field in ["Editor", "Plain"] {
        let element = id(&text, &format!("поле «{field}»"));
        let name = field.to_lowercase();
        quietly(window, || desktop.set_text(element, "Привет, мир 🙂", &mut never)).unwrap();

        let mut asked = String::new();
        let mut refuse = |question: &str| {
            asked = question.to_owned();
            false
        };
        assert!(desktop.press_key(element, "enter", &mut refuse).is_err());
        assert!(asked.contains("Привет, мир 🙂"), "{asked}");

        quietly(window, || desktop.press_key(element, "enter", &mut |_| true)).unwrap();
        quietly(window, || desktop.press_key(element, "left", &mut never)).unwrap();
        sent += &format!(" {name}-sent(Привет, мир 🙂) {name}:ArrowLeft");
        until(&sent, || title(hwnd) == sent);

        // Replacing and clearing must work like for a person.
        quietly(window, || desktop.set_text(element, "второй", &mut |_| true)).unwrap();
        quietly(window, || desktop.press_key(element, "enter", &mut |_| true)).unwrap();
        sent += &format!(" {name}-sent(второй)");
        until(&sent, || title(hwnd) == sent);
        assert_eq!(quietly(window, || desktop.set_text(element, "", &mut |_| true)).unwrap(), "текст введён");
        sent += &format!(" {name}:Delete");
    }
    assert!(desktop.press_key(id(&text, "Code"), "enter", &mut never).is_err());

    // It would come to the front from there, so only the user can open it again.
    let _ = unsafe { SetForegroundWindow(hwnd) };
    let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
    give_back();
    assert!(quietly(window, || desktop.read(window)).is_err());
    assert!(unsafe { IsIconic(hwnd) }.as_bool());
    drop(browser);
    let _ = std::fs::remove_dir_all(profile);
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

    quietly(window, || desktop.press_key(id(&text, "Full field"), "down", &mut never)).unwrap();
    let text = wait_text(&mut desktop, window, "status: key Down");
    quietly(window, || desktop.press_key(id(&text, "Full field"), "enter", &mut |_| true)).unwrap();
    wait_text(&mut desktop, window, "status: key Return");
    let text = desktop.read(window).unwrap();
    assert!(desktop.press_key(id(&text, "Login code"), "enter", &mut never).is_err());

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
