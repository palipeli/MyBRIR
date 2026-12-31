//! Mean dB spectra of many short signals over a room, the largest part of a generation.
//!
//! A signal of 256 samples changes little from one of the 32,769 bins to the next: within a
//! block of 64 bins, and turned back by its peak's delay, it is a cubic. Its four coefficients
//! for all blocks are transforms of 1,024 points, of the signal times powers of the distance
//! to the peak. What the high-pass adds after the 256 samples, a few slow modes, is linear in
//! their amplitudes: cubics as well, and tables in the lowest blocks.
//!
//! And not every bin is needed. All that is done with an average begins with a smoothing that
//! reads it at points equally far apart in octaves (`ash_core::chain`), so in the highest
//! octaves most bins are never looked at: 13,900 of 32,769 are left.

use core::arch::aarch64::*;
use std::f64::consts::TAU;

use ash_core::cells::HpModel;
use ash_core::fft::Complex;
use ash_core::dsp::fast_pow_to_db_v128;
use ash_core::session::{DF_HALF, DF_NF, HRIR};

use crate::crew::Crew;

/// Bins of a block, its middle and the ones before and after it.
pub const STEP: usize = 64;
/// Points of the transforms, and blocks: the middle of the last is the last bin.
const POINTS: usize = DF_NF / STEP;
pub const BLOCKS: usize = POINTS / 2 + 1;
/// Coefficients of a block.
pub const ORDER: usize = 4;
/// Sample that the cubics are around: the grid's cells have their peaks at 58.
const MIDDLE: f64 = 64.0;
/// Ear pairs whose coefficients are made at a time.
const TOGETHER: usize = 8;
/// Largest error of a mode's cubics against its amplitude.
const CLOSE: f64 = 1e-3;

/// Bins whose values are held above them (`level_ends` of ash-core), as the settings are at
/// first and for a listener's own average; and the one that no smoothing changes.
const USUAL: [usize; 3] = [0, 27491, 28977];

/// One block's share of the needed bins: from, and how many times four.
#[derive(Clone, Copy)]
struct Part {
    from: usize,
    vectors: usize,
}

/// The bins to be computed, block by block, each block filled up to a multiple of four.
pub struct Bins {
    pub list: Vec<u32>,
    parts: Vec<Part>,
    /// Place in the block, -1 to 1.
    pub place: Vec<f32>,
    turns: Vec<Complex<f32>>,
}

impl Bins {
    /// The ones that the smoothing reads, and `more`.
    pub fn new(more: &[usize]) -> Bins {
        let last = (DF_HALF - 1) as f64;
        let mut used = vec![false; DF_HALF];
        // As `LogGrid` of ash-core.
        for j in 0..DF_HALF {
            let k = ((last.ln() / last * j as f64).exp() as usize).min(DF_HALF - 2);
            (used[k], used[k + 1]) = (true, true);
        }
        for &k in USUAL.iter().chain(more) {
            used[k.min(DF_HALF - 1)] = true;
        }
        let (mut list, mut parts) = (Vec::new(), Vec::new());
        for b in 0..BLOCKS {
            let (from, middle) = (list.len(), b * STEP);
            let bins = middle.saturating_sub(STEP / 2)..(middle + STEP / 2).min(DF_HALF);
            list.extend(bins.filter(|&k| used[k]).map(|k| k as u32));
            let last = *list.last().expect("block 0 has bins");
            list.resize(from + (list.len() - from).next_multiple_of(4), last);
            parts.push(Part { from, vectors: (list.len() - from) / 4 });
        }
        let place = list.iter().map(|&k| (k as f64 - block_middle(k) as f64) as f32 / (STEP / 2) as f32).collect();
        let turns = list.iter().map(|&k| single(turn(k as i64 - block_middle(k) as i64))).collect();
        Bins { list, parts, place, turns }
    }

    /// Whether an average made for these bins has this one.
    pub fn has(&self, bin: usize) -> bool {
        self.list.contains(&(bin as u32))
    }

