//! BRIR generation: the web app's `ash-host` without a browser. A port of upstream
//! `generate_integrated_brir` and `export_brir`, at 44.1 kHz; the export rate only
//! resamples the result. All data come in with the job; nothing here loads or waits.

mod average;
mod crew;
mod gpu;
mod grid;
mod room;
mod synth;

use std::sync::Arc;

pub use grid::{needs_reference, GridOpts};
pub use synth::Generator;

pub type Result<T> = std::result::Result<T, String>;

/// Everything runs at this rate.
pub const FS: f64 = 44100.0;

/// Samples of a dataset: ours, or lent by whoever keeps them, for they can be many MB.
pub enum Samples {
    Own(Vec<f32>),
    Lent(*const f32, usize),
}

// SAFETY: only read; for lent ones `lent` asks for all that this needs.
unsafe impl Send for Samples {}
unsafe impl Sync for Samples {}

impl Samples {
    /// # Safety
    /// The samples stay where they are and as they are for as long as this lives.
    pub unsafe fn lent(at: *const f32, len: usize) -> Samples {
        Samples::Lent(at, len)
    }
}

impl From<Vec<f32>> for Samples {
    fn from(v: Vec<f32>) -> Samples {
        Samples::Own(v)
    }
}

impl std::ops::Deref for Samples {
    type Target = [f32];
    fn deref(&self) -> &[f32] {
        match self {
            Samples::Own(v) => v,
            // SAFETY: promised to `lent`.
            Samples::Lent(at, len) => unsafe { std::slice::from_raw_parts(*at, *len) },
        }
    }
}

/// Measured responses of a listener or a room, from a SOFA file or a precompiled grid.
pub struct Measured {
    pub fs: f64,
    /// Azimuth, elevation and distance of each measurement.
    pub positions: Vec<f64>,
    pub count: usize,
    pub ears: usize,
    pub len: usize,
    /// `[count][ears][len]`.
    pub ir: Samples,
}

/// A dataset, and a number that is another one for other data.
pub struct Tagged<T> {
    pub id: u64,
    pub data: T,
}

pub enum Room {
    /// Ear pairs of the ASH catalog, one per sector of azimuths.
    Sectors { fs: f64, pairs: Vec<Vec<Samples>> },
    /// An own true-stereo room: left speaker's ears, right speaker's ears.
    Channels { fs: f64, channels: Vec<Samples> },
    Measured(Measured),
}

