//! What a generator keeps must never change a result: after any edit it gives what a new one
//! gives. The datasets here are noise that fades.

use ash_gen::*;

struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as f32 / (1u64 << 30) as f32) - 1.0
    }

    /// `n` samples that start at `at` and fall by 8.7 dB every `fade`.
    fn response(&mut self, n: usize, at: usize, fade: f32, level: f32) -> Vec<f32> {
        (0..n).map(|i| if i < at { 0.0 } else { self.next() * level * (-((i - at) as f32) / fade).exp() }).collect()
    }
}

/// Measured every `step` degrees at three elevations, at 48 kHz.
fn listener(step: usize) -> Measured {
    let mut noise = Noise(1);
    let positions: Vec<f64> = [-30.0, 0.0, 30.0].iter().flat_map(|&e| (0..360).step_by(step).flat_map(move |a| [a as f64, e, 1.2])).collect();
    let count = positions.len() / 3;
    let ir = (0..2 * count).flat_map(|i| noise.response(300, 40 + i % 7, 12.0, 0.5)).collect();
    Measured { fs: 48000.0, positions, count, ears: 2, len: 300, ir }
}

fn job() -> Job {
    let mut noise = Noise(2);
    let mut pair = |at, fade, level| vec![noise.response(20000, at, fade, level), noise.response(20000, at + 9, fade, level)];
    let pairs = (0..7).map(|s| pair(100 + s, 2500.0, 0.05)).collect();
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

fn run(g: &mut Generator, job: &Job) -> Output {
    g.run(job, &mut |_, _| ()).unwrap()
}

fn apart(a: &[Vec<f32>], b: &[Vec<f32>]) -> f64 {
    let (mut error, mut whole) = (0.0f64, 0.0f64);
    assert_eq!(a.len(), b.len());
    for (a, b) in a.iter().zip(b) {
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(b) {
            (error, whole) = (error + (*a as f64 - *b as f64).powi(2), whole + (*b as f64).powi(2));
        }
    }
    assert!(whole > 0.0, "silence");
    10.0 * (error / whole).max(1e-30).log10()
}

#[test]
fn an_edit_gives_what_a_new_start_gives() {
    let edits: [(&str, fn(&mut Job)); 16] = [
        ("factor", |j| j.calib_factor = 0.5),
        ("target", |j| j.firs[0] = Some(vec![0.8, 0.3, 0.1])),
        ("no target", |j| j.firs[0] = None),
        ("smoothing", |j| j.calib_smooth = 3.0),
        ("parametric", |j| j.method = Method::Parametric),
        ("simple", |j| j.method = Method::Simple),
        ("retain", |j| j.df_mode = DfMode::Retain),
        ("retain, leveled", |j| j.df_mode = DfMode::RetainLeveled),
        ("speaker", |j| j.speakers[0] = Speaker { azimuth: 45.0, elevation: 15.0, gain_db: -2.0 }),
        ("mirror", |j| j.mirror = Mirror::Left),
        ("direct gain", |j| (j.direct_gain_db, j.grid_scale) = (-2.0, -0.79)),
        ("crossover", |j| j.sub.as_mut().unwrap().crossover = 60.0),
        ("no sub", |j| j.sub = None),
        ("delay", |j| j.delay = 100),
        ("resolution", |j| j.resolution = 2),
        ("anechoic", |j| j.rt60_ms = 0.0),
    ];
    let mut kept = Generator::default();
    let mut job = job();
    let mut before = run(&mut kept, &job);
    for (what, edit) in edits {
        edit(&mut job);
        let (now, new) = (run(&mut kept, &job), run(&mut Generator::default(), &job));
        let db = apart(&now.channels, &new.channels);
        println!("{what}: {db:.0} dB");
        assert!(db < -110.0, "{what}: {db:.1} dB from a new start");
        assert_eq!((now.crop, now.notice), (new.crop, new.notice), "{what}");
        if before.channels[0].len() == now.channels[0].len() {
            assert!(apart(&now.channels, &before.channels) > -100.0, "{what} changed nothing");
        }
        before = now;
    }
}

#[test]
fn a_release_keeps_the_grid_and_nothing_else_is_needed() {
    let (mut g, mut job) = (Generator::default(), job());
    let first = run(&mut g, &job);
    g.release();
    assert!(g.has_grid(1, &job.grid));
    job.listener.data = None;
    assert!(apart(&run(&mut g, &job).channels, &first.channels) < -110.0);
    // Another listener's data are asked for, not made up.
    job.listener.id = 2;
    assert!(g.run(&job, &mut |_, _| ()).is_err());
}

#[test]
fn a_captured_direction_is_the_speakers_own() {
    let mut job = job();
    let quieter = Speaker { gain_db: -6.0, ..job.speakers[0] };
    job.capture = vec![job.speakers[0], quieter, Speaker { azimuth: 200.0, elevation: -29.0, gain_db: 0.0 }];
    for fs in [44100.0, 48000.0, 96000.0, 88200.0, 192000.0, 32000.0] {
        job.export_fs = fs;
        let out = run(&mut Generator::default(), &job);
        assert_eq!(out.channels[0].len(), (out.crop as f64 * fs / 44100.0).round_ties_even() as usize);
        assert!(apart(&out.pairs[0], &out.channels[..2]) < -110.0, "{fs} Hz");
        let louder: Vec<Vec<f32>> = out.pairs[1].iter().map(|x| x.iter().map(|v| v * 10f32.powf(6.0 / 20.0)).collect()).collect();
        assert!(apart(&louder, &out.channels[..2]) < -110.0, "{fs} Hz, 6 dB less");
        // Not a direction of the search for the peak: silent, as upstream.
        assert!(out.pairs[2].iter().flatten().all(|&v| v == 0.0));
    }
}

#[test]
fn a_sparse_listener_needs_the_reference() {
    let mut job = job();
    let mut sparse = listener(90);
    sparse.positions.iter_mut().skip(1).step_by(3).for_each(|e| *e = 0.0);
    job.listener.data = Some(sparse);
    assert!(needs_reference(job.listener.data.as_ref().unwrap(), &job.grid));
    assert!(!needs_reference(&listener(10), &job.grid));
    assert!(Generator::default().run(&job, &mut |_, _| ()).is_err());
    let mut noise = Noise(3);
    let values = (0..25 * 72 * 2).flat_map(|_| noise.response(256, 58, 10.0, 0.5)).collect();
    job.reference = Some(Reference { dirs: [25, 72], channels: 2, len: 256, values });
    run(&mut Generator::default(), &job);
}

/// The seeded signal and its value of the web app's `tests/ash-wasm.py`.
#[test]
fn loudness_is_the_web_apps() {
    let n = 3 * 44100;
    let mut s: u32 = 12345;
    // As JavaScript counts there: the product in a double, then its low 31 bits.
    let mut random = || {
        s = ((s as f64 * 1103515245.0 + 12345.0) % 4294967296.0) as u32 & 0x7fffffff;
        s as f64 / 0x40000000 as f64 - 1.0
    };
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for i in 0..n {
        l[i] = (random() * 0.4 * (-(i as f64) / (n as f64 * 0.7)).exp()) as f32;
        r[i] = (random() * 0.3) as f32;
    }
    let lufs = lufs(&l, &r, 44100.0);
    assert!((lufs + 10.179362057828056).abs() < 0.05, "{lufs}");
}
