//! Where the user's files live and how they are written.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Settings, chats, sign-in and speech models. Updates never touch this folder.
pub fn data_dir() -> Result<PathBuf> {
    let dir = match std::env::var_os("GLAGOL_DATA_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => dirs::config_dir().context("Не найдена папка для данных")?.join("GLaGOL"),
    };
    if !dir.is_absolute() {
        bail!("GLAGOL_DATA_DIR должна быть полным путём");
    }
    Ok(dir)
}

/// A crash in the middle leaves the old file as it was.
pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let folder = path.parent().context("no parent folder")?;
    std::fs::create_dir_all(folder)?;
    let draft = path.with_extension("tmp");
    std::fs::write(&draft, serde_json::to_vec_pretty(value)?)
        .and_then(|()| std::fs::rename(&draft, path))
        .with_context(|| format!("Не удалось сохранить {}", path.display()))
}

/// `None` if there is no file yet.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("Не удалось открыть {}", path.display())),
    };
    serde_json::from_slice(&bytes).map(Some).with_context(|| format!("Файл повреждён: {}", path.display()))
}

#[cfg(test)]
pub mod testing {
    /// A folder that disappears after the test.
    pub struct Folder(pub std::path::PathBuf);

    impl Folder {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            let path = std::env::temp_dir().join(format!("glagol-test-{:016x}", fastrand::u64(..)));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
