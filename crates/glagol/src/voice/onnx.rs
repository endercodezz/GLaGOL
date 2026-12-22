//! The engine that runs speech models.

use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow};
use ort::environment::Environment;
use ort::ep::CPU;
use ort::session::Session;

use super::parts::Parts;

/// Loads the library once for the whole program.
fn environment(parts: &Parts) -> Result<&'static Environment> {
    static ENVIRONMENT: OnceLock<std::result::Result<Environment, String>> = OnceLock::new();
    let library = parts.runtime()?;
    if !library.is_file() {
        return Err(anyhow!("Движок речи ещё не скачан"));
    }
    let load = || {
        let builder = ort::init_from(&library).map_err(|error| error.to_string())?;
        builder.with_name("glagol").with_telemetry(false).build().map_err(|error| error.to_string())
    };
    ENVIRONMENT.get_or_init(load).as_ref().map_err(|error| anyhow!("Движок речи не запустился: {error}"))
}

pub fn open(parts: &Parts, path: &Path) -> Result<Session> {
    let environment = environment(parts)?;
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    let open = || {
        Session::builder(environment)?
            .with_intra_threads((cores / 2).clamp(1, 6))?
            // Waiting threads must not spin: the user is working at the same time.
            .with_intra_op_spinning(false)?
            // The arena keeps memory after a long phrase.
            .with_execution_providers([CPU::default().with_arena_allocator(false).build()])?
            .commit_from_file(path)
    };
    open()
        .map_err(|error: ort::Error| anyhow!("{error}"))
        .with_context(|| format!("Модель не открылась: {}", path.display()))
}
