//! Live input: the system's sound through the chain to the output that macOS plays to. The service
//! (`sound.rs`) decides when a route is open and follows the devices; here is the user's wish, what
//! the service reports, and the Live tab. `window.liveRoutingState` is shared with live_island.rs.
//!
//! The web app's recovery of a stuck output, device selects and restarts are not here: `follow` in
//! `mac-core` does that work.

use std::cell::{Cell, RefCell};

use app_core::live as rules;
use wasm_bindgen::JsCast;
use mac_core::follow::{Event, Report, Status};

use super::{engine::{self, audio_el}, mushra, persist, quick, sound};
use crate::{args, js::*, layout::tab_is, obj};

const PREFS_KEY: &str = "pubic.live.v1";
/// The one input there is until multichannel sound (phase 5).
const INPUT: &str = "System audio";

thread_local! {
    static PREFS: RefCell<Option<J>> = const { RefCell::new(None) };
    static FPS: Cell<i32> = const { Cell::new(10) };
    static BLINK: Cell<(bool, f64)> = const { Cell::new((true, 0.0)) };
    static BLINK_TIMER: Cell<Option<gloo_timers::callback::Interval>> = const { Cell::new(None) };
    static BLINKING: Cell<bool> = const { Cell::new(false) };
    static LEVEL: RefCell<String> = const { RefCell::new(String::new()) };
    static REPORT: RefCell<Option<Report>> = const { RefCell::new(None) };
    static SOUNDING: Cell<bool> = const { Cell::new(false) };
}

fn live() -> J {
    thread_local!(static HELD: RefCell<J> = const { RefCell::new(UNDEF) });
    page_object("liveRoutingState", &HELD)
}

fn is(key: &str) -> bool {
    live().bool(key)
}

fn set(key: &str, value: impl Into<wasm_bindgen::JsValue>) {
    live().set(key, value);
}

pub fn active() -> bool {
    quick::live(|l| l.active()) == Some(true)
}

/// A route is open: there is something for the meters to show.
pub fn sounding() -> bool {
    SOUNDING.get()
}

pub fn prefs() -> J {
    PREFS.with_borrow_mut(|p| p.get_or_insert_with(|| {
        let saved = win().get("localStorage").call("getItem", args![PREFS_KEY]).text();
        parse_json(&saved).ok().filter(J::truthy).unwrap_or_else(J::object)
    }).clone())
}

pub fn save_prefs(patch: &J) {
    let prefs = prefs();
    prefs.assign(patch);
    win().get("localStorage").call("setItem", args![PREFS_KEY, prefs.json()]);
}

// --- The dot on the Live icon ---

/// Yellow while the output is stuck, red while recording, green while sound is
/// processed. It blinks with the meter tick, sharing its page redraws; a timer runs
/// only without sound.
pub fn sync_icon() {
    let button = id("uiTabBtn-live");
    let dot = button.find(".live-dot");
    if !dot.some() {
        return;
    }
    let signal = if is("wedged") { "wedge" } else if is("recording") { "recording" } else if sounding() { "processing" } else { "" };
    let data = button.get("dataset");
    if signal.is_empty() { data.delete("signal") } else { data.set("signal", signal) }
    let still = win().call("matchMedia", args!["(prefers-reduced-motion: reduce)"]).bool("matches");
    let blinking = !signal.is_empty() && !still;
    BLINKING.set(blinking);
    if DOT.with_borrow(Option::is_some) {
        light_dot(blinking || !signal.is_empty());
    }
    if !blinking {
        BLINK.set((true, 0.0));
        dot.get("style").set("opacity", "");
    }
    let timer = blinking && !sounding();
    let held = BLINK_TIMER.take();
    BLINK_TIMER.set(if timer { held.or_else(|| Some(gloo_timers::callback::Interval::new(200, blink))) } else { None });
}

/// The dot as a canvas, for a window that shows what moves apart from the page.
pub fn draw_dot_by_itself() {
    let dot = id("uiTabBtn-live").find(".live-dot");
    let canvas = create("canvas");
    for (k, v) in [("width", "6"), ("height", "6"), ("style", "position:absolute;inset:0;width:6px;height:6px")] {
        canvas.call("setAttribute", args![k, v]);
    }
    dot.call("appendChild", args![&canvas]);
    webish::canvas::make_live(&canvas.0);
    DOT.set(Some((dot.get("style"), canvas.call("getContext", args!["2d"]))));
    sync_icon();
}

