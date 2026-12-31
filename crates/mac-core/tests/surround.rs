//! Live surround without a device: every channel through its own speaker's response, at any length of
//! the calls, while rooms, levels and the volume change. Against direct convolution.
#![cfg(target_os = "macos")]

use std::{sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc}, time::{Duration, Instant}};

use mac_audio::borrow;
use mac_core::{follow::{Event, Status}, joc::SpeakerSet, mixer::mixer, scope::Scope, service::Service, simulated, sound::Settings, surround::{live, Link, Live, Side, SPEAKERS}};

const TAPS: usize = 700;
/// Slots of the layout's channels in the decoder's order: rear before side.
const ORDER: [usize; 12] = [0, 1, 2, 3, 6, 7, 4, 5, 8, 9, 10, 11];
const LFE: usize = 3;

struct Noise(u32);
impl Noise {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        self.0 as f32 / 2f32.powi(31) - 1.0
    }
}

/// Of energy 1 for each speaker: the fold makes it so anyway.
fn room(seed: u32) -> SpeakerSet {
    let mut noise = Noise(seed);
    let mut irs: Vec<f32> = (0..SPEAKERS * 2 * TAPS).map(|i| noise.next() * (-((i % TAPS) as f32) / 90.0).exp()).collect();
    for pair in irs.chunks_mut(2 * TAPS) {
        let e = pair.iter().map(|v| v * v).sum::<f32>().sqrt();
        pair.iter_mut().for_each(|v| *v /= e);
    }
    SpeakerSet { rate: 48000, irs }
}

fn plain() -> Settings {
    Settings { limiter: false, ..Default::default() }
}

fn start(link: &Link, frames: usize, places: [usize; 12]) -> (Live, Side) {
    let (m, desk) = mixer(&plain(), 48000.0, frames, None).unwrap();
    // The desk belongs to the service, which is not here.
    std::mem::forget(desk);
    live(link, m, 48000.0, frames, places).unwrap()
}

/// `n` frames of 16 channels; the subwoofer, which has a filter of its own, stays silent.
fn input(n: usize) -> Vec<f32> {
    let mut noise = Noise(99);
    (0..n * 16).map(|_| noise.next() * 0.1).collect()
}

fn play(l: &mut Live, x: &[f32], frames: usize) -> Vec<f32> {
    let mut out = Vec::new();
    for part in x.chunks_exact(16 * frames) {
        let (mut a, mut b) = (vec![0.0; frames], vec![0.0; frames]);
        l.process(part, 16, &mut a, &mut b);
        out.extend(a);
    }
    out
}

/// The left ear by its definition. `gains`: by slot.
fn expected(x: &[f32], set: &SpeakerSet, places: [usize; 12], gains: &[f32; 12]) -> Vec<f32> {
    let n = x.len() / 16;
    let mut out = vec![0f64; n];
    for (speaker, &slot) in ORDER.iter().enumerate().filter(|(_, s)| **s != LFE) {
        let ir = &set.irs[speaker * 2 * TAPS..][..TAPS];
        for (i, out) in out.iter_mut().enumerate() {
            *out += (0..TAPS.min(i + 1)).map(|k| ir[k] as f64 * x[(i - k) * 16 + places[slot]] as f64).sum::<f64>() * gains[slot] as f64;
        }
    }
    out.into_iter().map(|v| v as f32).collect()
}

fn apart(got: &[f32], want: &[f32]) -> f64 {
    let e: f64 = got.iter().zip(want).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum();
    let w: f64 = want[..got.len().min(want.len())].iter().map(|b| (*b as f64).powi(2)).sum();
    10.0 * (e / w).max(1e-30).log10()
}

fn by_layout(gains: &[f32; 12]) -> Vec<f32> {
    ORDER.iter().map(|&slot| gains[slot]).collect()
}

