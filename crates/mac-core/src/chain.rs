//! The preset's stages, the BRIR and the Equalizer APO overlay as a briq chain
//! (`briq::compiler`). The same rules as the page's (`chain` in ui-core `src/app/briq.rs`): change
//! both together.

use serde_json::{json, Value};

pub const LATENCIES: [i64; 5] = [0, 128, 256, 512, 1024];

/// The IR Reverb stage's parameters, clamped as EffeTune does.
#[derive(Clone, Debug, PartialEq)]
pub struct IrStage {
    pub dw: f64,
    pub de: bool,
    pub dl: f64,
    pub pd: f64,
    pub cm: String,
    pub lt: Value,
    pub shape: Shape,
}

/// What changes the prepared impulse response.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shape {
    pub dc: bool,
    pub co: f64,
    pub dt: f64,
    pub tr: f64,
}

impl Default for Shape {
    fn default() -> Shape {
        Shape { dc: false, co: 0.0, dt: 100.0, tr: 100.0 }
    }
}

/// `None` when no IR Reverb stage is on, by itself or by its section.
pub fn ir_stage(preset: &Value) -> Option<IrStage> {
    let mut section_on = true;
    let stage = preset["pipeline"].as_array()?.iter().find(|s| {
        if s["name"] == "Section" {
            section_on = s.get("enabled") != Some(&Value::Bool(false));
        }
        s["name"] == "IR Reverb"
    })?;
    if !section_on || !truthy(stage.get("enabled")) {
        return None;
    }
    let p = &stage["parameters"];
    let clamped = |key: &str, default: f64, lo: f64, hi: f64| p[key].as_f64().map_or(default, |v| v.clamp(lo, hi));
    Some(IrStage {
        cm: p["cm"].as_str().unwrap_or("auto").into(),
        lt: p["lt"].clone(),
        dw: clamped("dw", -15.0, -96.0, 12.0),
        de: p["de"].as_bool().unwrap_or(true),
        dl: clamped("dl", 0.0, -96.0, 12.0),
        pd: clamped("pd", 0.0, 0.0, 500.0),
        shape: Shape {
            dc: truthy(p.get("dc")),
            co: clamped("co", 0.0, -20.0, 50.0),
            dt: clamped("dt", 100.0, 10.0, 400.0),
            tr: clamped("tr", 100.0, 1.0, 100.0),
        },
    })
}

/// A setting of the convolver's block, in frames, if it is one of the possible ones.
pub fn latency_of(v: &Value) -> Option<i64> {
    let v = v.as_f64().or_else(|| v.as_str()?.parse().ok())? as i64;
    LATENCIES.contains(&v).then_some(v)
}

/// Convolver block in frames: the app's setting, else the preset's.
pub fn latency(setting: Option<i64>, stage: Option<&Value>) -> i64 {
    setting.or_else(|| latency_of(stage?)).unwrap_or(256)
}

/// Settings of the app that the chain depends on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Options {
    /// Convolver block; `None`: the preset's.
    pub latency: Option<i64>,
    /// Share of the BRIR for a preset without an IR Reverb stage.
    pub wet_percent: f64,
}

impl Default for Options {
    fn default() -> Options {
        Options { latency: None, wet_percent: 100.0 }
    }
}

fn num(v: Option<&Value>, default: f64) -> f64 {
    let n = match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        Some(Value::Bool(b)) => *b as u8 as f64,
        _ => 0.0,
    };
    if n == 0.0 || n.is_nan() { default } else { n }
}