    /// All 32,769 bins from these; the ones between that nobody reads are on straight lines.
    pub fn spread(&self, sums: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0; DF_HALF];
        let (mut before, mut at) = (0, sums[0]);
        for (&k, &v) in self.list.iter().zip(sums) {
            let k = k as usize;
            for i in before + 1..k {
                out[i] = at + (v - at) * (i - before) as f64 / (k - before) as f64;
            }
            out[k] = v;
            (before, at) = (k, v);
        }
        out
    }

    /// A half spectrum at these bins, turned as the signals are: real parts, imaginary parts.
    fn pick(&self, half: impl Fn(usize) -> Complex<f32>) -> [Vec<f32>; 2] {
        let (mut re, mut im) = (Vec::with_capacity(self.list.len()), Vec::with_capacity(self.list.len()));
        for (&k, turn) in self.list.iter().zip(&self.turns) {
            let v = half(k as usize) * turn;
            re.push(v.re);
            im.push(v.im);
        }
        [re, im]
    }
}

fn block_middle(bin: u32) -> usize {
    (bin as usize + STEP / 2) / STEP * STEP
}

/// What the cubics leave out: the delay to `MIDDLE`, `at` bins from a block's middle.
fn turn(at: i64) -> Complex<f64> {
    let (s, c) = (TAU * MIDDLE * at as f64 / DF_NF as f64).sin_cos();
    Complex::new(c, s)
}

fn single(c: Complex<f64>) -> Complex<f32> {
    Complex::new(c.re as f32, c.im as f32)
}

/// `[ORDER][STEP + 1]`: the best cubic through values at each bin of a block and at both its
/// ends, by least squares.
fn fit() -> Vec<Vec<f64>> {
    let n = STEP + 1;
    let t = |i: usize| i as f64 / (STEP / 2) as f64 - 1.0;
    // The normal equations with an identity to their right, by Gauss-Jordan elimination.
    let mut m: Vec<Vec<f64>> = (0..ORDER)
        .map(|r| {
            let left = (0..ORDER).map(|c| (0..n).map(|i| t(i).powi((r + c) as i32)).sum::<f64>());
            left.chain((0..ORDER).map(|c| f64::from(r == c))).collect()
        })
        .collect();
    for c in 0..ORDER {
        let row: Vec<f64> = m[c].iter().map(|v| v / m[c][c]).collect();
        for r in 0..ORDER {
            let f = m[r][c];
            if r != c {
                m[r].iter_mut().zip(&row).for_each(|(v, p)| *v -= f * p);
            }
        }
        m[c] = row;
    }
    (0..ORDER).map(|r| (0..n).map(|i| (0..ORDER).map(|c| m[r][ORDER + c] * t(i).powi(c as i32)).sum()).collect()).collect()
}

/// Tables that depend on nothing.
pub struct Tables {
    /// `[ORDER][HRIR]`: what a sample adds to a coefficient, without the factor (-i)^j.
    pub weights: Vec<[f32; HRIR]>,
    /// Three factors for each column of the four stages of a transform, four remainders each.
    turns: Vec<[float32x4_t; 2]>,
    /// Input of each butterfly of the first stage.
    leaf: [u8; 64],
}

// SAFETY: plain numbers.
unsafe impl Send for Tables {}
unsafe impl Sync for Tables {}

impl Default for Tables {
    fn default() -> Tables {
        let fit = fit();
        let weights = (0..ORDER)
            .map(|j| {
                std::array::from_fn(|n| {
                    let angle = |i: usize| -TAU * (n as f64 - MIDDLE) * (i as f64 - (STEP / 2) as f64) / DF_NF as f64;
                    // Even ones are real; odd ones are imaginary, and -i is taken out.
                    let part = |i: usize| if j % 2 == 0 { angle(i).cos() } else { -angle(i).sin() };
                    let sum: f64 = fit[j].iter().enumerate().map(|(i, f)| f * part(i)).sum();
                    (if j % 4 >= 2 { -sum } else { sum }) as f32
                })
            })
            .collect();
        let mut turns = Vec::new();
        for len in [4, 16, 64, 256] {
            for q in 0..len / 4 {
                for p in 1..4 {
                    // Bins 4 q + r of 1,024.
                    let at: [(f64, f64); 4] = std::array::from_fn(|r| (-TAU * (p * (4 * q + r)) as f64 / (4 * len) as f64).sin_cos());
                    // SAFETY: arrays of four.
                    turns.push(unsafe { [vld1q_f32(at.map(|a| a.1 as f32).as_ptr()), vld1q_f32(at.map(|a| a.0 as f32).as_ptr())] });
                }
            }
        }
        Tables { weights, turns, leaf: std::array::from_fn(|b| ((b >> 4) | (b & 12) | (b & 3) << 4) as u8) }
    }
}

