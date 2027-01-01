//! Playback spectrum of the graph, on a canvas of its own over it: a new spectrum never redraws the graph. Here it is described, for the
//! graph's place and frequencies; the window's thread reads the sound and moves the curve (`webish::gauge`).

use std::{cell::RefCell, sync::{Arc, Mutex}};

use kurbo::Rect;
use mac_core::scope::Analyser;
use wasm_bindgen::prelude::*;
use web_sys::{HtmlCanvasElement, HtmlSelectElement, Window};
use webish::{canvas::rgba, gauge::{self, held, Curve, Gauge, Look, Values}};

use crate::{app::{quick, sound}, dom, graph_render as graph};

const FLOOR_DB: f32 = -120.0;
const TOP_DB: f64 = 6.0;
const TILT_DB_PER_OCTAVE: f64 = 4.5; // around 1 kHz
const SMOOTHING_MS: f64 = 35.0;
const FALL_DB_PER_S: f32 = 70.0;
/// Smaller moves than this in every band are not worth a redraw.
const STILL_DB: f32 = 0.25;
const DETAIL_KEY: &str = "mybrirSpectrumDetail";
const DEFAULT_DETAIL: f64 = 6.0; // bands per octave

/// Fast `10 * log10(x)` from IEEE-754 bits (max error < 0.004 dB over positive floats).
#[inline(always)]
fn fast_db(x: f32) -> f32 {
    if !(x > 1e-20) {
        return -200.0;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 23) as i32) - 127;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    // Minimax degree-3 approximation of log2(m) on [1, 2).
    let log2 = exp as f32 + (m - 1.0) * (1.441_692 + (m - 1.0) * (-0.703_206 + (m - 1.0) * (0.371_461 - 0.109_947 * (m - 1.0))));
    log2 * (10.0 * std::f32::consts::LOG10_2)
}

/// With NEON. Sixteen at a time: a sum waits some cycles for the one before.
fn sum(x: &[f32]) -> f32 {
    use ::simd::*;
    let (blocks, rest) = x.as_chunks::<16>();
    let mut sums = [f32x4_splat(0.0); 4];
    for b in blocks {
        for (s, x) in sums.iter_mut().zip(b.as_chunks::<4>().0) {
            // SAFETY: four numbers.
            *s = f32x4_add(*s, unsafe { v128_load(x.as_ptr().cast()) });
        }
    }
    let s = f32x4_add(f32x4_add(sums[0], sums[1]), f32x4_add(sums[2], sums[3]));
    let s = f32x4_add(s, i32x4_shuffle::<2, 3, 0, 1>(s, s));
    f32x4_extract_lane::<0>(s) + f32x4_extract_lane::<1>(s) + rest.iter().sum::<f32>()
}

/// Reads levels at fractional-octave bands from an FFT.
struct Bands {
    /// First bin, last bin (inclusive), tilt in dB. Bands narrower than a bin
    /// read between two: the last is then the first plus one, `mix` its share.
    bands: Vec<(usize, usize, Option<f32>, f32)>,
}

impl Bands {
    fn new(f_min: f64, f_max: f64, per_octave: f64, bin_hz: f64, bins: usize) -> Bands {
        let count = ((f_max / f_min).log2() * per_octave).ceil().max(1.0) as usize;
        let last_bin = bins.saturating_sub(1);
        let bands = (0..=count)
            .map(|i| {
                let f = f_min * (f_max / f_min).powf(i as f64 / count as f64);
                let half = 2f64.powf(0.5 / per_octave);
                let (lo, hi) = ((f / half / bin_hz).ceil() as usize, (f * half / bin_hz).floor() as usize);
                let tilt = (TILT_DB_PER_OCTAVE * (f / 1000.0).log2()) as f32;
                if hi > lo {
                    (lo.min(last_bin), hi.min(last_bin), None, tilt)
                } else {
                    let at = f / bin_hz;
                    let first = (at as usize).min(last_bin);
                    (first, (first + 1).min(last_bin), Some((at - first as f64).clamp(0.0, 1.0) as f32), tilt)
                }
            })
            .collect();
        Bands { bands }
    }

