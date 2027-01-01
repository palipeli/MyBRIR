//! Numbers in half precision, for what may have an error of a five-thousandth: the spectra of a room's late part, which is so quiet that
//! nobody hears it. They take half the memory. That counts more than the arithmetic: an audio thread finds the caches empty each time it
//! wakes. They are only kept so; products are added up in single precision.

#[cfg(target_arch = "aarch64")]
mod h {
    use core::arch::{aarch64::*, asm};
    use simd::v128 as V;

    #[derive(Clone, Copy)]
    #[repr(transparent)]
    pub struct H(uint16x8_t);

    pub fn zero() -> H {
        // SAFETY: NEON is always there, as in all of this.
        H(unsafe { vdupq_n_u16(0) })
    }

    fn single(x: V) -> float32x4_t {
        // SAFETY: the same size, and any bits are numbers.
        unsafe { core::mem::transmute(x) }
    }

    /// Eight numbers, rounded.
    #[inline(always)]
    pub fn narrow(low: V, high: V) -> H {
        let mut r: uint16x8_t;
        // SAFETY: registers only.
        unsafe {
            asm!("fcvtn {r:v}.4h, {a:v}.4s", r = lateout(vreg) r, a = in(vreg) single(low), options(pure, nomem, nostack, preserves_flags));
            asm!("fcvtn2 {r:v}.8h, {a:v}.4s", r = inout(vreg) r, a = in(vreg) single(high), options(pure, nomem, nostack, preserves_flags));
        }
        H(r)
    }

    macro_rules! long {
        ($name:ident, $instruction:literal) => {
            #[inline(always)]
            pub fn $name(a: H, b: H, c: V) -> V {
                let mut r = single(c);
                // SAFETY: registers only; every Apple silicon Mac has these instructions.
                unsafe { asm!(".arch_extension fp16fml", concat!($instruction, " {r:v}.4s, {a:v}.4h, {b:v}.4h"), r = inout(vreg) r, a = in(vreg) a.0, b = in(vreg) b.0, options(pure, nomem, nostack, preserves_flags)) };
                // SAFETY: as above.
                unsafe { core::mem::transmute(r) }
            }
        };
    }
    // c + a b and c - a b of the lower or the upper four.
    long!(madd_low, "fmlal");
    long!(madd_high, "fmlal2");
    long!(nmadd_low, "fmlsl");
    long!(nmadd_high, "fmlsl2");

    /// Will be read soon.
    #[inline(always)]
    pub fn fetch<T>(from: *const T, count: usize) {
        for at in (0..count * size_of::<T>()).step_by(128) {
            // SAFETY: a hint, for any address.
            unsafe { asm!("prfm pldl1keep, [{p}]", p = in(reg) from.cast::<u8>().wrapping_add(at), options(nostack, preserves_flags)) };
        }
    }
}

/// Elsewhere nothing is kept so (`convolver::HALF`).
#[cfg(not(target_arch = "aarch64"))]
mod h {
    use crate::fft::V;
    #[derive(Clone, Copy)]
    pub struct H;
    pub fn zero() -> H {
        H
    }
    pub fn narrow(_: V, _: V) -> H {
        H
    }
    pub fn madd_low(_: H, _: H, c: V) -> V {
        c
    }
    pub use self::{madd_low as madd_high, madd_low as nmadd_low, madd_low as nmadd_high};
    pub fn fetch<T>(_: *const T, _: usize) {}
}

pub use h::*;
