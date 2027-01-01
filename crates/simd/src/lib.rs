//! The vector operations of the audio cores, under their `core::arch::wasm32` names.
//!
//! On WASM these are the originals, so the web binaries do not change. On Apple silicon
//! each is the NEON instruction with the same result; only the relaxed multiply-adds
//! round once, as they may in the browser.
//!
//! Kernels are compiled where `any(all(target_arch = "wasm32", target_feature =
//! "simd128"), target_arch = "aarch64")` holds and have plain fallbacks elsewhere.

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub use core::arch::wasm32::*;

#[cfg(target_arch = "aarch64")]
pub use neon::*;

/// a b + c: rounded once on NEON, after each step in the browser.
#[cfg(target_arch = "aarch64")]
pub use neon::{f32x4_relaxed_madd as f32x4_madd, f64x2_relaxed_madd as f64x2_madd};
/// c - a b
#[cfg(target_arch = "aarch64")]
pub use neon::f32x4_relaxed_nmadd as f32x4_nmadd;

/// s + (a b - c d)
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn f32x4_add_difference(s: v128, a: v128, b: v128, c: v128, d: v128) -> v128 {
    f32x4_nmadd(c, d, f32x4_madd(a, b, s))
}
/// s + (a b + c d)
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn f32x4_add_sum(s: v128, a: v128, b: v128, c: v128, d: v128) -> v128 {
    f32x4_madd(c, d, f32x4_madd(a, b, s))
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
pub fn f32x4_add_difference(s: v128, a: v128, b: v128, c: v128, d: v128) -> v128 {
    f32x4_add(s, f32x4_sub(f32x4_mul(a, b), f32x4_mul(c, d)))
}
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
pub fn f32x4_add_sum(s: v128, a: v128, b: v128, c: v128, d: v128) -> v128 {
    f32x4_add(s, f32x4_add(f32x4_mul(a, b), f32x4_mul(c, d)))
}
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
pub fn f32x4_madd(a: v128, b: v128, c: v128) -> v128 {
    f32x4_add(f32x4_mul(a, b), c)
}
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
pub fn f32x4_nmadd(a: v128, b: v128, c: v128) -> v128 {
    f32x4_sub(c, f32x4_mul(a, b))
}
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
pub fn f64x2_madd(a: v128, b: v128, c: v128) -> v128 {
    f64x2_add(f64x2_mul(a, b), c)
}

#[cfg(target_arch = "aarch64")]
#[allow(non_camel_case_types)]
#[allow(clippy::missing_safety_doc)] // the same as the originals: valid pointers, any alignment
mod neon {
    use core::arch::aarch64::*;

    /// Any four 32-bit or two 64-bit lanes.
    pub type v128 = float32x4_t;

    // SAFETY, all of this file: every aarch64 target has NEON.

    macro_rules! casts {
        ($($to:ident, $from:ident, $ty:ty, $there:ident, $back:ident;)*) => {$(
            #[inline(always)]
            fn $to(a: v128) -> $ty {
                unsafe { $there(a) }
            }
            #[inline(always)]
            fn $from(a: $ty) -> v128 {
                unsafe { $back(a) }
            }
        )*};
    }
    casts! {
        d, from_d, float64x2_t, vreinterpretq_f64_f32, vreinterpretq_f32_f64;
        u, from_u, uint32x4_t, vreinterpretq_u32_f32, vreinterpretq_f32_u32;
        s, from_s, int32x4_t, vreinterpretq_s32_f32, vreinterpretq_f32_s32;
        ul, from_ul, uint64x2_t, vreinterpretq_u64_f32, vreinterpretq_f32_u64;
        sl, from_sl, int64x2_t, vreinterpretq_s64_f32, vreinterpretq_f32_s64;
    }

    macro_rules! two {
        ($($name:ident: $op:ident, $in:ident, $out:ident;)*) => {$(
            #[inline(always)]
            pub fn $name(a: v128, b: v128) -> v128 {
                $out(unsafe { $op($in(a), $in(b)) })
            }
        )*};
    }
    #[inline(always)]
    fn f(a: v128) -> v128 {
        a
    }
    two! {
        f32x4_add: vaddq_f32, f, f;
        f32x4_sub: vsubq_f32, f, f;
        f32x4_mul: vmulq_f32, f, f;
        f32x4_div: vdivq_f32, f, f;
        f64x2_add: vaddq_f64, d, from_d;
        f64x2_sub: vsubq_f64, d, from_d;
        f64x2_mul: vmulq_f64, d, from_d;
        f64x2_div: vdivq_f64, d, from_d;
        f64x2_max: vmaxq_f64, d, from_d;
        i32x4_add: vaddq_s32, s, from_s;
        i32x4_sub: vsubq_s32, s, from_s;
        i32x4_eq: vceqq_s32, s, from_u;
        i64x2_add: vaddq_s64, sl, from_sl;
        i64x2_eq: vceqq_s64, sl, from_ul;
        v128_and: vandq_u32, u, from_u;
        v128_or: vorrq_u32, u, from_u;
        v128_xor: veorq_u32, u, from_u;
    }

    #[inline(always)]
    pub fn f32x4(a: f32, b: f32, c: f32, d: f32) -> v128 {
        unsafe { vld1q_f32([a, b, c, d].as_ptr()) }
    }
    #[inline(always)]
    pub fn f64x2(a: f64, b: f64) -> v128 {
        from_d(unsafe { vld1q_f64([a, b].as_ptr()) })
    }
    #[inline(always)]
    pub fn f32x4_splat(a: f32) -> v128 {
        unsafe { vdupq_n_f32(a) }
    }
    #[inline(always)]
    pub fn f64x2_splat(a: f64) -> v128 {
        from_d(unsafe { vdupq_n_f64(a) })
    }
    #[inline(always)]
    pub fn i32x4_splat(a: i32) -> v128 {
        from_s(unsafe { vdupq_n_s32(a) })
    }
    #[inline(always)]
    pub fn i64x2_splat(a: i64) -> v128 {
        from_sl(unsafe { vdupq_n_s64(a) })
    }

    #[inline(always)]
    pub fn f32x4_abs(a: v128) -> v128 {
        unsafe { vabsq_f32(a) }
    }
    #[inline(always)]
    pub fn f64x2_neg(a: v128) -> v128 {
        from_d(unsafe { vnegq_f64(d(a)) })
    }
    #[inline(always)]
    pub fn f32x4_ne(a: v128, b: v128) -> v128 {
        from_u(unsafe { vmvnq_u32(vceqq_f32(a, b)) })
    }

    // The pseudo-minimum is `b < a ? b : a`, the pseudo-maximum `a < b ? b : a`.
    #[inline(always)]
    pub fn f32x4_pmin(a: v128, b: v128) -> v128 {
        unsafe { vbslq_f32(vcltq_f32(b, a), b, a) }
    }
    #[inline(always)]
    pub fn f32x4_pmax(a: v128, b: v128) -> v128 {
        unsafe { vbslq_f32(vcltq_f32(a, b), b, a) }
    }
    #[inline(always)]
    pub fn f64x2_pmin(a: v128, b: v128) -> v128 {
        from_d(unsafe { vbslq_f64(vcltq_f64(d(b), d(a)), d(b), d(a)) })
    }
    #[inline(always)]
    pub fn f64x2_pmax(a: v128, b: v128) -> v128 {
        from_d(unsafe { vbslq_f64(vcltq_f64(d(a), d(b)), d(b), d(a)) })
    }

    /// a b + c
    #[inline(always)]
    pub fn f32x4_relaxed_madd(a: v128, b: v128, c: v128) -> v128 {
        unsafe { vfmaq_f32(c, a, b) }
    }
    /// c - a b
    #[inline(always)]
    pub fn f32x4_relaxed_nmadd(a: v128, b: v128, c: v128) -> v128 {
        unsafe { vfmsq_f32(c, a, b) }
    }
    /// a b + c
    #[inline(always)]
    pub fn f64x2_relaxed_madd(a: v128, b: v128, c: v128) -> v128 {
        from_d(unsafe { vfmaq_f64(d(c), d(a), d(b)) })
    }
    /// c - a b
    #[inline(always)]
    pub fn f64x2_relaxed_nmadd(a: v128, b: v128, c: v128) -> v128 {
        from_d(unsafe { vfmsq_f64(d(c), d(a), d(b)) })
    }

    /// Bits of `a` where `mask` is set, of `b` elsewhere.
    #[inline(always)]
    pub fn v128_bitselect(a: v128, b: v128, mask: v128) -> v128 {
        unsafe { vbslq_f32(u(mask), a, b) }
    }
    #[inline(always)]
    pub fn v128_any_true(a: v128) -> bool {
        unsafe { vmaxvq_u32(u(a)) != 0 }
    }

    #[inline(always)]
    pub fn i32x4_shl(a: v128, by: u32) -> v128 {
        from_s(unsafe { vshlq_s32(s(a), vdupq_n_s32(by as i32 & 31)) })
    }
    #[inline(always)]
    pub fn u32x4_shr(a: v128, by: u32) -> v128 {
        from_u(unsafe { vshlq_u32(u(a), vdupq_n_s32(-(by as i32 & 31))) })
    }
    #[inline(always)]
    pub fn i64x2_shl(a: v128, by: u32) -> v128 {
        from_sl(unsafe { vshlq_s64(sl(a), vdupq_n_s64(by as i64 & 63)) })
    }
    #[inline(always)]
    pub fn u64x2_shr(a: v128, by: u32) -> v128 {
        from_ul(unsafe { vshlq_u64(ul(a), vdupq_n_s64(-(by as i64 & 63))) })
    }

    #[inline(always)]
    pub fn f32x4_floor(a: v128) -> v128 {
        unsafe { vrndmq_f32(a) }
    }
    #[inline(always)]
    pub fn i32x4_trunc_sat_f32x4(a: v128) -> v128 {
        from_s(unsafe { vcvtq_s32_f32(a) })
    }
    #[inline(always)]
    pub fn f32x4_convert_i32x4(a: v128) -> v128 {
        unsafe { vcvtq_f32_s32(s(a)) }
    }
    #[inline(always)]
    pub fn f64x2_promote_low_f32x4(a: v128) -> v128 {
        from_d(unsafe { vcvt_f64_f32(vget_low_f32(a)) })
    }
    #[inline(always)]
    pub fn f32x4_demote_f64x2_zero(a: v128) -> v128 {
        unsafe { vcombine_f32(vcvt_f32_f64(d(a)), vdup_n_f32(0.0)) }
    }

    #[inline(always)]
    pub fn f32x4_extract_lane<const N: usize>(a: v128) -> f32 {
        const { assert!(N < 4) };
        f32::from_bits(lane32(a, a, N))
    }
    #[inline(always)]
    pub fn f64x2_extract_lane<const N: usize>(a: v128) -> f64 {
        const { assert!(N < 2) };
        f64::from_bits(lane64(a, a, N))
    }
    #[inline(always)]
    pub fn f64x2_replace_lane<const N: usize>(a: v128, x: f64) -> v128 {
        const { assert!(N < 2) };
        from_d(unsafe { if N == 0 { vsetq_lane_f64::<0>(x, d(a)) } else { vsetq_lane_f64::<1>(x, d(a)) } })
    }

    // Lanes taken apart and put together again: the compiler makes one zip, uzp, trn,
    // ext, rev or dup of it.
    #[inline(always)]
    fn lane32(a: v128, b: v128, i: usize) -> u32 {
        let v = u(if i < 4 { a } else { b });
        unsafe {
            match i % 4 {
                0 => vgetq_lane_u32::<0>(v),
                1 => vgetq_lane_u32::<1>(v),
                2 => vgetq_lane_u32::<2>(v),
                _ => vgetq_lane_u32::<3>(v),
            }
        }
    }
    #[inline(always)]
    fn lane64(a: v128, b: v128, i: usize) -> u64 {
        let v = ul(if i < 2 { a } else { b });
        unsafe { if i % 2 == 0 { vgetq_lane_u64::<0>(v) } else { vgetq_lane_u64::<1>(v) } }
    }
    /// Lanes 0..4 are those of `a`, 4..8 those of `b`.
    #[inline(always)]
    pub fn i32x4_shuffle<const A: usize, const B: usize, const C: usize, const D: usize>(a: v128, b: v128) -> v128 {
        const { assert!(A < 8 && B < 8 && C < 8 && D < 8) };
        unsafe {
            let v = vdupq_n_u32(lane32(a, b, A));
            let v = vsetq_lane_u32::<1>(lane32(a, b, B), v);
            let v = vsetq_lane_u32::<2>(lane32(a, b, C), v);
            from_u(vsetq_lane_u32::<3>(lane32(a, b, D), v))
        }
    }
    /// Lanes 0..2 are those of `a`, 2..4 those of `b`.
    #[inline(always)]
    pub fn i64x2_shuffle<const A: usize, const B: usize>(a: v128, b: v128) -> v128 {
        const { assert!(A < 4 && B < 4) };
        from_ul(unsafe { vsetq_lane_u64::<1>(lane64(a, b, B), vdupq_n_u64(lane64(a, b, A))) })
    }
    pub use i32x4_shuffle as u32x4_shuffle;
    pub use i64x2_shuffle as u64x2_shuffle;

    #[inline(always)]
    pub unsafe fn v128_load(p: *const v128) -> v128 {
        vld1q_f32(p.cast())
    }
    #[inline(always)]
    pub unsafe fn v128_store(p: *mut v128, a: v128) {
        vst1q_f32(p.cast(), a)
    }
    #[inline(always)]
    pub unsafe fn v128_load32_splat(p: *const u32) -> v128 {
        from_u(vdupq_n_u32(p.read_unaligned()))
    }
    #[inline(always)]
    pub unsafe fn v128_load64_splat(p: *const u64) -> v128 {
        from_ul(vdupq_n_u64(p.read_unaligned()))
    }
    #[inline(always)]
    pub unsafe fn v128_load64_zero(p: *const u64) -> v128 {
        from_ul(vsetq_lane_u64::<0>(p.read_unaligned(), vdupq_n_u64(0)))
    }
    #[inline(always)]
    pub unsafe fn v128_store64_lane<const N: usize>(a: v128, p: *mut u64) {
        const { assert!(N < 2) };
        p.write_unaligned(lane64(a, a, N))
    }
}

#[cfg(all(test, target_arch = "aarch64"))]
mod tests {
    use super::*;

    fn floats(a: v128) -> [f32; 4] {
        [f32x4_extract_lane::<0>(a), f32x4_extract_lane::<1>(a), f32x4_extract_lane::<2>(a), f32x4_extract_lane::<3>(a)]
    }
    fn doubles(a: v128) -> [f64; 2] {
        [f64x2_extract_lane::<0>(a), f64x2_extract_lane::<1>(a)]
    }
    fn bits(a: v128) -> [u32; 4] {
        floats(a).map(f32::to_bits)
    }

    #[test]
    fn lanes_go_where_the_numbers_say() {
        let (a, b) = (f32x4(0.0, 1.0, 2.0, 3.0), f32x4(4.0, 5.0, 6.0, 7.0));
        assert_eq!(floats(i32x4_shuffle::<0, 4, 1, 5>(a, b)), [0.0, 4.0, 1.0, 5.0]);
        assert_eq!(floats(i32x4_shuffle::<7, 0, 6, 3>(a, b)), [7.0, 0.0, 6.0, 3.0]);
        assert_eq!(floats(i64x2_shuffle::<1, 2>(a, b)), [2.0, 3.0, 4.0, 5.0]);
        assert_eq!(doubles(f64x2_replace_lane::<1>(f64x2(1.0, 2.0), 3.0)), [1.0, 3.0]);
        let mut to = [9u64; 2];
        unsafe { v128_store64_lane::<1>(f64x2(1.0, 2.0), to.as_mut_ptr()) };
        assert_eq!(to, [2f64.to_bits(), 9]);
        assert_eq!(floats(unsafe { v128_load64_zero(floats(b).as_ptr().cast()) }), [4.0, 5.0, 0.0, 0.0]);
    }

    #[test]
    fn special_values_as_in_wasm() {
        let nan = f32::NAN;
        let (a, b) = (f32x4(nan, 1.0, 0.0, -0.0), f32x4(1.0, nan, -0.0, 0.0));
        // Neither compares, so the first operand stays, sign of zero included.
        for of in [f32x4_pmin, f32x4_pmax] {
            let x = floats(of(a, b));
            assert!(x[0].is_nan() && x[1] == 1.0 && x[2].is_sign_positive() && x[3].is_sign_negative());
        }
        assert_eq!(doubles(f64x2_pmin(f64x2(1.0, 5.0), f64x2(2.0, 4.0))), [1.0, 4.0]);
        assert_eq!(doubles(f64x2_pmax(f64x2(1.0, 5.0), f64x2(2.0, 4.0))), [2.0, 5.0]);
        assert!(f64x2_extract_lane::<0>(f64x2_max(f64x2(f64::NAN, 0.0), f64x2(1.0, 0.0))).is_nan());
        assert_eq!(bits(f32x4_ne(a, f32x4_splat(0.0))), [u32::MAX, u32::MAX, 0, 0]);
        assert!(v128_any_true(f32x4(0.0, 0.0, 0.0, -0.0)) && !v128_any_true(f32x4_splat(0.0)));
    }

    #[test]
    fn integers_and_conversions() {
        assert_eq!(bits(u32x4_shr(i32x4_splat(-1), 9)), [u32::MAX >> 9; 4]);
        assert_eq!(bits(i32x4_shl(i32x4_splat(3), 31)), [1 << 31; 4]);
        assert_eq!(doubles(u64x2_shr(i64x2_splat(-1), 1)).map(f64::to_bits), [u64::MAX >> 1; 2]);
        assert_eq!(doubles(i64x2_shl(i64x2_splat(1023), 52)), [1.0; 2]);
        assert_eq!(floats(f32x4_convert_i32x4(i32x4_sub(i32x4_splat(3), i32x4_splat(5)))), [-2.0; 4]);
        assert_eq!(floats(f32x4_demote_f64x2_zero(f64x2(1.5, -2.5))), [1.5, -2.5, 0.0, 0.0]);
        assert_eq!(doubles(f64x2_promote_low_f32x4(f32x4(1.5, -2.5, 8.0, 9.0))), [1.5, -2.5]);
        assert_eq!(bits(v128_bitselect(i32x4_splat(0x0f0f), i32x4_splat(0x3333), i32x4_splat(0x00ff))), [0x330f; 4]);
        let (a, b, c) = (f32x4_splat(3.0), f32x4_splat(4.0), f32x4_splat(20.0));
        assert_eq!((floats(f32x4_relaxed_madd(a, b, c))[0], floats(f32x4_relaxed_nmadd(a, b, c))[0]), (32.0, 8.0));
        let (a, b, c) = (f64x2_splat(3.0), f64x2_splat(4.0), f64x2_splat(20.0));
        assert_eq!((doubles(f64x2_relaxed_madd(a, b, c))[0], doubles(f64x2_relaxed_nmadd(a, b, c))[0]), (32.0, 8.0));
    }
}