/// Shows or hides the dot. The colours are those of the page's styles.
fn light_dot(on: bool) {
    DOT.with_borrow(|d| {
        let Some((style, ctx)) = d else {
            return LIVE_DOT_STYLE.with_borrow_mut(|slot| {
                let style = slot.get_or_insert_with(|| id("uiTabBtn-live").find(".live-dot").get("style"));
                style.set("opacity", if on { LIT } else { "0" });
            });
        };
        let ctx: &web_sys::CanvasRenderingContext2d = ctx.0.unchecked_ref();
        ctx.clear_rect(0.0, 0.0, 6.0, 6.0);
        let light = doc().get("documentElement").call("getAttribute", args!["data-theme"]).text() == "light";
        let colour = match id("uiTabBtn-live").get("dataset").str("signal").as_str() {
            "processing" => "#34c759",
            "recording" => "#ff3b30",
            "wedge" if light => "#e6a700",
            "wedge" => "#ffcc00",
            _ => return style.set("background", ""),
        };
        style.set("background", "transparent");
        if on {
            ctx.set_fill_style_str(colour);
            ctx.begin_path();
            let _ = ctx.arc(3.0, 3.0, 3.0, 0.0, std::f64::consts::TAU);
            ctx.fill();
        }
    });
}

/// Never quite 1 while it blinks: from or to 1 Chrome rebuilds the layers of the whole
/// page, 9 ms with the EQ drawer open, else it only passes the number on.
const LIT: &str = "0.999";

thread_local! {
    static LIVE_DOT_STYLE: RefCell<Option<J>> = const { RefCell::new(None) };
    static DOT: RefCell<Option<(J, J)>> = const { RefCell::new(None) };
}

fn blink() {
    if quick::hidden() {
        return;
    }
    let (on, at) = BLINK.get();
    if BLINKING.get() && now() - at >= 450.0 {
        BLINK.set((!on, now()));
        light_dot(!on);
    }
}

fn show_status(text: &str, on: bool) {
    text_of("liveRoutingStatusText", text);
    id("liveRoutingStatusDot").set("className", format!("w-2.5 h-2.5 rounded-full shrink-0 {}", if on { "bg-rose-400 shadow-[0_0_8px_rgba(251,113,133,0.9)]" } else { "bg-slate-500" }));
    text_of("liveInputToggleBtn", if is("wantActive") { "Stop live input" } else { "Start live input" });
}

pub fn show_latency() {
    win().call("updateLiveLatencyReadout", &[]);
}

/// Names what is there: no list to choose from, macOS's own output is followed.
fn show_devices(output: Option<&str>) {
    for (select, text) in [("liveInputSelect", INPUT.to_string()), ("liveOutputSelect", output.map_or("System default output".into(), |o| format!("System default output ({o})")))] {
        let option = id(select).find("option");
        if option.str("textContent") != text {
            option.set("textContent", text);
        }
    }
}

// --- Start and stop ---

const DENIED: &str = "macOS does not let MyBRIR hear other apps. Allow it in System Settings, Privacy & Security, Screen & System Audio Recording.";

pub fn start() {
    if is("wantActive") {
        return;
    }
    if !sound::available() {
        return toast("There is no sound engine in this run.", "error");
    }
    if mushra::auditioning() {
        return toast("Live input is unavailable during a MUSHRA session — end or leave the MUSHRA tab first.", "error");
    }
    win().call("stopSpatial", &[]);
    if let Err(e) = engine::ensure() {
        return toast(&format!("Live input failed: {}", message(&e)), "error");
    }
    audio_el().call("pause", &[]);
    set("wantActive", true);
    set("inputLabel", INPUT);
    show_status("Starting…", false);
    save_prefs(&obj! { "liveWasActive" => true });
    sound::begin();
    sound::send(Event::Block(block()));
    engine::apply();
    sound::send(Event::Enable(true));
    spawn(sync_wake_lock());
}

pub fn stop() {
    if !is("wantActive") {
        return;
    }
    set("wantActive", false);
    save_prefs(&obj! { "liveWasActive" => false });
    sound::send(Event::Enable(false));
    show_status("Stopping…", false);
}

/// Frames of a callback, by the latency setting and the room's own.
pub fn block() -> usize {
    let preset = state().get("preset");
    let stage = super::brir::ir_stage(&preset).map(|s| s.lt.value());
    let setting = mac_core::chain::latency_of(&prefs().get("irLatency").value());
    match value_of("liveLatencyHintSelect").as_str() {
        "balanced" => 512,
        "playback" => 1024,
        // A longer one costs less and adds nothing to a room of that latency.
        _ => mac_core::chain::latency(setting, stage.as_ref()).clamp(256, 512) as usize,
    }
}

