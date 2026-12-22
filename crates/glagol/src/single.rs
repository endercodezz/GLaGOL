//! One assistant at a time: the second start only shows the window of the first.

use std::path::Path;

use anyhow::Result;

pub enum Start {
    First(Guard),
    /// Another copy already works, and its window is on the way.
    Second,
}

#[cfg(not(windows))]
pub use other::Guard;
#[cfg(windows)]
pub use windows_impl::Guard;

/// The folder is part of the name: two folders are two different assistants.
pub fn start(folder: &Path) -> Result<Start> {
    Guard::take(folder)
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use sha2::{Digest, Sha256};
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::HSTRING;

    pub struct Guard(HANDLE);

    // An event can be used from any thread.
    unsafe impl Send for Guard {}

    impl Guard {
        pub fn take(folder: &Path) -> Result<Start> {
            let folder = folder.to_string_lossy().to_lowercase();
            let sum: String = Sha256::digest(folder.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
            unsafe {
                let event = CreateEventW(None, false, false, &HSTRING::from(format!(r"Local\GLaGOL-{sum}")))?;
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                    let result = SetEvent(event);
                    let _ = CloseHandle(event);
                    result?;
                    return Ok(Start::Second);
                }
                Ok(Start::First(Self(event)))
            }
        }

        /// Calls `summon` every time the program is started again.
        pub fn watch(self, summon: Box<dyn Fn() + Send>) {
            std::thread::spawn(move || {
                let guard = self;
                loop {
                    unsafe { WaitForSingleObject(guard.0, INFINITE) };
                    summon();
                }
            });
        }
    }
}

#[cfg(not(windows))]
mod other {
    use super::*;

    pub struct Guard(std::fs::File);

    impl Guard {
        pub fn take(folder: &Path) -> Result<Start> {
            std::fs::create_dir_all(folder)?;
            let file = std::fs::File::create(folder.join("lock"))?;
            match file.try_lock() {
                Ok(()) => Ok(Start::First(Self(file))),
                Err(std::fs::TryLockError::WouldBlock) => Ok(Start::Second),
                Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
            }
        }

        pub fn watch(self, _summon: Box<dyn Fn() + Send>) {
            // The lock lives as long as the program.
            std::mem::forget(self.0);
        }
    }
}
