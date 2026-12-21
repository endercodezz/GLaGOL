//! GLaGOL: a voice assistant that acts in the programs on the computer.

// The traits are for this program only, and it runs them in one thread.
#![allow(async_fn_in_trait)]

#[cfg(windows)]
mod apps;
pub mod auth;
#[cfg(windows)]
pub mod autostart;
pub mod brain;
#[cfg(windows)]
pub mod desktop;
pub mod engine;
pub mod history;
pub mod llm;
pub mod prompt;
pub mod reflex;
mod safety;
pub mod secrets;
pub mod settings;
pub mod single;
pub mod storage;
pub mod tools;
pub mod ui;
pub mod voice;
