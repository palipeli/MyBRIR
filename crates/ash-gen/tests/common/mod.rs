//! A listener, a room and settings made of noise that fades.

use ash_gen::*;

pub struct Noise(pub u64);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as f32 / (1u64 << 30) as f32) - 1.0
    }

    /// `n` samples that start at `at` and fall by 8.7 dB every `fade`.
    pub fn response(&mut self, n: usize, at: usize, fade: f32, level: f32) -> Vec<f32> {
        (0..n).map(|i| if i < at { 0.0 } else { self.next() * level * (-((i - at) as f32) / fade).exp() }).collect()
    }
}

/// Measured every `step` degrees at three elevations, at 48 kHz.
pub fn listener(step: usize) -> Measured {
    let mut noise = Noise(1);
    let positions: Vec<f64> = [-30.0, 0.0, 30.0].iter().flat_map(|&e| (0..360).step_by(step).flat_map(move |a| [a as f64, e, 1.2])).collect();
    let count = positions.len() / 3;
    let ir = (0..2 * count).flat_map(|i| noise.response(300, 40 + i % 7, 12.0, 0.5)).collect::<Vec<_>>().into();
    Measured { fs: 48000.0, positions, count, ears: 2, len: 300, ir }
}

pub fn job() -> Job {
    let mut noise = Noise(2);
    let mut pair = |at, fade, level| vec![noise.response(20000, at, fade, level), noise.response(20000, at + 9, fade, level)];
    let pairs = (0..7).map(|s| pair(100 + s, 2500.0, 0.05).into_iter().map(Samples::from).collect()).collect();
    let sub = pair(0, 1500.0, 0.2);
    let fir = |level: f32| Some(vec![1.0, level, -level / 2.0]);
    Job {
        listener: Tagged { id: 1, data: Some(listener(10)) },
        grid: GridOpts { fix: (0, 0.0, 0.0), preprocessed: false, suppress_lf: Some((120.0, true)) },
        reference: None,
        room: Some(Tagged { id: 1, data: Room::Sectors { fs: 44100.0, pairs } }),
        sub: Some(Sub { rows: Tagged { id: 1, data: [sub[0].clone(), sub[1].clone()] }, crossover: 105.0, order: 9, zero_phase: true }),
        firs: [None, fir(0.2), None, fir(0.1)],
        n_fft: 65536,
        fade_start_ms: 300.0,
        rt60_ms: 380.0,
        delay: 22,
        speakers: [Speaker { azimuth: 30.0, elevation: 0.0, gain_db: 0.0 }, Speaker { azimuth: 330.0, elevation: 0.0, gain_db: 0.0 }],
        resolution: 0,
        mirror: Mirror::No,
        direct_gain_db: 3.0,
        grid_scale: 10f64.powf(3.0 / 20.0),
        tail_crop_db: -90.0,
        max_len: 131072,
        df_mode: DfMode::Calibrate,
        method: Method::Enhanced,
        calib_hz: [10.0, 19500.0],
        calib_smooth: 6.0,
        calib_factor: 1.0,
        fir_len: 4096,
        biquads: Vec::new(),
        export_fs: 44100.0,
        capture: Vec::new(),
    }
}
