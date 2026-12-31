//! An E-AC-3 JOC track through the deck, against its decoded speakers, each convolved with its
//! response directly. The file is OpenJOC's own test stream, 4 s. No sound.
#![cfg(target_os = "macos")]

use std::{sync::Arc, time::Duration};

use mac_core::{deck::{Deck, Feed}, joc::{decode_all, Config, Joc, Link, SpeakerSet}, mixer::mixer, sound::Settings};

const RATE: usize = 48000;
const SPEAKERS: usize = 12;
/// Of 7.1.4, in the decoder's order.
const LFE: usize = 3;
const TAPS: usize = 40;
/// Samples by which the decoder's output trails the track.
const LATENCY: usize = 609;
const C: Config = Config { dialnorm: 0, layout: 3, drc: 0, boost: 100, cut: 100, validation: 0, trim: 0 };

fn file() -> Arc<Vec<u8>> {
    Arc::new(std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/joc/joc.lifecycle.ec3")).unwrap())
}

/// Other responses for every speaker and ear.
fn set(seed: u32) -> SpeakerSet {
    let mut s = seed;
    let irs = (0..SPEAKERS * 2 * TAPS).map(|i| {
        s = s.wrapping_mul(1664525).wrapping_add(1013904223);
        (s as f32 / 2f32.powi(31) - 1.0) * 0.1 * (-((i % TAPS) as f32) / 10.0).exp()
    });
    SpeakerSet { rate: RATE as u32, irs: irs.collect() }
}

/// The left ear by its definition.
fn expected(pcm: &[f32], gains: &[f32], set: &SpeakerSet) -> Vec<f32> {
    let n = pcm.len() / SPEAKERS;
    let mut out = vec![0f64; n];
    for (c, gain) in gains.iter().enumerate().filter(|(_, g)| **g != 0.0) {
        let pair = &set.irs[c * 2 * TAPS..][..2 * TAPS];
        // The fold gives every speaker the same energy at the ears.
        let level = *gain as f64 / pair.iter().map(|v| *v as f64 * *v as f64).sum::<f64>().sqrt();
        let ir = &pair[..TAPS];
        for i in 0..n {
            out[i] += (0..TAPS.min(i + 1)).map(|k| ir[k] as f64 * pcm[(i - k) * SPEAKERS + c] as f64).sum::<f64>() * level;
        }
    }
    out[LATENCY..].iter().map(|v| *v as f32).collect()
}

fn play(playing: &Deck, feed: &mut Feed, calls: usize) -> Vec<f32> {
    let mut out = Vec::new();
    for _ in 0..calls {
        let (mut l, mut r) = ([0.0; 512], [0.0; 512]);
        feed.play(&mut l, &mut r);
        out.extend(l);
        // As fast as the decoder is.
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !feed.ready(512) && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
            if !playing.playing() {
                break;
            }
        }
    }
    out
}

/// Error in dB of the last `n` samples: the deck says where in the track they are.
fn apart(deck: &Deck, got: &[f32], want: &[f32], n: usize) -> f64 {
    let end = (deck.at() * RATE as f64).round() as usize;
    let (got, want) = (&got[got.len() - n..], &want[end - n..end]);
    let e: f64 = got.iter().zip(want).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum();
    let w: f64 = want.iter().map(|b| (*b as f64).powi(2)).sum();
    assert!(w > 1e-9, "silence");
    10.0 * (e / w).max(1e-30).log10()
}

