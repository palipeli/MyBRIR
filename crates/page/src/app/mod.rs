//! The application behind the page: state, audio engine, live input, generation,
//! blind test and storage.
//!
//! What index.html, the islands, the console and the tests need by name is
//! published on `window` in each module's `init`.

pub(crate) mod ash_data;
pub(crate) mod ash_synth;
mod bridge;
mod briq;
mod brir;
mod calc;
pub(crate) mod controls;
mod cores;
mod corrections;
pub(crate) mod engine;
mod export;
mod files;
mod graph;
mod heap;
pub(crate) mod live;
pub(crate) mod mushra;
mod persist;
mod pipeline;
mod player;
pub mod quick;
pub mod simd;
pub(crate) mod sound;
mod state;
pub(crate) mod settings;
pub mod toast;
pub(crate) mod undo;

use crate::js::*;

pub use state::grid;
pub use pipeline::seen as effects_seen;
pub use settings::{mirror as live_mirror, mirrored as live_mirrored};

/// Before the islands: they read the state and call these functions.
pub fn init() {
    state::init();
    engine::init_state();
    live::init_state();
    ash_data::init_state();
    quick::hold();
    bridge::init();
    toast::init();
    cores::init();
    persist::init();
    calc::init();
    export::init();
    files::init();
    pipeline::init();
    corrections::init();
    brir::init();
    engine::init();
    graph::init();
    controls::init();
    player::init();
    live::init();
    ash_data::init();
    ash_synth::init();
    mushra::init();
    settings::init();
    undo::init();
}

/// After the islands.
pub fn begin() {
    settings::begin();
    files::refresh_all();
    live::begin();
    spawn(undo::restore());
}