type C = [float32x4_t; 2];

#[inline(always)]
unsafe fn times(a: C, b: C) -> C {
    [vfmsq_f32(vmulq_f32(a[0], b[0]), a[1], b[1]), vfmaq_f32(vmulq_f32(a[0], b[1]), a[1], b[0])]
}

/// Radix-4 butterfly.
#[inline(always)]
unsafe fn four(v: [C; 4]) -> [C; 4] {
    let add = |a: C, b: C| [vaddq_f32(a[0], b[0]), vaddq_f32(a[1], b[1])];
    let sub = |a: C, b: C| [vsubq_f32(a[0], b[0]), vsubq_f32(a[1], b[1])];
    let (a, b, c, d) = (add(v[0], v[2]), sub(v[0], v[2]), add(v[1], v[3]), sub(v[1], v[3]));
    [add(a, c), [vaddq_f32(b[0], d[1]), vsubq_f32(b[1], d[0])], sub(a, c), [vsubq_f32(b[0], d[1]), vaddq_f32(b[1], d[0])]]
}

impl Tables {
    /// Bins 4 q + r, r in the four lanes, of 256 complex samples that zeros follow up to 1,024.
    unsafe fn transform(&self, re: &[f32; HRIR], im: &[f32; HRIR], out: &mut [C; 256]) {
        let (re, im, out, mut t) = (re.as_ptr(), im.as_ptr(), out.as_mut_ptr(), self.turns.as_ptr());
        for (b, &n) in self.leaf.iter().enumerate() {
            let input = |p: usize| [vld1q_dup_f32(re.add(n as usize + 64 * p)), vld1q_dup_f32(im.add(n as usize + 64 * p))];
            let v = four([input(0), times(input(1), *t), times(input(2), *t.add(1)), times(input(3), *t.add(2))]);
            for (i, v) in v.into_iter().enumerate() {
                *out.add(4 * b + i) = v;
            }
        }
        t = t.add(3);
        for q in [4, 16, 64] {
            for block in (0..256).step_by(4 * q) {
                for i in 0..q {
                    let (p, t) = (out.add(block + i), t.add(3 * i));
                    let v = four([*p, times(*p.add(q), *t), times(*p.add(2 * q), *t.add(1)), times(*p.add(3 * q), *t.add(2))]);
                    for (i, v) in v.into_iter().enumerate() {
                        *p.add(i * q) = v;
                    }
                }
            }
            t = t.add(3 * q);
        }
    }