    /// Mean power of each band in dB (the level of noise stays the same for
    /// every detail setting). `bins`: as power.
    fn read(&self, bins: &[f32], out: &mut Vec<f32>) {
        out.clear();
        out.extend(self.bands.iter().map(|&(lo, hi, mix, tilt)| {
            let mean = match mix {
                Some(m) => bins[lo] * (1.0 - m) + bins[hi] * m,
                None => sum(&bins[lo..=hi]) / (hi - lo + 1) as f32,
            };
            (fast_db(mean) + tilt).max(FLOOR_DB)
        }));
    }
}

/// Samples of a spectrum.
const SIZE: usize = 8192;

/// What hears: kept from one description to the next, for its tables take a while.
struct Ears {
    analyser: Analyser,
    /// As power.
    bins: Vec<f32>,
    /// In dB.
    levels: Vec<f32>,
}

/// What the window's thread reads for one place of the graph.
struct Reading {
    ears: Arc<Mutex<Ears>>,
    bands: Bands,
    /// The levels that are shown.
    drawn: Vec<f32>,
}

impl Reading {
    fn read(&mut self, look: &Look, to: &mut Values) -> Option<f64> {
        let mut ears = held(&self.ears);
        let Ears { analyser, bins, levels } = &mut *ears;
        if look.sounds {
            // It is smoothed once for each look, by the time from one to the next.
            analyser.read_power((-1000.0 * look.since / SMOOTHING_MS).exp() as f32, bins);
            self.bands.read(bins, levels);
        } else {
            let fall = FALL_DB_PER_S * look.since as f32;
            levels.iter_mut().for_each(|v| *v = (*v - fall).max(FLOOR_DB));
        }
        if levels.iter().all(|v| *v <= FLOOR_DB) {
            to.curve.clear();
            self.drawn.clear();
            return None;
        }
        if self.drawn.len() != levels.len() || self.drawn.iter().zip(&*levels).any(|(a, b)| (a - b).abs() >= STILL_DB) {
            self.drawn.clone_from(levels);
            to.curve.clear();
            to.curve.extend(levels.iter().map(|db| (db - FLOOR_DB) / (TOP_DB as f32 - FLOOR_DB)));
        }
        // It falls after the end.
        (!look.sounds).then_some(look.gap)
    }
}

#[derive(Default)]
struct Spectrum {
    detail: f64,
    /// What it is described for: the graph's size and frequencies, detail, sample rate, theme.
    look: Option<([f64; 6], bool)>,
    ears: Option<Arc<Mutex<Ears>>>,
    target: Option<HtmlCanvasElement>,
    /// The graph shows it.
    wanted: bool,
}

thread_local! {
    static SPECTRUM: RefCell<Spectrum> = RefCell::default();
}

impl Spectrum {
    fn follow(&mut self) {
        let Some(window) = web_sys::window() else { return };
        if self.target.is_none() {
            self.target = window.document().and_then(|d| dom::by_id(&d, "spectrumCanvas")).and_then(|c| c.dyn_into().ok());
        }
        let Some(canvas) = &self.target else { return };
        let ((width, height), (f_min, f_max)) = (graph::size(), graph::freq_range());
        let rate = quick::engine(|e| e.ctx().map(|c| c.sample_rate())).flatten();
        let Some(rate) = rate.filter(|r| self.wanted && *r > 0.0 && width > 0.0 && height > 0.0) else {
            if self.look.take().is_some() {
                gauge::describe(canvas.as_ref(), None);
                canvas.set_width(0);
                canvas.set_height(0);
            }
            self.ears = None;
            return;
        };
        let light = graph::is_light(&window);
        let look = Some(([width, height, f_min, f_max, self.detail, rate], light));
        if self.look == look {
            return;
        }
        self.look = look;
        // One pixel for each of the page: it is no picture.
        canvas.set_width(width as u32);
        canvas.set_height(height as u32);
        let ears = self.ears.get_or_insert_with(|| {
            let analyser = Analyser::new(sound::scopes().to_vec(), SIZE);
            Arc::new(Mutex::new(Ears { analyser, bins: vec![0.0; SIZE / 2], levels: Vec::new() }))
        });
        let area = Rect::new(graph::PAD_LEFT, graph::PAD_TOP, graph::PAD_LEFT + (width - graph::PAD_LEFT - graph::PAD_RIGHT).max(50.0), graph::PAD_TOP + (height - graph::PAD_TOP - graph::PAD_BOTTOM).max(50.0));
        let (fill, line) = graph::spectrum_colours(light);
        let curve = Curve { area, colours: [0.0, 0.55, 1.0].into_iter().zip(fill.map(rgba)).collect(), line: rgba(line), wide: 1.1 };
        let mut reading = Reading { ears: ears.clone(), bands: Bands::new(f_min, f_max, self.detail, rate / SIZE as f64, SIZE / 2), drawn: Vec::new() };
        gauge::describe(canvas.as_ref(), Some(Gauge { curve: Some(curve), read: Some(Box::new(move |look, to| reading.read(look, to))), ..Default::default() }));
    }
}