/// The service's news. Reports of a time before the last click are told apart by their status.
pub fn reported(r: Report) {
    let before = REPORT.replace(Some(r.clone())).map(|r| r.status);
    let want = is("wantActive");
    let text: String;
    let (mut on, mut failed) = (false, false);
    let mut output = None;
    match &r.status {
        Status::Off if want => text = "Starting…".into(),
        Status::Off => text = "Live input idle".into(),
        Status::NeedsPermission | Status::Asked => text = "Waiting for your answer to macOS's question…".into(),
        Status::Denied => {
            (text, failed) = ("Not allowed by macOS".into(), true);
            if before != Some(Status::Denied) {
                toast(DENIED, "error");
            }
        }
        Status::Idle => (text, on) = (format!("Live: {INPUT} (nothing plays)"), true),
        Status::Playing { output: name, silent, .. } => {
            (text, on) = (format!("Live: {INPUT}{}", if *silent { " (only silence)" } else { "" }), true);
            output = Some(name.as_str());
        }
        Status::Error(e) => {
            (text, failed) = (format!("Live sound: {e}"), true);
            if before.as_ref() != Some(&r.status) {
                super::toast::show(&format!("Live input: {e}"), "error", Some("liveErrorToast"));
            }
        }
    }
    // An effect that cannot be played leaves the old chain running.
    let open = r.facts.is_some();
    SOUNDING.set(open);
    let was = active();
    set("active", want && on);
    set("wedged", want && failed);
    engine::plays(&r);
    show_devices(output);
    show_status(&text, on);
    sync_icon();
    show_latency();
    if open {
        engine::wake_meters();
    } else {
        show_level(-96.0);
    }
    if active() != was {
        spawn(sync_wake_lock());
    }
    if tab_is("live") {
        refresh_details();
    }
}

/// Close the output and open it anew.
fn reset() {
    if !is("wantActive") {
        return toast("Live input is off: nothing to reset.", "info");
    }
    sound::send(Event::Restarted);
    toast("Audio output is opened anew.", "info");
}

fn gain_db() -> f64 {
    Some(parse_float(&value_of("liveInputGainSlider"))).filter(|v| v.is_finite()).unwrap_or(0.0)
}

/// Input gain and live volume, which is apart from the player's, in dB; and whether it is muted.
pub fn gain() -> (f64, bool) {
    let l = live();
    (gain_db() + l.f64_or("outputGainDb", 0.0), l.bool("muted"))
}

fn sync_live_volume() {
    let l = live();
    let (muted, db) = (l.bool("muted"), l.f64_or("outputGainDb", 0.0));
    text_of("liveOutVolLabel", &if muted { "MUTE".into() } else { format!("{} dB", signed(db, 1)) });
    let btn = id("liveMuteBtn");
    btn.set("textContent", if muted { "Unmute" } else { "Mute" });
    btn.set("className", format!("lg-btn px-2.5 py-1 text-xs font-semibold{}", if muted { " lg-btn-rose" } else { "" }));
    let slider = id("liveOutVolSlider");
    if slider.some() && doc().get("activeElement") != slider {
        slider.set("value", num_text(db));
    }
    engine::schedule();
}

// --- Meters and power ---

fn show_level(db: f64) {
    let text = if db <= -90.0 { "in -∞".to_string() } else { format!("in {} dBFS", fix(db, 1)) };
    if LEVEL.with_borrow(|t| *t != text) {
        text_of("liveInputDb", &text);
        LEVEL.set(text);
    }
}

/// Part of the engine's meter tick.
pub fn meter_tick(at: f64, repaint: bool) {
    if !sounding() || quick::hidden() {
        return;
    }
    if repaint {
        blink();
    }
    // Only the Live tab shows it.
    if !tab_is("live") {
        return;
    }
    quick::live(|l| {
        l.set_last_meter(at);
        l.set_meter_frames(l.meter_frames().unwrap_or(0.0) + 1.0);
    });
    if repaint {
        // With the input gain, as in the web app.
        let peak = f64::from(sound::scopes()[0].input());
        show_level(if peak > 1e-6 { 20.0 * peak.log10() + gain_db() } else { -96.0 });
    }
}

pub fn meter_fps() -> i32 {
    FPS.get()
}

fn effective_fps() -> i32 {
    let (p, battery) = (prefs(), live().get("battery"));
    // Smooth unless chosen otherwise: above 15 a second the window server does the moving (`engine::tick`).
    let raw = p.get("meterFps").opt().map_or("60".into(), |v| js_string(&v.0));
    rules::effective_meter_fps(&raw, p.bool("powerSaver"), if battery.truthy() { battery.bool("charging") as i32 } else { -1 })
}