    /// Coefficients of both ears' first 256 samples: `[ear][ORDER][re, im][BLOCKS]`.
    fn coefficients(&self, ears: [&[f32; HRIR]; 2], gain: f32, out: &mut [[[Line; 2]; ORDER]; 2]) {
        // SAFETY: no pointers.
        let mut z = [unsafe { [vdupq_n_f32(0.0); 2] }; 256];
        let [left, right] = out;
        for (j, weight) in self.weights.iter().enumerate() {
            let [l, r]: [[f32; HRIR]; 2] = ears.map(|x| std::array::from_fn(|n| x[n] * weight[n] * gain));
            // SAFETY: the tables fit, `z` has 256 entries, and a line holds 129 times four.
            unsafe {
                self.transform(&l, &r, &mut z);
                let half = vdupq_n_f32(0.5);
                for q in 0..=128 {
                    // Bins 4 q + r, and the ones they are mirrored in: 1,024 less that.
                    let (v, before, first) = (z[q], z[255 - q], z[(256 - q) % 256]);
                    let mirrored = |i: usize| {
                        let turned = vrev64q_f32(before[i]);
                        vextq_f32::<3>(vdupq_laneq_f32::<0>(first[i]), vextq_f32::<2>(turned, turned))
                    };
                    let (a, c, d, e) = (vmulq_f32(v[0], half), vmulq_f32(v[1], half), vmulq_f32(mirrored(0), half), vmulq_f32(mirrored(1), half));
                    // Of l + i r: the parts that belong to each. Then times (-i)^j.
                    let of = [[vaddq_f32(a, d), vsubq_f32(c, e)], [vaddq_f32(c, e), vsubq_f32(d, a)]];
                    for (out, [re, im]) in [&mut left[j], &mut right[j]].into_iter().zip(of) {
                        let [x, y] = match j % 4 {
                            0 => [re, im],
                            1 => [im, vnegq_f32(re)],
                            2 => [vnegq_f32(re), vnegq_f32(im)],
                            _ => [vnegq_f32(im), re],
                        };
                        vst1q_f32(out[0].as_mut_ptr().add(4 * q), x);
                        vst1q_f32(out[1].as_mut_ptr().add(4 * q), y);
                    }
                }
            }
        }
    }
}

/// A number for each block, filled up to a multiple of four.
type Line = [f32; BLOCKS + 3];

/// The high-pass's modes after the first 256 samples.
pub struct Modes {
    pub key: Vec<f64>,
    /// `[mode][re, im]` at the first `near` needed bins, in blocks whose cubics are not close.
    low: Vec<[Vec<f32>; 2]>,
    near: usize,
    /// The blocks after them.
    first: usize,
    /// `[mode][ORDER][re, im]`, zero in those blocks.
    cubics: Vec<[[Box<Line>; 2]; ORDER]>,
}

impl Modes {
    pub fn new(crew: &mut Crew, model: &HpModel, bins: &Bins) -> Modes {
        let fit = fit();
        let spectra = crew.each(model.tail.iter(), |s, tail| {
            // Modes ring for long: in single precision the transform's own errors look like curves.
            let mut x = vec![0.0f64; DF_NF];
            x[HRIR..].iter_mut().zip(tail).for_each(|(x, &t)| *x = t as f64);
            let mut half = vec![Complex::new(0.0f64, 0.0); DF_HALF];
            s.fft64_cache.rfft(&mut x, &mut half);
            let mut cubics: [[Box<Line>; 2]; ORDER] = std::array::from_fn(|_| std::array::from_fn(|_| Box::new([0.0; BLOCKS + 3])));
            let mut first = 0;
            for b in 0..BLOCKS {
                let v: Vec<Complex<f64>> = (0..=STEP)
                    .map(|i| {
                        let at = i as i64 - (STEP / 2) as i64;
                        let k = (b * STEP) as i64 + at;
                        let n = DF_NF as i64;
                        let c = match k {
                            k if k < 0 => half[-k as usize].conj(),
                            k if k > n / 2 => half[(n - k) as usize].conj(),
                            k => half[k as usize],
                        };
                        c * turn(at)
                    })
                    .collect();
                let c: Vec<Complex<f64>> = fit.iter().map(|f| f.iter().zip(&v).map(|(f, v)| v * f).sum()).collect();
                let far = v.iter().enumerate().fold(0.0f64, |m, (i, v)| {
                    let t = i as f64 / (STEP / 2) as f64 - 1.0;
                    m.max((c.iter().rev().fold(Complex::default(), |s, c| s * t + c) - v).norm())
                });
                if far > CLOSE {
                    first = b + 1;
                }
                for (out, c) in cubics.iter_mut().zip(c) {
                    (out[0][b], out[1][b]) = (c.re as f32, c.im as f32);
                }
            }
            (bins.pick(|k| single(half[k])), cubics, first)
        });
        let first = spectra.iter().map(|s| s.2).max().unwrap_or(0);
        let near = bins.parts.get(first).map_or(bins.list.len(), |p| p.from);
        let (mut low, mut cubics) = (Vec::new(), Vec::new());
        for (spectrum, mut c, _) in spectra {
            low.push(spectrum.map(|v| v[..near].to_vec()));
            c.iter_mut().flatten().for_each(|line| line[..first].fill(0.0));
            cubics.push(c);
        }
        Modes { key: model.key.clone(), low, near, first, cubics }
    }
}

