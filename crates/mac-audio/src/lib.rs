//! System audio on macOS without a driver: other apps are tapped and muted, their sound
//! goes through the chain, and the result to the real output device.
#![cfg(target_os = "macos")]

pub mod borrow;
pub mod chain;
pub mod decode;
pub mod guard;
pub mod hal;
pub mod output;
pub mod permission;
pub mod route;
pub mod watch;
