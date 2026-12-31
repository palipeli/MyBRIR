//! The Live tab's readouts: latency, details, labels of the volume, once a second while they are
//! seen. What they show is in `window.audioEngine` and `window.liveRoutingState`, filled by
//! `app/engine.rs` and `app/live.rs`. The web app's device lists are not here: macOS's output is
//! followed.

use std::cell::RefCell;
use std::collections::HashMap;

use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Element, Window};

use crate::dom;

thread_local! {
    static DETAIL_CACHE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
    static LABEL_CACHE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

fn obj_get(o: &JsValue, key: &str) -> JsValue {
    dom::reflect_get(o, key)
}

fn obj_set(o: &JsValue, key: &str, val: &JsValue) {
    dom::reflect_set(o, key, val);
}

fn js_truthy(v: &JsValue) -> bool {
    if v.is_null() || v.is_undefined() {
        return false;
    }
    if let Some(b) = v.as_bool() {
        return b;
    }
    if let Some(n) = v.as_f64() {
        return n != 0.0 && !n.is_nan();
    }
    if let Some(s) = v.as_string() {
        return !s.is_empty();
    }
    true
}

fn js_num(v: &JsValue) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn js_str(v: &JsValue) -> String {
    v.as_string().unwrap_or_default()
}

fn bridge(window: &Window) -> JsValue {
    dom::reflect_get(&dom::window_js(window), "__peqBridge")
}

fn call_bridge(window: &Window, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let b = bridge(window);
    if b.is_null() || b.is_undefined() {
        return None;
    }
    dom::call_method(&b, name, args)
}

fn call_window(window: &Window, name: &str, args: &[JsValue]) -> Option<JsValue> {
    dom::call_method(&dom::window_js(window), name, args)
}

async fn await_value(v: JsValue) -> Option<JsValue> {
    match v.dyn_into::<js_sys::Promise>() {
        Ok(p) => JsFuture::from(p).await.ok(),
        Err(v) => Some(v),
    }
}

fn live_state(window: &Window) -> Option<JsValue> {
    let v = call_bridge(window, "getLiveState", &[])?;
    if v.is_null() || v.is_undefined() { None } else { Some(v) }
}

fn audio_engine(window: &Window) -> JsValue {
    call_bridge(window, "getAudioEngine", &[]).unwrap_or(JsValue::NULL)
}

fn el(doc: &web_sys::Document, id: &str) -> Option<Element> {
    dom::by_id(doc, id)
}

fn set_text(el: &Element, text: &str) {
    dom::set_text_in_place(el, text);
}

fn set_detail(window: &Window, id: &str, txt: &str) {
    let changed = DETAIL_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.get(id).map(|s| s.as_str()) == Some(txt) {
            false
        } else {
            c.insert(id.to_string(), txt.to_string());
            true
        }
    });
    if !changed {
        return;
    }
    if let Some(doc) = window.document() {
        if let Some(e) = el(&doc, id) {
            set_text(&e, txt);
        }
    }
}

fn set_label(window: &Window, id: &str, txt: &str) {
    if id.is_empty() {
        return;
    }
    let changed = LABEL_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.get(id).map(|s| s.as_str()) == Some(txt) {
            false
        } else {
            c.insert(id.to_string(), txt.to_string());
            true
        }
    });
    if !changed {
        return;
    }
    if let Some(doc) = window.document() {
        if let Some(e) = el(&doc, id) {
            set_text(&e, txt);
        }
    }
}

fn set_class(window: &Window, id: &str, cls: &str) {
    if id.is_empty() {
        return;
    }
    let changed = LABEL_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let key = format!("class:{id}");
        if c.get(&key).map(|s| s.as_str()) == Some(cls) {
            false
        } else {
            c.insert(key, cls.to_string());
            true
        }
    });
    if !changed {
        return;
    }
    if let Some(doc) = window.document() {
        if let Some(e) = el(&doc, id) {
            let ej = dom::js_value_of(&e);
            dom::reflect_set(&ej, "className", &JsValue::from_str(cls));
        }
    }
}

