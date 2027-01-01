//! The native macOS app.
#![cfg(target_os = "macos")]

pub mod draw;
pub mod scene;
pub mod check;
pub mod compact;
pub mod download;
pub mod frame;
pub mod gauges;
pub mod journey;
pub mod live;
pub mod logic;
pub mod memory;
pub mod menu;
pub mod motion;
pub mod slide;
pub mod veil;
pub mod menu_check;
pub mod menu_views;
pub mod metal;
pub mod page;
pub mod places;
pub mod screen;
pub mod sweep;
pub mod system;
pub mod threads;
pub mod tiles;
pub mod tools_check;
pub mod window;

#[global_allocator]
static MEMORY: memory::Packed = memory::Packed;
