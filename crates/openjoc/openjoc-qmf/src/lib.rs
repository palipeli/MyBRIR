// pattern: Functional Core

//! Complex QMF analysis and synthesis from ETSI TS 103 420 clause 7.

use num_complex::Complex64;
use std::f64::consts::PI;
use std::sync::OnceLock;

mod fft;
mod radix_four;

pub use fft::InverseFft;

pub use radix_four::SinglePrecisionQmf64;

/// Position of the first sample that is NaN or infinite. Clean buffers, the
/// normal case, are scanned eight samples at a time.
#[must_use]
pub fn first_non_finite(samples: &[f64]) -> Option<usize> {
    let mut lanes = [0.0; 8];
    let mut chunks = samples.chunks_exact(8);
    for chunk in &mut chunks {
        for lane in 0..8 {
            // 0 for every finite sample, NaN otherwise
            lanes[lane] += chunk[lane] * 0.0;
        }
    }
    if lanes.iter().chain(chunks.remainder()).all(|value| value.is_finite()) {
        return None;
    }
    samples.iter().position(|value| !value.is_finite())
}

/// Number of complex QMF subbands mandated by clause 7.4.
pub const QMF_BANDS: usize = 64;
/// Fixed causal latency of the normative analysis/synthesis identity path.
pub const QMF_ROUNDTRIP_LATENCY_SAMPLES: usize = 577;
/// Length of the normative prototype and analysis state.
pub const QMF_LENGTH: usize = 640;
const SYNTHESIS_LENGTH: usize = 2 * QMF_LENGTH;

#[allow(dead_code)]
mod generated {
    include!("generated_etsi_tables.rs");
}

fn prototype() -> &'static [f32; QMF_LENGTH] {
    &generated::PROT64
}

/// The 64 complex subbands of one timeslot, real and imaginary parts apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bands {
    pub re: [f32; QMF_BANDS],
    pub im: [f32; QMF_BANDS],
}

impl Bands {
    pub const ZERO: Self = Self { re: [0.0; QMF_BANDS], im: [0.0; QMF_BANDS] };

    #[must_use]
    pub fn from_complex(bands: &[Complex64; QMF_BANDS]) -> Self {
        Self { re: bands.map(|v| v.re as f32), im: bands.map(|v| v.im as f32) }
    }

    #[must_use]
    pub fn to_complex(&self) -> [Complex64; QMF_BANDS] {
        std::array::from_fn(|k| Complex64::new(f64::from(self.re[k]), f64::from(self.im[k])))
    }

    fn is_zero(&self) -> bool {
        self.re.iter().chain(&self.im).all(|&v| v == 0.0)
    }
}

/// Twiddles of the 64-point FFT form of clause 7: the 64 odd frequencies
/// `w_k = pi (2k + 1) / 128` of a 128-sample real block.
struct Transform {
    fft: InverseFft<QMF_BANDS>,
    /// `e^(i pi m / 64)`
    shift: [[f32; QMF_BANDS]; 2],
    /// `e^(i w_k)`
    step: [[f32; QMF_BANDS]; 2],
    /// `e^(-i w_k / 2)`
    analysis: [[f32; QMF_BANDS]; 2],
    /// `e^(-i 127.5 w_k)`
    synthesis: [[f32; QMF_BANDS]; 2],
}

fn transform() -> &'static Transform {
    static TRANSFORM: OnceLock<Transform> = OnceLock::new();
    TRANSFORM.get_or_init(|| {
        let turns = |angle: &dyn Fn(usize) -> f64| {
            [
                std::array::from_fn(|k| angle(k).cos() as f32),
                std::array::from_fn(|k| angle(k).sin() as f32),
            ]
        };
        let phase = |k: usize| PI * (2 * k + 1) as f64 / 128.0;
        Transform {
            fft: InverseFft::new(),
            shift: turns(&|m| PI * m as f64 / 64.0),
            step: turns(&phase),
            analysis: turns(&|k| phase(k) * -0.5),
            synthesis: turns(&|k| phase(k) * -127.5),
        }
    })
}

fn reversed(x: &[f32; QMF_BANDS]) -> [f32; QMF_BANDS] {
    std::array::from_fn(|k| x[QMF_BANDS - 1 - k])
}

