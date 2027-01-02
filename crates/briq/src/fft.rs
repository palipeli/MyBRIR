//! The convolver's transforms and spectral products, in f32x4.
//!
//! Made for convolution only: spectra stay in the scrambled (bit-reversed) order the
//! forward transform ends in, so neither direction sorts them, and every pass works in
//! place. Real and imaginary parts are vectors of their own, which leaves shuffles to
//! the innermost pass alone.
//!
//! Layout: element pairs (re, im) of `V`, four bins each. Four of them are a cell of 16
//! bins, where vector j, lane i holds place 4 i + j of the scrambled order.

#![cfg_attr(all(target_os = "macos", target_arch = "aarch64"), allow(dead_code))]

use crate::half::{self, H};
pub use v::V;

#[cfg(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64"))]
mod v {
    pub use simd::v128 as V;
    use simd::*;
    #[inline(always)]
    pub fn splat(x: f32) -> V {
        f32x4_splat(x)
    }
    #[inline(always)]
    pub unsafe fn load_u(ptr: *const f32) -> V {
        v128_load(ptr as *const v128)
    }
    #[inline(always)]
    pub unsafe fn store_u(ptr: *mut f32, val: V) {
        v128_store(ptr as *mut v128, val)
    }
    #[inline(always)]
    pub fn from(x: [f32; 4]) -> V {
        f32x4(x[0], x[1], x[2], x[3])
    }
    #[inline(always)]
    pub fn array(x: V) -> [f32; 4] {
        // SAFETY: same size, any bits are valid.
        unsafe { core::mem::transmute(x) }
    }
    #[inline(always)]
    pub fn add(a: V, b: V) -> V {
        f32x4_add(a, b)
    }
    #[inline(always)]
    pub fn sub(a: V, b: V) -> V {
        f32x4_sub(a, b)
    }
    #[inline(always)]
    pub fn mul(a: V, b: V) -> V {
        f32x4_mul(a, b)
    }
    /// a b + c
    #[inline(always)]
    pub fn madd(a: V, b: V, c: V) -> V {
        f32x4_add(f32x4_mul(a, b), c)
    }
    /// c - a b
    #[inline(always)]
    pub fn nmadd(a: V, b: V, c: V) -> V {
        f32x4_sub(c, f32x4_mul(a, b))
    }
    #[inline]
    #[cfg_attr(target_arch = "wasm32", target_feature(enable = "relaxed-simd"))]
    pub fn madd_relaxed(a: V, b: V, c: V) -> V {
        f32x4_relaxed_madd(a, b, c)
    }
    #[inline]
    #[cfg_attr(target_arch = "wasm32", target_feature(enable = "relaxed-simd"))]
    pub fn nmadd_relaxed(a: V, b: V, c: V) -> V {
        f32x4_relaxed_nmadd(a, b, c)
    }
    /// No further from 0 than `most`.
    #[inline(always)]
    pub fn within(a: V, most: f32) -> V {
        f32x4_pmax(f32x4_pmin(a, f32x4_splat(most)), f32x4_splat(-most))
    }
    #[inline(always)]
    pub fn reverse(a: V) -> V {
        i32x4_shuffle::<3, 2, 1, 0>(a, a)
    }
    #[inline(always)]
    pub fn transpose([a, b, c, d]: [V; 4]) -> [V; 4] {
        let (p, q) = (i32x4_shuffle::<0, 4, 1, 5>(a, b), i32x4_shuffle::<2, 6, 3, 7>(a, b));
        let (r, s) = (i32x4_shuffle::<0, 4, 1, 5>(c, d), i32x4_shuffle::<2, 6, 3, 7>(c, d));
        [
            i64x2_shuffle::<0, 2>(p, r),
            i64x2_shuffle::<1, 3>(p, r),
            i64x2_shuffle::<0, 2>(q, s),
            i64x2_shuffle::<1, 3>(q, s),
        ]
    }
}

#[cfg(not(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64")))]
mod v {
    pub type V = [f32; 4];
    fn each(f: impl Fn(usize) -> f32) -> V {
        core::array::from_fn(f)
    }
    pub fn splat(x: f32) -> V {
        [x; 4]
    }
    pub unsafe fn load_u(ptr: *const f32) -> V {
        *(ptr as *const [f32; 4])
    }
    pub unsafe fn store_u(ptr: *mut f32, val: V) {
        *(ptr as *mut [f32; 4]) = val;
    }
    pub fn from(x: [f32; 4]) -> V {
        x
    }
    pub fn array(x: V) -> [f32; 4] {
        x
    }
    pub fn add(a: V, b: V) -> V {
        each(|i| a[i] + b[i])
    }
    pub fn sub(a: V, b: V) -> V {
        each(|i| a[i] - b[i])
    }
    pub fn mul(a: V, b: V) -> V {
        each(|i| a[i] * b[i])
    }
    pub fn madd(a: V, b: V, c: V) -> V {
        each(|i| a[i] * b[i] + c[i])
    }
    pub fn nmadd(a: V, b: V, c: V) -> V {
        each(|i| c[i] - a[i] * b[i])
    }
    pub fn within(a: V, most: f32) -> V {
        each(|i| a[i].clamp(-most, most))
    }
    pub fn reverse(a: V) -> V {
        [a[3], a[2], a[1], a[0]]
    }
    pub fn transpose(m: [V; 4]) -> [V; 4] {
        core::array::from_fn(|i| each(|j| m[j][i]))
    }
}

pub fn zero() -> V {
    v::splat(0.0)
}

/// Vectors of a spectrum of `n` bins.
pub fn vectors(n: usize) -> usize {
    n / 2
}

/// The twiddles t, t^2, t^3 of each block, [re, im] each, four blocks to a row. Block b
/// has the same ones in every pass of every size.
pub struct Twiddles(Vec<[V; 6]>);

impl Twiddles {
    /// For transforms of up to `n` bins.
    pub fn new(n: usize) -> Twiddles {
        let rows = n / 16;
        Twiddles(
            (0..rows)
                .map(|row| {
                    let lanes: [[f32; 6]; 4] = core::array::from_fn(|lane| {
                        let b = (4 * row + lane) as u32;
                        // The bits of b behind the binary point, in reverse: turns.
                        let turn = b.reverse_bits() as f64 / 4294967296.0;
                        core::array::from_fn(|i| {
                            let angle = -core::f64::consts::TAU * turn * (i / 2 + 1) as f64 / 4.0;
                            (if i % 2 == 0 { angle.cos() } else { angle.sin() }) as f32
                        })
                    });
                    core::array::from_fn(|i| v::from(core::array::from_fn(|lane| lanes[lane][i])))
                })
                .collect(),
        )
    }

    #[inline(always)]
    fn block(&self, b: usize) -> [V; 6] {
        let row = self.0[b / 4].as_ptr() as *const f32;
        // SAFETY: a row is 6 vectors of 4.
        core::array::from_fn(|i| v::splat(unsafe { *row.add(4 * i + b % 4) }))
    }
}

type C = (V, V);

#[inline(always)]
fn plus(a: C, b: C) -> C {
    (v::add(a.0, b.0), v::add(a.1, b.1))
}
#[inline(always)]
fn minus(a: C, b: C) -> C {
    (v::sub(a.0, b.0), v::sub(a.1, b.1))
}
/// a + i b and a - i b
#[inline(always)]
fn turned(a: C, b: C) -> (C, C) {
    ((v::sub(a.0, b.1), v::add(a.1, b.0)), (v::add(a.0, b.1), v::sub(a.1, b.0)))
}

