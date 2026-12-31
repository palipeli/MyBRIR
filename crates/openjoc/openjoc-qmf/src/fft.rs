//! Unnormalized inverse complex FFT (positive exponent) for power-of-two sizes,
//! single precision (about -140 dB of rounding noise).

use std::f64::consts::PI;

/// Split-complex Stockham radix-4 (plus one radix-2) transform of `N` points.
#[derive(Debug)]
pub struct InverseFft<const N: usize> {
    /// `e^(2 pi i p / n)` for its powers 1..=3, stage by stage.
    twiddles: Vec<[[f32; 2]; 3]>,
}

impl<const N: usize> InverseFft<N> {
    #[must_use]
    pub fn new() -> Self {
        assert!(N.is_power_of_two());
        let mut twiddles = Vec::new();
        let mut n = N;
        while n >= 4 {
            for p in 0..n / 4 {
                twiddles.push(std::array::from_fn(|k| {
                    let angle = 2.0 * PI * ((k + 1) * p) as f64 / n as f64;
                    [angle.cos() as f32, angle.sin() as f32]
                }));
            }
            n /= 4;
        }
        Self { twiddles }
    }

    pub fn process(&self, re: &mut [f32; N], im: &mut [f32; N]) {
        let (mut re2, mut im2) = ([0.0; N], [0.0; N]);
        let (mut n, mut s, mut offset, mut swapped) = (N, 1, 0, false);
        while n > 1 {
            let (xr, xi, yr, yi) = if swapped {
                (&re2, &im2, &mut *re, &mut *im)
            } else {
                (&*re, &*im, &mut re2, &mut im2)
            };
            if n >= 4 {
                let m = n / 4;
                let twiddles = &self.twiddles[offset..offset + m];
                if s == 1 && m % 4 == 0 {
                    radix_four_first(xr, xi, yr, yi, m, twiddles);
                } else {
                    radix_four(xr, xi, yr, yi, m, s, twiddles);
                }
                offset += m;
                n = m;
                s *= 4;
            } else {
                let (ar, br) = xr.split_at(N / 2);
                let (ai, bi) = xi.split_at(N / 2);
                for q in 0..N / 2 {
                    yr[q] = ar[q] + br[q];
                    yi[q] = ai[q] + bi[q];
                    yr[q + N / 2] = ar[q] - br[q];
                    yi[q + N / 2] = ai[q] - bi[q];
                }
                n = 1;
            }
            swapped = !swapped;
        }
        if swapped {
            *re = re2;
            *im = im2;
        }
    }
}

impl<const N: usize> Default for InverseFft<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// `radix_four` for `s == 1`, four butterflies at a time.
fn radix_four_first(
    xr: &[f32],
    xi: &[f32],
    yr: &mut [f32],
    yi: &mut [f32],
    m: usize,
    twiddles: &[[[f32; 2]; 3]],
) {
    type Lanes = [f32; 4];
    let add = |a: Lanes, b: Lanes| -> Lanes { std::array::from_fn(|q| a[q] + b[q]) };
    let sub = |a: Lanes, b: Lanes| -> Lanes { std::array::from_fn(|q| a[q] - b[q]) };
    let mul = |a: Lanes, b: Lanes| -> Lanes { std::array::from_fn(|q| a[q] * b[q]) };
    let (xr, xi) = (&xr[..4 * m], &xi[..4 * m]);
    let outputs = yr[..4 * m].chunks_exact_mut(16).zip(yi[..4 * m].chunks_exact_mut(16));
    for (group, ((yr, yi), w)) in outputs.zip(twiddles.chunks_exact(4)).enumerate() {
        let load = |x: &[f32], k: usize| -> Lanes {
            x[4 * group + k * m..][..4].try_into().expect("four")
        };
        let (ar, br, cr, dr) = (load(xr, 0), load(xr, 1), load(xr, 2), load(xr, 3));
        let (ai, bi, ci, di) = (load(xi, 0), load(xi, 1), load(xi, 2), load(xi, 3));
        let (acr, aci, amr, ami) = (add(ar, cr), add(ai, ci), sub(ar, cr), sub(ai, ci));
        let (bdr, bdi) = (add(br, dr), add(bi, di));
        // i (b - d)
        let (jr, ji) = (sub(di, bi), sub(br, dr));
        let turn = |k: usize, r: Lanes, i: Lanes| {
            let wr: Lanes = std::array::from_fn(|q| w[q][k][0]);
            let wi: Lanes = std::array::from_fn(|q| w[q][k][1]);
            (sub(mul(r, wr), mul(i, wi)), add(mul(r, wi), mul(i, wr)))
        };
        let (y1r, y1i) = turn(0, add(amr, jr), add(ami, ji));
        let (y2r, y2i) = turn(1, sub(acr, bdr), sub(aci, bdi));
        let (y3r, y3i) = turn(2, sub(amr, jr), sub(ami, ji));
        transpose(yr, [add(acr, bdr), y1r, y2r, y3r]);
        transpose(yi, [add(aci, bdi), y1i, y2i, y3i]);
    }
}

#[inline(always)]
fn transpose(out: &mut [f32], rows: [[f32; 4]; 4]) {
    for (q, out) in out.chunks_exact_mut(4).enumerate() {
        out.copy_from_slice(&[rows[0][q], rows[1][q], rows[2][q], rows[3][q]]);
    }
}

fn quarters(x: &[f32], m: usize, s: usize, p: usize) -> [&[f32]; 4] {
    std::array::from_fn(|k| &x[s * (p + k * m)..][..s])
}

fn radix_four(
    xr: &[f32],
    xi: &[f32],
    yr: &mut [f32],
    yi: &mut [f32],
    m: usize,
    s: usize,
    twiddles: &[[[f32; 2]; 3]],
) {
    for (p, &[w1, w2, w3]) in twiddles.iter().enumerate() {
        let [ar, br, cr, dr] = quarters(xr, m, s, p);
        let [ai, bi, ci, di] = quarters(xi, m, s, p);
        let (y0r, rest) = yr[4 * s * p..][..4 * s].split_at_mut(s);
        let (y1r, rest) = rest.split_at_mut(s);
        let (y2r, y3r) = rest.split_at_mut(s);
        let (y0i, rest) = yi[4 * s * p..][..4 * s].split_at_mut(s);
        let (y1i, rest) = rest.split_at_mut(s);
        let (y2i, y3i) = rest.split_at_mut(s);
        for q in 0..s {
            let (acr, aci) = (ar[q] + cr[q], ai[q] + ci[q]);
            let (amr, ami) = (ar[q] - cr[q], ai[q] - ci[q]);
            let (bdr, bdi) = (br[q] + dr[q], bi[q] + di[q]);
            // i (b - d)
            let (jr, ji) = (di[q] - bi[q], br[q] - dr[q]);
            y0r[q] = acr + bdr;
            y0i[q] = aci + bdi;
            let (r, i) = (amr + jr, ami + ji);
            y1r[q] = r * w1[0] - i * w1[1];
            y1i[q] = r * w1[1] + i * w1[0];
            let (r, i) = (acr - bdr, aci - bdi);
            y2r[q] = r * w2[0] - i * w2[1];
            y2i[q] = r * w2[1] + i * w2[0];
            let (r, i) = (amr - jr, ami - ji);
            y3r[q] = r * w3[0] - i * w3[1];
            y3i[q] = r * w3[1] + i * w3[0];
        }
    }
}
