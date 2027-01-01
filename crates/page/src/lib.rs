//! The page logic of the web app's `ui-core`, native. Its files stay as close to the original as
//! they can, so that later changes there can be taken over (UPSTREAM.md).
#![recursion_limit = "256"]

mod app;
pub mod ash_host;
mod dom;
mod graph_render;
mod html;
mod js;
mod layout;
mod meters;
pub mod motion;
mod peq;
mod peq_handlers;
mod peq_island;
mod preset_library;
mod picture;
mod room_drawer;
mod room_preview;
mod spatial;
mod spectrum;
mod theme;
mod track_list;

/// What plays: `connect` before `start`, `end` before the app ends, `system` for what macOS tells.
pub use app::sound::{connect, end, system};

/// For the item in macOS's menu bar.
pub use app::menubar;

/// For checks and the menu bar's meter: `levels` works on pages without meters, too.
pub fn listen(on: bool) {
    app::engine::listen(on);
}

/// The window is seen or not, in front or not: the effects are folded while nobody can turn anything.
pub fn seen_changed() {
    app::engine::schedule();
    app::engine::follow();
}

/// The last samples that were played, for checks.
pub fn levels(right: bool, to: &mut [f32]) {
    app::sound::last(right as usize, to);
}

/// Starts everything, in the web app's order. Call it inside of `webish::dom::enter`, after
/// `webish::globals::install`.
pub fn start() {
    let window = web_sys::window().expect("the page");
    app::init();
    theme::init(&window);
    peq_handlers::init(&window);
    peq_island::init(&window);
    preset_library::init_island(&window);
    graph_render::init(&window);
    spectrum::init(&window);
    meters::init(&window);
    layout::init(&window);
    room_drawer::init(&window);
    room_preview::init(&window);
    track_list::init(&window);
    spatial::init(&window);
    app::begin();
}

/// For a window that shows them by itself: what moves with the sound leaves the page's picture.
pub fn live_layers() {
    for name in ["spectrumCanvas", "playerMeters", "audioScrubFill", "spatialSeekFill", "surroundMeters", "spatialRingTurning"] {
        webish::canvas::make_live(&js::id(name).0);
    }
    // The objects on Spatial's stage and their trails. In the page's picture all of the page was drawn with each of their steps.
    webish::canvas::as_picture(webish::canvas::make_live(&js::id("spatialSoundCanvas").0));
    app::wave::init(true);
    app::live::draw_dot_by_itself();
}

/// Some seconds after the last frame. An element takes memory where it is hidden, too: what was made for somebody to look at, and nobody does any
/// more, goes, and is made anew when it is opened or scrolled to. True if the page has changed by it.
pub fn at_rest() -> bool {
    let lists = [app::headphones::leave(), app::effects_leave(), spatial::leave()];
    peq_island::leave_far() || lists.contains(&true)
}

/// After each layout: what depends on places and sizes. True if the page has changed by it.
pub fn laid_out() -> bool {
    let sizes = webish::dom::tell_sizes();
    meters::settle();
    let list = app::headphones::settle();
    let capture = app::capture::laid_out();
    let pictures = picture::follow();
    peq_island::fill_near() || sizes || list || capture || pictures
}
