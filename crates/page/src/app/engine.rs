//! What the page knows of the sound: the settings on their way to the service (`sound.rs`), the
//! analysers the meters read, and the tick that drives all meters.
//!
//! `window.audioEngine` holds the switches, for the islands. Its `ctx` stands for the open output,
//! with the names of an AudioContext that the page reads.

use std::cell::{Cell, RefCell};

use app_core::live as rules;
use gloo_timers::callback::Timeout;
use mac_core::{chain, follow::{Event, Report, Status}, scope::Analyser, sound::Settings};

use wasm_bindgen::{closure::Closure, JsCast};

use super::{live, player, quick, sound};
use crate::{args, js::*, layout::tab_is, meters, obj, spectrum};

thread_local! {
    static REBUILD: Cell<Option<Timeout>> = const { Cell::new(None) };
    static TICK: Cell<Option<i32>> = const { Cell::new(None) };
    /// One callback for all ticks, not a new one for each.
    static TICK_CALL: Closure<dyn FnMut()> = Closure::wrap(Box::new(tick) as Box<dyn FnMut()>);
    static LISTENING: Cell<bool> = const { Cell::new(false) };
    static TICKING: Cell<bool> = const { Cell::new(false) };
    static METER: Cell<Meter> = const { Cell::new(Meter { was_playing: false, spectrum: false, last: 0.0, audible: 0.0, text: 0.0 }) };
}

#[derive(Clone, Copy)]
struct Meter {
    was_playing: bool,
    spectrum: bool,
    last: f64,
    audible: f64,
    text: f64,
}

pub fn audio_el() -> J {
    win().get("audioEl")
}

pub fn ctx() -> Option<J> {
    engine().get("ctx").opt()
}

pub fn file_playing() -> bool {
    quick::file_playing()
}

pub fn spatial_playing() -> bool {
    quick::spatial_playing()
}

fn playing() -> bool {
    live::sounding() || spatial_playing() || (file_playing() && quick::engine(|e| e.track_loaded()) == Some(true))
}

/// Ramp an AudioParam without a click. The live input's gains are in `sound::settings`; this is
/// for the players, which have no nodes here yet.
pub fn glide(node: &J, value: f64, seconds: f64) {
    if let (Some(ctx), true) = (ctx(), node.some()) {
        node.get("gain").call("setTargetAtTime", args![value, ctx.f64("currentTime"), seconds]);
    }
}

pub fn db_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

