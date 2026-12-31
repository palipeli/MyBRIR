//! Recording through a real mixer: every sample once, pauses left out, and a playable file.
#![cfg(target_os = "macos")]

use std::{sync::{mpsc, Arc}, time::Duration};

use mac_audio::decode::Decoder;
use mac_core::{mixer::{mixer, Mixer}, record::{Recording, Report}, scope::Scope, sound::Settings};

fn sound(at: usize) -> (f32, f32) {
    let t = at as f32 / 48000.0;
    ((t * 440.0 * 6.2831853).sin() * 0.5, (t * 1000.0 * 6.2831853).sin() * 0.25)
}

fn route(scope: &Arc<Scope>, rate: f64) -> Mixer {
    // Muted: a recording is made before gain and effects.
    mixer(&Settings { muted: true, ..Default::default() }, rate, 512, None).unwrap().0.seen_by(scope.clone(), rate)
}

fn run(m: &mut Mixer, from: usize, blocks: usize) -> usize {
    for b in 0..blocks {
        let (mut l, mut r): (Vec<f32>, Vec<f32>) = (0..512).map(|i| sound(from + b * 512 + i)).unzip();
        m.process(&mut l, &mut r);
        if b % 20 == 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    from + blocks * 512
}

fn done(rx: &mpsc::Receiver<Report>) -> (Report, usize) {
    let mut told = 0;
    loop {
        let r = rx.recv_timeout(Duration::from_secs(20)).expect("an end");
        if r.done {
            return (r, told);
        }
        told += 1;
    }
}

fn record(format: &str) -> (Report, usize, Vec<u8>, usize) {
    let scope = Arc::new(Scope::default());
    let mut m = route(&scope, 48000.0);
    let path = std::env::temp_dir().join(format!("mybrir-record-{}-{}", std::process::id(), format.replace(':', "-")));
    // Before it starts nothing is kept.
    run(&mut m, 0, 40);
    let (tx, rx) = mpsc::channel();
    let r = Recording::start(scope, format, path.clone(), 1.0, move |r| drop(tx.send(r))).unwrap();
    // After a second of sound it says how far it is.
    let part = run(&mut m, 0, 100);
    let told = rx.recv_timeout(Duration::from_secs(10)).is_ok_and(|r| !r.done && r.frames >= 48000) as usize;
    let frames = run(&mut m, part, 200);
    r.stop();
    let (report, _) = done(&rx);
    run(&mut m, frames, 10);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    (report, told, bytes, frames)
}

fn decoded(bytes: Vec<u8>, name: &str) -> Vec<f32> {
    let mut d = Decoder::open(Arc::new(bytes), name, 0.0).unwrap();
    d.set_rate(48000.0).unwrap();
    let (mut all, mut part) = (Vec::new(), vec![0f32; 8192]);
    loop {
        let n = d.read(&mut part).unwrap();
        if n == 0 {
            return all;
        }
        all.extend_from_slice(&part[..2 * n]);
    }
}

#[test]
fn lossless_files_have_every_sample() {
    for (format, limit) in [("flac:24", 2e-7), ("flac:16", 4e-5), ("wav:32", 0.0), ("wav:24", 2e-7), ("wav:16", 4e-5)] {
        let (report, told, bytes, frames) = record(format);
        assert_eq!((report.frames, report.rate, report.error, report.bytes), (frames as u64, 48000, None, bytes.len() as u64), "{format}");
        assert!(told >= 1, "{format}: said nothing on the way");
        let got = decoded(bytes, &format!("x.{}", &format[..format.len() - 3]));
        assert_eq!(got.len(), 2 * frames, "{format}");
        let far = got.chunks(2).enumerate().fold(0f32, |m, (i, p)| m.max((p[0] - sound(i).0).abs()).max((p[1] - sound(i).1).abs()));
        assert!(far <= limit, "{format}: {far}");
    }
}

#[test]
fn an_mp3_can_be_played() {
    let (report, _, bytes, frames) = record("mp3:192");
    assert!(report.error.is_none() && report.frames == frames as u64);
    let got = decoded(bytes, "x.mp3");
    assert!((got.len() as i64 / 2 - frames as i64).abs() < 4000, "{} of {frames}", got.len() / 2);
    let rms = |v: &mut dyn Iterator<Item = f32>| { let (s, n) = v.fold((0.0, 0), |(s, n), x| (s + x * x, n + 1)); (s / n as f32).sqrt() };
    let level = rms(&mut got.chunks(2).map(|p| p[0]));
    assert!((level - 0.3535).abs() < 0.02, "{level}");
}

/// macOS has no decoder that the other tests could use for these, so only their beginnings are looked at.
#[test]
fn opus_and_vorbis_are_ogg_files() {
    for (format, mark) in [("opus:128", &b"OpusHead"[..]), ("ogg:5", &b"\x01vorbis"[..])] {
        let (report, _, bytes, frames) = record(format);
        assert!(report.error.is_none() && report.frames == frames as u64, "{report:?}");
        assert!(bytes.starts_with(b"OggS") && bytes[..200].windows(mark.len()).any(|w| w == mark), "{format}");
        assert!(bytes.len() > 20000, "{format}: {} bytes", bytes.len());
    }
}

#[test]
fn faults_are_told_and_the_rest_is_kept() {
    let scope = Arc::new(Scope::default());
    let path = std::env::temp_dir().join(format!("mybrir-record-{}-fault", std::process::id()));
    let start = |format: &str, tx: mpsc::Sender<Report>| Recording::start(scope.clone(), format, path.clone(), 1.0, move |r| drop(tx.send(r)));
    let (tx, rx) = mpsc::channel();
    assert!(start("flac:99", tx.clone()).is_err());
    // Another rate.
    let r = start("wav:16", tx.clone()).unwrap();
    let frames = run(&mut route(&scope, 48000.0), 0, 50);
    std::thread::sleep(Duration::from_millis(250));
    run(&mut route(&scope, 44100.0), 0, 5);
    let (report, _) = done(&rx);
    assert!(report.error.unwrap().contains("rate") && report.frames == frames as u64);
    drop(r);
    // Faster than anyone could write: more than the ring holds at once.
    let r = start("wav:16", tx).unwrap();
    let mut m = route(&scope, 48000.0);
    let (mut l, mut q) = (vec![0.1f32; 512], vec![0.1f32; 512]);
    for _ in 0..3000 {
        m.process(&mut l, &mut q);
    }
    let (report, _) = done(&rx);
    assert!(report.error.unwrap().contains("slow"));
    drop(r);
    std::fs::remove_file(path).unwrap();
}
