//! The macOS app without its window.

pub use briq::VERSION as BRIQ_VERSION;

#[cfg(target_os = "macos")]
pub mod apps;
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
pub mod service;
pub mod simulated;
pub mod sound;