#[test]
fn every_speaker_reaches_the_ears_through_its_response() {
    // The subwoofer has a filter of its own.
    let mut gains = vec![1.0f32; SPEAKERS];
    (gains[LFE], gains[0]) = (0.0, 0.5);
    let (one, two) = (set(1), set(2));
    let pcm = decode_all(file(), &C).unwrap().0;
    let want = expected(&pcm, &gains, &one);

    let (deck, link) = (Deck::new(), Link::default());
    let length = deck.put(Box::new(Joc::open(file(), &C, gains.clone(), &one, link.clone()).unwrap())).unwrap();
    assert!((length - 4.096).abs() < 1e-9, "{length}");
    let (m, _desk) = mixer(&Settings { limiter: false, ..Default::default() }, RATE as f64, 512, None).unwrap();
    let mut feed = deck.feed(RATE as f64, m);
    std::thread::sleep(Duration::from_millis(300));
    deck.play();
    let got = play(&deck, &mut feed, 200);
    let db = apart(&deck, &got, &want, 60000);
    assert!(db < -90.0, "from the start: {db:.1} dB");

    // The moments shown belong to what was given out.
    let mut shown = Vec::new();
    link.due(deck.at(), &mut shown);
    assert!(shown.len() > 40 && shown.windows(2).all(|w| w[0].seconds < w[1].seconds), "{} moments", shown.len());
    assert!(shown.iter().any(|f| f.speakers.iter().any(|v| *v > 1e-4)) && shown.iter().any(|f| !f.dots.is_empty()));
    let stats = link.stats();
    assert!(stats.units > 0 && stats.latency == LATENCY && stats.objects.is_some_and(|n| n > 0), "{stats:?}");

    // A jump goes to the sample. Objects before it are not known to the decoder, so not as exact.
    deck.pause();
    play(&deck, &mut feed, 3);
    deck.seek(3.0);
    std::thread::sleep(Duration::from_millis(300));
    deck.play();
    let got = play(&deck, &mut feed, 60);
    let db = apart(&deck, &got, &want, 20000);
    assert!(db < -30.0, "after a jump: {db:.1} dB");

    // Other levels and another room while it plays.
    gains[0] = 1.0;
    gains[5] = 0.0;
    let want = expected(&pcm, &gains, &two);
    link.set_gains(gains);
    link.set_room(Arc::new(two));
    deck.seek(0.0);
    std::thread::sleep(Duration::from_millis(300));
    let got = play(&deck, &mut feed, 360);
    let db = apart(&deck, &got, &want, 150000);
    assert!(db < -90.0, "another room: {db:.1} dB");
    // Its end.
    play(&deck, &mut feed, 40);
    assert!(deck.ended() && deck.error().is_none() && deck.late() == 0, "at {:.2}, late {}", deck.at(), deck.late());
}

#[test]
fn what_cannot_be_played_is_said() {
    let gains = vec![1.0; SPEAKERS];
    let open = |bytes: Vec<u8>, c: &Config, set: &SpeakerSet| Joc::open(Arc::new(bytes), c, gains.clone(), set, Link::default()).err();
    let whole = file().to_vec();
    assert!(open(b"not a track at all".to_vec(), &C, &set(1)).is_some());
    assert!(open(whole.clone(), &Config { layout: 99, ..C }, &set(1)).is_some());
    assert!(open(whole.clone(), &C, &SpeakerSet { rate: 44100, ..set(1) }).unwrap().contains("rate"));
    assert!(open(whole.clone(), &C, &SpeakerSet { rate: 48000, irs: vec![0.0; 23] }).is_some());
    // Damaged in the middle: it plays up to there, then says why it stopped.
    let mut broken = whole;
    let half = broken.len() / 2;
    broken[half..half + 6000].fill(0x55);
    if let Ok(joc) = Joc::open(Arc::new(broken), &C, gains, &set(1), Link::default()) {
        let deck = Deck::new();
        deck.put(Box::new(joc)).unwrap();
        let (m, _desk) = mixer(&Settings { limiter: false, ..Default::default() }, RATE as f64, 512, None).unwrap();
        let mut feed = deck.feed(RATE as f64, m);
        deck.play();
        let mut said = None;
        for _ in 0..500 {
            play(&deck, &mut feed, 1);
            said = said.or_else(|| deck.error());
            if deck.ended() {
                break;
            }
        }
        assert!(deck.ended());
        // It may also find its way back into the stream: then it reached the end.
        assert!(said.is_some() || deck.at() > 1.9, "at {:.2}", deck.at());
    }
}
