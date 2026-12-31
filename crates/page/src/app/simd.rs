//! Vectorised loops over samples (SIMD128 through `wide`).

use wide::f32x8;

/// Highest absolute sample.
pub fn peak(samples: &[f32]) -> f32 {
    let (blocks, rest) = samples.as_chunks::<8>();
    let top = blocks.iter().fold(f32x8::ZERO, |p, b| p.fast_max(f32x8::from(*b).abs()));
    rest.iter().map(|s| s.abs()).chain(top.to_array()).fold(0.0, f32::max)
}

pub fn scale(y: &mut [f32], a: f32) {
    let (blocks, rest) = y.as_chunks_mut::<8>();
    let gain = f32x8::splat(a);
    for b in blocks {
        *b = (f32x8::from(*b) * gain).to_array();
    }
    rest.iter_mut().for_each(|v| *v *= a);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_as_scalar() {
        let x: Vec<f32> = (0..1003).map(|i| ((i * 7919) % 211) as f32 / 211.0 - 0.6).collect();
        assert_eq!(peak(&x), x.iter().fold(0.0, |p: f32, v| p.max(v.abs())));
        let mut y = x.clone();
        scale(&mut y, 2.0);
        assert!(y.iter().zip(&x).all(|(y, x)| *y == x * 2.0));
    }
}
