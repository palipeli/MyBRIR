//! The macOS app without its window.

pub mod brir;
pub mod chain;
#[cfg(target_os = "macos")]
pub mod deck;
pub mod follow;
#[cfg(target_os = "macos")]
pub mod joc;
pub mod mixer;
#[cfg(target_os = "macos")]
mod real;
pub mod record;
pub mod scope;
#[cfg(target_os = "macos")]
pub mod surround;
pub mod service;
pub mod simulated;
pub mod sound;
