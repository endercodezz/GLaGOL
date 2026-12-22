//! API keys in the system store: Credential Manager in Windows, Keychain in
//! macOS, Secret Service in Linux. They never reach the settings file or logs.

use anyhow::{Context, Result};
use keyring::{Entry, Error};

const SERVICE: &str = "GLaGOL";

fn entry(provider: &str) -> Result<Entry> {
    Entry::new(SERVICE, provider).context("Хранилище ключей недоступно")
}

pub fn get(provider: &str) -> Result<Option<String>> {
    match entry(provider)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(Error::NoEntry) => Ok(None),
        Err(error) => Err(error).context("Не удалось прочитать ключ из хранилища"),
    }
}

/// An empty key removes the old one.
pub fn set(provider: &str, key: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty() {
        return match entry(provider)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(error) => Err(error).context("Не удалось удалить ключ"),
        };
    }
    entry(provider)?.set_password(key).context("Не удалось сохранить ключ")
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn keeps_replaces_and_removes_a_key() {
        let id = format!("test-{:016x}", fastrand::u64(..));
        assert_eq!(get(&id).unwrap(), None);
        set(&id, " first ").unwrap();
        set(&id, "second").unwrap();
        assert_eq!(get(&id).unwrap().as_deref(), Some("second"));
        set(&id, "").unwrap();
        set(&id, "").unwrap();
        assert_eq!(get(&id).unwrap(), None);
    }
}
