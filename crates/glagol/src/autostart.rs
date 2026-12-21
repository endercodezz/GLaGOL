//! Starting together with Windows. The switch is the system's own list of programs,
//! so it shows the truth even if the user changed it elsewhere.

use anyhow::{Context, Result};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, w};

const LIST: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("GLaGOL");
/// The program starts near the clock, without its window.
pub const HIDDEN: &str = "--hidden";

pub fn is_on() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, LIST, NAME, RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

pub fn set(on: bool) -> Result<()> {
    let result = if on {
        let command = HSTRING::from(format!("\"{}\" {HIDDEN}", std::env::current_exe()?.display()));
        // The size is in bytes and includes the zero at the end.
        let size = (command.len() as u32 + 1) * 2;
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, LIST, NAME, REG_SZ.0, Some(command.as_ptr().cast()), size) }
    } else {
        match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, LIST, NAME) } {
            ERROR_FILE_NOT_FOUND => return Ok(()),
            result => result,
        }
    };
    result.ok().context("Windows не дала изменить автозапуск")
}