/// `sum over n of folded[n] e^(i w_k (n - 1/2))`
fn analyze_subbands(folded: &[f32; 2 * QMF_BANDS]) -> Bands {
    let t = transform();
    let (mut re, mut im) = ([0.0; QMF_BANDS], [0.0; QMF_BANDS]);
    let w = &t.shift;
    for m in 0..QMF_BANDS {
        let (even, odd) = (folded[2 * m], folded[2 * m + 1]);
        re[m] = even * w[0][m] - odd * w[1][m];
        im[m] = even * w[1][m] + odd * w[0][m];
    }
    t.fft.process(&mut re, &mut im);
    let (br, bi) = (reversed(&re), reversed(&im));
    let mut bands = Bands::ZERO;
    let (s, a) = (&t.step, &t.analysis);
    for k in 0..QMF_BANDS {
        let (or, oi) = (im[k] + bi[k], br[k] - re[k]);
        let r = re[k] + br[k] + (s[0][k] * or - s[1][k] * oi);
        let i = im[k] - bi[k] + (s[0][k] * oi + s[1][k] * or);
        bands.re[k] = (a[0][k] * r - a[1][k] * i) * 0.5;
        bands.im[k] = (a[0][k] * i + a[1][k] * r) * 0.5;
    }
    bands
}

/// `Re(sum over k of subbands[k] e^(i w_k (n - 127.5))) / 64`
fn synthesize_samples(subbands: &Bands, output: &mut [f32]) {
    if subbands.is_zero() {
        output.fill(0.0);
        return;
    }
    let t = transform();
    let w = &t.synthesis;
    let (mut ar, mut ai) = ([0.0; QMF_BANDS], [0.0; QMF_BANDS]);
    for k in 0..QMF_BANDS {
        ar[k] = subbands.re[k] * w[0][k] - subbands.im[k] * w[1][k];
        ai[k] = subbands.re[k] * w[1][k] + subbands.im[k] * w[0][k];
    }
    // The mirrored band, conjugated by the signs below
    let (br, bi) = (reversed(&ar), reversed(&ai));
    let (mut re, mut im) = ([0.0; QMF_BANDS], [0.0; QMF_BANDS]);
    let w = &t.step;
    for k in 0..QMF_BANDS {
        let (dr, di) = (ar[k] - br[k], ai[k] + bi[k]);
        re[k] = ar[k] + br[k] - (w[0][k] * di + w[1][k] * dr);
        im[k] = ai[k] - bi[k] + (w[0][k] * dr - w[1][k] * di);
    }
    t.fft.process(&mut re, &mut im);
    let w = &t.shift;
    for m in 0..QMF_BANDS {
        ar[m] = (re[m] * w[0][m] - im[m] * w[1][m]) * (1.0 / 128.0);
        ai[m] = (re[m] * w[1][m] + im[m] * w[0][m]) * (1.0 / 128.0);
    }
    for (pair, (&even, &odd)) in output.chunks_exact_mut(2).zip(ar.iter().zip(&ai)) {
        pair[0] = even;
        pair[1] = odd;
    }
}

/// Stateful implementation of the clause 7 transform pair. The name is
/// upstream's; the arithmetic is single precision.
#[derive(Clone, Debug)]
pub struct ReferenceQmf64F64 {
    /// Ring of 64-sample blocks, newest at `analysis_head`.
    analysis_state: [f32; QMF_LENGTH],
    analysis_head: usize,
    /// Ring of 128-sample blocks, newest at `synthesis_head`.
    synthesis_state: [f32; SYNTHESIS_LENGTH],
    synthesis_head: usize,
}

const FOLDS: usize = QMF_LENGTH / QMF_BANDS;

impl ReferenceQmf64F64 {
    /// Creates a transform with both normative history buffers initialized to zero.
    #[must_use]
    pub fn new() -> Self {
        Self {
            analysis_state: [0.0; QMF_LENGTH],
            analysis_head: 0,
            synthesis_state: [0.0; SYNTHESIS_LENGTH],
            synthesis_head: 0,
        }
    }

    /// Clears both analysis and synthesis history, for stream discontinuities.
    pub fn reset(&mut self) {
        self.analysis_state.fill(0.0);
        self.synthesis_state.fill(0.0);
    }

    /// Applies clauses 7.2 pseudocode 8 through 12 to one 64-sample block.
    #[must_use]
    pub fn analyze(&mut self, pcm: &[f64; QMF_BANDS]) -> [Complex64; QMF_BANDS] {
        self.analyze_bands(pcm).to_complex()
    }