/// The graph, its frequencies, its look or the sound's rate may be others now.
pub fn follow() {
    SPECTRUM.with_borrow_mut(Spectrum::follow);
}

/// Whether the graph shows it.
pub fn want(on: bool) {
    SPECTRUM.with_borrow_mut(|s| s.wanted = on);
    follow();
}

fn storage(window: &Window) -> Option<web_sys::Storage> {
    window.local_storage().ok()?
}

pub fn init(window: &Window) {
    let select: Option<HtmlSelectElement> = window
        .document()
        .and_then(|d| dom::by_id(&d, "spectrumDetailSelect"))
        .and_then(|e| e.dyn_into().ok());
    let Some(select) = select else { return SPECTRUM.with_borrow_mut(|s| s.detail = DEFAULT_DETAIL) };
    if let Some(saved) = storage(window).and_then(|s| s.get_item(DETAIL_KEY).ok()?) {
        select.set_value(&saved);
    }
    if select.selected_index() < 0 {
        select.set_value(&DEFAULT_DETAIL.to_string());
    }
    let read = {
        let select = select.clone();
        move || SPECTRUM.with_borrow_mut(|s| s.detail = select.value().parse().unwrap_or(DEFAULT_DETAIL))
    };
    read();
    let (w, target) = (window.clone(), JsValue::from(select.clone()));
    dom::on_simple(&target, "change", move || {
        read();
        follow();
        if let Some(storage) = storage(&w) {
            let _ = storage.set_item(DETAIL_KEY, &select.value());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIN: f64 = 48000.0 / 8192.0;

    /// From bins in dB.
    fn levels(per_octave: f64, bins: &[f32]) -> Vec<f32> {
        let (mut out, power): (_, Vec<f32>) = (Vec::new(), bins.iter().map(|db| 10f32.powf(db / 10.0)).collect());
        Bands::new(20.0, 20000.0, per_octave, BIN, bins.len()).read(&power, &mut out);
        out
    }

    #[test]
    fn noise_keeps_its_level_at_every_detail() {
        for per_octave in [3.0, 6.0, 12.0, 24.0] {
            let out = levels(per_octave, &[-60.0; 4096]);
            for (i, v) in out.iter().enumerate() {
                let octaves = i as f64 / (out.len() - 1) as f64 * 1000f64.log2() + 0.02f64.log2();
                assert!((*v as f64 - (-60.0 + 4.5 * octaves)).abs() < 0.01, "{per_octave} band {i}: {v}");
            }
        }
    }

    #[test]
    fn vectors_sum_as_single_numbers_do() {
        let bins: Vec<f32> = (0..103).map(|i| 10f32.powf(-(i * 37 % 160) as f32 / 10.0)).collect();
        for n in 0..bins.len() {
            let one: f32 = bins[..n].iter().sum();
            assert!((sum(&bins[..n]) - one).abs() <= 1e-5 * one.max(1e-9), "{n}");
        }
    }

    #[test]
    fn decibels_are_close_enough() {
        for i in 0..20000 {
            let db = -190.0 + i as f32 * 0.01;
            let x = 10f32.powf(db / 10.0);
            assert!((fast_db(x) - 10.0 * x.log10()).abs() < 0.005, "{db} dB: {}", fast_db(x));
        }
    }

    #[test]
    fn silence_is_the_floor_and_a_tone_peaks_in_its_band() {
        assert!(levels(6.0, &[f32::NEG_INFINITY; 4096]).iter().all(|&v| v == FLOOR_DB));
        let mut bins = [-140.0; 4096];
        bins[(1000.0 / BIN).round() as usize] = 0.0;
        let out = levels(6.0, &bins);
        let peak = (0..out.len()).max_by(|&a, &b| out[a].total_cmp(&out[b])).unwrap();
        let f = 20.0 * 1000f64.powf(peak as f64 / (out.len() - 1) as f64);
        assert!((f / 1000.0).log2().abs() < 1.0 / 6.0, "peak at {f} Hz");
    }
}