/// Signals of two ears each: their samples, amplitudes of the modes, the room's two ears.
pub struct Pair<'a> {
    pub ears: [&'a [f32]; 2],
    pub room: Option<usize>,
}

/// What `sum` needs besides its signals.
pub struct Setting<'a> {
    pub tables: &'a Tables,
    pub bins: &'a Bins,
    pub modes: Option<&'a Modes>,
    /// Two for each room, from `Bins::room`.
    pub rooms: &'a [[Vec<f32>; 2]],
    pub gain: f32,
}

/// Spectra of a room's channels at the needed bins.
pub fn rooms(crew: &mut Crew, bins: &Bins, base: &[f32], len: usize) -> Vec<[Vec<f32>; 2]> {
    crew.each(base.chunks_exact(len.max(1)), |s, x| {
        let mut half = vec![Complex::default(); DF_HALF];
        s.fft_cache.rfft_c(&x[..DF_NF.min(len)], DF_NF, &mut half);
        bins.pick(|k| half[k])
    })
}

/// Sum of the pairs' dB spectra at the needed bins.
pub fn sum(s: &Setting, pairs: &[Pair]) -> Vec<f32> {
    let len = s.bins.list.len();
    // `[pair][ear][ORDER][re, im][BLOCKS]`
    let mut coefficients = vec![[[[[0.0f32; BLOCKS + 3]; 2]; ORDER]; 2]; TOGETHER];
    let (mut product, mut power) = (vec![1.0f32; len], vec![0u32; len]);
    let quiet = [(); 2].map(|_| [(); 2].map(|_| vec![0.0f32; len]));
    let near = s.modes.map_or(0, |m| m.near);
    let mut low = [(); 2].map(|_| [(); 2].map(|_| vec![0.0f32; near]));
    for (n, pairs) in pairs.chunks(TOGETHER).enumerate() {
        for (pair, c) in pairs.iter().zip(&mut coefficients) {
            s.tables.coefficients(pair.ears.map(|x| x.first_chunk().expect("256 samples")), s.gain, c);
            let Some(modes) = s.modes else { continue };
            for (x, c) in pair.ears.iter().zip(c.iter_mut()) {
                for (a, mode) in x[HRIR..].iter().zip(&modes.cubics) {
                    let a = a * s.gain;
                    for (line, mode) in c.iter_mut().flatten().zip(mode.iter().flatten()) {
                        line.iter_mut().zip(&mode[..]).for_each(|(c, m)| *c += a * m);
                    }
                }
            }
        }
        for (pair, c) in pairs.iter().zip(&coefficients) {
            let room = pair.room.map_or(&quiet[..], |r| &s.rooms[2 * r..][..2]);
            if let Some(modes) = s.modes {
                for ear in 0..2 {
                    for (part, room) in room[ear].iter().enumerate() {
                        let low = &mut low[ear][part];
                        low.copy_from_slice(&room[..near]);
                        for (a, mode) in pair.ears[ear][HRIR..].iter().zip(&modes.low) {
                            let a = a * s.gain;
                            low.iter_mut().zip(&mode[part]).for_each(|(l, m)| *l += a * m);
                        }
                    }
                }
            }
            let far = s.modes.map_or(0, |m| m.first);
            multiply(s.bins, 0..far, c, &low, &mut product, &mut power);
            multiply(s.bins, far..BLOCKS, c, room, &mut product, &mut power);
        }
        // Below 2 to the power of 127: 64 factors below 2.
        if (n + 1) * 2 * TOGETHER % 64 == 0 {
            for (p, e) in product.iter_mut().zip(&mut power) {
                *e += (p.to_bits() >> 23) - 127;
                *p = f32::from_bits(p.to_bits() & 0x007f_ffff | 0x3f80_0000);
            }
        }
    }
    let bias = 127 * 2 * pairs.len() as i32;
    let mut out = vec![0.0f32; len];
    for ((o, p), e) in out.chunks_exact_mut(4).zip(product.chunks_exact(4)).zip(power.chunks_exact(4)) {
        // SAFETY: four of each.
        unsafe { vst1q_f32(o.as_mut_ptr(), fast_pow_to_db_v128(vld1q_f32(p.as_ptr()))) };
        o.iter_mut().zip(e).for_each(|(o, &e)| *o += 3.010_3 * (e as i32 - bias) as f32);
    }
    out
}

