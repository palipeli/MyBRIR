//! A deck on a simulated output: loading, playing, jumps, pauses and the end. No sound.
#![cfg(target_os = "macos")]

use std::{f64::consts::TAU, sync::Arc, time::{Duration, Instant}};

use mac_core::{deck::{set_aside, Deck}, follow::{Event, Status}, mixer::mixer, scope::Scope, service::Service, simulated::Tracks, sound::Settings};

/// Mono, 16 bits: its level says where in the track we are, 0 at the beginning, 0.5 at the end.
fn ramp(seconds: f64, rate: u32) -> Vec<u8> {
    let n = (seconds * rate as f64) as u32;
    let mut w = b"RIFF".to_vec();
    w.extend((36 + 2 * n).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend([1u16, 1].iter().flat_map(|x| x.to_le_bytes()));
    w.extend([rate, rate * 2].iter().flat_map(|x| x.to_le_bytes()));
    w.extend([2u16, 16].iter().flat_map(|x| x.to_le_bytes()));
    w.extend(b"data");
    w.extend((2 * n).to_le_bytes());
    w.extend((0..n).flat_map(|i| ((16384.0 * i as f64 / n as f64) as i16).to_le_bytes()));
    w
}

fn plain() -> Settings {
    Settings { limiter: false, ..Default::default() }
}

fn soon(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(6);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

/// Call by call, without a clock: every sample is the right one, and nothing jumps.
#[test]
fn plays_every_sample_once() {
    let deck = Deck::new();
    let length = deck.load(set_aside(&ramp(2.0, 48000)).unwrap(), "x.wav").unwrap();
    assert!((length - 2.0).abs() < 1e-9);
    let (m, _desk) = mixer(&plain(), 48000.0, 512, None).unwrap();
    let mut feed = deck.feed(48000.0, m);
    let mut out = Vec::new();
    let mut run = |calls: usize, out: &mut Vec<f32>| {
        for _ in 0..calls {
            let (mut l, mut r) = ([1.0; 512], [1.0; 512]);
            feed.play(&mut l, &mut r);
            assert_eq!(l, r);
            out.extend(l);
            // The decoder's time.
            std::thread::sleep(Duration::from_millis(4));
        }
    };
    run(3, &mut out);
    assert!(out.iter().all(|x| *x == 0.0) && deck.at() == 0.0, "silent until it is told to play");
    out.clear();
    std::thread::sleep(Duration::from_millis(50));
    deck.play();
    run(60, &mut out);
    let level = |t: f64| (0.5 * t / 2.0) as f32;
    // After the fade.
    let worst = out.iter().enumerate().skip(500).map(|(i, x)| (x - level(i as f64 / 48000.0)).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-4, "{worst}");
    assert!((deck.at() - 60.0 * 512.0 / 48000.0).abs() < 1e-6, "{}", deck.at());
    // A jump fades out and in, and goes on at the right place.
    deck.seek(1.5);
    assert_eq!(deck.at(), 1.5);
    std::thread::sleep(Duration::from_millis(50));
    let before = out.len();
    run(12, &mut out);
    let step = out[before - 1..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(step < 0.002, "a click of {step}");
    let last = *out.last().unwrap();
    assert!((last - level(deck.at())).abs() < 1e-4 && deck.at() > 1.5, "{last} at {}", deck.at());
    // A pause keeps the place.
    deck.pause();
    run(3, &mut out);
    let at = deck.at();
    run(3, &mut out);
    assert!(deck.at() == at && *out.last().unwrap() == 0.0);
    // The end.
    deck.play();
    run(50, &mut out);
    assert!(deck.ended() && !deck.playing() && (deck.at() - 2.0).abs() < 1e-3, "{}", deck.at());
    deck.play();
    std::thread::sleep(Duration::from_millis(50));
    run(4, &mut out);
    assert!(deck.at() < 0.1, "from the beginning again");
    assert!(deck.load(Arc::new(b"nothing"), "x.wav").is_err());
    let _ = TAU;
}

#[test]
fn a_service_opens_for_it_and_rests_after_it() {
    let (deck, scope) = (Deck::new(), Arc::new(Scope::default()));
    deck.load(set_aside(&ramp(0.6, 44100)).unwrap(), "x.wav").unwrap();
    let service = { let deck = deck.clone(); Service::with(move |_| Tracks(deck), plain(), scope.clone(), |_| ()) };
    scope.watch(true);
    service.send(Event::Enable(true));
    soon("idle", || service.report().status == Status::Idle);
    deck.repeat(true);
    deck.play();
    service.send(Event::Playing);
    soon("playing", || matches!(service.report().status, Status::Playing { .. }) && deck.at() > 0.3);
    soon("round again", || deck.at() < 0.2 && deck.playing());
    deck.repeat(false);
    soon("ended", || deck.ended());
    soon("rests", || service.report().status == Status::Idle);
}

#[test]
fn repeat_stops_if_seek_returns_no_frames() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    struct EmptyAfterSeek(Arc<AtomicUsize>);
    impl mac_core::deck::Track for EmptyAfterSeek {
        fn seconds(&self) -> f64 { 1.0 }
        fn set_rate(&mut self, _: f64) -> Result<(), String> { Ok(()) }
        fn seek(&mut self, _: f64) -> Result<(), String> { Ok(()) }
        fn read(&mut self, _: &mut [f32]) -> Result<usize, String> {
            self.0.fetch_add(1, Relaxed);
            Ok(0)
        }
    }
    let reads = Arc::new(AtomicUsize::new(0));
    let deck = Deck::new();
    deck.put(Box::new(EmptyAfterSeek(reads.clone()))).unwrap();
    let (m, _) = mixer(&plain(), 48000.0, 512, None).unwrap();
    let _feed = deck.feed(48000.0, m);
    deck.repeat(true);
    deck.play();
    std::thread::sleep(Duration::from_millis(80));
    assert!(reads.load(Relaxed) <= 2, "must not spin on empty repeating track: {} reads", reads.load(Relaxed));
}