pub fn mm_ss(seconds: f64) -> String {
    let s = if seconds.is_finite() && seconds >= 0.0 { seconds as u64 } else { 0 };
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// For checks: the samples are kept whether a meter shows them or not.
pub fn listen(on: bool) {
    LISTENING.set(on);
    sync_scope();
}

/// The audio thread keeps samples only while somebody looks at them.
fn sync_scope() {
    let looked_at = LISTENING.get() || quick::engine(|e| e.fft_tap() || e.meter_tap()) == Some(true) || (tab_is("live") && live::sounding() && !quick::hidden());
    sound::scopes().iter().for_each(|s| s.watch(looked_at));
}

/// The spectrum is read only while the graph shows it.
pub fn sync_fft_tap() {
    let want = tab_is("analyze") && !quick::hidden() && quick::state(|s| s.curves().live_fft()) == Some(true);
    if quick::engine(|e| e.fft_tap() == want || e.ctx().is_none()) == Some(false) {
        engine().set("fftTapConnected", want);
    }
    sync_scope();
}

/// The levels are read only while something plays and meters are in view.
pub fn sync_meter_tap() {
    let want = !tab_is("mushra") && playing() && !quick::hidden();
    if quick::engine(|e| e.meter_tap() == want || e.ctx().is_none()) == Some(false) {
        engine().set("meterTapConnected", want);
    }
    sync_scope();
}

/// Limiter on or off.
pub fn wire_output() {
    schedule();
}

/// The effects on or off; the service fades.
pub fn fade_dsp(_on: bool) {
    schedule();
}

/// With the names of an AnalyserNode: the last samples of a side, or the spectrum of both.
fn analyser(ctx: &J, size: usize, side: Option<usize>) -> J {
    let a = obj! { "fftSize" => size as u32, "smoothingTimeConstant" => 0.8, "context" => ctx };
    a.set("getFloatTimeDomainData", function(move |[to, ..]| {
        let mut x = vec![0.0; to.len()];
        sound::last(side.unwrap_or(0), &mut x);
        to.call("set", args![js_sys::Float32Array::from(x.as_slice())]);
        DONE
    }));
    if side.is_none() {
        let (reader, this) = (RefCell::new(None), a.clone());
        a.set("getFloatFrequencyData", function(move |[to, ..]| {
            let mut x = vec![0.0; to.len()];
            // Made with the first look: 0.2 MB.
            reader.borrow_mut().get_or_insert_with(|| Analyser::new(sound::scopes().to_vec(), size)).read(this.f64("smoothingTimeConstant") as f32, &mut x);
            to.call("set", args![js_sys::Float32Array::from(x.as_slice())]);
            DONE
        }));
    }
    a
}

/// Before anything has played nobody knows the output's rate.
const USUAL_RATE: f64 = 48000.0;

/// The context, made on first use. It touches no audio device.
pub fn ensure() -> R {
    if let Some(ctx) = ctx() {
        return Ok(ctx);
    }
    let e = engine();
    let ctx = obj! { "state" => "suspended", "sampleRate" => USUAL_RATE, "sinkId" => "", "currentTime" => 0.0 };
    for name in ["resume", "suspend"] {
        ctx.set(name, function(|_| DONE));
    }
    ctx.set("decodeAudioData", function(|[bytes, ..]| player::decoded(&bytes).map(Into::into)));
    e.set("ctx", &ctx);
    for (name, size, side) in [("analyserL", 512, Some(0)), ("analyserR", 512, Some(1)), ("fftAnalyser", 8192, None)] {
        e.set(name, analyser(&ctx, size, side));
    }
    show_rate(USUAL_RATE);
    wake_meters();
    apply();
    Ok(ctx)
}

fn show_rate(rate: f64) {
    text_of("audioCtxRateBadge", &format!("AudioCtx: {} kHz", fix(rate / 1000.0, 1)));
}

/// What a service says: of the live input, or of the tracks while that is silent.
pub fn plays(r: &Report) {
    let output = match &r.status {
        Status::Playing { rate, .. } => Some(*rate),
        _ => None,
    };
    output_is(output.zip(r.facts).map(|(rate, f)| (rate, f.block, f.delay)));
    engine().set("engineInfo", match (&r.status, &r.facts) {
        (Status::Error(e), _) => obj! { "kind" => "error", "version" => "briq 1.0.0", "reason" => e.as_str() },
        (_, Some(f)) => obj! {
            "kind" => "worklet", "version" => "1.0.0", "variant" => "NEON", "latencyMs" => 0.0,
            "effects" => f.effects as u32, "irFrames" => f.room as u32,
        },
        _ => NULL,
    });
}

/// The open output. `delay`: milliseconds before and after our own part.
fn output_is(open: Option<(f64, usize, [f32; 2])>) {
    let Some(ctx) = ctx() else { return };
    ctx.set("state", if open.is_some() { "running" } else { "suspended" });
    let Some((rate, block, [before, after])) = open else { return };
    if ctx.f64("sampleRate") != rate {
        ctx.set("sampleRate", rate);
        show_rate(rate);
        spectrum::reset();
    }
    ctx.set("renderQuantumSize", block as u32);
    ctx.set("baseLatency", before as f64 / 1000.0);
    ctx.set("outputLatency", after as f64 / 1000.0);
}

fn show_summary(text: &str) {
    text_of("audioDspChainSummary", text);
    text_of("liveDspChainSummary", text);
}

fn summary(s: &Settings) -> String {
    match chain::chain(&s.preset, s.brir.is_some(), &s.apo, s.options) {
        Some(c) => format!("Live DSP [briq]: {} effects", c.stages.len()),
        None => "DSP error (briq): the preset has an effect that cannot be played".into(),
    }
}

/// Tell the service what is to be heard now.
pub fn apply() {
    let Some(_) = ctx() else { return };
    let e = engine();
    e.set("rebuildSeq", e.f64_or("rebuildSeq", 0.0) + 1.0);
    let sound::Heard { live, tracks, spatial } = sound::settings();
    show_summary(&summary(&live));
    sound::send(Event::Settings(Box::new(live)));
    player::apply(tracks);
    crate::spatial::apply(spatial);
}

/// As `apply`, for callers that wait in the web app.
pub async fn rebuild() {
    REBUILD.set(None);
    apply();
}

/// Apply soon; once for a burst of changes. Unlike the web app, more changes do not put it off:
/// what is dragged is heard on the way.
pub fn schedule() {
    if ctx().is_none() {
        return;
    }
    let running = REBUILD.take();
    REBUILD.set(running.or_else(|| Some(Timeout::new(45, || {
        REBUILD.set(None);
        apply();
    }))));
}

/// For sound that is binaural already (surround, spatial player): not here yet.
pub async fn sync_binaural() {}

/// As above: there is one chain.
pub fn set_main_connected(_connected: bool) {}

fn stop_tick() {
    if let (Some(timer), Some(w)) = (TICK.take(), web_sys::window()) {
        w.clear_timeout_with_handle(timer);
    }
}

fn next_tick(ms: i32) {
    stop_tick();
    TICK_CALL.with(|f| {
        let timer = web_sys::window().and_then(|w| w.set_timeout_with_callback_and_timeout_and_arguments_0(f.as_ref().unchecked_ref(), ms).ok());
        TICK.set(timer);
    });
}

pub fn is_ticking() -> bool {
    TICKING.get()
}

pub fn wake_meters() {
    if ctx().is_some() && !TICKING.replace(true) {
        METER.set(Meter { was_playing: false, audible: now(), ..METER.get() });
        crate::live_island::sync_timer();
        next_tick(0);
    }
}

const CLIPPED: &str = "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold bg-rose-500/40 border-rose-300/60 text-rose-100 shrink-0 transition";

/// One meter frame. All readouts and the Live icon change in the same page redraw,
/// texts five times a second. Stops when nothing plays; `wake_meters` starts it.
fn tick() {
    TICK.set(None);
    let at = now();
    let has_ctx = quick::engine(|e| {
        if e.ctx().is_none() {
            return false;
        }
        e.set_last_meter(at);
        true
    }) == Some(true);
    if !has_ctx {
        TICKING.set(false);
        crate::live_island::sync_timer();
        return;
    }
    let mut m = METER.get();
    let (playing, hidden) = (playing(), quick::hidden());
    let repaint = at - m.text >= 190.0 || !playing;
    if repaint {
        m.text = at;
    }
    // Before they are read.
    sync_fft_tap();
    sync_meter_tap();
    // Once more after the end, for the resting state. Skip fetching analyser handles when hidden.
    if (playing || m.was_playing) && !hidden {
        m.was_playing = playing;
        let (left, right) = quick::engine(|e| (e.left(), e.right())).unwrap_or((None, None));
        let peak = meters::draw([left.as_ref(), right.as_ref()], !tab_is("mushra"), repaint);
        if peak > 3.2e-5 {
            m.audible = at;
        }
        if peak >= 0.99 && quick::engine(|e| e.clipped()) == Some(false) {
            engine().set("clipped", true);
            id("audioClipLed").set("className", CLIPPED);
            id("liveClipLed").set("className", format!("{CLIPPED} cursor-pointer"));
        }
    }
    meters::turn_icon(hidden);
    live::meter_tick(at, repaint);
    if spatial_playing() {
        crate::spatial::tick();
    }
    // It fades out after playback. Only fetch the FFT analyser handle when drawing or fading.
    let show = !hidden && quick::engine(|e| e.fft_tap()) == Some(true) || (!playing && m.spectrum);
    if show || m.spectrum {
        let fft = if show { quick::engine(|e| e.fft()).flatten() } else { None };
        m.spectrum = spectrum::draw(fft.as_ref(), playing, (at - m.last).min(200.0));
    }
    m.last = at;
    METER.set(m);
    if !playing && !m.was_playing && !m.spectrum {
        TICKING.set(false);
        crate::live_island::sync_timer();
        return;
    }
    let background = hidden || !quick::focused();
    let gap = rules::meter_gap_ms(live::meter_fps(), background, playing && at - m.audible > 2000.0);
    next_tick(gap.max(1.0) as i32);
}

pub fn init_state() {
    let w = win();
    let e = J::object();
    for name in ["ctx", "activeBranch", "binauralBranch", "engineInfo", "fftAnalyser", "limiterNode", "brirBufferCache", "objectUrl"] {
        e.set(name, NULL);
    }
    for name in ["limiterEnabled", "muted", "clipped", "trackLoaded", "meterTapConnected", "fftTapConnected", "isScrubbing"] {
        e.set(name, false);
    }
    e.set("dspActive", true);
    e.set("outputGainDb", 0.0);
    e.set("brirBufferCacheKey", "");
    e.set("tracks", js_sys::Array::new());
    e.set("activeTrackIdx", -1);
    e.set("rebuildSeq", 0);
    w.set("audioEngine", e);
    w.set("audioEl", id("dspAudioElement"));
}

pub fn init() {
    let plain: [(&str, fn()); 5] = [
        ("syncFftTap", sync_fft_tap),
        ("syncMeterTap", sync_meter_tap),
        ("wireOutputStage", wire_output),
        ("scheduleAudioDspUpdate", schedule),
        ("wakeAudioMeterLoop", wake_meters),
    ];
    for (name, f) in plain {
        expose(name, move |_| {
            f();
            DONE
        });
    }
    expose("ensureAudioContextInitialized", |_| ensure().map(Into::into));
    expose_async("rebuildAudioDspChain", |_| async {
        rebuild().await;
        DONE
    });
    expose_async("syncBinauralChain", |_| async {
        sync_binaural().await;
        DONE
    });
}