/// Whether the Mac runs on its battery, as macOS says it now.
pub fn look_at_power() {
    thread_local!(static LOOKED: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) });
    if now() - LOOKED.get() < 9500.0 {
        return;
    }
    LOOKED.set(now());
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        /// Seconds; -1: not known yet, -2: without end, on mains power or without a battery.
        fn IOPSGetTimeRemainingEstimate() -> f64;
    }
    // SAFETY: only asks.
    let mains = unsafe { IOPSGetTimeRemainingEstimate() } == -2.0;
    let known = live().get("battery");
    if !known.truthy() || known.bool("charging") != mains {
        live().set("battery", obj! { "charging" => mains });
        apply_fps();
    }
}

fn apply_fps() {
    FPS.set(effective_fps());
    win().set("__liveMeterFps", FPS.get());
}

async fn sync_wake_lock() {
    let want = prefs().bool("keepAwake") && active();
    let held = live().get("wakeLock");
    if want && !held.truthy() {
        match win().at("navigator.wakeLock").ask("request", args!["screen"]).await {
            Ok(lock) => set("wakeLock", lock),
            Err(e) => toast(&format!("The screen cannot be kept awake: {}", message(&e)), "warn"),
        }
    } else if !want && held.truthy() {
        set("wakeLock", NULL);
        let _ = held.ask("release", &[]).await;
    }
}

/// Live input was on when the app was left.
fn auto_start() {
    let saved = win().get("localStorage").call("getItem", args!["biriUiActiveTab"]).text();
    if sound::available() && rules::auto_start_allowed(prefs().bool("liveWasActive"), saved == "mushra", tab_is("mushra")) {
        // After the saved session is back.
        after(600, start);
    }
}

pub fn init_state() {
    win().set("liveRoutingState", from_value(&serde_json::json!({
        "active": false, "wantActive": false, "wedged": false, "recording": false, "stream": null, "inputLabel": "",
        "battery": null, "wakeLock": null, "meterFrames": 0, "meterFpsMeasured": 0, "lastFpsTs": 0, "lastFpsFrames": 0,
        "outputGainDb": 0.0, "muted": false,
    })));
}

fn refresh_details() {
    win().call("refreshLiveDetails", &[]);
}

fn show_routing() {
    let number = |key: &str| prefs().get(key).0.as_f64().unwrap_or(0.0);
    let db = number("inputGainDb").clamp(-24.0, 24.0);
    id("liveInputGainSlider").set("value", num_text(db));
    text_of("liveInputGainLabel", &format!("{} dB", signed(db, 1)));
    set("outputGainDb", number("liveOutputGainDb").clamp(-60.0, 12.0));
    set("muted", prefs().bool("liveMuted"));
    sync_live_volume();
}

fn init_routing() {
    show_routing();
    id("liveInputToggleBtn").on("click", |_| if is("wantActive") { stop() } else { start() });
    id("liveResetAudioBtn").on("click", |_| reset());
    id("liveInputRefreshBtn").on("click", |_| {
        sound::send(Event::Devices);
        toast("The output is followed by itself; it was looked up again.", "info");
    });
    id("liveInputGainSlider").on("input", |_| {
        let db = gain_db();
        text_of("liveInputGainLabel", &format!("{} dB", signed(db, 1)));
        save_prefs(&obj! { "inputGainDb" => db });
        engine::schedule();
    });
    id("liveLatencyHintSelect").on("change", |_| {
        persist::save_settings();
        sound::send(Event::Block(block()));
    });
    if sound::available() {
        // macOS decides these.
        for (name, title) in [
            ("liveInputSelect", "The sound of all other apps, by macOS's own capture"),
            ("liveOutputSelect", "Follows the output that is chosen in macOS"),
            ("liveCtxSampleRateSelect", "The output device's own rate is used (Audio MIDI Setup)"),
        ] {
            id(name).set("disabled", true);
            id(name).set("title", title);
        }
        id("liveLatencyHintSelect").set("title", "How much sound is handled at a time; applies at once");
        id("liveSuspendIdleCheck").set("disabled", true);
        text_of("liveOutputNote", "Output device");
        id("liveRoutingPanel").find("p").set("textContent", "Live input takes the sound of all other apps, plays it through your EQ and room, and mutes the original meanwhile. macOS asks once whether MyBRIR may do that. It follows the output device you choose in macOS, and gives it back while nothing plays.");
        show_devices(None);
    }
    show_status("Live input idle", false);
}

