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
pub mod journal;
pub mod llm;
pub mod prompt;
pub mod reflex;
// Most of the rules are about windows and programs, and only Windows has hands for them yet.
#[cfg_attr(not(windows), allow(dead_code))]
mod safety;
pub mod secrets;
pub mod settings;
pub mod single;
pub mod storage;
pub mod tools;
pub mod ui;
pub mod voice;
