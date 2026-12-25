//! Needs a real desktop, so it runs by hand: `cargo test -- --ignored`.

use std::process::{Child, Command};

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetCursorPos, GetWindowRect, SW_MINIMIZE, SW_SHOWMINNOACTIVE, SetForegroundWindow,
    WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

use super::*;

struct Fixture(Child);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(title: &str) -> isize {
    // A busy computer can start PowerShell for a long time.
    for _ in 0..400 {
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
#[track_caller]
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

/// The middle of the red part of a picture.
fn red_spot(url: &str) -> (i32, i32) {
    use base64::Engine;
    let jpeg = base64::engine::general_purpose::STANDARD.decode(url.split(',').nth(1).unwrap()).unwrap();
    let picture = image::load_from_memory(&jpeg).unwrap().to_rgb8();
    let red: Vec<_> = picture
        .enumerate_pixels()
        .filter(|(_, _, p)| p[0] > 200 && p[1] < 60 && p[2] < 60)
        .map(|(x, y, _)| (x as i32, y as i32))
        .collect();
    assert!(red.len() > 500, "no red spot in the picture, {} pixels", red.len());
    let count = red.len() as i32;
    (red.iter().map(|p| p.0).sum::<i32>() / count, red.iter().map(|p| p.1).sum::<i32>() / count)
}

fn wait_title(window: HWND, wanted: &str) {
    let start = Instant::now();
    while title(window) != wanted {
        assert!(start.elapsed() < Duration::from_secs(5), "wanted {wanted}\ngot    {}", title(window));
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
        // Edge comes to the front once more while it is starting, so the back must be for good.
        let (start, mut last) = (Instant::now(), Instant::now());
        while last.elapsed() < Duration::from_secs(1) {
            if [hwnd, HWND::default()].contains(&unsafe { GetForegroundWindow() }) {
                assert!(start.elapsed() < Duration::from_secs(15), "the test window stays in front");
                let _ = unsafe { SetForegroundWindow(user) };
                last = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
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
        wait_title(hwnd, &sent);

        // Replacing and clearing must work like for a person.
        quietly(window, || desktop.set_text(element, "второй", &mut |_| true)).unwrap();
        quietly(window, || desktop.press_key(element, "enter", &mut |_| true)).unwrap();
        sent += &format!(" {name}-sent(второй)");
        wait_title(hwnd, &sent);
        assert_eq!(quietly(window, || desktop.set_text(element, "", &mut |_| true)).unwrap(), "текст введён");
        sent += &format!(" {name}:Delete");
    }
    assert!(desktop.press_key(id(&text, "Code"), "enter", &mut never).is_err());

    // The last field still has the focus.
    quietly(window, || desktop.shortcut(window, "ctrl+a", &mut never)).unwrap();
    sent += " plain:Ctrl+KeyA";
    wait_title(hwnd, &sent);
    assert!(desktop.shortcut(window, "ctrl+s", &mut |_| false).is_err());

    // The red spot in the corner has no name, so it can be found only in the picture.
    assert!(desktop.click(window, (1, 1), "left", "spot", &mut never).is_err(), "no picture yet");
    let (_, picture) = quietly(window, || desktop.shoot(window)).unwrap();
    let spot = red_spot(&picture);
    let mut questions = 0;
    let mut allow = |_: &str| {
        questions += 1;
        true
    };
    // The window may try to come to the front, but it must not stay there.
    let click = |desktop: &mut Desktop, allow: &mut dyn FnMut(&str) -> bool| {
        let done = desktop.click(window, spot, "left", "пятно", allow);
        std::thread::sleep(mouse::RISES);
        done
    };
    quietly(window, || click(&mut desktop, &mut allow)).unwrap();
    sent += " spot";
    wait_title(hwnd, &sent);
    quietly(window, || click(&mut desktop, &mut allow)).unwrap();
    sent += " spot";
    wait_title(hwnd, &sent);
    assert_eq!(questions, 1, "one permission is enough for the window");

    quietly(window, || desktop.scroll(window, None, 5)).unwrap();
    sent += " down";
    wait_title(hwnd, &sent);
    // The same behind a stranger's window, which must not get the wheel instead.
    let cover = unsafe {
        let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        CreateWindowExW(style, w!("Button"), w!(""), WS_POPUP, 0, 0, 900, 700, None, None, None, None).unwrap()
    };
    let _ = unsafe { ShowWindow(cover, SW_SHOWNOACTIVATE) };
    quietly(window, || desktop.scroll(window, None, -40)).unwrap();
    sent += " top";
    wait_title(hwnd, &sent);
    quietly(window, || desktop.scroll(window, None, 5)).unwrap();
    sent += " down";
    wait_title(hwnd, &sent);
    unsafe { DestroyWindow(cover) }.unwrap();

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

    let area = || {
        let mut area = RECT::default();
        unsafe { GetWindowRect(HWND(window as _), &mut area) }.unwrap();
        area
    };
    let size = |area: RECT| (area.right - area.left, area.bottom - area.top);
    let before = area();
    quietly(window, || desktop.arrange(window, 0, "right")).unwrap();
    assert!(area().left > before.left.min(300) && size(area()) != size(before));
    let here = place::monitor_of(window);
    if let Some(here) = here {
        let other = if here == 1 { 2 } else { 1 };
        quietly(window, || desktop.arrange(window, other, "center")).unwrap();
        assert_eq!(place::monitor_of(window), Some(other));
        quietly(window, || desktop.arrange(window, here, "same")).unwrap();
        assert_eq!(place::monitor_of(window), Some(here));
    }
    assert!(desktop.arrange(window, 99, "same").is_err());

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

/// The same way as from the words of the user, without a model.
#[test]
#[ignore = "opens a window"]
fn does_what_the_user_says_with_windows() {
    use crate::tools::windows::WindowsTools;
    use serde_json::json;

    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/src/desktop/fixture.ps1");
    let fixture = Fixture(
        Command::new("powershell").args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script]).spawn().unwrap(),
    );
    let name = format!("GLaGOL test {}", fixture.0.id());
    let window = wait_for(&name);
    let mut tools = WindowsTools::default();
    let mut say = |tool: &str, arguments: serde_json::Value| {
        let start = Instant::now();
        // The window moves under the mouse of the user here, so only the focus is checked.
        let done = tools.call_for_user(tool, &arguments, &mut |question| panic!("unexpected question: {question}"));
        assert_ne!(unsafe { GetForegroundWindow() }, HWND(window as _), "the test window came to the front");
        eprintln!("{tool}: {} ms, {done:?}", start.elapsed().as_millis());
        done
    };
    let area = || {
        let mut area = RECT::default();
        unsafe { GetWindowRect(HWND(window as _), &mut area) }.unwrap();
        (area.left, area.top, area.right, area.bottom)
    };
    let before = area();
    // Nothing was touched yet, so "его" means nothing.
    assert!(say("arrange_app", json!({ "last": true, "screen": "", "place": "left" })).is_err());
    assert_eq!(area(), before);
    say("arrange_app", json!({ "app": name, "last": false, "screen": "main", "place": "left" })).unwrap();
    let left = area();
    assert_ne!(left, before);
    say("arrange_app", json!({ "last": true, "screen": "", "place": "right" })).unwrap();
    assert!(area().0 > left.0);
    let right = area();
    say("arrange_app", json!({ "last": true, "place": "back" })).unwrap();
    assert_eq!(area(), left);
    say("arrange_app", json!({ "last": true, "place": "repeat" })).unwrap();
    assert_eq!(area(), right);
    // It is above the window that the user works in, and that window keeps the keyboard.
    let open = super::windows();
    let place_of = |found: &dyn Fn(&Window) -> bool| open.iter().position(found);
    if let Some(active) = place_of(&|w| w.active) {
        assert!(place_of(&|w| w.id == window).unwrap() < active);
    }
    if let Some(here) = place::monitor_of(window) {
        let moved = say("arrange_app", json!({ "last": true, "screen": "other", "place": "same" }));
        assert!(moved.is_err() || place::monitor_of(window) != Some(here));
        if moved.is_ok() {
            let there = area();
            let back = json!({ "last": true, "screen": "", "place": "back" });
            say("arrange_app", back.clone()).unwrap();
            assert_eq!(place::monitor_of(window), Some(here));
            // And there again.
            say("arrange_app", back).unwrap();
            assert_eq!(area(), there);
            let same = json!({ "last": true, "screen": "", "place": "same" });
            assert!(say("arrange_app", same).unwrap().starts_with(place::ALREADY));
        }
    }
    assert!(say("arrange_app", json!({ "app": "такого окна нет", "screen": "", "place": "left" })).is_err());

    say("press_in_app", json!({ "app": "powershell", "buttons": ["нажми меня", "press me"] })).unwrap();
    assert!(say("press_in_app", json!({ "app": "powershell", "buttons": ["нет такой"] })).is_err());
    wait_text(&mut Desktop::new().unwrap(), window, "status: pressed");
}

#[tokio::test]
#[ignore = "opens a window"]
async fn a_sequence_looks_once_and_stops_at_a_refusal() {
    use crate::tools::{Hands, Tools};
    use serde_json::json;
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/src/desktop/fixture.ps1");
    let fixture = Fixture(
        Command::new("powershell").args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script]).spawn().unwrap(),
    );
    let window = wait_for(&format!("GLaGOL test {}", fixture.0.id()));
    let mut hands = Hands::new(Box::new(|question, _| {
        assert!(question.contains("Delete all"));
        false
    }));
    let step = |action: &str, name: &str, value: &str| {
        json!({
            "action":action, "name":name, "kind":"", "position":"unique", "value":value
        })
    };
    let toggle = step("press", "Option", "");
    let plan = json!({"window":window,"steps":[step("wait", "Press me", ""), step("press","Press me",""),
        step("set_text","Empty field","пример"), toggle]});
    hands.call("sequence", &plan).await.unwrap();
    let view = hands.look().await.unwrap().text;
    assert!(view.contains("status: pressed") && view.contains("пример") && view.contains("«Option», включено"));
    assert!(hands.look().await.is_none());
    let refused = json!({"window":window,"steps":[step("press","Delete all",""), toggle]});
    let error = hands.call("sequence", &refused).await.unwrap_err();
    assert!(format!("{error:#}").contains("не разрешил"));
    let view = hands.look().await.unwrap().text;
    assert!(view.contains("status: pressed") && view.contains("«Option», включено"));
}

/// "Нажми правой кнопкой, а потом «Переслать»".
#[test]
#[ignore = "opens a window"]
fn chooses_from_a_menu() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/src/desktop/fixture.ps1");
    let fixture = Fixture(
        Command::new("powershell").args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script]).spawn().unwrap(),
    );
    let window = wait_for(&format!("GLaGOL test {}", fixture.0.id()));
    let mut desktop = Desktop::new().unwrap();
    // The status line has no menu of its own, so it gets the menu of the form.
    let (_, before) = desktop.shoot(window).unwrap();
    let (width, height) = (desktop.shots[&window].width as i32, desktop.shots[&window].height as i32);
    let edge = (width - 14, height / 2);
    desktop.click(window, edge, "right", "сообщение", &mut |_| true).unwrap();
    let text = wait_text(&mut desktop, window, "«Forward»");
    assert!(text.contains("открыто меню") && text.find("«Forward»") < text.find("«Press me»"), "{text}");

    let (about, picture) = desktop.shoot(window).unwrap();
    assert!(about.contains("меню") && picture != before, "{about}");
    let area = unsafe { desktop.known[&id(&text, "«Forward»")].element.CurrentBoundingRectangle() }.unwrap();
    let seen = &desktop.shots[&window];
    let scale = seen.width as f32 / (seen.area.right - seen.area.left) as f32;
    let place = |at: i32, start: i32| ((at - start) as f32 * scale) as i32;
    let forward =
        (place((area.left + area.right) / 2, seen.area.left), place((area.top + area.bottom) / 2, seen.area.top));
    desktop.click(window, forward, "left", "Forward", &mut |_| true).unwrap();
    let text = wait_text(&mut desktop, window, "status: forwarded");
    assert!(!text.contains("открыто меню"), "{text}");
}

