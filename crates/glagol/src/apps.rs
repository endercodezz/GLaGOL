//! Programs from the Start menu: find one by name and start it.

use anyhow::{Context, Result, bail};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use crate::safety::{is_hidden_app, is_risky_name};

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub name: String,
    id: String,
}

/// Everything in the Start menu, without password managers.
pub fn installed() -> Result<Vec<App>> {
    in_shell(|| unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let mut apps = Vec::new();
        loop {
            let mut next = [None];
            let _ = items.Next(&mut next, None);
            let [Some(item)] = next else { return Ok(apps) };
            if let (Ok(name), Ok(id)) = (text(&item, SIGDN_NORMALDISPLAY), text(&item, SIGDN_PARENTRELATIVEPARSING))
                && !is_hidden_app(&name)
            {
                apps.push(App { name, id });
            }
        }
    })
}

/// The exact name first, then the shortest name that starts with or contains it.
pub fn pick<'a>(apps: &'a [App], wanted: &str) -> Option<&'a App> {
    let wanted = wanted.trim().to_lowercase();
    if let Some(app) = apps.iter().find(|app| app.name.to_lowercase() == wanted) {
        return Some(app);
    }
    if wanted.chars().count() < 3 {
        return None;
    }
    // A guess must not start "Uninstall Telegram" instead of Telegram.
    let similar = |test: fn(&str, &str) -> bool| {
        let matches = apps.iter().filter(|app| !is_risky_name(&app.name) && test(&app.name.to_lowercase(), &wanted));
        matches.min_by_key(|app| app.name.chars().count())
    };
    similar(|name, wanted| name.starts_with(wanted)).or_else(|| similar(|name, wanted| name.contains(wanted)))
}

pub fn start(app: &App) -> Result<()> {
    let target = HSTRING::from(format!(r"shell:AppsFolder\{}", app.id));
    in_shell(move || {
        let result = unsafe { ShellExecuteW(None, w!("open"), &target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        // Values up to 32 are error codes.
        if result.0 as isize <= 32 {
            bail!("программа не запустилась");
        }
        Ok(())
    })
}

unsafe fn text(item: &IShellItem, form: SIGDN) -> Result<String> {
    unsafe {
        let raw = item.GetDisplayName(form)?;
        let text = raw.to_string();
        CoTaskMemFree(Some(raw.0 as _));
        Ok(text?)
    }
}

/// The shell wants its own kind of COM thread, unlike UI Automation.
fn in_shell<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let thread = std::thread::spawn(move || {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
        let result = work();
        unsafe { CoUninitialize() };
        result
    });
    thread.join().ok().context("не вышло обратиться к меню «Пуск»")?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps(names: &[&str]) -> Vec<App> {
        names.iter().map(|name| App { name: name.to_string(), id: String::new() }).collect()
    }

    #[test]
    fn picks_the_closest_name() {
        let apps = apps(&["Uninstall Telegram", "Telegram Beta", "Telegram", "Microsoft Word", "Wordpad"]);
        assert_eq!(pick(&apps, " telegram ").unwrap().name, "Telegram");
        assert_eq!(pick(&apps, "teleg").unwrap().name, "Telegram");
        assert_eq!(pick(&apps, "word").unwrap().name, "Wordpad");
        assert_eq!(pick(&apps, "microsoft").unwrap().name, "Microsoft Word");
        assert_eq!(pick(&apps, "uninstall"), None);
        assert_eq!(pick(&apps, "te"), None);
        assert_eq!(pick(&apps, ""), None);
    }

    #[test]
    fn reads_the_start_menu() {
        assert!(!installed().unwrap().is_empty());
    }
}