/// Multiply the powers of both ears' signals over their rooms to the products, in these
/// blocks: mantissas and exponents apart.
fn multiply(bins: &Bins, blocks: std::ops::Range<usize>, c: &[[[Line; 2]; ORDER]; 2], room: &[[Vec<f32>; 2]], product: &mut [f32], power: &mut [u32]) {
    let Some(end) = blocks.end.checked_sub(1).map(|b| bins.parts[b].from + 4 * bins.parts[b].vectors) else { return };
    let [[re, im], [re2, im2]] = [&room[0], &room[1]].map(|r| [&r[0], &r[1]].map(|v| &v[..end]));
    let (place, product, power) = (&bins.place[..end], &mut product[..end], &mut power[..end]);
    // SAFETY: the blocks' parts end at `end`, and every list is as long as that.
    unsafe {
        let (one, mantissa, floor) = (vdupq_n_f32(1.0), vdupq_n_u32(0x007f_ffff), vdupq_n_f32(1e-24));
        for b in blocks {
            let part = bins.parts[b];
            let of = |c: &[[Line; 2]; ORDER]| -> [[float32x4_t; 2]; ORDER] { std::array::from_fn(|j| [vdupq_n_f32(c[j][0][b]), vdupq_n_f32(c[j][1][b])]) };
            let (left, right) = (of(&c[0]), of(&c[1]));
            for i in (part.from..part.from + 4 * part.vectors).step_by(4) {
                let t = vld1q_f32(place.as_ptr().add(i));
                let square = |c: &[[float32x4_t; 2]; ORDER], re: &[f32], im: &[f32]| {
                    let [x, y] = std::array::from_fn(|k| {
                        let room = vld1q_f32([re, im][k].as_ptr().add(i));
                        vfmaq_f32(vaddq_f32(c[0][k], room), vfmaq_f32(c[1][k], vfmaq_f32(c[2][k], c[3][k], t), t), t)
                    });
                    vreinterpretq_u32_f32(vfmaq_f32(vfmaq_f32(floor, x, x), y, y))
                };
                let (l, r) = (square(&left, re, im), square(&right, re2, im2));
                let only = |p: uint32x4_t| vbslq_f32(mantissa, vreinterpretq_f32_u32(p), one);
                let (e, p) = (power.as_mut_ptr().add(i), product.as_mut_ptr().add(i));
                vst1q_u32(e, vsraq_n_u32::<23>(vsraq_n_u32::<23>(vld1q_u32(e), l), r));
                vst1q_f32(p, vmulq_f32(vmulq_f32(vld1q_f32(p), only(l)), only(r)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash_core::session::Session;

    /// Against ash-core's transforms of all bins, in the bins that are computed.
    #[test]
    fn as_all_bins_transformed() {
        let mut seed = 1u32;
        let mut noise = |n: usize, at: usize, fade: f32, level: f32| -> Vec<f32> {
            (0..n)
                .map(|i| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    if i < at { 0.0 } else { level * (seed as f32 / 2f32.powi(31) - 1.0) * (-((i - at) as f32) / fade).exp() }
                })
                .collect()
        };
        let sos = crate::butterworth(105.0, 4, true).unwrap();
        let (tables, bins, mut crew) = (Tables::default(), Bins::new(&[30000]), Crew::default());
        for filtered in [false, true] {
            let model = filtered.then(|| HpModel::new(&sos, true));
            let modes = model.as_ref().map(|m| Modes::new(&mut crew, m, &bins));
            let mut cells: Vec<f32> = (0..40).flat_map(|_| noise(HRIR, 40, 15.0, 0.5)).collect();
            if let Some(m) = &model {
                let raw = std::mem::replace(&mut cells, vec![0.0; 40 * (HRIR + m.nb)]);
                m.filter(&raw, &mut cells);
            }
            let stride = cells.len() / 40;
            for heard in [false, true] {
                let base: Vec<f32> = (0..4).flat_map(|_| noise(DF_NF, 0, 2500.0, 0.02)).collect();
                let rooms = if heard { rooms(&mut crew, &bins, &base, DF_NF) } else { Vec::new() };
                let s = Setting { tables: &tables, bins: &bins, modes: modes.as_ref(), rooms: &rooms, gain: 0.7 };
                let pairs: Vec<Pair> = cells.chunks_exact(2 * stride).enumerate().map(|(i, c)| Pair { ears: [&c[..stride], &c[stride..]], room: heard.then_some(i % 2) }).collect();
                let got = sum(&s, &pairs);
                let mut want = vec![0.0; DF_HALF];
                let channel: Vec<i32> = (0..40).map(|i| if heard { i % 4 } else { -1 }).collect();
                Session::new().df_sum(&cells, 0.7, &channel, if heard { &base } else { &[] }, if filtered { &sos } else { &[] }, true, &mut want);
                // The lowest bins have next to nothing in them, and the calibration does not use them.
                let far = bins.list.iter().zip(&got).filter(|(&k, _)| k > 13).map(|(&k, g)| ((g - want[k as usize]) / 40.0, k)).fold((0.0f32, 0), |m, d| if d.0.abs() > m.0.abs() { d } else { m });
                println!("filtered {filtered}, room {heard}: {} bins, at most {:.1e} dB apart, in {}; {} blocks with tables", bins.list.len(), far.0, far.1, modes.as_ref().map_or(0, |m| m.first));
                assert!(far.0.abs() < 2e-3);
            }
        }
    }

    /// `cargo test --profile quick -p ash-gen times -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn times() {
        let (tables, bins, mut crew) = (Tables::default(), Bins::new(&[]), Crew::default());
        let model = HpModel::new(&crate::butterworth(105.0, 4, true).unwrap(), true);
        let t = std::time::Instant::now();
        let modes = Modes::new(&mut crew, &model, &bins);
        println!("{} modes in {:.2} ms, {} blocks with tables", model.nb, t.elapsed().as_secs_f64() * 1e3, modes.first);
        let cell: Vec<f32> = (0..HRIR + model.nb).map(|i| (i as f32 * 0.7).sin() * (-(i as f32) / 30.0).exp()).collect();
        let rooms = vec![[vec![0.1; bins.list.len()], vec![0.1; bins.list.len()]]; 2];
        let pairs: Vec<Pair> = (0..240).map(|_| Pair { ears: [&cell, &cell], room: Some(0) }).collect();
        let time = |what: &str, f: &mut dyn FnMut()| {
            let times = (0..15).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1e6 / 480.0 });
            println!("{:.2} us a signal: {what}", times.fold(f64::INFINITY, f64::min));
        };
        let mut c = [[[[0.0f32; BLOCKS + 3]; 2]; ORDER]; 2];
        time("coefficients", &mut || for p in &pairs { tables.coefficients(p.ears.map(|x| x.first_chunk().unwrap()), 1.0, std::hint::black_box(&mut c)) });
        let (mut product, mut power) = (vec![1.0; bins.list.len()], vec![0; bins.list.len()]);
        time("products", &mut || for _ in 0..240 {
            multiply(&bins, 0..BLOCKS, &c, &rooms, &mut product, &mut power);
            product.fill(1.0);
        });
        let mut s = Setting { tables: &tables, bins: &bins, modes: None, rooms: &rooms, gain: 1.0 };
        time("all, without modes", &mut || { std::hint::black_box(sum(&s, &pairs)); });
        s.modes = Some(&modes);
        time("all", &mut || { std::hint::black_box(sum(&s, &pairs)); });
    }
}