/// Telegram is made with Qt, where every element says that it can be pressed, but only the mouse works.
#[test]
#[ignore = "opens a window, needs Python with PySide6"]
fn forwards_a_message_like_in_telegram() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/src/desktop/fixture.py");
    let fixture = Fixture(Command::new("python").arg(script).spawn().unwrap());
    let title = format!("GLaGOL qt {}", fixture.0.id());
    let window = wait_for(&title);
    let mut desktop = Desktop::new().unwrap();
    // A window that has just come up finishes its start and closes the menu.
    std::thread::sleep(Duration::from_millis(700));
    desktop.shoot(window).unwrap();
    desktop.click(window, (60, 300), "right", "сообщение", &mut |_| true).unwrap();
    let text = wait_text(&mut desktop, window, "«Forward»");
    assert!(text.contains("открыто меню"), "{text}");
    desktop.press(id(&text, "«Forward»"), &mut |_| true).unwrap();
    wait_text(&mut desktop, window, "«Anna»");
    // The menu fades away.
    let start = Instant::now();
    while !menus(HWND(window as _)).is_empty() {
        assert!(start.elapsed() < Duration::from_secs(3), "the menu stays");
        std::thread::sleep(Duration::from_millis(20));
    }

    let (_, picture) = desktop.shoot(window).unwrap();
    desktop.click(window, red_spot(&picture), "left", "второй в списке", &mut |_| true).unwrap();
    wait_title(HWND(window as _), &format!("{title} chosen 1"));
}
