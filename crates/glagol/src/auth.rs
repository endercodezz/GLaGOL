//! Access tokens from the separate `glagol-login` program.
//!
//! The token arrives through an anonymous pipe. It is never logged, printed
//! or passed as a process argument.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub const SIGN_OUT_NOT_CONFIRMED: &str = "Вход на этом компьютере удалён, но ChatGPT не подтвердил выход. \
     Отключить GLaGOL можно в настройках ChatGPT";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    ok: bool,
    code: Option<String>,
    message: Option<String>,
    sharing: Option<bool>,
    access_token: Option<String>,
    expires_at: Option<u64>,
    revoked: Option<bool>,
}

struct Cached {
    secret: String,
    expires_at_ms: u64,
}

pub struct Login {
    program: PathBuf,
    cached: Option<Cached>,
}

impl Login {
    /// The login program is installed next to the core.
    pub fn locate() -> Result<Self> {
        let program = std::env::current_exe()?.with_file_name(format!("glagol-login{}", std::env::consts::EXE_SUFFIX));
        if !program.is_file() {
            bail!("Не найдена программа входа: {}", program.display());
        }
        Ok(Self { program, cached: None })
    }

    async fn run(&self, command: &str, limit: Duration) -> Result<Reply> {
        let mut program = tokio::process::Command::new(&self.program);
        program.arg(command).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        // A window program has no console, and Windows would show a new one.
        #[cfg(windows)]
        program.creation_flags(0x0800_0000);
        let child = program.spawn().context("Не удалось запустить программу входа")?;
        let output = tokio::time::timeout(limit, child.wait_with_output())
            .await
            .context("Программа входа не ответила вовремя")??;
        parse_reply(&output.stdout)
    }

    pub async fn sign_in(&mut self) -> Result<()> {
        self.cached = None;
        let reply = self.run("login", Duration::from_secs(11 * 60)).await?;
        if reply.sharing != Some(true) {
            bail!("Вход выполнен, но доступ к тарифу ChatGPT не разрешён. Запусти вход ещё раз и разреши его.");
        }
        Ok(())
    }

    pub async fn is_ready(&self) -> Result<bool> {
        Ok(self.run("status", Duration::from_secs(60)).await?.sharing == Some(true))
    }

    /// False when this computer forgot the sign-in, but ChatGPT did not confirm it.
    pub async fn sign_out(&mut self) -> Result<bool> {
        self.cached = None;
        Ok(self.run("logout", Duration::from_secs(120)).await?.revoked == Some(true))
    }

    /// A token that works for at least another minute.
    pub async fn token(&mut self) -> Result<String> {
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        if let Some(cached) = &self.cached
            && cached.expires_at_ms > now_ms + 60_000
        {
            return Ok(cached.secret.clone());
        }
        let reply = self.run("token", Duration::from_secs(120)).await?;
        let (Some(secret), Some(expires_at_ms)) = (reply.access_token, reply.expires_at) else {
            bail!("Программа входа не вернула токен");
        };
        self.cached = Some(Cached { secret: secret.clone(), expires_at_ms });
        Ok(secret)
    }
}

/// Never includes the raw reply in an error: it may hold the token.
fn parse_reply(stdout: &[u8]) -> Result<Reply> {
    let Ok(reply) = serde_json::from_slice::<Reply>(stdout) else {
        bail!("Программа входа вернула непонятный ответ");
    };
    if reply.ok {
        return Ok(reply);
    }
    let code = reply.code.as_deref().unwrap_or("unknown");
    match code {
        "sign_in_required" | "session_damaged" => bail!("Сначала войди в ChatGPT в настройках"),
        "sharing_not_enabled" => bail!("Доступ к тарифу ChatGPT не разрешён. Войди заново в настройках"),
        _ => bail!("{}", reply.message.unwrap_or_else(|| format!("Ошибка входа ({code})"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_token_reply() {
        let reply = parse_reply(br#"{"ok":true,"accessToken":"t","expiresAt":5}"#).unwrap();
        assert_eq!(reply.access_token.as_deref(), Some("t"));
        assert_eq!(reply.expires_at, Some(5));
    }

    #[test]
    fn a_damaged_reply_does_not_leak_the_token() {
        let error = parse_reply(br#"{"ok":true,"accessToken":"secret-value""#).err().unwrap();
        assert!(!format!("{error:?}").contains("secret-value"));
    }

    #[test]
    fn explains_a_missing_sign_in() {
        let error = parse_reply(br#"{"ok":false,"code":"sign_in_required","message":"x"}"#).err().unwrap();
        assert!(error.to_string().contains("Сначала войди"));
    }
}