macro_rules! kernels {
    ($forward:ident, $inverse:ident, $products:ident, $madd:path, $nmadd:path $(, $feature:meta)?) => {
        /// In place, from time order to scrambled bins.
        $(#[$feature])?
        #[allow(unused_unsafe)]
        fn $forward(z: &mut [V], tw: &Twiddles) {
            let pairs = z.len() / 2;
            assert!(pairs.is_power_of_two() && pairs >= 4 && tw.0.len() * 4 >= pairs);
            let p = z.as_mut_ptr();
            // SAFETY (all of it): every index is below `pairs`.
            let get = |i: usize| -> C { unsafe { (*p.add(2 * i), *p.add(2 * i + 1)) } };
            let set = |i: usize, x: C| unsafe { (*p.add(2 * i), *p.add(2 * i + 1)) = x };
            macro_rules! times {
                ($a:expr, $re:expr, $im:expr) => {{
                    let a = $a;
                    unsafe { ($nmadd(a.1, $im, v::mul(a.0, $re)), $madd(a.0, $im, v::mul(a.1, $re))) }
                }};
            }
            let mut size = pairs;
            if size.trailing_zeros() % 2 == 1 {
                size /= 2;
                for j in 0..size {
                    let (a, b) = (get(j), get(j + size));
                    set(j, plus(a, b));
                    set(j + size, minus(a, b));
                }
            }
            while size > 1 {
                let quarter = size / 4;
                // block == 0 has unity twiddles (1, 0): skip all three complex multiplies.
                for j in 0..quarter {
                    let (a0, a1, a2, a3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                    let (s0, s1, s2, d) = (plus(a0, a2), minus(a0, a2), plus(a1, a3), minus(a1, a3));
                    let (c3, c2) = turned(s1, d);
                    set(j, plus(s0, s2));
                    set(j + quarter, minus(s0, s2));
                    set(j + 2 * quarter, c2);
                    set(j + 3 * quarter, c3);
                }
                for block in 1..pairs / size {
                    let t = tw.block(block);
                    let at = block * size;
                    for j in at..at + quarter {
                        let (a0, a1, a2, a3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                        let (b1, b2, b3) = (times!(a1, t[0], t[1]), times!(a2, t[2], t[3]), times!(a3, t[4], t[5]));
                        let (s0, s1, s2, d) = (plus(a0, b2), minus(a0, b2), plus(b1, b3), minus(b1, b3));
                        let (c3, c2) = turned(s1, d);
                        set(j, plus(s0, s2));
                        set(j + quarter, minus(s0, s2));
                        set(j + 2 * quarter, c2);
                        set(j + 3 * quarter, c3);
                    }
                }
                size = quarter;
            }
            // Blocks of four bins: four of them side by side.
            for (cell, t) in (0..pairs).step_by(4).zip(&tw.0) {
                let (x0, x1, x2, x3) = (get(cell), get(cell + 1), get(cell + 2), get(cell + 3));
                let re = v::transpose([x0.0, x1.0, x2.0, x3.0]);
                let im = v::transpose([x0.1, x1.1, x2.1, x3.1]);
                let b1 = times!((re[1], im[1]), t[0], t[1]);
                let b2 = times!((re[2], im[2]), t[2], t[3]);
                let b3 = times!((re[3], im[3]), t[4], t[5]);
                let a0 = (re[0], im[0]);
                let (s0, s1, s2, d) = (plus(a0, b2), minus(a0, b2), plus(b1, b3), minus(b1, b3));
                let (c3, c2) = turned(s1, d);
                set(cell, plus(s0, s2));
                set(cell + 1, minus(s0, s2));
                set(cell + 2, c2);
                set(cell + 3, c3);
            }
        }

        /// From scrambled bins to time order, not scaled. Only the second half of the
        /// result is made, in its place; the first is left as it happens to be.
        $(#[$feature])?
        #[allow(unused_unsafe)]
        fn $inverse(z: &mut [V], tw: &Twiddles) {
            let pairs = z.len() / 2;
            assert!(pairs.is_power_of_two() && pairs >= 4 && tw.0.len() * 4 >= pairs);
            let p = z.as_mut_ptr();
            // SAFETY (all of it): every index is below `pairs`.
            let get = |i: usize| -> C { unsafe { (*p.add(2 * i), *p.add(2 * i + 1)) } };
            let set = |i: usize, x: C| unsafe { (*p.add(2 * i), *p.add(2 * i + 1)) = x };
            // By the conjugate.
            macro_rules! times {
                ($a:expr, $re:expr, $im:expr) => {{
                    let a = $a;
                    unsafe { ($madd(a.1, $im, v::mul(a.0, $re)), $nmadd(a.0, $im, v::mul(a.1, $re))) }
                }};
            }
            for (cell, t) in (0..pairs).step_by(4).zip(&tw.0) {
                let (c0, c1, c2, c3) = (get(cell), get(cell + 1), get(cell + 2), get(cell + 3));
                let (s0, s1, s2, s3) = (plus(c0, c1), minus(c0, c1), plus(c2, c3), minus(c2, c3));
                let (b1, b3) = turned(s1, s3);
                let a0 = plus(s0, s2);
                let (a1, a2, a3) = (times!(b1, t[0], t[1]), times!(minus(s0, s2), t[2], t[3]), times!(b3, t[4], t[5]));
                let re = v::transpose([a0.0, a1.0, a2.0, a3.0]);
                let im = v::transpose([a0.1, a1.1, a2.1, a3.1]);
                for k in 0..4 {
                    set(cell + k, (re[k], im[k]));
                }
            }
            let mut quarter = 1;
            while quarter * 8 <= pairs {
                let size = 4 * quarter;
                // block == 0 has unity twiddles (1, 0): skip all three complex multiplies.
                for j in 0..quarter {
                    let (c0, c1, c2, c3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                    let (s0, s1, s2, s3) = (plus(c0, c1), minus(c0, c1), plus(c2, c3), minus(c2, c3));
                    let (b1, b3) = turned(s1, s3);
                    set(j, plus(s0, s2));
                    set(j + quarter, b1);
                    set(j + 2 * quarter, minus(s0, s2));
                    set(j + 3 * quarter, b3);
                }
                for block in 1..pairs / size {
                    let t = tw.block(block);
                    let at = block * size;
                    for j in at..at + quarter {
                        let (c0, c1, c2, c3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                        let (s0, s1, s2, s3) = (plus(c0, c1), minus(c0, c1), plus(c2, c3), minus(c2, c3));
                        let (b1, b3) = turned(s1, s3);
                        set(j, plus(s0, s2));
                        set(j + quarter, times!(b1, t[0], t[1]));
                        set(j + 2 * quarter, times!(minus(s0, s2), t[2], t[3]));
                        set(j + 3 * quarter, times!(b3, t[4], t[5]));
                    }
                }
                quarter = size;
            }
            // The last pass has one block, without twiddles.
            if quarter * 2 == pairs {
                for j in 0..quarter {
                    set(j + quarter, minus(get(j), get(j + quarter)));
                }
            } else {
                for j in 0..quarter {
                    let (c0, c1, c2, c3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                    let (_, b3) = turned(minus(c0, c1), minus(c2, c3));
                    set(j + 2 * quarter, minus(plus(c0, c1), plus(c2, c3)));
                    set(j + 3 * quarter, b3);
                }
            }
        }

        /// Takes the newest spectrum of the input in `z` into `s`, in the place of the oldest, and leaves the sums of all products: with
        /// A in `z`, with C in `c`.
        $(#[$feature])?
        #[allow(unused_unsafe)]
        fn $products(z: &mut [V], c: &mut [V], s: &mut Spectra) {
            /// Pairs side by side: a sum waits some cycles for each of its products, others go on meanwhile.
            const SIDE: usize = 4;
            /// Tiles ahead that are fetched.
            const AHEAD: usize = 2;
            let (pairs, full, late) = (z.len() / 2, s.full, s.late);
            assert!(c.len() == z.len() && pairs % TILE == 0 && full + late > 0);
            assert!(s.ir.len() == pairs * full && s.input.len() == pairs * full && s.late_ir.len() == pairs * late / 2 && s.late_input.len() == pairs * late / 2);
            let (slot, late_slot) = (s.turn % full.max(1), s.turn % late.max(1));
            s.turn += 1;
            let (into, back) = (v::splat(INTO), v::splat(s.back));
            let (zp, cp) = (z.as_mut_ptr() as *mut [V; 2], c.as_mut_ptr() as *mut [V; 2]);
            for tile in 0..pairs / TILE {
                // SAFETY (all of it): within the lengths that were just looked at.
                unsafe {
                    let (x, h) = (s.input.as_mut_ptr().add(tile * full * TILE), s.ir.as_ptr().add(tile * full * TILE));
                    let (lx, lh) = (s.late_input.as_mut_ptr().add(tile * late * TILE / 2), s.late_ir.as_ptr().add(tile * late * TILE / 2));
                    half::fetch(x.wrapping_add(AHEAD * full * TILE), full * TILE);
                    half::fetch(h.wrapping_add(AHEAD * full * TILE), full * TILE);
                    half::fetch(lx.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
                    half::fetch(lh.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
                    let new = zp.add(tile * TILE);
                    if late > 0 {
                        // The oldest of the first ones goes on in half precision.
                        let old = if full > 0 { x.add(slot * TILE) } else { new };
                        for k in 0..TILE / 2 {
                            let ([a, b], [c, d]) = (*old.add(2 * k), *old.add(2 * k + 1));
                            let low = |x: V| v::within(v::mul(x, into), 65504.0);
                            *lx.add(late_slot * TILE / 2 + k) = [half::narrow(low(a), low(c)), half::narrow(low(b), low(d))];
                        }
                    }
                    let mut sums = [[zero(); 4]; TILE];
                    if full > 0 {
                        for k in 0..TILE {
                            *x.add(slot * TILE + k) = *new.add(k);
                        }
                        for (at, sums) in sums.chunks_exact_mut(SIDE).enumerate() {
                            let mut q = [[zero(); 4]; SIDE];
                            for part in 0..full {
                                let from = if slot >= part { slot - part } else { slot + full - part };
                                let (x, h) = (x.add(from * TILE + at * SIDE), h.add(part * TILE + at * SIDE));
                                for k in 0..SIDE {
                                    let ([re, im], [ar, ai, cr, ci], [s0, s1, s2, s3]) = (*x.add(k), *h.add(k), q[k]);
                                    let (s0, s1, s2, s3) = ($madd(re, ar, s0), $madd(re, ai, s1), $madd(re, cr, s2), $madd(re, ci, s3));
                                    q[k] = [$nmadd(im, ai, s0), $madd(im, ar, s1), $nmadd(im, ci, s2), $madd(im, cr, s3)];
                                }
                            }
                            sums.copy_from_slice(&q);
                        }
                    }
                    if late > 0 {
                        for (at, sums) in sums.chunks_exact_mut(SIDE).enumerate() {
                            let mut q = [[zero(); 4]; SIDE];
                            for part in 0..late {
                                let from = if late_slot >= part { late_slot - part } else { late_slot + late - part };
                                let (x, h) = (lx.add((from * TILE + at * SIDE) / 2), lh.add((part * TILE + at * SIDE) / 2));
                                for k in 0..SIDE / 2 {
                                    let ([re, im], [ar, ai, cr, ci]) = (*x.add(k), *h.add(k));
                                    let [s0, s1, s2, s3] = q[2 * k];
                                    let (s0, s1, s2, s3) = (half::madd_low(re, ar, s0), half::madd_low(re, ai, s1), half::madd_low(re, cr, s2), half::madd_low(re, ci, s3));
                                    q[2 * k] = [half::nmadd_low(im, ai, s0), half::madd_low(im, ar, s1), half::nmadd_low(im, ci, s2), half::madd_low(im, cr, s3)];
                                    let [s0, s1, s2, s3] = q[2 * k + 1];
                                    let (s0, s1, s2, s3) = (half::madd_high(re, ar, s0), half::madd_high(re, ai, s1), half::madd_high(re, cr, s2), half::madd_high(re, ci, s3));
                                    q[2 * k + 1] = [half::nmadd_high(im, ai, s0), half::madd_high(im, ar, s1), half::nmadd_high(im, ci, s2), half::madd_high(im, cr, s3)];
                                }
                            }
                            for (s, q) in sums.iter_mut().zip(q) {
                                *s = core::array::from_fn(|i| $madd(q[i], back, s[i]));
                            }
                        }
                    }
                    for (k, [ar, ai, cr, ci]) in sums.into_iter().enumerate() {
                        *new.add(k) = [ar, ai];
                        *cp.add(tile * TILE + k) = [cr, ci];
                    }
                }
            }
        }
    };
}

kernels!(forward_plain, inverse_plain, products_plain, v::madd, v::nmadd);
#[cfg(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64"))]
kernels!(forward_relaxed, inverse_relaxed, products_relaxed, v::madd_relaxed, v::nmadd_relaxed, cfg_attr(target_arch = "wasm32", target_feature(enable = "relaxed-simd")));

macro_rules! choose {
    ($plain:ident, $relaxed:ident, $($arg:expr),*) => {{
        #[cfg(any(all(target_arch = "wasm32", target_feature = "simd128"), target_arch = "aarch64"))]
        if crate::relaxed_enabled() {
            // SAFETY: the host checked for relaxed SIMD.
            #[allow(unused_unsafe)] // not unsafe on NEON
            return unsafe { $relaxed($($arg),*) };
        }
        $plain($($arg),*)
    }};
}

pub fn forward(z: &mut [V], tw: &Twiddles) {
    choose!(forward_plain, forward_relaxed, z, tw)
}

pub fn inverse(z: &mut [V], tw: &Twiddles) {
    choose!(inverse_plain, inverse_relaxed, z, tw)
}

pub fn products(z: &mut [V], c: &mut [V], s: &mut Spectra) {
    choose!(products_plain, products_relaxed, z, c, s)
}

/// Pairs of vectors, four bins each, that are worked on in one go.
const TILE: usize = 8;

/// What spectra of the input are multiplied with in half precision: that of any sound below 39 dB over full scale fits in.
const INTO: f32 = 1.0 / 64.0;

/// The spectra of a stage. For each tile of bins those of all partitions lie one after the other, so a run reads straight stretches of
/// memory, which are on their way before they are needed.
pub struct Spectra {
    pairs: usize,
    /// Partitions in single precision, and those after them in half.
    full: usize,
    late: usize,
    /// Of the room, as pairs of A and C, and of the input.
    ir: Vec<[V; 4]>,
    late_ir: Vec<[H; 4]>,
    input: Vec<[V; 2]>,
    late_input: Vec<[H; 2]>,
    /// Takes the scales of the late ones back.
    back: f32,
    /// Runs so far.
    turn: usize,
}

impl Spectra {
    /// `all`: pairs of A and C of each partition.
    pub fn new(all: &[Vec<[V; 4]>], full: usize) -> Spectra {
        let (pairs, late) = (all[0].len(), all.len() - full);
        let most = all[full..].iter().flatten().flatten().flat_map(|x| v::array(*x)).fold(1e-20f32, |m, x| m.max(x.abs()));
        // As large as fits, for the sake of the small ones.
        let up = 2f32.powi((4096.0 / most).log2().floor().min(100.0) as i32);
        let (mut ir, mut late_ir) = (Vec::with_capacity(pairs * full), Vec::with_capacity(pairs * late / 2));
        for tile in (0..pairs).step_by(TILE) {
            all[..full].iter().for_each(|p| ir.extend_from_slice(&p[tile..tile + TILE]));
            for p in &all[full..] {
                late_ir.extend(p[tile..tile + TILE].chunks_exact(2).map(|two| -> [H; 4] { core::array::from_fn(|i| half::narrow(v::mul(two[0][i], v::splat(up)), v::mul(two[1][i], v::splat(up)))) }));
            }
        }
        Spectra { pairs, full, late, ir, late_ir, input: vec![[zero(); 2]; pairs * full], late_input: vec![[half::zero(); 2]; pairs * late / 2], back: 1.0 / (up * INTO), turn: 0 }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub fn tile_count(&self) -> usize {
        self.pairs / TILE
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub fn push_zero_split(&mut self) {
        let (full, late, tiles) = (self.full, self.late, self.pairs / TILE);
        let (slot, late_slot) = (self.turn % full.max(1), self.turn % late.max(1));
        self.turn += 1;
        let into = v::splat(INTO);
        for tile in 0..tiles {
            unsafe {
                let x = self.input.as_mut_ptr().add(tile * full * TILE);
                let lx = self.late_input.as_mut_ptr().add(tile * late * TILE / 2);
                if late > 0 {
                    if full > 0 {
                        let low = |x: V| v::within(v::mul(x, into), 65504.0);
                        let old = x.add(slot * TILE);
                        for k in 0..TILE / 2 {
                            let ([a, b], [c, d]) = (*old.add(2 * k), *old.add(2 * k + 1));
                            *lx.add(late_slot * TILE / 2 + k) = [half::narrow(low(a), low(c)), half::narrow(low(b), low(d))];
                        }
                    } else {
                        for k in 0..TILE / 2 {
                            *lx.add(late_slot * TILE / 2 + k) = [half::zero(); 2];
                        }
                    }
                }
                if full > 0 {
                    for k in 0..TILE {
                        *x.add(slot * TILE + k) = [zero(); 2];
                    }
                }
            }
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub fn push_input_split(&mut self, re: &[f32], im: &[f32]) {
        let (full, late, tiles) = (self.full, self.late, self.pairs / TILE);
        let (slot, late_slot) = (self.turn % full.max(1), self.turn % late.max(1));
        self.turn += 1;
        let into = v::splat(INTO);
        let (rp, ip) = (re.as_ptr(), im.as_ptr());
        for tile in 0..tiles {
            let base = tile * TILE * 4;
            unsafe {
                let x = self.input.as_mut_ptr().add(tile * full * TILE);
                let lx = self.late_input.as_mut_ptr().add(tile * late * TILE / 2);
                if late > 0 {
                    let low = |x: V| v::within(v::mul(x, into), 65504.0);
                    if full > 0 {
                        let old = x.add(slot * TILE);
                        for k in 0..TILE / 2 {
                            let ([a, b], [c, d]) = (*old.add(2 * k), *old.add(2 * k + 1));
                            *lx.add(late_slot * TILE / 2 + k) = [half::narrow(low(a), low(c)), half::narrow(low(b), low(d))];
                        }
                    } else {
                        for k in 0..TILE / 2 {
                            let off = base + 8 * k;
                            let (a, b) = (v::load_u(rp.add(off)), v::load_u(ip.add(off)));
                            let (c, d) = (v::load_u(rp.add(off + 4)), v::load_u(ip.add(off + 4)));
                            *lx.add(late_slot * TILE / 2 + k) = [half::narrow(low(a), low(c)), half::narrow(low(b), low(d))];
                        }
                    }
                }
                if full > 0 {
                    for k in 0..TILE {
                        let off = base + 4 * k;
                        *x.add(slot * TILE + k) = [v::load_u(rp.add(off)), v::load_u(ip.add(off))];
                    }
                }
            }
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub fn mac_tiles_split(&self, tile_range: core::ops::Range<usize>, re: &mut [f32], im: &mut [f32], c_re: &mut [f32], c_im: &mut [f32]) {
        const SIDE: usize = 4;
        const AHEAD: usize = 2;
        let (full, late) = (self.full, self.late);
        let last_turn = self.turn.wrapping_sub(1);
        let (slot, late_slot) = (last_turn % full.max(1), last_turn % late.max(1));
        let back = v::splat(self.back);
        let (rp, ip, crp, cip) = (re.as_mut_ptr(), im.as_mut_ptr(), c_re.as_mut_ptr(), c_im.as_mut_ptr());
        for tile in tile_range {
            unsafe {
                let (x, h) = (self.input.as_ptr().add(tile * full * TILE), self.ir.as_ptr().add(tile * full * TILE));
                let (lx, lh) = (self.late_input.as_ptr().add(tile * late * TILE / 2), self.late_ir.as_ptr().add(tile * late * TILE / 2));
                half::fetch(x.wrapping_add(AHEAD * full * TILE), full * TILE);
                half::fetch(h.wrapping_add(AHEAD * full * TILE), full * TILE);
                half::fetch(lx.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
                half::fetch(lh.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
                let base = tile * TILE * 4;
                let mut sums = [[zero(); 4]; TILE];
                if full > 0 {
                    for (at, sums) in sums.chunks_exact_mut(SIDE).enumerate() {
                        let mut q = [[zero(); 4]; SIDE];
                        for part in 0..full {
                            let from = if slot >= part { slot - part } else { slot + full - part };
                            let (x, h) = (x.add(from * TILE + at * SIDE), h.add(part * TILE + at * SIDE));
                            for k in 0..SIDE {
                                let ([xr, xi], [ar, ai, cr, ci], [s0, s1, s2, s3]) = (*x.add(k), *h.add(k), q[k]);
                                let (s0, s1, s2, s3) = (v::madd_relaxed(xr, ar, s0), v::madd_relaxed(xr, ai, s1), v::madd_relaxed(xr, cr, s2), v::madd_relaxed(xr, ci, s3));
                                q[k] = [v::nmadd_relaxed(xi, ai, s0), v::madd_relaxed(xi, ar, s1), v::nmadd_relaxed(xi, ci, s2), v::madd_relaxed(xi, cr, s3)];
                            }
                        }
                        sums.copy_from_slice(&q);
                    }
                }
                if late > 0 {
                    for (at, sums) in sums.chunks_exact_mut(SIDE).enumerate() {
                        let mut q = [[zero(); 4]; SIDE];
                        for part in 0..late {
                            let from = if late_slot >= part { late_slot - part } else { late_slot + late - part };
                            let (x, h) = (lx.add((from * TILE + at * SIDE) / 2), lh.add((part * TILE + at * SIDE) / 2));
                            for k in 0..SIDE / 2 {
                                let ([xr, xi], [ar, ai, cr, ci]) = (*x.add(k), *h.add(k));
                                let [s0, s1, s2, s3] = q[2 * k];
                                let (s0, s1, s2, s3) = (half::madd_low(xr, ar, s0), half::madd_low(xr, ai, s1), half::madd_low(xr, cr, s2), half::madd_low(xr, ci, s3));
                                q[2 * k] = [half::nmadd_low(xi, ai, s0), half::madd_low(xi, ar, s1), half::nmadd_low(xi, ci, s2), half::madd_low(xi, cr, s3)];
                                let [s0, s1, s2, s3] = q[2 * k + 1];
                                let (s0, s1, s2, s3) = (half::madd_high(xr, ar, s0), half::madd_high(xr, ai, s1), half::madd_high(xr, cr, s2), half::madd_high(xr, ci, s3));
                                q[2 * k + 1] = [half::nmadd_high(xi, ai, s0), half::madd_high(xi, ar, s1), half::nmadd_high(xi, ci, s2), half::madd_high(xi, cr, s3)];
                            }
                        }
                        for (s, q) in sums.iter_mut().zip(q) {
                            *s = core::array::from_fn(|i| v::madd_relaxed(q[i], back, s[i]));
                        }
                    }
                }
                for (k, [ar, ai, cr, ci]) in sums.into_iter().enumerate() {
                    let off = base + 4 * k;
                    v::store_u(rp.add(off), ar);
                    v::store_u(ip.add(off), ai);
                    v::store_u(crp.add(off), cr);
                    v::store_u(cip.add(off), ci);
                }
            }
        }
    }

    /// Forgets the input.
    pub fn clear(&mut self) {
        self.input.fill([zero(); 2]);
        self.late_input.fill([half::zero(); 2]);
        self.turn = 0;
    }
}

/// `a[k] += conj(c[-k])`. In scrambled order -k is the place of k counted from the other
/// end of its octave (1, 2-3, 4-7, 8-15, ...).
pub fn add_mirrored(a: &mut [V], c: &[V]) {
    let cells = a.len() / 8;
    assert!(c.len() == a.len());
    // The first cell has the octaves below 16.
    let place = |x: &[V], p: usize| {
        let at = |im: usize| v::array(x[2 * (p % 4) + im])[p / 4];
        (at(0), at(1))
    };
    let mut first = [[[0.0f32; 4]; 2]; 4];
    for p in 0..16usize {
        let mirror = if p < 2 { p } else { (3 << p.ilog2()) - 1 - p };
        let ((re, im), (cr, ci)) = (place(a, p), place(c, mirror));
        first[p % 4][0][p / 4] = re + cr;
        first[p % 4][1][p / 4] = im - ci;
    }
    for (j, [re, im]) in first.into_iter().enumerate() {
        (a[2 * j], a[2 * j + 1]) = (v::from(re), v::from(im));
    }
    let mut octave = 1;
    while octave < cells {
        let to = a[8 * octave..16 * octave].chunks_exact_mut(2);
        let from = c[8 * octave..16 * octave].chunks_exact(2).rev();
        for (a, c) in to.zip(from) {
            a[0] = v::add(a[0], v::reverse(c[0]));
            a[1] = v::sub(a[1], v::reverse(c[1]));
        }
        octave *= 2;
    }
}

/// Time samples as real and imaginary parts, from pair `at` on.
pub fn load(z: &mut [V], at: usize, re: &[f32], im: &[f32]) {
    let to = z[2 * at..].chunks_exact_mut(2);
    for ((z, re), im) in to.zip(re.chunks_exact(4)).zip(im.chunks_exact(4)) {
        // SAFETY: chunks_exact(4) guarantees 4 contiguous f32s.
        unsafe {
            z[0] = v::load_u(re.as_ptr());
            z[1] = v::load_u(im.as_ptr());
        }
    }
}

/// Adds time samples from pair `at` on.
pub fn unload(z: &[V], at: usize, re: &mut [f32], im: &mut [f32]) {
    let from = z[2 * at..].chunks_exact(2);
    for ((z, re), im) in from.zip(re.chunks_exact_mut(4)).zip(im.chunks_exact_mut(4)) {
        // SAFETY: chunks_exact_mut(4) guarantees 4 contiguous f32s.
        unsafe {
            v::store_u(re.as_mut_ptr(), v::add(v::load_u(re.as_ptr()), z[0]));
            v::store_u(im.as_mut_ptr(), v::add(v::load_u(im.as_ptr()), z[1]));
        }
    }
}

/// Natural-order split-complex variant of `products` for Accelerate vDSP (`re`, `im` of length `n`).
/// Keeps `Spectra`'s tiled fp16fml layout untouched while avoiding any pack/unpack copy.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn products_split(re: &mut [f32], im: &mut [f32], c_re: &mut [f32], c_im: &mut [f32], s: &mut Spectra) {
    const SIDE: usize = 4;
    const AHEAD: usize = 2;
    let (pairs, full, late) = (re.len() / 4, s.full, s.late);
    debug_assert!(im.len() == re.len() && c_re.len() == re.len() && c_im.len() == re.len());
    debug_assert!(pairs % TILE == 0 && full + late > 0);
    let (slot, late_slot) = (s.turn % full.max(1), s.turn % late.max(1));
    s.turn += 1;
    let (into, back) = (v::splat(INTO), v::splat(s.back));
    let (rp, ip, crp, cip) = (re.as_mut_ptr(), im.as_mut_ptr(), c_re.as_mut_ptr(), c_im.as_mut_ptr());
    for tile in 0..pairs / TILE {
        unsafe {
            let (x, h) = (s.input.as_mut_ptr().add(tile * full * TILE), s.ir.as_ptr().add(tile * full * TILE));
            let (lx, lh) = (s.late_input.as_mut_ptr().add(tile * late * TILE / 2), s.late_ir.as_ptr().add(tile * late * TILE / 2));
            half::fetch(x.wrapping_add(AHEAD * full * TILE), full * TILE);
            half::fetch(h.wrapping_add(AHEAD * full * TILE), full * TILE);
            half::fetch(lx.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
            half::fetch(lh.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
            let base = tile * TILE * 4;
            if late > 0 {
                let low = |x: V| v::within(v::mul(x, into), 65504.0);
                if full > 0 {
                    let old = x.add(slot * TILE);
                    for k in 0..TILE / 2 {
                        let ([a, b], [c, d]) = (*old.add(2 * k), *old.add(2 * k + 1));
                        *lx.add(late_slot * TILE / 2 + k) = [half::narrow(low(a), low(c)), half::narrow(low(b), low(d))];
                    }
                } else {
                    for k in 0..TILE / 2 {
                        let off = base + 8 * k;
                        let (a, b) = (v::load_u(rp.add(off)), v::load_u(ip.add(off)));
                        let (c, d) = (v::load_u(rp.add(off + 4)), v::load_u(ip.add(off + 4)));
                        *lx.add(late_slot * TILE / 2 + k) = [half::narrow(low(a), low(c)), half::narrow(low(b), low(d))];
                    }
                }
            }
            let mut sums = [[zero(); 4]; TILE];
            if full > 0 {
                for k in 0..TILE {
                    let off = base + 4 * k;
                    *x.add(slot * TILE + k) = [v::load_u(rp.add(off)), v::load_u(ip.add(off))];
                }
                for (at, sums) in sums.chunks_exact_mut(SIDE).enumerate() {
                    let mut q = [[zero(); 4]; SIDE];
                    for part in 0..full {
                        let from = if slot >= part { slot - part } else { slot + full - part };
                        let (x, h) = (x.add(from * TILE + at * SIDE), h.add(part * TILE + at * SIDE));
                        for k in 0..SIDE {
                            let ([xr, xi], [ar, ai, cr, ci], [s0, s1, s2, s3]) = (*x.add(k), *h.add(k), q[k]);
                            let (s0, s1, s2, s3) = (v::madd_relaxed(xr, ar, s0), v::madd_relaxed(xr, ai, s1), v::madd_relaxed(xr, cr, s2), v::madd_relaxed(xr, ci, s3));
                            q[k] = [v::nmadd_relaxed(xi, ai, s0), v::madd_relaxed(xi, ar, s1), v::nmadd_relaxed(xi, ci, s2), v::madd_relaxed(xi, cr, s3)];
                        }
                    }
                    sums.copy_from_slice(&q);
                }
            }
            if late > 0 {
                for (at, sums) in sums.chunks_exact_mut(SIDE).enumerate() {
                    let mut q = [[zero(); 4]; SIDE];
                    for part in 0..late {
                        let from = if late_slot >= part { late_slot - part } else { late_slot + late - part };
                        let (x, h) = (lx.add((from * TILE + at * SIDE) / 2), lh.add((part * TILE + at * SIDE) / 2));
                        for k in 0..SIDE / 2 {
                            let ([xr, xi], [ar, ai, cr, ci]) = (*x.add(k), *h.add(k));
                            let [s0, s1, s2, s3] = q[2 * k];
                            let (s0, s1, s2, s3) = (half::madd_low(xr, ar, s0), half::madd_low(xr, ai, s1), half::madd_low(xr, cr, s2), half::madd_low(xr, ci, s3));
                            q[2 * k] = [half::nmadd_low(xi, ai, s0), half::madd_low(xi, ar, s1), half::nmadd_low(xi, ci, s2), half::madd_low(xi, cr, s3)];
                            let [s0, s1, s2, s3] = q[2 * k + 1];
                            let (s0, s1, s2, s3) = (half::madd_high(xr, ar, s0), half::madd_high(xr, ai, s1), half::madd_high(xr, cr, s2), half::madd_high(xr, ci, s3));
                            q[2 * k + 1] = [half::nmadd_high(xi, ai, s0), half::madd_high(xi, ar, s1), half::nmadd_high(xi, ci, s2), half::madd_high(xi, cr, s3)];
                        }
                    }
                    for (s, q) in sums.iter_mut().zip(q) {
                        *s = core::array::from_fn(|i| v::madd_relaxed(q[i], back, s[i]));
                    }
                }
            }
            for (k, [ar, ai, cr, ci]) in sums.into_iter().enumerate() {
                let off = base + 4 * k;
                v::store_u(rp.add(off), ar);
                v::store_u(ip.add(off), ai);
                v::store_u(crp.add(off), cr);
                v::store_u(cip.add(off), ci);
            }
        }
    }
}

/// Natural-order `a[k] += conj(c[(n - k) % n])` for split-complex arrays of length `n` (multiple of 4).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn add_mirrored_split(a_re: &mut [f32], a_im: &mut [f32], c_re: &[f32], c_im: &[f32]) {
    let n = a_re.len();
    debug_assert!(n >= 4 && n.is_power_of_two() && a_im.len() == n && c_re.len() == n && c_im.len() == n);
    // Bin 0 mirrors to 0; bins 1..4 mirror to n-1..n-3.
    a_re[0] += c_re[0];
    a_im[0] -= c_im[0];
    for k in 1..4 {
        a_re[k] += c_re[n - k];
        a_im[k] -= c_im[n - k];
    }
    let mut k = 4;
    while k < n {
        // Mirror of [k, k+1, k+2, k+3] is [n-k, n-k-1, n-k-2, n-k-3];
        // load [n-k-3, n-k-2, n-k-1, n-k] and reverse.
        // SAFETY: k >= 4 and k + 4 <= n => n - k - 3 >= 1 and <= n - 4.
        unsafe {
            let cr = v::reverse(v::load_u(c_re.as_ptr().add(n - k - 3)));
            let ci = v::reverse(v::load_u(c_im.as_ptr().add(n - k - 3)));
            let ar = v::load_u(a_re.as_ptr().add(k));
            let ai = v::load_u(a_im.as_ptr().add(k));
            v::store_u(a_re.as_mut_ptr().add(k), v::add(ar, cr));
            v::store_u(a_im.as_mut_ptr().add(k), v::sub(ai, ci));
        }
        k += 4;
    }
}

/// Natural-order split-complex `load`: copies `re` and `im` into contiguous scratch slices.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn unload_split(re: &[f32], im: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
    debug_assert!(re.len() == out_l.len() && im.len() == out_r.len() && re.len() % 4 == 0);
    let n = re.len();
    let mut i = 0;
    while i < n {
        unsafe {
            v::store_u(out_l.as_mut_ptr().add(i), v::add(v::load_u(out_l.as_ptr().add(i)), v::load_u(re.as_ptr().add(i))));
            v::store_u(out_r.as_mut_ptr().add(i), v::add(v::load_u(out_r.as_ptr().add(i)), v::load_u(im.as_ptr().add(i))));
        }
        i += 4;
    }
}

/// Natural-order split-complex `add_scaled`: `out += (re + i im) * h`.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn add_scaled_split(out: &mut [[V; 4]], which: usize, (re, im): (f32, f32), h_re: &[f32], h_im: &[f32]) {
    let (re, im) = (v::splat(re), v::splat(im));
    for (i, o) in out.iter_mut().enumerate() {
        let (hr, hi) = unsafe { (v::load_u(h_re.as_ptr().add(4 * i)), v::load_u(h_im.as_ptr().add(4 * i))) };
        o[2 * which] = v::add(o[2 * which], v::nmadd(im, hi, v::mul(re, hr)));
        o[2 * which + 1] = v::add(o[2 * which + 1], v::madd(im, hr, v::mul(re, hi)));
    }
}

// ---------------------------------------------------------------------------
// Real-FFT (vDSP_fft_zrip) topology-aware split-complex kernels (Apple silicon)
// ---------------------------------------------------------------------------

/// Effective convolution topology detected from routing paths and IR equality.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RealTopo {
    /// Identical IR on L and R with no cross-paths (1 IR spectrum per partition).
    Mono,
    /// Independent L and R IRs with no cross-paths (2 IR spectra per partition).
    Independent,
    /// Full 2x2 matrix LL, LR, RL, RR (4 IR spectra per partition).
    TrueStereo,
}

/// Deinterleaves `src` (`2 * k` real samples) into split-complex `(re, im)` for `vDSP_fft_zrip`.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[inline]
pub fn load_real_split(src: &[f32], re: &mut [f32], im: &mut [f32]) {
    let half = re.len().min(im.len()).min(src.len() / 2);
    use simd::*;
    let sp = src.as_ptr();
    let rp = re.as_mut_ptr();
    let ip = im.as_mut_ptr();
    let mut i = 0;
    while i + 4 <= half {
        // SAFETY: `i + 4 <= half` guarantees 8 floats in `src` and 4 each in `re`/`im`.
        unsafe {
            let a = v128_load(sp.add(2 * i).cast());
            let b = v128_load(sp.add(2 * i + 4).cast());
            v128_store(rp.add(i).cast(), i32x4_shuffle::<0, 2, 4, 6>(a, b));
            v128_store(ip.add(i).cast(), i32x4_shuffle::<1, 3, 5, 7>(a, b));
        }
        i += 4;
    }
    while i < half {
        re[i] = src[2 * i];
        im[i] = src[2 * i + 1];
        i += 1;
    }
}

/// Interleaves split-complex `(re, im)` and accumulates directly into `out` (overlap-save second half).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[inline]
pub fn unload_real_split_add(re: &[f32], im: &[f32], out: &mut [f32]) {
    let half = re.len().min(im.len()).min(out.len() / 2);
    use simd::*;
    let rp = re.as_ptr();
    let ip = im.as_ptr();
    let op = out.as_mut_ptr();
    let mut i = 0;
    while i + 4 <= half {
        // SAFETY: `i + 4 <= half` guarantees 4 floats each in `re`/`im` and 8 in `out`.
        unsafe {
            let rv = v128_load(rp.add(i).cast());
            let iv = v128_load(ip.add(i).cast());
            let e0 = i32x4_shuffle::<0, 4, 1, 5>(rv, iv);
            let e1 = i32x4_shuffle::<2, 6, 3, 7>(rv, iv);
            v128_store(op.add(2 * i).cast(), f32x4_add(v128_load(op.add(2 * i).cast()), e0));
            v128_store(op.add(2 * i + 4).cast(), f32x4_add(v128_load(op.add(2 * i + 4).cast()), e1));
        }
        i += 4;
    }
    while i < half {
        out[2 * i] += re[i];
        out[2 * i + 1] += im[i];
        i += 1;
    }
}

/// Copies `n = 2 * half` samples starting at wraparound offset `from` of `hist` into split `(re, im)`.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[inline]
pub fn load_real_ring(hist: &[f32], from: usize, re: &mut [f32], im: &mut [f32]) {
    let n = 2 * re.len();
    let first = n.min(hist.len() - from);
    if first == n {
        load_real_split(&hist[from..from + n], re, im);
    } else if first & 1 == 0 {
        let h1 = first / 2;
        load_real_split(&hist[from..from + first], &mut re[..h1], &mut im[..h1]);
        load_real_split(&hist[..n - first], &mut re[h1..], &mut im[h1..]);
    } else {
        let mask = hist.len() - 1;
        for i in 0..re.len() {
            re[i] = hist[(from + 2 * i) & mask];
            im[i] = hist[(from + 2 * i + 1) & mask];
        }
    }
}

/// Tiled, fp16fml-capable real-FFT spectrum storage.
/// `pairs = half / 4` (must be divisible by `TILE = 8`, true for all blocks >= 64).
/// Bin 0 stores real `(DC, Nyquist)` in separate full-precision arrays and is zeroed in
/// the tiled complex arrays so all SIMD MAC loops are 100% branch-free.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub struct SpectraReal {
    pub topo: RealTopo,
    pairs: usize,
    full: usize,
    late: usize,
    /// Shared input history ring (L and R side-by-side: `[xl_r, xl_i, xr_r, xr_i]`).
    input: Vec<[V; 4]>,
    late_input: Vec<[H; 4]>,
    /// Input bin-0 `(DC, Nyquist)` ring, length `full + late`, `[l_dc, l_nyq, r_dc, r_nyq]`.
    in_b0: Vec<[f32; 4]>,
    /// IR bin-0 `(DC, Nyquist)` per partition: `[ll_dc, ll_nyq, rr_dc, rr_nyq]` (unused lanes 0 for Mono).
    ir_b0: Vec<[f32; 4]>,
    /// Topology-specialized tiled IR spectra (`Mono` or `Independent`; `TrueStereo` uses `Spectra`).
    ir_mono: Vec<[V; 2]>,
    late_ir_mono: Vec<[H; 2]>,
    ir_indep: Vec<[V; 4]>,
    late_ir_indep: Vec<[H; 4]>,
    back: f32,
    turn: usize,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
impl SpectraReal {
    /// `parts`: per-partition split-complex spectra for `[L, R]` (each `(re, im)` of length `half`).
    /// For `Mono`, only index 0 (`LL`) is read. For `Independent`, indices 0 (`LL`) and 1 (`RR`).
    pub fn new(topo: RealTopo, parts: &[[(Vec<f32>, Vec<f32>); 2]], full: usize) -> SpectraReal {
        debug_assert!(matches!(topo, RealTopo::Mono | RealTopo::Independent));
        let half = parts[0][0].0.len();
        let pairs = half / 4;
        debug_assert!(pairs % TILE == 0);
        let total = parts.len();
        let late = total - full;

        // Extract exact bin-0 (DC, Nyquist) for every partition.
        let ir_b0: Vec<[f32; 4]> = parts.iter().map(|p| {
            [p[0].0[0], p[0].1[0], p[1].0[0], p[1].1[0]]
        }).collect();

        // Compute scale factor `up` from the active late-partition IR bins (excluding bin 0).
        let mut most = 1e-20f32;
        let active_chs: &[usize] = match topo {
            RealTopo::Mono => &[0],
            RealTopo::Independent => &[0, 1],
            RealTopo::TrueStereo => unreachable!("TrueStereo uses complex Spectra"),
        };
        for p in &parts[full..] {
            for &ch in active_chs {
                for (&r, &i) in p[ch].0.iter().zip(&p[ch].1).skip(1) {
                    most = most.max(r.abs()).max(i.abs());
                }
            }
        }
        let up = 2f32.powi((4096.0 / most).log2().floor().min(100.0) as i32);
        let up_v = v::splat(up);

        let load_q = |p: &(Vec<f32>, Vec<f32>), q: usize| -> (V, V) {
            let off = 4 * q;
            // SAFETY: `off + 4 <= half`.
            let (mut r, mut i) = unsafe { (v::load_u(p.0.as_ptr().add(off)), v::load_u(p.1.as_ptr().add(off))) };
            if q == 0 {
                // Zero bin 0 in tiled arrays; bin 0 is accumulated exactly via `ir_b0` / `in_b0`.
                let mut ra = v::array(r);
                let mut ia = v::array(i);
                ra[0] = 0.0;
                ia[0] = 0.0;
                r = v::from(ra);
                i = v::from(ia);
            }
            (r, i)
        };

        let (mut ir_mono, mut late_ir_mono) = (Vec::new(), Vec::new());
        let (mut ir_indep, mut late_ir_indep) = (Vec::new(), Vec::new());

        match topo {
            RealTopo::Mono => {
                ir_mono.reserve_exact(pairs * full);
                late_ir_mono.reserve_exact(pairs * late / 2);
                for tile in (0..pairs).step_by(TILE) {
                    for p in &parts[..full] {
                        for k in 0..TILE {
                            let (r, i) = load_q(&p[0], tile + k);
                            ir_mono.push([r, i]);
                        }
                    }
                    for p in &parts[full..] {
                        for k in 0..TILE / 2 {
                            let (r0, i0) = load_q(&p[0], tile + 2 * k);
                            let (r1, i1) = load_q(&p[0], tile + 2 * k + 1);
                            late_ir_mono.push([
                                half::narrow(v::mul(r0, up_v), v::mul(r1, up_v)),
                                half::narrow(v::mul(i0, up_v), v::mul(i1, up_v)),
                            ]);
                        }
                    }
                }
            }
            RealTopo::Independent => {
                ir_indep.reserve_exact(pairs * full);
                late_ir_indep.reserve_exact(pairs * late / 2);
                for tile in (0..pairs).step_by(TILE) {
                    for p in &parts[..full] {
                        for k in 0..TILE {
                            let (lr, li) = load_q(&p[0], tile + k);
                            let (rr, ri) = load_q(&p[1], tile + k);
                            ir_indep.push([lr, li, rr, ri]);
                        }
                    }
                    for p in &parts[full..] {
                        for k in 0..TILE / 2 {
                            let (lr0, li0) = load_q(&p[0], tile + 2 * k);
                            let (lr1, li1) = load_q(&p[0], tile + 2 * k + 1);
                            let (rr0, ri0) = load_q(&p[1], tile + 2 * k);
                            let (rr1, ri1) = load_q(&p[1], tile + 2 * k + 1);
                            late_ir_indep.push([
                                half::narrow(v::mul(lr0, up_v), v::mul(lr1, up_v)),
                                half::narrow(v::mul(li0, up_v), v::mul(li1, up_v)),
                                half::narrow(v::mul(rr0, up_v), v::mul(rr1, up_v)),
                                half::narrow(v::mul(ri0, up_v), v::mul(ri1, up_v)),
                            ]);
                        }
                    }
                }
            }
            RealTopo::TrueStereo => unreachable!("TrueStereo uses complex Spectra"),
        }

        SpectraReal {
            topo,
            pairs,
            full,
            late,
            input: vec![[zero(); 4]; pairs * full],
            late_input: vec![[half::zero(); 4]; pairs * late / 2],
            in_b0: vec![[0.0; 4]; full + late],
            ir_b0,
            ir_mono,
            late_ir_mono,
            ir_indep,
            late_ir_indep,
            back: 1.0 / (up * INTO),
            turn: 0,
        }
    }

    pub fn tile_count(&self) -> usize {
        self.pairs / TILE
    }

    pub fn clear(&mut self) {
        self.input.fill([zero(); 4]);
        self.late_input.fill([half::zero(); 4]);
        self.in_b0.fill([0.0; 4]);
        self.turn = 0;
    }

    /// Pushes an all-zero input window (for `skip_run`).
    pub fn push_zero(&mut self) {
        let (full, late, tiles) = (self.full, self.late, self.pairs / TILE);
        let (slot, late_slot) = (self.turn % full.max(1), self.turn % late.max(1));
        let b0_len = self.in_b0.len();
        self.in_b0[self.turn % b0_len] = [0.0; 4];
        self.turn += 1;
        for tile in 0..tiles {
            unsafe {
                let x = self.input.as_mut_ptr().add(tile * full * TILE);
                let lx = self.late_input.as_mut_ptr().add(tile * late * TILE / 2);
                if late > 0 {
                    if full > 0 {
                        let old = x.add(slot * TILE);
                        for k in 0..TILE / 2 {
                            let [a0, a1, a2, a3] = *old.add(2 * k);
                            let [b0, b1, b2, b3] = *old.add(2 * k + 1);
                            let low = |v: V| v::within(v::mul(v, v::splat(INTO)), 65504.0);
                            *lx.add(late_slot * TILE / 2 + k) = [
                                half::narrow(low(a0), low(b0)),
                                half::narrow(low(a1), low(b1)),
                                half::narrow(low(a2), low(b2)),
                                half::narrow(low(a3), low(b3)),
                            ];
                        }
                    } else {
                        for k in 0..TILE / 2 {
                            *lx.add(late_slot * TILE / 2 + k) = [half::zero(); 4];
                        }
                    }
                }
                if full > 0 {
                    for k in 0..TILE {
                        *x.add(slot * TILE + k) = [zero(); 4];
                    }
                }
            }
        }
    }

    /// Pushes a new spectrum into the ring slot and advances `turn`.
    pub fn push_input(&mut self, re_l: &[f32], im_l: &[f32], re_r: &[f32], im_r: &[f32]) {
        let (full, late, tiles) = (self.full, self.late, self.pairs / TILE);
        let (slot, late_slot) = (self.turn % full.max(1), self.turn % late.max(1));
        let b0_len = self.in_b0.len();
        self.in_b0[self.turn % b0_len] = [re_l[0], im_l[0], re_r[0], im_r[0]];
        self.turn += 1;
        let into = v::splat(INTO);
        let (rlp, ilp, rrp, irp) = (re_l.as_ptr(), im_l.as_ptr(), re_r.as_ptr(), im_r.as_ptr());
        for tile in 0..tiles {
            let base = tile * TILE * 4;
            unsafe {
                let x = self.input.as_mut_ptr().add(tile * full * TILE);
                let lx = self.late_input.as_mut_ptr().add(tile * late * TILE / 2);
                if late > 0 {
                    let low = |x: V| v::within(v::mul(x, into), 65504.0);
                    if full > 0 {
                        let old = x.add(slot * TILE);
                        for k in 0..TILE / 2 {
                            let [a0, a1, a2, a3] = *old.add(2 * k);
                            let [b0, b1, b2, b3] = *old.add(2 * k + 1);
                            *lx.add(late_slot * TILE / 2 + k) = [
                                half::narrow(low(a0), low(b0)),
                                half::narrow(low(a1), low(b1)),
                                half::narrow(low(a2), low(b2)),
                                half::narrow(low(a3), low(b3)),
                            ];
                        }
                    } else {
                        for k in 0..TILE / 2 {
                            let off = base + 8 * k;
                            *lx.add(late_slot * TILE / 2 + k) = [
                                half::narrow(low(v::load_u(rlp.add(off))), low(v::load_u(rlp.add(off + 4)))),
                                half::narrow(low(v::load_u(ilp.add(off))), low(v::load_u(ilp.add(off + 4)))),
                                half::narrow(low(v::load_u(rrp.add(off))), low(v::load_u(rrp.add(off + 4)))),
                                half::narrow(low(v::load_u(irp.add(off))), low(v::load_u(irp.add(off + 4)))),
                            ];
                        }
                    }
                }
                if full > 0 {
                    for k in 0..TILE {
                        let off = base + 4 * k;
                        *x.add(slot * TILE + k) = [
                            v::load_u(rlp.add(off)),
                            v::load_u(ilp.add(off)),
                            v::load_u(rrp.add(off)),
                            v::load_u(irp.add(off)),
                        ];
                    }
                }
            }
        }
    }

    /// Computes exact scalar bin-0 `(DC, Nyquist)` output for the most recently pushed input.
    #[inline]
    fn bin0(&self) -> (f32, f32, f32, f32) {
        let b0_len = self.in_b0.len();
        let cur = self.turn.wrapping_sub(1) % b0_len;
        let (mut l_dc, mut l_nyq, mut r_dc, mut r_nyq) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        match self.topo {
            RealTopo::Mono => {
                for part in 0..b0_len {
                    let from = if cur >= part { cur - part } else { cur + b0_len - part };
                    let x = self.in_b0[from];
                    let h = self.ir_b0[part];
                    l_dc += x[0] * h[0];
                    l_nyq += x[1] * h[1];
                    r_dc += x[2] * h[0];
                    r_nyq += x[3] * h[1];
                }
            }
            RealTopo::Independent => {
                for part in 0..b0_len {
                    let from = if cur >= part { cur - part } else { cur + b0_len - part };
                    let x = self.in_b0[from];
                    let h = self.ir_b0[part];
                    l_dc += x[0] * h[0];
                    l_nyq += x[1] * h[1];
                    r_dc += x[2] * h[2];
                    r_nyq += x[3] * h[3];
                }
            }
            RealTopo::TrueStereo => unreachable!("TrueStereo uses complex Spectra"),
        }
        (l_dc, l_nyq, r_dc, r_nyq)
    }

    /// Computes MACs over `tile_range` for the most recently pushed input (for sliced/staggered stages).
    /// When `tile_range.start == 0`, writes exact bin-0 `(DC, Nyquist)`.
    pub fn mac_tiles(&self, tile_range: core::ops::Range<usize>, re_l: &mut [f32], im_l: &mut [f32], re_r: &mut [f32], im_r: &mut [f32]) {
        const SIDE: usize = 4;
        const AHEAD: usize = 2;
        let (full, late) = (self.full, self.late);
        let last_turn = self.turn.wrapping_sub(1);
        let (slot, late_slot) = (last_turn % full.max(1), last_turn % late.max(1));
        let back = v::splat(self.back);
        let (rlp, ilp, rrp, irp) = (re_l.as_mut_ptr(), im_l.as_mut_ptr(), re_r.as_mut_ptr(), im_r.as_mut_ptr());
        for tile in tile_range.clone() {
            let base = tile * TILE * 4;
            let mut sums = [[zero(); 4]; TILE];
            unsafe {
                let x = self.input.as_ptr().add(tile * full * TILE);
                let lx = self.late_input.as_ptr().add(tile * late * TILE / 2);
                half::fetch(x.wrapping_add(AHEAD * full * TILE), full * TILE);
                half::fetch(lx.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
                self.mac_one_tile(tile, slot, late_slot, x, lx, back, &mut sums);
                for (k, [lr, li, rr, ri]) in sums.into_iter().enumerate() {
                    let off = base + 4 * k;
                    v::store_u(rlp.add(off), lr);
                    v::store_u(ilp.add(off), li);
                    v::store_u(rrp.add(off), rr);
                    v::store_u(irp.add(off), ri);
                }
            }
        }
        if tile_range.start == 0 && !tile_range.is_empty() {
            let (l_dc, l_nyq, r_dc, r_nyq) = self.bin0();
            re_l[0] = l_dc;
            im_l[0] = l_nyq;
            re_r[0] = r_dc;
            im_r[0] = r_nyq;
        }
    }

    /// Fused push + MAC across all tiles in a single cache-hot pass (for unsliced stages).
    pub fn products_all(&mut self, re_l: &mut [f32], im_l: &mut [f32], re_r: &mut [f32], im_r: &mut [f32]) {
        const AHEAD: usize = 2;
        let (full, late, tiles) = (self.full, self.late, self.pairs / TILE);
        let (slot, late_slot) = (self.turn % full.max(1), self.turn % late.max(1));
        let b0_len = self.in_b0.len();
        self.in_b0[self.turn % b0_len] = [re_l[0], im_l[0], re_r[0], im_r[0]];
        self.turn += 1;
        let (into, back) = (v::splat(INTO), v::splat(self.back));
        let (rlp, ilp, rrp, irp) = (re_l.as_mut_ptr(), im_l.as_mut_ptr(), re_r.as_mut_ptr(), im_r.as_mut_ptr());
        for tile in 0..tiles {
            let base = tile * TILE * 4;
            let mut sums = [[zero(); 4]; TILE];
            unsafe {
                let x = self.input.as_mut_ptr().add(tile * full * TILE);
                let lx = self.late_input.as_mut_ptr().add(tile * late * TILE / 2);
                half::fetch(x.wrapping_add(AHEAD * full * TILE), full * TILE);
                half::fetch(lx.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
                if late > 0 {
                    let low = |x: V| v::within(v::mul(x, into), 65504.0);
                    if full > 0 {
                        let old = x.add(slot * TILE);
                        for k in 0..TILE / 2 {
                            let [a0, a1, a2, a3] = *old.add(2 * k);
                            let [b0, b1, b2, b3] = *old.add(2 * k + 1);
                            *lx.add(late_slot * TILE / 2 + k) = [
                                half::narrow(low(a0), low(b0)),
                                half::narrow(low(a1), low(b1)),
                                half::narrow(low(a2), low(b2)),
                                half::narrow(low(a3), low(b3)),
                            ];
                        }
                    } else {
                        for k in 0..TILE / 2 {
                            let off = base + 8 * k;
                            *lx.add(late_slot * TILE / 2 + k) = [
                                half::narrow(low(v::load_u(rlp.add(off))), low(v::load_u(rlp.add(off + 4)))),
                                half::narrow(low(v::load_u(ilp.add(off))), low(v::load_u(ilp.add(off + 4)))),
                                half::narrow(low(v::load_u(rrp.add(off))), low(v::load_u(rrp.add(off + 4)))),
                                half::narrow(low(v::load_u(irp.add(off))), low(v::load_u(irp.add(off + 4)))),
                            ];
                        }
                    }
                }
                if full > 0 {
                    for k in 0..TILE {
                        let off = base + 4 * k;
                        *x.add(slot * TILE + k) = [
                            v::load_u(rlp.add(off)),
                            v::load_u(ilp.add(off)),
                            v::load_u(rrp.add(off)),
                            v::load_u(irp.add(off)),
                        ];
                    }
                }
                self.mac_one_tile(tile, slot, late_slot, x, lx, back, &mut sums);
                for (k, [lr, li, rr, ri]) in sums.into_iter().enumerate() {
                    let off = base + 4 * k;
                    v::store_u(rlp.add(off), lr);
                    v::store_u(ilp.add(off), li);
                    v::store_u(rrp.add(off), rr);
                    v::store_u(irp.add(off), ri);
                }
            }
        }
        let (l_dc, l_nyq, r_dc, r_nyq) = self.bin0();
        re_l[0] = l_dc;
        im_l[0] = l_nyq;
        re_r[0] = r_dc;
        im_r[0] = r_nyq;
    }

    #[inline(always)]
    unsafe fn mac_one_tile(&self, tile: usize, slot: usize, late_slot: usize, x: *const [V; 4], lx: *const [H; 4], back: V, sums: &mut [[V; 4]; TILE]) {
        const SIDE: usize = 4;
        const AHEAD: usize = 2;
        let (full, late) = (self.full, self.late);
        match self.topo {
            RealTopo::Mono => {
                let h = self.ir_mono.as_ptr().add(tile * full * TILE);
                let lh = self.late_ir_mono.as_ptr().add(tile * late * TILE / 2);
                half::fetch(h.wrapping_add(AHEAD * full * TILE), full * TILE);
                half::fetch(lh.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
                if full > 0 {
                    for (at, s) in sums.chunks_exact_mut(SIDE).enumerate() {
                        let mut q = [[zero(); 4]; SIDE];
                        for part in 0..full {
                            let from = if slot >= part { slot - part } else { slot + full - part };
                            let (xp, hp) = (x.add(from * TILE + at * SIDE), h.add(part * TILE + at * SIDE));
                            for k in 0..SIDE {
                                let ([xlr, xli, xrr, xri], [hr, hi], [s0, s1, s2, s3]) = (*xp.add(k), *hp.add(k), q[k]);
                                let s0 = v::nmadd_relaxed(xli, hi, v::madd_relaxed(xlr, hr, s0));
                                let s1 = v::madd_relaxed(xli, hr, v::madd_relaxed(xlr, hi, s1));
                                let s2 = v::nmadd_relaxed(xri, hi, v::madd_relaxed(xrr, hr, s2));
                                let s3 = v::madd_relaxed(xri, hr, v::madd_relaxed(xrr, hi, s3));
                                q[k] = [s0, s1, s2, s3];
                            }
                        }
                        s.copy_from_slice(&q);
                    }
                }
                if late > 0 {
                    for (at, s) in sums.chunks_exact_mut(SIDE).enumerate() {
                        let mut q = [[zero(); 4]; SIDE];
                        for part in 0..late {
                            let from = if late_slot >= part { late_slot - part } else { late_slot + late - part };
                            let (xp, hp) = (lx.add((from * TILE + at * SIDE) / 2), lh.add((part * TILE + at * SIDE) / 2));
                            for k in 0..SIDE / 2 {
                                let ([xlr, xli, xrr, xri], [hr, hi]) = (*xp.add(k), *hp.add(k));
                                let [s0, s1, s2, s3] = q[2 * k];
                                q[2 * k] = [
                                    half::nmadd_low(xli, hi, half::madd_low(xlr, hr, s0)),
                                    half::madd_low(xli, hr, half::madd_low(xlr, hi, s1)),
                                    half::nmadd_low(xri, hi, half::madd_low(xrr, hr, s2)),
                                    half::madd_low(xri, hr, half::madd_low(xrr, hi, s3)),
                                ];
                                let [s0, s1, s2, s3] = q[2 * k + 1];
                                q[2 * k + 1] = [
                                    half::nmadd_high(xli, hi, half::madd_high(xlr, hr, s0)),
                                    half::madd_high(xli, hr, half::madd_high(xlr, hi, s1)),
                                    half::nmadd_high(xri, hi, half::madd_high(xrr, hr, s2)),
                                    half::madd_high(xri, hr, half::madd_high(xrr, hi, s3)),
                                ];
                            }
                        }
                        for (s, q) in s.iter_mut().zip(q) {
                            *s = core::array::from_fn(|i| v::madd_relaxed(q[i], back, s[i]));
                        }
                    }
                }
            }
            RealTopo::Independent => {
                let h = self.ir_indep.as_ptr().add(tile * full * TILE);
                let lh = self.late_ir_indep.as_ptr().add(tile * late * TILE / 2);
                half::fetch(h.wrapping_add(AHEAD * full * TILE), full * TILE);
                half::fetch(lh.wrapping_add(AHEAD * late * TILE / 2), late * TILE / 2);
                if full > 0 {
                    for (at, s) in sums.chunks_exact_mut(SIDE).enumerate() {
                        let mut q = [[zero(); 4]; SIDE];
                        for part in 0..full {
                            let from = if slot >= part { slot - part } else { slot + full - part };
                            let (xp, hp) = (x.add(from * TILE + at * SIDE), h.add(part * TILE + at * SIDE));
                            for k in 0..SIDE {
                                let ([xlr, xli, xrr, xri], [hlr, hli, hrr, hri], [s0, s1, s2, s3]) = (*xp.add(k), *hp.add(k), q[k]);
                                let s0 = v::nmadd_relaxed(xli, hli, v::madd_relaxed(xlr, hlr, s0));
                                let s1 = v::madd_relaxed(xli, hlr, v::madd_relaxed(xlr, hli, s1));
                                let s2 = v::nmadd_relaxed(xri, hri, v::madd_relaxed(xrr, hrr, s2));
                                let s3 = v::madd_relaxed(xri, hrr, v::madd_relaxed(xrr, hri, s3));
                                q[k] = [s0, s1, s2, s3];
                            }
                        }
                        s.copy_from_slice(&q);
                    }
                }
                if late > 0 {
                    for (at, s) in sums.chunks_exact_mut(SIDE).enumerate() {
                        let mut q = [[zero(); 4]; SIDE];
                        for part in 0..late {
                            let from = if late_slot >= part { late_slot - part } else { late_slot + late - part };
                            let (xp, hp) = (lx.add((from * TILE + at * SIDE) / 2), lh.add((part * TILE + at * SIDE) / 2));
                            for k in 0..SIDE / 2 {
                                let ([xlr, xli, xrr, xri], [hlr, hli, hrr, hri]) = (*xp.add(k), *hp.add(k));
                                let [s0, s1, s2, s3] = q[2 * k];
                                q[2 * k] = [
                                    half::nmadd_low(xli, hli, half::madd_low(xlr, hlr, s0)),
                                    half::madd_low(xli, hlr, half::madd_low(xlr, hli, s1)),
                                    half::nmadd_low(xri, hri, half::madd_low(xrr, hrr, s2)),
                                    half::madd_low(xri, hrr, half::madd_low(xrr, hri, s3)),
                                ];
                                let [s0, s1, s2, s3] = q[2 * k + 1];
                                q[2 * k + 1] = [
                                    half::nmadd_high(xli, hli, half::madd_high(xlr, hlr, s0)),
                                    half::madd_high(xli, hlr, half::madd_high(xlr, hli, s1)),
                                    half::nmadd_high(xri, hri, half::madd_high(xrr, hrr, s2)),
                                    half::madd_high(xri, hrr, half::madd_high(xrr, hri, s3)),
                                ];
                            }
                        }
                        for (s, q) in s.iter_mut().zip(q) {
                            *s = core::array::from_fn(|i| v::madd_relaxed(q[i], back, s[i]));
                        }
                    }
                }
            }
            RealTopo::TrueStereo => unreachable!("TrueStereo uses complex Spectra"),
        }
    }
}

/// `out += (re + i im) * h`, into one of the two spectra (0 or 1) of the pairs.
pub fn add_scaled(out: &mut [[V; 4]], which: usize, (re, im): (f32, f32), h: &[V]) {
    let (re, im) = (v::splat(re), v::splat(im));
    for (o, h) in out.iter_mut().zip(h.chunks_exact(2)) {
        o[2 * which] = v::add(o[2 * which], v::nmadd(im, h[1], v::mul(re, h[0])));
        o[2 * which + 1] = v::add(o[2 * which + 1], v::madd(im, h[0], v::mul(re, h[1])));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(n: usize) -> Vec<(f32, f32)> {
        (0..n).map(|i| (((i * 7919) % 1009) as f32 / 1009.0 - 0.5, ((i * 104729) % 997) as f32 / 997.0 - 0.5)).collect()
    }

    fn pack(x: &[(f32, f32)]) -> Vec<V> {
        let mut z = vec![zero(); vectors(x.len())];
        let (re, im): (Vec<f32>, Vec<f32>) = x.iter().copied().unzip();
        load(&mut z, 0, &re, &im);
        z
    }

    /// Bin k of a scrambled spectrum.
    fn bin(z: &[V], n: usize, k: usize) -> (f64, f64) {
        let p = k.reverse_bits() >> (usize::BITS - n.ilog2());
        let (cell, j, lane) = (p / 16, p % 4, p % 16 / 4);
        let at = |im: usize| v::array(z[8 * cell + 2 * j + im])[lane] as f64;
        (at(0), at(1))
    }

    #[test]
    fn forward_is_the_transform() {
        for n in [16usize, 32, 256, 512] {
            let (x, tw) = (signal(n), Twiddles::new(512));
            let mut z = pack(&x);
            forward(&mut z, &tw);
            for k in 0..n {
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (i, x) in x.iter().enumerate() {
                    let (s, c) = (-core::f64::consts::TAU * ((i * k) % n) as f64 / n as f64).sin_cos();
                    re += x.0 as f64 * c - x.1 as f64 * s;
                    im += x.0 as f64 * s + x.1 as f64 * c;
                }
                let got = bin(&z, n, k);
                assert!((got.0 - re).abs() + (got.1 - im).abs() < 2e-4, "{n} bin {k}: {got:?} {re} {im}");
            }
        }
    }

    #[test]
    fn inverse_gives_the_second_half() {
        for n in [16usize, 32, 256, 512, 8192] {
            let (x, tw) = (signal(n), Twiddles::new(n));
            let mut z = pack(&x);
            forward(&mut z, &tw);
            inverse(&mut z, &tw);
            let (mut re, mut im) = (vec![0.0; n / 2], vec![0.0; n / 2]);
            unload(&z, n / 8, &mut re, &mut im);
            for i in 0..n / 2 {
                let (r, m) = (re[i] / n as f32 - x[n / 2 + i].0, im[i] / n as f32 - x[n / 2 + i].1);
                assert!(r.abs() + m.abs() < 1e-6, "{n} sample {i}: {r} {m}");
            }
        }
    }

    #[test]
    fn mirrored_is_the_conjugate_of_minus_k() {
        for n in [16usize, 64, 256] {
            let (a, c) = (pack(&signal(n)), pack(&signal(2 * n)[n..]));
            let mut sum = a.clone();
            add_mirrored(&mut sum, &c);
            for k in 0..n {
                let (a, c, s) = (bin(&a, n, k), bin(&c, n, (n - k) % n), bin(&sum, n, k));
                assert!((a.0 + c.0 - s.0).abs() + (a.1 - c.1 - s.1).abs() < 1e-6, "{n} bin {k}");
            }
        }
    }
}
