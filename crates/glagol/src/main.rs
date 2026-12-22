//! GLaGOL with a window. The console version is `glagol-cli`.
#![cfg_attr(windows, windows_subsystem = "windows")]

use glagol::single::{self, Start};
use glagol::{storage, ui};

fn main() {
    // The installer starts the program with its own arguments to finish its work.
    #[cfg(windows)]
    velopack::VelopackApp::build()
        .on_before_uninstall_fast_callback(|_| {
            let _ = glagol::autostart::set(false);
        })
        .run();
    if let Err(error) = run() {
        tell(&format!("{error:#}"));
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let hidden = std::env::args().any(|argument| argument == "--hidden");
    let folder = storage::data_dir()?;
    match single::start(&folder)? {
        Start::First(guard) => ui::run(folder, hidden, move |summon| guard.watch(summon)),
        Start::Second => Ok(()),
    }
}

/// There is no console and no window yet, so the system shows the message.
fn tell(message: &str) {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        use windows::core::{HSTRING, w};
        MessageBoxW(None, &HSTRING::from(message), w!("GLaGOL"), MB_OK | MB_ICONERROR);
    }
    #[cfg(not(windows))]
    eprintln!("{message}");
}