/// The same setting twice, once next to the spectrum.
const RATES: [&str; 2] = ["liveMeterRateSelect", "graphRateSelect"];

fn show_power() {
    let p = prefs();
    let shown = |key: &str, allowed: &[i32]| js_string(&p.get(key).0).parse().ok().filter(|v| allowed.contains(v));
    id("liveIrLatencySelect").set("value", shown("irLatency", &[0, 128, 256, 512, 1024]).map_or("preset".into(), |v| v.to_string()));
    id(RATES[0]).set("value", shown("meterFps", &[60, 30, 20, 15, 10, 5]).unwrap_or(60).to_string());
    id(RATES[1]).set("value", value_of(RATES[0]));
    id("livePowerSaverCheck").set("checked", p.bool("powerSaver"));
    id("liveKeepAwakeCheck").set("checked", p.bool("keepAwake"));
}

/// The preferences in the store are other ones now. Whether live input runs stays as it is.
pub fn read_again() {
    PREFS.set(None);
    show_routing();
    show_power();
    apply_fps();
    refresh_details();
    win().call("refreshLiveControlLabels", &[]);
    spawn(sync_wake_lock());
    engine::schedule();
}

fn init_power() {
    look_at_power();
    show_power();
    // Always so here: the device is given back while nothing plays.
    id("liveSuspendIdleCheck").set("checked", true);

    for name in RATES {
        id(name).on("change", move |_| {
            let value = value_of(name);
            for other in RATES {
                id(other).set("value", value.as_str());
            }
            save_prefs(&obj! { "meterFps" => value.parse::<i32>().unwrap_or(10) });
            apply_fps();
            refresh_details();
        });
    }
    id("livePowerSaverCheck").on("change", |_| {
        save_prefs(&obj! { "powerSaver" => checked("livePowerSaverCheck") });
        apply_fps();
        refresh_details();
    });
    id("liveIrLatencySelect").on("change", |_| {
        // null: as the preset says.
        save_prefs(&obj! { "irLatency" => value_of("liveIrLatencySelect").parse::<i32>().map_or(NULL, Into::into) });
        sound::send(Event::Block(block()));
        engine::schedule();
        refresh_details();
    });
    id("liveKeepAwakeCheck").on("change", |_| {
        save_prefs(&obj! { "keepAwake" => checked("liveKeepAwakeCheck") });
        spawn(sync_wake_lock());
    });
    doc().on("visibilitychange", |_| {
        if quick::hidden() {
            super::ash_synth::on_hidden();
            crate::spatial::on_hidden();
            crate::graph_render::on_hidden();
            crate::meters::on_hidden();
        } else {
            crate::graph_render::on_visible();
            engine::wake_meters();
        }
        engine::sync_meter_tap();
        engine::sync_fft_tap();
        crate::live_island::sync_timer();
    });

    // Hidden synced DSP/limiter controls in #uiHiddenStatus.
    for (button, original) in [("liveDspToggleBtn", "audioDspToggleBtn"), ("liveLimiterBtn", "audioLimiterBtn")] {
        id(button).on("click", move |_| {
            id(original).call("click", &[]);
            win().call("refreshLiveControlLabels", &[]);
        });
    }
    // Live output volume & mute are independent of player volume/mute.
    id("liveMuteBtn").on("click", |_| {
        let muted = !is("muted");
        set("muted", muted);
        save_prefs(&obj! { "liveMuted" => muted });
        sync_live_volume();
        win().call("refreshLiveControlLabels", &[]);
    });
    id("liveOutVolSlider").on("input", |_| {
        let db = parse_float(&value_of("liveOutVolSlider")).clamp(-60.0, 12.0);
        set("outputGainDb", db);
        set("muted", false);
        save_prefs(&obj! { "liveOutputGainDb" => db, "liveMuted" => false });
        sync_live_volume();
        win().call("refreshLiveControlLabels", &[]);
    });
    id("liveClipLed").on("click", |_| {
        id("audioClipLed").call("click", &[]);
        id("liveClipLed").set("className", "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold text-slate-400 shrink-0 transition cursor-pointer");
    });
    apply_fps();
}

/// Before the islands, which call these.
pub fn init() {
    init_routing();
    init_power();
    expose("setLiveRecording", |[on, ..]| {
        set("recording", on.truthy());
        sync_icon();
        DONE
    });
    expose("effectiveLiveMeterFps", |_| Ok(effective_fps().into()));
    expose("applyLiveMeterFps", |_| {
        apply_fps();
        DONE
    });
}

/// Once everything else is there.
pub fn begin() {
    show_latency();
    auto_start();
}