/// The value, or the default only if there is none.
fn given(v: Option<&Value>, default: f64) -> f64 {
    if matches!(v, None | Some(Value::Null)) { default } else { num(v, 0.0) }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn filter_name(kind: &str) -> &str {
    match kind {
        "ls" => "lowShelf",
        "hs" => "highShelf",
        "lp" => "lowPass",
        "hp" => "highPass",
        "bp" => "bandPass",
        "nt" | "no" | "notch" => "notch",
        "ap" => "allPass",
        _ => "peaking",
    }
}

#[derive(Default)]
struct Bands([Vec<Value>; 5]);

impl Bands {
    fn push(&mut self, f: f64, gain: f64, q: f64, kind: &str, on: bool) {
        for (list, v) in self.0.iter_mut().zip([json!(f), json!(gain), json!(q), json!(filter_name(kind)), json!(on)]) {
            list.push(v);
        }
    }

    fn stage(mut self, id: String, channel: &str, master: f64) -> Value {
        while self.0[0].len() < 15 {
            self.push(1000.0, 0.0, 1.0, "pk", false);
        }
        let [frequencies, gains, q, types, on] = self.0;
        json!({ "id": id, "type": "FifteenBandPEQ", "channel": channel, "parameters": {
            "frequencies": frequencies, "gains": gains, "qValues": q, "filterTypes": types, "enabledBands": on, "masterGain": master,
        } })
    }
}

/// The Equalizer APO overlay, at the end of the chain. Filters without any gain
/// are left out, except those that need none.
fn append_apo(chain: &mut Vec<Value>, apo: &Value) {
    if !truthy(apo.get("enabled")) {
        return;
    }
    let mut n = 0;
    let mut id = || {
        n += 1;
        format!("apo{}", n - 1)
    };
    let preamp = num(apo.get("preampDb"), 0.0);
    if preamp.abs() > 1e-5 {
        chain.push(json!({ "id": id(), "type": "Volume", "channel": "all", "parameters": { "volume": preamp } }));
    }
    let kind = |f: &Value| f["type"].as_str().filter(|t| !t.is_empty()).unwrap_or("pk").to_lowercase();
    let active: Vec<&Value> = apo["filters"].as_array().into_iter().flatten()
        .filter(|f| truthy(f.get("enabled")))
        .filter(|f| app_core::parsers::is_non_gain_type(&kind(f)) || num(f.get("gainDb"), 0.0).abs() >= 1e-5)
        .collect();
    for channel in ["all", "left", "right"] {
        let list: Vec<&&Value> = active.iter().filter(|f| channel == match f["channel"].as_str() { Some("L") => "left", Some("R") => "right", _ => "all" }).collect();
        for part in list.chunks(15) {
            let mut bands = Bands::default();
            for f in part {
                bands.push(num(f.get("f0"), 1000.0).max(1.0), num(f.get("gainDb"), 0.0), num(f.get("q"), 1.0), &kind(f), true);
            }
            chain.push(bands.stage(id(), channel, 0.0));
        }
    }
}

pub struct Chain {
    pub stages: Vec<Value>,
    pub has_ir: bool,
}

/// The preset as a briq chain; `None` if it has a stage briq cannot play. Meters
/// are left out. Without a preset the chain is empty, and a BRIR is still applied.
pub fn chain(preset: &Value, has_brir: bool, apo: &Value, options: Options) -> Option<Chain> {
    let mut stages = Vec::new();
    let (mut section_on, mut has_ir, mut any_ir_stage) = (true, false, false);
    let ir = ir_stage(preset);
    for (i, stage) in preset["pipeline"].as_array().into_iter().flatten().enumerate() {
        let name = stage["name"].as_str().unwrap_or("");
        any_ir_stage |= name == "IR Reverb";
        if name == "Section" {
            section_on = stage.get("enabled") != Some(&Value::Bool(false));
            continue;
        }
        if !truthy(stage.get("enabled")) || !section_on || matches!(name, "Level Meter" | "Spectrum Analyzer") {
            continue;
        }
        let p = |key: &str| stage["parameters"].get(key);
        let channel = match stage["channel"].as_str() { Some("L") => "left", Some("R") => "right", _ => "all" };
        let id = format!("s{i}");
        let (kind, parameters) = match name {
            "Volume" => ("Volume", json!({ "volume": num(p("vl"), 0.0) })),
            "IR Reverb" => {
                let Some(ir) = ir.as_ref().filter(|_| has_brir) else { continue };
                let mode = if ["automatic", "mono", "independent", "trueStereo"].contains(&ir.cm.as_str()) { ir.cm.as_str() } else { "automatic" };
                has_ir = true;
                stages.push(reverb(id, channel, mode, latency(options.latency, Some(&ir.lt)), ir.dw, ir.de, ir.dl, ir.pd));
                continue;
            }
            "Tilt EQ" => ("TiltEQ", json!({ "pivotFrequency": num(p("f0"), 1000.0).max(1.0), "slope": num(p("sl"), 0.0) })),
            "Stereo Blend" => ("StereoBlend", json!({ "stereo": given(p("stereo"), 1.0) * 100.0 })),
            "Crossfeed Filter" => ("CrossfeedFilter", json!({ "level": given(p("lv"), -7.8), "delay": given(p("dl"), 0.3), "lowPassFrequency": given(p("lf"), 634.0) })),
            "Time Alignment" => ("TimeAlignment", json!({ "delay": num(p("dl"), 0.0) })),
            "Polarity Inversion" => ("PolarityInversion", json!({})),
            "Mute" => ("Mute", json!({})),
            "MS Matrix" => ("MSMatrix", json!({ "mode": num(p("md"), 0.0), "midGain": num(p("mg"), 0.0), "sideGain": num(p("sg"), 0.0), "swap": truthy(p("sw")) })),
            "Stereo Balance" => ("StereoBalance", json!({ "balance": num(p("bl"), 0.0) })),
            "15Band PEQ" | "PEQ" => {
                let mut bands = Bands::default();
                for b in 0..15 {
                    let q = |key: &str| p(&format!("{key}{b}"));
                    let kind = q("t").and_then(Value::as_str).unwrap_or("pk").to_lowercase();
                    bands.push(num(q("f"), 1000.0), num(q("g"), 0.0), num(q("q"), 1.0), &kind, truthy(q("e")));
                }
                stages.push(bands.stage(id, channel, num(p("mg"), 0.0)));
                continue;
            }
            _ => return None,
        };
        stages.push(json!({ "id": id, "type": kind, "channel": channel, "parameters": parameters }));
    }
    // A stage that is off keeps the BRIR out; without any stage it is applied.
    if has_brir && !any_ir_stage {
        let wet = (options.wet_percent / 100.0).clamp(0.0, 1.0);
        let db = |x: f64| if x > 1e-6 { 20.0 * x.log10() } else { -96.0 };
        stages.push(reverb("implicit-brir".into(), "all", "automatic", latency(options.latency, None), db(wet), 1.0 - wet > 1e-6, db(1.0 - wet), 0.0));
        has_ir = true;
    }
    append_apo(&mut stages, apo);
    Some(Chain { stages, has_ir })
}

#[allow(clippy::too_many_arguments)]
fn reverb(id: String, channel: &str, mode: &str, latency: i64, wet: f64, dry_on: bool, dry: f64, pre_delay: f64) -> Value {
    json!({ "id": id, "type": "IRReverb", "channel": channel, "assets": { "impulseResponse": "app-brir" }, "parameters": {
        "channelMode": mode, "latency": latency, "convolutionRate": "full", // the IR is at the context's rate
        "wetLevel": wet, "dryEnabled": dry_on, "dryLevel": dry, "preDelay": pre_delay,
    } })
}

/// A whole chain as one impulse response, with its input: nothing dry, nothing scaled.
pub fn folded(both_ways: bool, latency: i64) -> Vec<Value> {
    vec![reverb("folded".into(), "all", if both_ways { "trueStereo" } else { "independent" }, latency, 0.0, false, 0.0, 0.0)]
}

/// What a running node cannot take over.
pub fn needs_rebuild(a: &Value, b: &Value) -> bool {
    ["id", "type", "channel", "assets"].iter().any(|k| a[k] != b[k])
        || (a["type"] == "IRReverb" && ["channelMode", "latency", "convolutionRate"].iter().any(|k| a["parameters"][k] != b["parameters"][k]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset() -> Value {
        json!({ "pipeline": [
            { "name": "Volume", "enabled": true, "parameters": { "vl": -5 } },
            { "name": "Section", "enabled": true },
            { "name": "IR Reverb", "enabled": true, "parameters": { "dw": 99, "de": false, "lt": "256" } },
            { "name": "Section", "enabled": false },
            { "name": "Tilt EQ", "enabled": true, "parameters": {} },
        ] })
    }

    #[test]
    fn stages_follow_their_sections() {
        let kinds = |c: Option<Chain>| c.unwrap().stages.iter().map(|s| s["type"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let mut p = preset();
        assert_eq!(kinds(chain(&p, true, &Value::Null, Options::default())), ["Volume", "IRReverb"]);
        assert_eq!(kinds(chain(&p, false, &Value::Null, Options::default())), ["Volume"]);
        let ir = ir_stage(&p).unwrap();
        assert_eq!((ir.dw, ir.de, latency(None, Some(&ir.lt)), latency(Some(512), Some(&ir.lt))), (12.0, false, 256, 512));
        // Its section off: no BRIR at all, not the one for presets without the stage.
        p["pipeline"][1]["enabled"] = json!(false);
        assert!(ir_stage(&p).is_none());
        assert_eq!(kinds(chain(&p, true, &Value::Null, Options::default())), ["Volume"]);
        assert_eq!(kinds(chain(&json!({}), true, &Value::Null, Options::default())), ["IRReverb"]);
        p["pipeline"][0]["name"] = json!("Something new");
        p["pipeline"][0]["enabled"] = json!(true);
        assert!(chain(&json!({ "pipeline": [{ "name": "Something new", "enabled": true }] }), false, &Value::Null, Options::default()).is_none());
    }

    #[test]
    fn only_parameters_can_be_patched() {
        let of = |p: &Value| chain(p, true, &Value::Null, Options::default()).unwrap().stages;
        let (a, mut p) = (of(&preset()), preset());
        p["pipeline"][0]["parameters"]["vl"] = json!(-9);
        p["pipeline"][2]["parameters"]["dw"] = json!(-3);
        assert!(!a.iter().zip(&of(&p)).any(|(a, b)| needs_rebuild(a, b)));
        p["pipeline"][2]["parameters"]["lt"] = json!(0);
        assert!(a.iter().zip(&of(&p)).any(|(a, b)| needs_rebuild(a, b)));
    }
}
