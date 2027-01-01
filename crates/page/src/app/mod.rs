//! The application behind the page: state, audio engine, live input, generation,
//! blind test and storage.
//!
//! What index.html, the islands, the console and the tests need by name is
//! published on `window` in each module's `init`.

pub(crate) mod ash_data;
pub(crate) mod auto_eq;
pub(crate) mod ash_synth;
mod bridge;
mod briq;
mod brir;
mod calc;
pub(crate) mod capture;
pub(crate) mod controls;
mod cores;
mod corrections;
mod datasets;
pub(crate) mod engine;
mod export;
mod files;
mod graph;
pub(crate) mod headphones;
pub mod heap;
pub(crate) mod live;
pub mod menubar;
pub(crate) mod mushra;
mod persist;
mod pipeline;
mod player;
pub mod quick;
pub(crate) mod recorder;
pub mod simd;
pub(crate) mod sound;
mod state;
pub(crate) mod settings;
mod snapshots;
pub mod toast;
pub(crate) mod undo;
mod vault;
pub(crate) mod wave;
mod sha256;

use crate::js::*;

pub use state::grid;
pub use pipeline::{leave as effects_leave, seen as effects_seen};
pub use settings::{mirror as live_mirror, mirrored as live_mirrored};

/// Before the islands: they read the state and call these functions.
pub fn init() {
    snapshots::finish();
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
    headphones::init();
    pipeline::init();
    corrections::init();
    auto_eq::init();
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
    snapshots::init();
    undo::init();
}

/// After the islands.
pub fn begin() {
    settings::begin();
    files::refresh_all();
    recorder::init();
    live::begin();
    spawn(undo::restore());
    left_by_surround();
}

/// Live surround (up to 0.2.0a) made BlackHole the Mac's output, and noted it in a file while it had not put that back. Nothing
/// here can do that any more, so it is said, once.
fn left_by_surround() {
    if std::fs::remove_file(webish::files::folder().join("surround.borrowed")).is_ok() {
        toast::show("An earlier version of MyBRIR ended without putting the sound output back. Check it in System Settings, Sound.", "warn", None);
    }
}