/// The averaged reference `[elevations][azimuths][channels][len]` for sparse listeners.
pub struct Reference {
    pub dirs: [usize; 2],
    pub channels: usize,
    pub len: usize,
    pub values: Samples,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Speaker {
    pub azimuth: f64,
    pub elevation: f64,
    pub gain_db: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mirror {
    No,
    Left,
    Right,
}

/// What of the listener's common transfer function is kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DfMode {
    Calibrate,
    Retain,
    RetainLeveled,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    Enhanced,
    Simple,
    Parametric,
}

/// The low-frequency extension.
pub struct Sub {
    /// Its two ears' responses, one after the other.
    pub rows: Tagged<[Vec<f32>; 2]>,
    pub crossover: f64,
    pub order: u32,
    pub zero_phase: bool,
}

/// The settings of one generation, already within their limits.
pub struct Job {
    /// The data may be missing if `Generator::has_grid`.
    pub listener: Tagged<Option<Measured>>,
    pub grid: GridOpts,
    pub reference: Option<Reference>,
    pub room: Option<Tagged<Room>>,
    pub sub: Option<Sub>,
    /// Room target, driver ear, headphone roll-off, loudness.
    pub firs: [Option<Vec<f32>>; 4],
    pub n_fft: usize,
    pub fade_start_ms: f64,
    pub rt60_ms: f64,
    /// Delay of the room, in samples.
    pub delay: usize,
    pub speakers: [Speaker; 2],
    /// 0 to 2: how fine the grids of the calibration and of the peak search are.
    pub resolution: u32,
    pub mirror: Mirror,
    pub direct_gain_db: f64,
    /// The direct sound's factor, negative if its polarity is reversed.
    pub grid_scale: f64,
    pub tail_crop_db: f64,
    pub max_len: usize,
    pub df_mode: DfMode,
    pub method: Method,
    pub calib_hz: [f64; 2],
    pub calib_smooth: f64,
    pub calib_factor: f64,
    pub fir_len: usize,
    /// Biquads of a room target that has no FIR.
    pub biquads: Vec<f64>,
    pub export_fs: f64,
    /// Further directions to export, with their own gains.
    pub capture: Vec<Speaker>,
}

pub struct Output {
    /// Left speaker's ears, right speaker's ears.
    pub channels: [Vec<f32>; 4],
    pub pairs: Vec<[Vec<f32>; 2]>,
    pub scale: f64,
    pub peak: f64,
    pub crop: usize,
    pub level: f64,
    /// Something was done in another way than asked for.
    pub notice: Option<&'static str>,
}

pub(crate) type Shared = Arc<Vec<f64>>;

/// Python's `round`: halves go to the even number.
pub(crate) fn round(x: f64) -> f64 {
    x.round_ties_even()
}

/// Butterworth second-order sections, five coefficients each.
pub(crate) fn butterworth(cutoff: f64, order: u32, high: bool) -> Result<Vec<f64>> {
    let mut out = vec![0.0; (order.max(1).div_ceil(2) as usize + 1) * 5];
    match ash_core::analyzer::butterworth_sos(cutoff, FS, order as i32, high, &mut out) {
        0 => Err(format!("No Butterworth filter of order {order} at {cutoff} Hz")),
        sections => {
            out.truncate(sections * 5);
            Ok(out)
        }
    }
}

/// How to go from one rate to another: upstream's Kaiser polyphase filter.
#[derive(Clone)]
pub(crate) struct Plan {
    pub up: usize,
    pub down: usize,
    pub half: usize,
    pub taps: Vec<f32>,
}

impl Plan {
    /// `None` if the rates are the same.
    pub fn new(from: f64, to: f64) -> Option<Plan> {
        fn gcd(a: usize, b: usize) -> usize {
            if b == 0 { a } else { gcd(b, a % b) }
        }
        let (up, down) = (to.round() as usize, from.round() as usize);
        let g = gcd(up, down).max(1);
        let (up, down) = (up / g, down / g);
        if up == down || up == 0 || down == 0 {
            return None;
        }
        let half = 10 * up.max(down);
        let mut taps = vec![0.0; 2 * half + 1];
        ash_core::analyzer::kaiser_lowpass(taps.len(), 1.0 / up.max(down) as f64, 5.0, &mut taps);
        Some(Plan { up, down, half, taps: taps.iter().map(|h| (h * up as f64) as f32).collect() })
    }

    pub fn resampler(&self) -> ash_core::grid::Resampler<'_> {
        ash_core::grid::Resampler { taps: &self.taps, up: self.up as i64, down: self.down as i64, half: self.half as i64 }
    }
}

/// As scipy's `resample_poly`, to the exact length.
pub fn resample(x: &[f32], from: f64, to: f64) -> Vec<f32> {
    let Some(plan) = Plan::new(from, to) else { return x.to_vec() };
    let mut out = vec![0.0; (x.len() * plan.up).div_ceil(plan.down)];
    ash_core::dsp::resample_poly(x, &plan.taps, plan.up as i64, plan.down as i64, plan.half as i64, &mut out);
    out.resize(round(x.len() as f64 * to / from) as usize, 0.0);
    out
}

/// Integrated loudness (ITU-R BS.1770) of one or two channels.
pub fn lufs(left: &[f32], right: &[f32], fs: f64) -> f64 {
    let n = left.len().min(right.len());
    let mut coeffs = [0.0; 10];
    ash_core::analyzer::bs1770_coeffs(fs, &mut coeffs);
    ash_core::lufs(left.as_ptr() as usize, right.as_ptr() as usize, n as i32, fs as i32, coeffs.as_ptr() as usize)
}
