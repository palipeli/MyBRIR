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
        Spectra { full, late, ir, late_ir, input: vec![[zero(); 2]; pairs * full], late_input: vec![[half::zero(); 2]; pairs * late / 2], back: 1.0 / (up * INTO), turn: 0 }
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
