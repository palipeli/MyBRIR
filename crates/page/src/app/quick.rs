//! What the meter tick reads several times a second, by name.

use std::cell::RefCell;

use wasm_bindgen::prelude::*;
use web_sys::AnalyserNode;

use crate::js::J;

webish::classes! {
    Engine: JsValue, JsValue::is_object;
    Context: JsValue, JsValue::is_object;
    Live: JsValue, JsValue::is_object;
    State: JsValue, JsValue::is_object;
    Curves: JsValue, JsValue::is_object;
    Player: JsValue, JsValue::is_object;
    Page: JsValue, JsValue::is_object;
}

fn some<T: JsCast>(v: JsValue) -> Option<T> {
    v.is_truthy().then(|| v.unchecked_into())
}

/// `window.audioEngine`
impl Engine {
    pub fn ctx(&self) -> Option<Context> {
        some(self.0.get("ctx"))
    }
    pub fn left(&self) -> Option<AnalyserNode> {
        some(self.0.get("analyserL"))
    }
    pub fn right(&self) -> Option<AnalyserNode> {
        some(self.0.get("analyserR"))
    }
    pub fn fft(&self) -> Option<AnalyserNode> {
        some(self.0.get("fftAnalyser"))
    }
    pub fn fft_tap(&self) -> bool {
        self.0.get("fftTapConnected").is_truthy()
    }
    pub fn meter_tap(&self) -> bool {
        self.0.get("meterTapConnected").is_truthy()
    }
    pub fn track_loaded(&self) -> bool {
        self.0.get("trackLoaded").is_truthy()
    }
    pub fn clipped(&self) -> bool {
        self.0.get("clipped").is_truthy()
    }
    pub fn set_last_meter(&self, v: f64) {
        self.0.set("lastMeterTs", v);
    }
}
/// `window.liveRoutingState`
impl Live {
    pub fn active(&self) -> bool {
        self.0.get("active").is_truthy()
    }
    pub fn set_last_meter(&self, v: f64) {
        self.0.set("lastMeterTs", v);
    }
    pub fn meter_frames(&self) -> Option<f64> {
        self.0.get("meterFrames").as_f64()
    }
    pub fn set_meter_frames(&self, v: f64) {
        self.0.set("meterFrames", v);
    }
}
/// `window.state`
impl State {
    pub fn curves(&self) -> Curves {
        self.0.get("visibleCurves").unchecked_into()
    }
    pub fn f_min(&self) -> f64 {
        self.0.get("fMin").number()
    }
    pub fn f_max(&self) -> f64 {
        self.0.get("fMax").number()
    }
}
impl Curves {
    pub fn live_fft(&self) -> bool {
        self.0.get("liveFft").is_truthy()
    }
}
/// The file player's `<audio>` element.
impl Player {
    pub fn paused(&self) -> bool {
        self.0.get("paused").is_truthy()
    }
    pub fn ended(&self) -> bool {
        self.0.get("ended").is_truthy()
    }
}
impl Page {
    pub fn spatial_playing(&self) -> Option<bool> {
        self.0.get("__spatialPlaying").as_bool()
    }
}

/// The objects live as long as the page; only their fields change.
#[derive(Default)]
struct Held {
    engine: Option<Engine>,
    live: Option<Live>,
    state: Option<State>,
    player: Option<Player>,
}

thread_local! {
    static HELD: RefCell<Held> = RefCell::default();
    static PAGE: Page = js_sys::global().unchecked_into::<JsValue>().unchecked_into();
    static DOCUMENT: Option<web_sys::Document> = web_sys::window().and_then(|w| w.document());
}

/// Once all of them exist.
pub fn hold() {
    let win = crate::js::win();
    fn of<T: JsCast>(v: J) -> Option<T> {
        v.opt().map(|v| v.0.unchecked_into())
    }
    HELD.set(Held {
        engine: of(win.get("audioEngine")),
        live: of(win.get("liveRoutingState")),
        state: of(win.get("state")),
        player: of(win.get("audioEl")),
    });
}

pub fn engine<T>(f: impl FnOnce(&Engine) -> T) -> Option<T> {
    HELD.with_borrow(|h| h.engine.as_ref().map(f))
}

pub fn live<T>(f: impl FnOnce(&Live) -> T) -> Option<T> {
    HELD.with_borrow(|h| h.live.as_ref().map(f))
}

pub fn state<T>(f: impl FnOnce(&State) -> T) -> Option<T> {
    HELD.with_borrow(|h| h.state.as_ref().map(f))
}

pub fn file_playing() -> bool {
    HELD.with_borrow(|h| h.player.as_ref().is_some_and(|p| !p.paused() && !p.ended()))
}

pub fn spatial_playing() -> bool {
    PAGE.with(|p| p.spatial_playing()).unwrap_or(false)
}

pub fn hidden() -> bool {
    DOCUMENT.with(|d| d.as_ref().is_some_and(web_sys::Document::hidden))
}

pub fn focused() -> bool {
    DOCUMENT.with(|d| d.as_ref().and_then(|d| d.has_focus().ok())).unwrap_or(false)
}