fn js_to_fixed(x: f64, digits: usize) -> String {
    if !x.is_finite() {
        return format!("{x}");
    }
    let scale = 10f64.powi(digits as i32);
    let rounded = (x * scale + 0.5).floor() / scale;
    format!("{rounded:.digits$}", digits = digits)
}

fn num_str(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn group_thousands(n: i64) -> String {
    let neg = n < 0;
    let mut digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    while digits.len() > 3 {
        let split = digits.len() - 3;
        out = format!("{},{}", &digits[..split], &digits[split..]);
        digits = out.replace(',', "");
        if digits.len() <= 3 {
            break;
        }
        // Re-group from the plain digit string.
        let plain = digits.clone();
        let mut grouped = String::new();
        let bytes = plain.as_bytes();
        for (i, b) in bytes.iter().enumerate() {
            if i > 0 && (plain.len() - i) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(*b as char);
        }
        out = grouped;
        break;
    }
    if out.is_empty() {
        out = n.unsigned_abs().to_string();
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

// ---------------------------------------------------------------------------
// Latency readout (updateLiveLatencyReadout).
// ---------------------------------------------------------------------------

fn refresh_latency(window: &Window) {
    let Some(doc) = window.document() else { return };
    let ae = audio_engine(window);
    let ctx = obj_get(&ae, "ctx");
    let has_ctx = !ctx.is_null() && !ctx.is_undefined();
    if let Some(readout) = el(&doc, "liveLatencyReadout") {
        if !has_ctx {
            set_text(&readout, "Context not created yet");
        } else {
            let base_ms = js_num(&obj_get(&ctx, "baseLatency"));
            let base_ms = if base_ms.is_nan() { 0.0 } else { base_ms * 1000.0 };
            let out_lat = obj_get(&ctx, "outputLatency");
            let (out_s, total_s) = if out_lat.is_null() || out_lat.is_undefined() {
                ("n/a".to_string(), "n/a".to_string())
            } else {
                let o = js_num(&out_lat) * 1000.0;
                (js_to_fixed(o, 1), js_to_fixed(base_ms + o, 1))
            };
            let quantum = match obj_get(&ctx, "renderQuantumSize").as_f64() {
                Some(q) if obj_get(&ctx, "renderQuantumSize").as_f64().is_some() => {
                    format!(" · q{}", num_str(q))
                }
                _ => String::new(),
            };
            let sr = obj_get(&ctx, "sampleRate").as_f64().unwrap_or(0.0);
            set_text(
                &readout,
                &format!(
                    "ctx {} Hz{quantum} · base {} ms · out {out_s} ms · ≈{total_s} ms",
                    num_str(sr),
                    js_to_fixed(base_ms, 1)
                ),
            );
        }
    }
    if let Some(note) = el(&doc, "liveCtxReloadNote") {
        let applied = obj_get(&ae, "ctxPrefsApplied");
        let mismatch = has_ctx
            && !applied.is_null()
            && !applied.is_undefined()
            && el(&doc, "liveCtxSampleRateSelect").is_some()
            && el(&doc, "liveLatencyHintSelect").is_some()
            && {
                let sr_v = el(&doc, "liveCtxSampleRateSelect")
                    .map(|e| dom::str_prop(&dom::js_value_of(&e), "value"))
                    .unwrap_or_default();
                let lh_v = el(&doc, "liveLatencyHintSelect")
                    .map(|e| dom::str_prop(&dom::js_value_of(&e), "value"))
                    .unwrap_or_default();
                let sr_int: Option<i64> = sr_v.trim().parse::<i64>().ok();
                sr_int != obj_get(&applied, "sampleRate").as_f64().map(|x| x as i64)
                    || lh_v != js_str(&obj_get(&applied, "latencyHint"))
            };
        let _ = note.class_list().toggle_with_force("hidden", !mismatch);
        if mismatch {
            set_text(
                &note,
                "Sample-rate/latency changes apply on reload (the audio context is created once).",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Details + labels (1 Hz, Live tab only via tick gate).
// ---------------------------------------------------------------------------

fn refresh_details(window: &Window) {
    let ae = audio_engine(window);
    let ctx = obj_get(&ae, "ctx");
    let has_ctx = !ctx.is_null() && !ctx.is_undefined();
    if !has_ctx {
        set_detail(window, "liveDetailCtx", "not created");
    } else {
        let out_lat = obj_get(&ctx, "outputLatency");
        let base_ms = js_num(&obj_get(&ctx, "baseLatency"));
        let base_ms = if base_ms.is_nan() { 0.0 } else { base_ms * 1000.0 };
        let total_s = if out_lat.is_null() || out_lat.is_undefined() {
            "n/a".to_string()
        } else {
            js_to_fixed(base_ms + js_num(&out_lat) * 1000.0, 1)
        };
        let mut extra = String::new();
        let ps = obj_get(&ctx, "playbackStats");
        if !ps.is_null() && !ps.is_undefined() {
            let frames = obj_get(&ps, "totalFramesCount");
            if !frames.is_null() && !frames.is_undefined() {
                if let Some(n) = frames.as_f64() {
                    extra = format!(" · {} fr", group_thousands(n as i64));
                }
            }
        }
        let sr = obj_get(&ctx, "sampleRate").as_f64().unwrap_or(0.0);
        set_detail(
            window,
            "liveDetailCtx",
            &format!(
                "{} · {} kHz · ≈{} ms{}",
                js_str(&obj_get(&ctx, "state")),
                js_to_fixed(sr / 1000.0, 1),
                total_s,
                extra
            ),
        );
    }
    let live = live_state(window);
    let sounding = has_ctx && js_str(&obj_get(&ctx, "state")) == "running";
    // The system's sound comes as stereo at the output's rate.
    let input = match &live {
        Some(l) if js_truthy(&obj_get(l, "active")) => {
            let label = js_str(&obj_get(l, "inputLabel"));
            if sounding { format!("{label} · {} Hz · 2ch", num_str(js_num(&obj_get(&ctx, "sampleRate")))) } else { format!("{label} · nothing plays") }
        }
        _ => "stopped".to_string(),
    };
    set_detail(window, "liveDetailInput", &input);
    // Output: the select names it.
    let output = window.document().and_then(|d| el(&d, "liveOutputSelect")).map(|s| js_str(&dom::reflect_get(&dom::js_value_of(&s), "textContent")));
    set_detail(window, "liveDetailOutput", &output.unwrap_or_default().trim().chars().take(44).collect::<String>());
    // DSP engine (compose optional Virtual Surround suffix before writing so the cache never thrashes).
    let ei = obj_get(&ae, "engineInfo");
    let mut engine_text = if ei.is_null() || ei.is_undefined() {
        "—".to_string()
    } else if js_str(&obj_get(&ei, "kind")) == "worklet" {
        let ctx_extra = if has_ctx {
            let b = js_num(&obj_get(&ctx, "baseLatency"));
            let b = if b.is_nan() { 0.0 } else { b };
            let o = obj_get(&ctx, "outputLatency");
            let o = if o.is_null() || o.is_undefined() { 0.0 } else { js_num(&o) };
            (b + o) * 1000.0
        } else {
            0.0
        };
        let lat_ms = js_num(&obj_get(&ei, "latencyMs"));
        let lat_ms = if lat_ms.is_nan() { 0.0 } else { lat_ms };
        let tot = lat_ms + ctx_extra;
        let lat_s = if js_truthy(&obj_get(&ei, "latencyMs")) {
            format!("{} ms", js_to_fixed(lat_ms, 1))
        } else {
            "0 ms".to_string()
        };
        let ir = obj_get(&ei, "irFrames");
        let ir_s = if js_truthy(&ir) {
            format!(" · IR {}", num_str(js_num(&ir)))
        } else {
            String::new()
        };
        format!(
            "briq {} ({}) · {} eff · lat {} · tot ~{} ms{}",
            js_str(&obj_get(&ei, "version")),
            js_str(&obj_get(&ei, "variant")),
            num_str(js_num(&obj_get(&ei, "effects"))),
            lat_s,
            js_to_fixed(tot, 1),
            ir_s
        )
    } else {
        let reason = obj_get(&ei, "reason");
        if js_truthy(&reason) {
            format!("error — {}", js_str(&reason))
        } else {
            "error".to_string()
        }
    };
    let upmix = call_bridge(window, "getStateValue", &[JsValue::from_str("upmix71")]).unwrap_or(JsValue::NULL);
    if !upmix.is_null() && js_truthy(&obj_get(&upmix, "enabled")) {
        let ub = call_window(window, "upmix71StageBackend", &[])
            .and_then(|v| v.as_string())
            .filter(|s| !s.is_empty());
        match &ub {
            Some(u) => engine_text.push_str(&format!(" · Virtual Surround exp ({u})")),
            None => engine_text.push_str(" · Virtual Surround exp"),
        }
    }
    set_detail(window, "liveDetailEngine", &engine_text);
    let block = obj_get(&ctx, "renderQuantumSize").as_f64().filter(|_| sounding);
    set_detail(window, "liveDetailGraph", &block.map_or("—".into(), |b| {
        format!("{} frames a call · change #{}", num_str(b), num_str(obj_get(&ae, "rebuildSeq").as_f64().unwrap_or(0.0)))
    }));
    // Heap.
    {
        let perf = dom::reflect_get(&dom::window_js(window), "performance");
        let mem = dom::reflect_get(&perf, "memory");
        if mem.is_undefined() || mem.is_null() {
            set_detail(window, "liveDetailHeap", "n/a");
        } else {
            let used = js_num(&obj_get(&mem, "usedJSHeapSize")) / 1048576.0;
            let lim = js_num(&obj_get(&mem, "jsHeapSizeLimit")) / 1048576.0;
            set_detail(
                window,
                "liveDetailHeap",
                &format!("{} / {} MB", js_to_fixed(used, 0), js_to_fixed(lim, 0)),
            );
        }
    }
    // Battery.
    let bat = live.as_ref().map(|ls| obj_get(ls, "battery")).unwrap_or(JsValue::NULL);
    if bat.is_null() || bat.is_undefined() {
        set_detail(window, "liveDetailBattery", "n/a");
    } else {
        let pct = js_round(js_num(&obj_get(&bat, "level")) * 100.0) as i64;
        let suffix = if js_truthy(&obj_get(&bat, "charging")) { " · charging" } else { " · discharging" };
        set_detail(window, "liveDetailBattery", &format!("{pct}%{suffix}"));
    }
    // Meter fps measured.
    let now = perf_now(window);
    if let Some(ls) = &live {
        let last_ts = obj_get(ls, "lastFpsTs").as_f64().unwrap_or(0.0);
        let frames = obj_get(ls, "meterFrames").as_f64().unwrap_or(0.0);
        if last_ts != 0.0 {
            let dt = (now - last_ts) / 1000.0;
            if dt >= 0.9 {
                let last_frames = obj_get(ls, "lastFpsFrames").as_f64().unwrap_or(0.0);
                let measured = ((frames - last_frames) / dt + 0.5).floor() as i64;
                obj_set(ls, "meterFpsMeasured", &JsValue::from_f64(measured as f64));
                obj_set(ls, "lastFpsTs", &JsValue::from_f64(now));
                obj_set(ls, "lastFpsFrames", &JsValue::from_f64(frames));
            }
        } else {
            obj_set(ls, "lastFpsTs", &JsValue::from_f64(now));
            obj_set(ls, "lastFpsFrames", &JsValue::from_f64(frames));
        }
        let target = call_window(window, "effectiveLiveMeterFps", &[])
            .and_then(|v| v.as_f64())
            .unwrap_or(30.0) as i64;
        let text = if js_truthy(&obj_get(ls, "active")) {
            let measured = obj_get(ls, "meterFpsMeasured").as_f64().unwrap_or(0.0) as i64;
            format!("{measured} fps (target {target})")
        } else {
            format!("target {target} fps")
        };
        set_detail(window, "liveDetailFps", &text);
    }
}

fn perf_now(window: &Window) -> f64 {
    let perf = dom::reflect_get(&dom::window_js(window), "performance");
    dom::call_method(&perf, "now", &[])
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

thread_local! {
    static LAST_LABELS: RefCell<Option<(bool, u64, bool, bool)>> = const { RefCell::new(None) };
}

fn refresh_labels(window: &Window) {
    let ae = audio_engine(window);
    let ls = live_state(window);
    let (muted, gain_db) = match &ls {
        Some(l) => (
            js_truthy(&obj_get(l, "muted")),
            obj_get(l, "outputGainDb").as_f64().unwrap_or(0.0),
        ),
        None => (false, 0.0),
    };
    let dsp = js_truthy(&obj_get(&ae, "dspActive"));
    let lim = js_truthy(&obj_get(&ae, "limiterEnabled"));
    let key = (muted, gain_db.to_bits(), dsp, lim);
    let same = LAST_LABELS.with(|c| {
        let mut c = c.borrow_mut();
        if *c == Some(key) {
            true
        } else {
            *c = Some(key);
            false
        }
    });
    if same {
        return;
    }
    set_label(
        window,
        "liveOutVolLabel",
        &if muted {
            "MUTE".to_string()
        } else {
            format!("{}{} dB", if gain_db >= 0.0 { "+" } else { "" }, js_to_fixed(gain_db, 1))
        },
    );
    if let Some(doc) = window.document() {
        if let Some(slider) = el(&doc, "liveOutVolSlider") {
            let active = doc.active_element().map(|e| dom::js_value_of(&e));
            let is_active = active
                .as_ref()
                .map(|a| a == &dom::js_value_of(&slider))
                .unwrap_or(false);
            if !is_active {
                let want = num_str(gain_db);
                if value_str(&slider) != want {
                    set_value(&slider, &want);
                }
            }
        }
    }
    set_label(window, "liveMuteBtn", if muted { "Unmute" } else { "Mute" });
    set_class(
        window,
        "liveMuteBtn",
        if muted {
            "lg-btn px-2.5 py-1 text-xs font-semibold lg-btn-rose"
        } else {
            "lg-btn px-2.5 py-1 text-xs font-semibold"
        },
    );
    set_label(
        window,
        "liveDspToggleLabel",
        if dsp { "DSP on" } else { "DSP bypassed" },
    );
    set_class(
        window,
        "liveDspToggleDot",
        &format!(
            "w-2 h-2 rounded-full {}",
            if dsp {
                "bg-emerald-300 shadow-[0_0_8px_rgba(110,231,183,0.9)]"
            } else {
                "bg-amber-300"
            }
        ),
    );
    set_class(
        window,
        "liveDspToggleBtn",
        &format!(
            "lg-btn px-3 py-1.5 text-xs font-semibold flex items-center gap-1.5 {}",
            if dsp { "lg-btn-emerald" } else { "lg-btn-amber" }
        ),
    );
    set_label(window, "liveLimiterBtn", if lim { "Limiter on" } else { "Limiter off" });
    let lim_cls = if lim {
        "lg-btn lg-btn-emerald px-3 py-1.5 text-xs font-mono"
    } else {
        "lg-btn px-3 py-1.5 text-xs font-mono text-slate-300"
    };
    set_class(window, "liveLimiterBtn", lim_cls);
}

fn value_str(el: &Element) -> String {
    dom::str_prop(&dom::js_value_of(el), "value")
}

fn set_value(el: &Element, v: &str) {
    dom::reflect_set(&dom::js_value_of(el), "value", &JsValue::from_str(v));
}

// ---------------------------------------------------------------------------
// 1 Hz tick: details and labels.
// ---------------------------------------------------------------------------

thread_local! {
    static TICK_TIMER: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    static TICK_CB: std::cell::RefCell<Option<Closure<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
    static TICK_WIN: std::cell::RefCell<Option<Window>> = const { std::cell::RefCell::new(None) };
}

/// Pause the 1 Hz background timer while hidden and the engine meter tick is already
/// running (at 500 ms); always run otherwise.
pub fn sync_timer() {
    let want = !(crate::app::quick::hidden() && crate::app::engine::is_ticking());
    let Some(window) = TICK_WIN.with_borrow(Clone::clone) else { return };
    if want {
        if TICK_TIMER.get().is_some() {
            return;
        }
        let func: Option<JsValue> = TICK_CB.with_borrow(|slot| {
            slot.as_ref().map(|cb| cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into())
        });
        if let Some(func) = func {
            let handle = dom::call_method(
                &dom::window_js(&window),
                "setInterval",
                &[func, JsValue::from(1000u32)],
            )
            .and_then(|v| v.as_f64())
            .map(|v| v as i32);
            TICK_TIMER.set(handle);
        }
    } else if let Some(handle) = TICK_TIMER.take() {
        window.clear_interval_with_handle(handle);
    }
}

fn tick(window: &Window) {
    thread_local! {
        static EVEN_TICK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    let hidden = crate::app::quick::hidden();
    if !hidden {
        crate::app::undo::poll_tick();
        let even = EVEN_TICK.with(|c| {
            let next = !c.get();
            c.set(next);
            next
        });
        if even {
            crate::app::surround::tick_2s();
        }
    }
    let active = crate::app::quick::live(|l| l.active()).unwrap_or(false);
    let playing_file = crate::app::quick::file_playing();
    let playing_spatial = crate::app::quick::spatial_playing();
    if hidden && !active && !playing_file && !playing_spatial {
        return;
    }
    if !hidden && crate::layout::tab_is("live") {
        refresh_details(window);
        refresh_labels(window);
    }
}

fn reg(window: &Window, name: &str, f: JsValue) {
    dom::reflect_set(&dom::window_js(window), name, &f);
}

pub fn init(window: &Window) -> bool {
    let b = bridge(window);
    if b.is_null() || b.is_undefined() {
        return false;
    }
    if live_state(window).is_none() {
        return false;
    }
    // window.updateLiveLatencyReadout / refreshLiveDetails / refreshLiveControlLabels
    for name in ["updateLiveLatencyReadout", "refreshLiveDetails", "refreshLiveControlLabels"] {
        let w = window.clone();
        let which = name.to_string();
        let cb = Closure::wrap(Box::new(move || {
            match which.as_str() {
                "updateLiveLatencyReadout" => refresh_latency(&w),
                "refreshLiveDetails" => refresh_details(&w),
                _ => refresh_labels(&w),
            }
            JsValue::UNDEFINED
        }) as Box<dyn FnMut() -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, name, v);
        cb.forget();
    }
    // 1 s tick (managed by `sync_timer()` so hidden active audio runs one timer only).
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move || {
            tick(&w);
        }) as Box<dyn FnMut()>);
        TICK_CB.set(Some(cb));
        TICK_WIN.set(Some(window.clone()));
        sync_timer();
    }
    // Battery wiring (charging/level -> meter fps + details).
    {
        let nav = dom::reflect_get(&dom::window_js(window), "navigator");
        if dom::reflect_get(&nav, "getBattery").is_function() {
            let w = window.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let nav = dom::reflect_get(&dom::window_js(&w), "navigator");
                let Some(v) = dom::call_method(&nav, "getBattery", &[]) else {
                    return;
                };
                let Some(battery) = await_value(v).await else { return };
                if let Some(ls) = live_state(&w) {
                    obj_set(&ls, "battery", &battery);
                }
                let bw = w.clone();
                let bb = battery.clone();
                dom::on_simple(&bb, "chargingchange", move || {
                    let _ = call_window(&bw, "applyLiveMeterFps", &[]);
                    refresh_details(&bw);
                });
                let bw2 = w.clone();
                dom::on_simple(&bb, "levelchange", move || {
                    let _ = call_window(&bw2, "applyLiveMeterFps", &[]);
                    refresh_details(&bw2);
                });
            });
        }
    }
    // Initial population (JS parse-time calls are typeof-guarded).
    refresh_latency(window);
    dom::reflect_set(&dom::window_js(window), "__liveLatencyDirty", &JsValue::from_bool(false));
    true
}