    #[must_use]
    pub fn analyze_bands(&mut self, pcm: &[f64; QMF_BANDS]) -> Bands {
        self.analysis_head = (self.analysis_head + FOLDS - 1) % FOLDS;
        let newest = &mut self.analysis_state[self.analysis_head * QMF_BANDS..][..QMF_BANDS];
        for (destination, &sample) in newest.iter_mut().zip(pcm.iter().rev()) {
            *destination = sample as f32;
        }
        let mut folded = [0.0; 2 * QMF_BANDS];
        for fold in 0..FOLDS {
            let block = (self.analysis_head + fold) % FOLDS * QMF_BANDS;
            let state = &self.analysis_state[block..][..QMF_BANDS];
            let window = &prototype()[fold * QMF_BANDS..][..QMF_BANDS];
            let output = &mut folded[fold % 2 * QMF_BANDS..][..QMF_BANDS];
            for ((output, &sample), &weight) in output.iter_mut().zip(state).zip(window) {
                *output += sample * weight;
            }
        }
        if folded.iter().all(|&sample| sample == 0.0) {
            return Bands::ZERO;
        }
        analyze_subbands(&folded)
    }

    /// Applies clauses 7.3 pseudocode 13 through 17 to one complex timeslot.
    #[must_use]
    pub fn synthesize(&mut self, subbands: &[Complex64; QMF_BANDS]) -> [f64; QMF_BANDS] {
        self.synthesize_bands(&Bands::from_complex(subbands)).map(f64::from)
    }

    #[must_use]
    pub fn synthesize_bands(&mut self, subbands: &Bands) -> [f32; QMF_BANDS] {
        self.synthesis_head = (self.synthesis_head + FOLDS - 1) % FOLDS;
        let newest = self.synthesis_head * 2 * QMF_BANDS;
        synthesize_samples(
            subbands,
            &mut self.synthesis_state[newest..newest + 2 * QMF_BANDS],
        );

        let mut pcm = [0.0; QMF_BANDS];
        let folds: [(&[f32; QMF_BANDS], &[f32; QMF_BANDS]); FOLDS] = std::array::from_fn(|fold| {
            let block = (self.synthesis_head + fold) % FOLDS;
            let start = (2 * block + fold % 2) * QMF_BANDS;
            (
                self.synthesis_state[start..][..QMF_BANDS].try_into().expect("one block"),
                prototype()[fold * QMF_BANDS..][..QMF_BANDS].try_into().expect("one block"),
            )
        });
        // Eight outputs at a time stay in registers across the folds.
        for (group, output) in pcm.chunks_exact_mut(8).enumerate() {
            let mut sum = [0.0; 8];
            for (state, window) in &folds {
                let (state, window) = (&state[8 * group..][..8], &window[8 * group..][..8]);
                for lane in 0..8 {
                    sum[lane] += state[lane] * window[lane];
                }
            }
            output.copy_from_slice(&sum);
        }
        pcm
    }
}