#[test]
fn every_channel_goes_through_its_own_speaker() {
    let one = room(1);
    let mut gains: [f32; 12] = std::array::from_fn(|i| 0.3 + 0.05 * i as f32);
    gains[LFE] = 0.0;
    // As Core Audio told it, and with channels elsewhere.
    let straight: [usize; 12] = borrow::places(&borrow::seven_one_four()).unwrap();
    let mixed = [3, 0, 7, 15, 1, 9, 2, 14, 4, 8, 6, 5];
    let x = input(12288);
    for places in [straight, mixed] {
        let want = expected(&x, &one, places, &gains);
        for (frames, delay) in [(512, 0), (256, 0), (1024, 0), (480, 512), (4096, 0), (64, 512)] {
            let link = Link::default();
            link.set_gains(&by_layout(&gains));
            link.set_room(Arc::new(SpeakerSet { rate: 48000, irs: one.irs.clone() }));
            let (mut l, _side) = start(&link, frames, places);
            let got = play(&mut l, &x, frames);
            assert!(got[..delay].iter().all(|v| *v == 0.0));
            let db = apart(&got[delay..], &want);
            assert!(db < -100.0, "calls of {frames}: {db:.1} dB");
        }
    }
    // Side and rear would not be mistaken for each other.
    let mut swapped = straight;
    swapped.swap(4, 6);
    assert!(apart(&expected(&x, &one, swapped, &gains), &expected(&x, &one, straight, &gains)) > -20.0);
}

#[test]
fn changes_are_heard_without_a_click() {
    let (one, two) = (room(1), room(2));
    let places = std::array::from_fn(|i| i);
    let mut gains = [1.0f32; 12];
    gains[LFE] = 0.0;
    let link = Link::default();
    link.set_gains(&by_layout(&gains));
    link.set_room(Arc::new(one));
    let (mut l, mut side) = start(&link, 512, places);
    let x = input(48 * 512);
    play(&mut l, &x[..16 * 512 * 16], 512);
    // The level of each speaker by its slot, and only since the last look.
    let peaks = link.peaks();
    assert!((0..12).all(|i| peaks[i] > 0.09 && peaks[i] <= 0.1) && peaks[12..].iter().all(|p| *p == 0.0), "{peaks:?}");
    assert!(link.peaks().iter().all(|p| *p == 0.0));
    // Another room, a muted speaker and half the volume at once.
    gains[5] = 0.0;
    link.set_gains(&by_layout(&gains));
    link.set_volume(0.5);
    let want = expected(&x, &two, places, &gains);
    link.set_room(Arc::new(two));
    side.update(&link);
    assert!(side.error.is_none());
    let got = play(&mut l, &x[16 * 512 * 16..], 512);
    let half: Vec<f32> = want[16 * 512..].iter().map(|v| v * 0.5).collect();
    // After the crossfade, and when the new room has heard as much as its length.
    let db = apart(&got[2048..], &half[2048..]);
    assert!(db < -100.0, "{db:.1} dB");
    // A room that does not fit leaves the sound as it is.
    link.set_room(Arc::new(SpeakerSet { rate: 48000, irs: vec![0.0; 7] }));
    side.update(&link);
    assert!(side.error.is_some());
    // Too few channels: silence, not another channel's sound.
    let (mut a, mut b) = (vec![1.0; 512], vec![1.0; 512]);
    l.process(&[0.5; 1024], 2, &mut a, &mut b);
    assert!(a.iter().chain(&b).all(|v| *v == 0.0));
}

fn soon(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(6);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_output_is_borrowed_only_while_it_is_on() {
    let (plays, borrowed, link) = (Arc::<AtomicBool>::default(), Arc::<AtomicBool>::default(), Link::default());
    let system = simulated::Surround { plays: plays.clone(), lively: Default::default(), link: link.clone(), borrowed: borrowed.clone() };
    let s = Service::with(move |_| system, plain(), Arc::new(Scope::default()), |_| ());
    // Never heard without the room.
    s.send(Event::Enable(true));
    soon("it says what is missing", || matches!(s.report().status, Status::Error(e) if e.contains("room")));
    assert!(!borrowed.load(Relaxed));
    link.set_room(Arc::new(room(1)));
    // Borrowed at once: an app has to find the twelve channels when it starts.
    soon("borrowed", || borrowed.load(Relaxed) && s.report().status == Status::Idle);
    plays.store(true, Relaxed);
    s.send(Event::Playing);
    soon("it plays", || matches!(s.report().status, Status::Playing { .. }));
    soon("the speakers have levels", || link.peaks()[11] > 0.04);
    s.send(Event::Enable(false));
    soon("given back", || !borrowed.load(Relaxed) && s.report().status == Status::Off);
    s.send(Event::Enable(true));
    soon("again", || borrowed.load(Relaxed));
    drop(s);
    assert!(!borrowed.load(Relaxed), "also at the end");
}
