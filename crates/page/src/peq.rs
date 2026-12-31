//! The EQ's filters: their types, limits and shapes on the graph.

pub const DEFAULT_15_BAND_FREQS: [f64; 15] = [
    25.0, 40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0,
    10000.0, 16000.0,
];

pub const FILTER_TYPES: [(&str, &str); 8] = [
    ("pk", "PK (Bell)"),
    ("ls", "LS (LowShelf)"),
    ("hs", "HS (HighShelf)"),
    ("lp", "LP (LowPass)"),
    ("hp", "HP (HighPass)"),
    ("bp", "BP (BandPass)"),
    ("no", "NO (Notch)"),
    ("ap", "AP (AllPass)"),
];

/// Graph node name and response shape per filter type: an SVG path in a
/// 20 x 14 box around 0,0, drawn as a boost (flipped for cuts).
pub const NODE_SHAPES: [(&str, &str, &str); 8] = [
    ("pk", "Peak", "M-10 5C-4 5-4-6 0-6C4-6 4 5 10 5"),
    ("ls", "Low shelf", "M-10-5H-5C1-5-1 5 5 5H10"),
    ("hs", "High shelf", "M-10 5H-5C1 5-1-5 5-5H10"),
    ("lp", "Low pass", "M-10-4H1C5-4 7 0 8 6"),
    ("hp", "High pass", "M10-4H-1C-5-4-7 0-8 6"),
    ("bp", "Band pass", "M-8 6C-7-2-4-5 0-5C4-5 7-2 8 6"),
    ("no", "Notch", "M-10-5H-5C-1-5-1 6 0 6C1 6 1-5 5-5H10"),
    ("ap", "All pass", "M-10 0C-7-8-4-8 0 0C4 8 7 8 10 0"),
];

const NON_GAIN: [&str; 6] = ["lp", "hp", "bp", "no", "notch", "ap"];

pub fn is_no_gain(t: &str) -> bool {
    NON_GAIN.contains(&t)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    pub enabled: bool,
    pub t: String,
    pub f: f64,
    pub g: f64,
    pub q: f64,
}

impl Band {
    pub fn new(f: f64) -> Band {
        Band { enabled: false, t: "pk".to_string(), f, g: 0.0, q: 1.0 }
    }
}

pub fn default_bands() -> Vec<Band> {
    DEFAULT_15_BAND_FREQS.iter().map(|&f| Band::new(f)).collect()
}

// JS Math.round is ties-toward-+inf: (x + 0.5).floor().
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// updatePeqBand clamps (finite guards applied by callers).
pub fn clamp_freq(v: f64) -> f64 {
    v.clamp(1.0, 24000.0)
}
pub fn clamp_gain(v: f64) -> f64 {
    v.clamp(-48.0, 48.0)
}
pub fn clamp_q(v: f64) -> f64 {
    v.clamp(0.05, 50.0)
}

/// stepPeqGain: gain rounded to 2dp, band enabled.
pub fn stepped_gain(current: f64, delta: f64) -> f64 {
    js_round((current + delta) * 100.0) / 100.0
}

pub fn fmt_freq(f: f64) -> String {
    if f.fract() == 0.0 {
        format!("{}", f as i64)
    } else {
        format!("{f:.1}")
    }
}