impl Default for ReferenceQmf64F64 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analysis_phase(subband: usize, folded_index: usize) -> Complex64 {
        let angle = PI * (subband as f64 + 0.5) * (folded_index as f64 - 0.5) / QMF_BANDS as f64;
        Complex64::from_polar(1.0, angle)
    }

    fn synthesis_phase(sample_index: usize, subband: usize) -> Complex64 {
        // Clause 7.3 centers the synthesis index at j - 128 + 1/2.
        let angle = PI / 256.0 * (2 * subband + 1) as f64 * (2.0 * sample_index as f64 - 255.0);
        Complex64::from_polar(1.0, angle)
    }

    const IMPULSE_POSITIONS: [usize; 5] = [0, 1, 31, 32, 63];

    /// The reference keeps its own double-precision history.
    type History = [f64; QMF_LENGTH];

    fn analyze_indexed_reference(
        history: &mut History,
        pcm: &[f64; QMF_BANDS],
    ) -> [Complex64; QMF_BANDS] {
        history.copy_within(0..QMF_LENGTH - QMF_BANDS, QMF_BANDS);
        for (destination, sample) in history[..QMF_BANDS].iter_mut().zip(pcm.iter().rev()) {
            *destination = *sample;
        }

        let mut folded = [0.0; 2 * QMF_BANDS];
        for (index, value) in folded.iter_mut().enumerate() {
            for fold in 0..QMF_LENGTH / (2 * QMF_BANDS) {
                let window_index = index + fold * 2 * QMF_BANDS;
                *value += history[window_index] * f64::from(prototype()[window_index]);
            }
        }

        let mut subbands = [Complex64::ZERO; QMF_BANDS];
        for (subband, output) in subbands.iter_mut().enumerate() {
            for (index, sample) in folded.iter().copied().enumerate() {
                let phase = analysis_phase(subband, index);
                *output += Complex64::new(sample * phase.re, sample * phase.im);
            }
        }
        subbands
    }

    fn deterministic_block(block_index: usize) -> [f64; QMF_BANDS] {
        std::array::from_fn(|sample_index| {
            let residue = (block_index * 73 + sample_index * 19) % 503;
            let value = (residue as f64 - 251.0) / 256.0;
            if (block_index + sample_index) % 2 == 0 {
                value
            } else {
                -value
            }
        })
    }

    fn compare_block(
        candidate: &mut ReferenceQmf64F64,
        reference: &mut History,
        pcm: &[f64; QMF_BANDS],
        block_index: usize,
    ) {
        let expected = analyze_indexed_reference(reference, pcm);
        let actual = candidate.analyze(pcm);
        for (subband, (actual, expected)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                (actual.re - expected.re).abs() < 2e-5,
                "real component differs at block {block_index}, subband {subband}"
            );
            assert!(
                (actual.im - expected.im).abs() < 2e-5,
                "imaginary component differs at block {block_index}, subband {subband}"
            );
        }
    }

    fn compare_zero_flush(
        candidate: &mut ReferenceQmf64F64,
        reference: &mut History,
        next_block_index: &mut usize,
    ) {
        let alternating_signed_zero =
            std::array::from_fn(|index| if index % 2 == 0 { -0.0 } else { 0.0 });
        compare_block(
            candidate,
            reference,
            &alternating_signed_zero,
            *next_block_index,
        );
        *next_block_index += 1;
        compare_block(candidate, reference, &[-0.0; QMF_BANDS], *next_block_index);
        *next_block_index += 1;
        for _ in 2..16 {
            compare_block(candidate, reference, &[0.0; QMF_BANDS], *next_block_index);
            *next_block_index += 1;
        }
    }

    #[test]
    fn fft_synthesis_matches_direct_equation() {
        let mut output = [0.0_f32; 2 * QMF_BANDS];
        for block_index in 0..128 {
            let real = deterministic_block(block_index);
            let imaginary = deterministic_block(block_index + 173);
            let subbands = std::array::from_fn(|band| match block_index {
                0 => Complex64::new(-0.0, 0.0),
                1 => Complex64::new(real[band] * f64::MIN_POSITIVE, imaginary[band]),
                2 => Complex64::new(real[band], imaginary[band] * f64::MIN_POSITIVE),
                _ => Complex64::new(real[band], imaginary[band]),
            });
            synthesize_samples(&Bands::from_complex(&subbands), &mut output);

            for (sample_index, &actual) in output.iter().enumerate() {
                let actual = f64::from(actual);
                let mut expected = 0.0;
                for (band, value) in subbands.iter().enumerate() {
                    expected += (value * synthesis_phase(sample_index, band)).re / 64.0;
                }
                assert!(
                (actual - expected).abs() < 2e-5,
                    "synthesis bits at block {block_index}, sample {sample_index}"
                );
            }
        }
    }

    #[test]
    fn fft_analysis_matches_direct_equation() {
        let mut candidate = ReferenceQmf64F64::new();
        let mut reference = [0.0; QMF_LENGTH];
        let mut block_index = 0;

        for history_index in 0..32 {
            compare_block(
                &mut candidate,
                &mut reference,
                &deterministic_block(history_index),
                block_index,
            );
            block_index += 1;
        }
        candidate.reset();
        reference.fill(0.0);
        compare_zero_flush(&mut candidate, &mut reference, &mut block_index);

        for signal_index in 0..256 {
            compare_block(
                &mut candidate,
                &mut reference,
                &deterministic_block(signal_index),
                block_index,
            );
            block_index += 1;
        }

        for (impulse_index, position) in IMPULSE_POSITIONS.iter().copied().enumerate() {
            let amplitude = if impulse_index % 2 == 0 { 1.0 } else { -0.5 };
            let mut impulse = [0.0; QMF_BANDS];
            impulse[position] = amplitude;
            compare_block(&mut candidate, &mut reference, &impulse, block_index);
            block_index += 1;
        }
        compare_zero_flush(&mut candidate, &mut reference, &mut block_index);

        candidate.reset();
        reference.fill(0.0);
        for (impulse_index, position) in IMPULSE_POSITIONS.iter().copied().enumerate() {
            let amplitude = if impulse_index % 2 == 0 { -1.0 } else { 0.25 };
            let mut impulse = [0.0; QMF_BANDS];
            impulse[position] = amplitude;
            compare_block(&mut candidate, &mut reference, &impulse, block_index);
            block_index += 1;
        }
        compare_zero_flush(&mut candidate, &mut reference, &mut block_index);

        assert_eq!(block_index, 346, "the regression corpus size changed");
    }
}
