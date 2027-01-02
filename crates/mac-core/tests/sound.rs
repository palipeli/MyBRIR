//! The native chain against the web app's, and changes while it plays.

use std::{alloc::{GlobalAlloc, Layout, System}, cell::Cell, path::Path, sync::Arc};


use mac_core::{chain, brir::{resample, Brir}, mixer::mixer, sound::{load_apo, load_preset, Limit, Output, Settings}};
use serde_json::{json, Value};

thread_local!(static COUNTED: Cell<Option<usize>> = const { Cell::new(None) });

struct Counting;
#[global_allocator]
static MEMORY: Counting = Counting;

fn count() {
    let _ = COUNTED.try_with(|c| c.set(c.get().map(|n| n + 1)));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count();
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        count();
        System.dealloc(p, l)
    }
}

fn read(path: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)).unwrap()
}

fn text(path: &str) -> String {
    String::from_utf8(read(path)).unwrap()
}

fn room() -> Arc<Brir> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_suite");
    let file = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).find(|p| p.file_name().unwrap().to_str().unwrap().starts_with("BRIR")).unwrap();
    Arc::new(Brir::from_wav("reference", &std::fs::read(file).unwrap()).unwrap())
}

fn factory() -> Settings {
    let preset = load_preset(&text("test_suite/Michelle's RED tuning.effetune_preset")).unwrap();
    Settings { preset: Arc::new(preset), brir: Some(room()), ..Default::default() }
}

fn noise(n: usize) -> [Vec<f32>; 2] {
    let mut seed = 7u32;
    [(); 2].map(|_| {
        (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as i32) as f32 / 2147483648.0 * 0.1
            })
            .collect()
    })
}

/// The same values, 1 and 1.0 alike.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        (Value::Object(a), Value::Object(b)) => a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w))),
        _ => a == b,
    }
}

#[test]
fn factory_preset_gives_the_pages_chain() {
    let reference: Value = serde_json::from_str(&text("tests/reference/briq-chain.json")).unwrap();
    let s = factory();
    let chain = chain::chain(&s.preset, true, &Value::Null, s.options).unwrap();
    assert!(same(&json!(chain.stages), &reference), "{:#}\n{:#}", json!(chain.stages), reference);
}

/// Settings changed while playing end in the same sound as if they had been there from the start.
#[test]
fn changes_arrive_and_settle() {
    let (rate, block) = (48000.0, 512);
    let mut edited = factory();
    let mut preset = (*edited.preset).clone();
    preset["pipeline"][5]["parameters"]["g0"] = json!(-3.0);
    edited.preset = Arc::new(preset);
    let mut with_apo = edited.clone();
    with_apo.apo = Arc::new(load_apo("Preamp: -4 dB\nFilter 1: ON PK Fc 1000 Hz Gain 6 dB Q 1.41"));
    let mut quiet = with_apo.clone();
    (quiet.gain_db, quiet.limiter) = (-6.0, false);
    let off = Settings { on: false, ..quiet.clone() };
    let steps = [factory(), edited, with_apo, quiet, off, factory()];

    let n = 94 * block;
    let input = noise(n);
    let (mut playing, mut desk) = mixer(&steps[0], rate, block, None).unwrap();
    for (i, settings) in steps.iter().enumerate() {
        assert!(desk.apply(settings).unwrap());
        let (mut a, mut b) = (input.clone(), input.clone());
        let (mut fresh, _keep) = mixer(settings, rate, block, None).unwrap();
        for at in (0..n).step_by(block) {
            let end = (at + block).min(n);
            COUNTED.set(Some(0));
            let [l, r] = &mut a;
            playing.process(&mut l[at..end], &mut r[at..end]);
            assert_eq!(COUNTED.replace(None), Some(0), "the audio thread allocated or freed");
            let [l, r] = &mut b;
            fresh.process(&mut l[at..end], &mut r[at..end]);
        }
        // The room's tail of the input before has gone after 26,424 frames.
        let from = 40000;
        let (mut error, mut power) = (0.0f64, 0.0f64);
        for (x, y) in a.iter().zip(&b).flat_map(|(a, b)| a[from..].iter().zip(&b[from..])) {
            error += ((x - y) as f64).powi(2);
            power += (*y as f64).powi(2);
        }
        let db = 10.0 * (error / power).max(1e-30).log10();
        assert!(db < -100.0, "step {i}: {db:.1} dB");
    }
    desk.tidy();
}

/// At rest the effects are one convolution. Nobody hears when that begins, nor after it.
#[test]
fn folded_effects_sound_the_same() {
    let rate = 48000.0;
    for settings in [factory(), Settings { brir: None, limiter: false, ..factory() }] {
        let (mut plain, _keep) = mixer(&settings, rate, 512, None).unwrap();
        let (mut m, mut desk) = mixer(&settings, rate, 512, None).unwrap();
        let (mut a, mut b) = (noise(512 * 600), noise(512 * 600));
        for block in 0..600 {
            match block {
                100 => assert!(desk.restless() && desk.rest().unwrap() && desk.folded().is_some_and(|n| n > 1000)),
                _ => {}
            }
            let at = block * 512..(block + 1) * 512;
            let [l, r] = &mut a;
            plain.process(&mut l[at.clone()], &mut r[at.clone()]);
            let [l, r] = &mut b;
            COUNTED.set(Some(0));
            m.process(&mut l[at.clone()], &mut r[at]);
            assert_eq!(COUNTED.replace(None), Some(0), "the audio thread allocated or freed");
        }
        desk.tidy();
        // In parts of a tenth of a second, so that a short fault is not lost in the rest.
        for (i, (a, b)) in a.iter().zip(&b).flat_map(|(a, b)| a.chunks(4800).zip(b.chunks(4800))).enumerate() {
            let error: f64 = a.iter().zip(b).map(|(x, y)| ((x - y) as f64).powi(2)).sum();
            let power: f64 = a.iter().map(|x| (*x as f64).powi(2)).sum();
            assert!(10.0 * (error / power).max(1e-30).log10() < -100.0, "part {i}: {:.1} dB", 10.0 * (error / power).log10());
        }
    }
}

/// A room of a second and a half with filters that ring, as the owner has it: folded as well, not heard to be, and half as dear.
#[test]
fn a_long_room_is_folded_too() {
    let rate = 48000.0;
    let mut seed = 3u32;
    let frames = 70_000;
    let mut channel = |_| -> Vec<f32> {
        (0..frames).map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as i32 as f32 / 2147483648.0 * 0.2 * (10f32.powf(-3.0 * i as f32 / 40_000.0) + 2e-4)
        }).collect()
    };
    let room = Arc::new(Brir { name: "long".into(), rate, channels: [0, 1, 2, 3].map(|c| channel(c).into()), count: 4 });
    let apo = Arc::new(load_apo("Filter: ON PK Fc 21 Hz Gain -11 dB Q 4\nFilter: ON PK Fc 40 Hz Gain 6 dB Q 6"));
    let s = Settings { brir: Some(room), apo, limiter: false, ..factory() };
    let (mut plain, _) = mixer(&s, rate, 512, None).unwrap();
    let (mut m, mut desk) = mixer(&s, rate, 512, None).unwrap();
    assert!(desk.rest().unwrap() && desk.folded().is_some_and(|n| n > 60_000), "{:?}", desk.folded());
    let (mut a, mut b) = (noise(512 * 400), noise(512 * 400));
    for (mixer, x) in [(&mut plain, &mut a), (&mut m, &mut b)] {
        let [l, r] = x;
        l.chunks_mut(512).zip(r.chunks_mut(512)).for_each(|(l, r)| mixer.process(l, r));
    }
    // Also while it takes over.
    for part in 0..400 / 20 {
        let at = part * 20 * 512..(part + 1) * 20 * 512;
        let (mut error, mut power) = (0.0f64, 0.0f64);
        for (x, y) in [0, 1].iter().flat_map(|c| a[*c][at.clone()].iter().zip(&b[*c][at.clone()])) {
            (error, power) = (error + ((x - y) as f64).powi(2), power + (*x as f64).powi(2));
        }
        let db = 10.0 * (error / power).max(1e-30).log10();
        assert!(db < -100.0, "part {part}: {db:.1} dB");
    }
}

/// A change while they are folded is heard from the next block on, and it costs nothing of the sound: each effect of before goes on
/// with what it has got, those of after begin with what comes, both as they would without any folding.
#[test]
fn a_change_unfolds_them_without_a_gap() {
    let rate = 48000.0;
    for before in [factory(), Settings { brir: None, limiter: false, ..factory() }] {
        let louder = Arc::new(load_apo("Preamp: -2 dB\nFilter: ON PK Fc 300 Hz Gain 5 dB Q 1.1"));
        for after in [Settings { apo: louder, limiter: false, ..before.clone() }, Settings { on: false, limiter: false, ..before.clone() }] {
            let before = Settings { limiter: false, ..before.clone() };
            let (mut m, mut desk) = mixer(&before, rate, 512, None).unwrap();
            let (mut old, mut new) = (mixer(&before, rate, 512, None).unwrap(), mixer(&after, rate, 512, None).unwrap());
            const AT: usize = 200;
            const AGAIN: usize = AT + 6;
            let mut out = noise(512 * 500);
            // The input of each, as it is handed over.
            let (mut a, mut b) = (noise(512 * 500), noise(512 * 500));
            for (a, b) in a.iter_mut().zip(&mut b) {
                for (i, (a, b)) in a.iter_mut().zip(b).enumerate() {
                    let k = (i.saturating_sub(AT * 512) as f32 / (0.025 * rate) as usize as f32).min(1.0);
                    (*a, *b) = (*a * (1.0 - k), *b * k);
                }
            }
            for block in 0..500 {
                match block {
                    50 => assert!(desk.rest().unwrap() && desk.folded().is_some()),
                    AT => assert!(desk.apply(&after).unwrap() && desk.folded().is_none()),
                    // Another one while the old effects still ring out, and back.
                    AGAIN => assert!(desk.apply(&Settings { gain_db: -1.0, ..after.clone() }).unwrap() && desk.apply(&after).unwrap()),
                    _ => {}
                }
                let at = block * 512..(block + 1) * 512;
                let [l, r] = &mut out;
                COUNTED.set(Some(0));
                m.process(&mut l[at.clone()], &mut r[at.clone()]);
                assert_eq!(COUNTED.replace(None), Some(0), "the audio thread allocated or freed");
                for (mixer, x) in [(&mut old.0, &mut a), (&mut new.0, &mut b)] {
                    let [l, r] = x;
                    mixer.process(&mut l[at.clone()], &mut r[at.clone()]);
                }
            }
            desk.tidy();
            // The gain's own way down and up is not compared.
            let parts = (0..500 / 5).filter(|p| !(AT / 5 + 1..AT / 5 + 3).contains(p));
            for (side, part) in parts.flat_map(|p| [(0, p), (1, p)]) {
                let at = part * 2560..(part + 1) * 2560;
                let sum = at.clone().map(|i| a[side][i] + b[side][i]);
                let (mut error, mut power) = (0.0f64, 0.0f64);
                for (x, y) in out[side][at].iter().zip(sum) {
                    (error, power) = (error + ((x - y) as f64).powi(2), power + (y as f64).powi(2));
                }
                let db = 10.0 * (error / power).max(1e-30).log10();
                assert!(db < -100.0, "side {side}, part {part}: {db:.1} dB");
            }
        }
    }
}

/// Something is changed while they are folded, as from the menu bar.
#[test]
fn folded_effects_can_be_changed() {
    let (before, after) = (factory(), Settings { on: false, ..factory() });
    let (mut m, mut desk) = mixer(&before, 48000.0, 512, None).unwrap();
    let mut play = |m: &mut mac_core::mixer::Mixer, blocks: usize| {
        let [mut l, mut r] = noise(512 * blocks);
        l.chunks_mut(512).zip(r.chunks_mut(512)).for_each(|(l, r)| m.process(l, r));
        l
    };
    play(&mut m, 10);
    assert!(desk.rest().unwrap());
    play(&mut m, 100);
    // The volume leaves them as they are.
    assert!(desk.apply(&Settings { gain_db: -3.0, ..before.clone() }).unwrap() && desk.folded().is_some());
    assert!(desk.apply(&after).unwrap() && desk.folded().is_none());
    play(&mut m, 20);
    let (mut fresh, _keep) = mixer(&after, 48000.0, 512, None).unwrap();
    let (a, b) = (play(&mut m, 60), play(&mut fresh, 60));
    assert!(a[512 * 40..].iter().zip(&b[512 * 40..]).all(|(a, b)| (a - b).abs() < 1e-6));
    // And folded again with the effects back on.
    assert!(desk.apply(&before).unwrap());
    play(&mut m, 60);
    assert!(desk.rest().unwrap() && desk.folded().is_some());
}

/// A change does not click: no jump larger than the signal has anyway.
#[test]
fn changes_do_not_click() {
    let rate = 48000.0;
    let quiet = |on, apo: &str| Settings { on, apo: Arc::new(load_apo(apo)), limiter: false, ..Default::default() };
    let steps = [quiet(true, "Preamp: 0 dB"), quiet(false, ""), quiet(true, "Preamp: -12 dB"), quiet(true, "Preamp: -1 dB"), quiet(true, "Filter: ON LS Fc 100 Hz Gain 9 dB Q 0.7")];
    let (mut m, mut desk) = mixer(&steps[0], rate, 256, None).unwrap();
    let mut out = Vec::new();
    for block in 0..steps.len() * 20 {
        if block % 20 == 7 {
            desk.apply(&steps[block / 20]).unwrap();
        }
        let mut l: Vec<f32> = (0..256).map(|i| ((block * 256 + i) as f32 * 0.02).sin() * 0.3).collect();
        let mut r = l.clone();
        m.process(&mut l, &mut r);
        out.extend(l);
    }
    // Of a sine of amplitude 0.85 at most (+9 dB): its second difference.
    let worst = out.windows(3).skip(300).map(|w| (w[0] - 2.0 * w[1] + w[2]).abs()).fold(0.0, f32::max);
    assert!(worst < 0.002, "{worst}");
}

#[test]
fn a_room_at_another_rate_keeps_its_level() {
    let x: Vec<f32> = (0..44100).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 44100.0).sin()).collect();
    let y = resample(&x, 44100.0, 48000.0);
    assert_eq!(y.len(), 48000);
    let worst = (1000..47000).map(|i| (y[i] - (i as f32 * 440.0 * std::f32::consts::TAU / 48000.0).sin()).abs()).fold(0.0, f32::max);
    assert!(worst < 2e-3, "{worst}");
    assert!(Brir::from_wav("x", b"nothing").is_err());
}

#[test]
fn an_unexpected_block_is_silent_and_reported() {
    let (mut m, desk) = mixer(&factory(), 48000.0, 512, None).unwrap();
    let mut x = [vec![0.1; 512], vec![0.1; 512]];
    let mut call = |m: &mut mac_core::mixer::Mixer, n: usize| {
        let [l, r] = &mut x;
        m.process(&mut l[..n], &mut r[..n]);
        l[64.min(n)..n].iter().all(|x| *x == 0.0)
    };
    assert!(!call(&mut m, 512) && desk.misfit().is_none());
    // Smoothly fades to silence over 64 frames (no hard pop), remainder is exact zero.
    assert!(call(&mut m, 480) && desk.misfit() == Some(480));
    // Of any length, it plays all.
    let (mut m, desk) = mixer(&factory(), 48000.0, 0, None).unwrap();
    for _ in 0..4 {
        call(&mut m, 480);
        call(&mut m, 512);
    }
    assert!(!call(&mut m, 333) && desk.misfit().is_none());
}

#[test]
fn process_interleaved_stereo_matches_process_and_fades_misfit() {
    let rate = 48000.0;
    let block = 512;
    let settings = factory();
    let (mut plain, _) = mixer(&settings, rate, block, None).unwrap();
    let (mut fast, desk) = mixer(&settings, rate, block, None).unwrap();
    let input = noise(block * 6);
    let mut interleaved = vec![0.0f32; block * 2];
    for chunk in 0..6 {
        let at = chunk * block..(chunk + 1) * block;
        let (mut l, mut r) = (input[0][at.clone()].to_vec(), input[1][at.clone()].to_vec());
        let mut want_peak = 0.0f32;
        for f in 0..block {
            interleaved[2 * f] = l[f];
            interleaved[2 * f + 1] = r[f];
            want_peak = want_peak.max(l[f].abs()).max(r[f].abs());
        }
        plain.process(&mut l, &mut r);
        COUNTED.set(Some(0));
        let (got_peak, ol, or) = fast.process_interleaved_stereo(&interleaved, block).expect("fast path");
        assert_eq!(COUNTED.replace(None), Some(0), "fast path must not allocate or free");
        assert!((got_peak - want_peak).abs() < 1e-6);
        assert!(ol.iter().zip(&l).all(|(a, b)| (a - b).abs() < 1e-6));
        assert!(or.iter().zip(&r).all(|(a, b)| (a - b).abs() < 1e-6));
    }
    // Unexpected block length triggers smooth fade-out from last sample to zero (no pop).
    let odd = vec![0.2f32; 480 * 2];
    let (_, ol, or) = fast.process_interleaved_stereo(&odd, 480).expect("misfit fade");
    assert_eq!(desk.misfit(), Some(480));
    assert_eq!(ol[479], 0.0);
    assert_eq!(or[479], 0.0);
    for i in 1..64 {
        assert!((ol[i] - ol[i - 1]).abs() < 0.05, "misfit left step at {i}");
        assert!((or[i] - or[i - 1]).abs() < 0.05, "misfit right step at {i}");
    }
}

/// Resizing the block size in place with a negative preamp keeps level, continuity and zero allocs
/// across `512 -> 2048 -> 512`, both unfolded and folded.
#[test]
fn reblock_preserves_gain_and_smoothness() {
    let rate = 48000.0;
    let total = 2048 * 80; // ~3.4 s
    let input = noise(total);
    let apo = Arc::new(load_apo("Preamp: -12 dB"));
    let settings = Settings { apo, limiter: false, ..factory() };

    for fold in [false, true] {
        let (mut plain, _) = mixer(&settings, rate, 512, None).unwrap();
        let (mut m, mut desk) = mixer(&settings, rate, 512, None).unwrap();
        let mut ref_out = input.clone();
        let mut dut_out = input.clone();

        let mut at = 0;
        let mut block = 512;
        let mut ref_peak = 0.0f32;
        let mut dut_peak = 0.0f32;
        while at + block <= total {
            if fold && at == 512 * 12 {
                assert!(desk.rest().unwrap() && desk.folded().is_some());
            }
            if at == 2048 * 20 {
                // Grow: Core Audio switches to 2048 first (still compatible with 512-step engine), then desk reblocks.
                block = 2048;
                assert!(desk.ready_for_block(block));
                assert!(desk.reblock(&settings, block).unwrap());
                assert_eq!(desk.block(), 2048);
            }
            if at == 2048 * 45 {
                // Shrink: desk reblocks to 512 first while callbacks stay at 2048 until ready_for_block(512).
                assert!(desk.reblock(&settings, 512).unwrap());
                assert_eq!(desk.block(), 512);
            }
            if at > 2048 * 45 && block == 2048 && desk.ready_for_block(512) {
                block = 512;
            }
            // Reference always runs at 512.
            for r_at in (at..at + block).step_by(512) {
                let [l, r] = &mut ref_out;
                plain.process(&mut l[r_at..r_at + 512], &mut r[r_at..r_at + 512]);
            }
            {
                let [l, r] = &mut dut_out;
                COUNTED.set(Some(0));
                m.process(&mut l[at..at + block], &mut r[at..at + block]);
                assert_eq!(COUNTED.replace(None), Some(0), "the audio thread allocated or freed");
                assert!(desk.misfit().is_none(), "unexpected misfit during reblock at {at} (block {block})");
            }
            if at >= 2048 * 18 {
                for s in ref_out[0][at..at + block].iter().chain(&ref_out[1][at..at + block]) {
                    ref_peak = ref_peak.max(s.abs());
                }
                for s in dut_out[0][at..at + block].iter().chain(&dut_out[1][at..at + block]) {
                    dut_peak = dut_peak.max(s.abs());
                }
            }
            at += block;
        }
        desk.tidy();
        assert_eq!(block, 512, "fold={fold}: did not shrink back to 512 after ring-out");
        assert!(dut_peak <= ref_peak * 1.01 + 1e-5, "fold={fold}: volume spike! dut_peak={dut_peak} ref_peak={ref_peak}");
        // Every 0.1 s window matches the uninterrupted 512-frame reference within -100 dB.
        for (i, ((rl, dl), (rr, dr))) in ref_out[0][..at]
            .chunks(4800)
            .zip(dut_out[0][..at].chunks(4800))
            .zip(ref_out[1][..at].chunks(4800).zip(dut_out[1][..at].chunks(4800)))
            .enumerate()
        {
            let mut err = 0.0f64;
            let mut pwr = 0.0f64;
            for (x, y) in rl.iter().zip(dl).chain(rr.iter().zip(dr)) {
                err += ((*x - *y) as f64).powi(2);
                pwr += (*x as f64).powi(2);
            }
            let db = 10.0 * (err / pwr).max(1e-30).log10();
            assert!(db < -100.0, "fold={fold} part {i}: {db:.1} dB");
        }
    }
}

/// Volume and mute glide, and a mute is silence. Eight blocks: a fade of the engine, then one of the gain.
#[test]
fn volume_and_mute() {
    let plain = Settings { limiter: false, ..Default::default() };
    let (mut m, mut desk) = mixer(&plain, 48000.0, 512, None).unwrap();
    let mut last = 0.5;
    let mut play = |m: &mut mac_core::mixer::Mixer| {
        let mut x = [vec![0.5; 512], vec![0.5; 512]];
        for _ in 0..8 {
            x = [vec![0.5; 512], vec![0.5; 512]];
            let [l, r] = &mut x;
            m.process(l, r);
            assert_eq!(l, r);
            for x in l {
                assert!((*x - last).abs() < 0.002, "a jump from {last} to {x}");
                last = *x;
            }
        }
        x[0][511]
    };
    assert_eq!(play(&mut m), 0.5);
    for (settings, want) in [
        (Settings { gain_db: -20.0, ..plain.clone() }, 0.05),
        (Settings { muted: true, ..plain.clone() }, 0.0),
        (Settings { gain_db: 5.0, on: false, ..plain.clone() }, 0.5 * 10f32.powf(0.25)),
        (plain.clone(), 0.5),
    ] {
        assert!(desk.apply(&settings).unwrap());
        assert!((play(&mut m) - want).abs() < 1e-6);
    }
}

/// Rendered at once it is what plays, but for the time the room's convolver needs.
#[test]
fn a_rendered_track_is_what_plays() {
    let settings = Settings { limiter: false, ..factory() };
    let [l, r] = noise(40 * 512);
    let [a, b] = mac_core::mixer::render(&settings, 48000.0, &l, &r).unwrap();
    let (mut m, _desk) = mixer(&settings, 48000.0, 512, None).unwrap();
    let (mut x, mut y) = (l.clone(), r.clone());
    for (x, y) in x.chunks_mut(512).zip(y.chunks_mut(512)) {
        m.process(x, y);
    }
    let worst = a.iter().zip(&x).chain(b.iter().zip(&y)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(a.len() == l.len() && worst < 1e-5, "{worst}");
}

/// What follows the effects: sides, polarity, delays, headroom, also with the effects off.
#[test]
fn what_follows_the_effects() {
    const N: usize = 4096;
    let [l, r] = noise(N);
    let through = |output: Output, limiter: bool| {
        let s = Settings { limiter, on: false, output, ..Default::default() };
        let (mut m, _desk) = mixer(&s, 48000.0, 512, None).unwrap();
        let (mut a, mut b) = (l.clone(), r.clone());
        for (a, b) in a.chunks_mut(512).zip(b.chunks_mut(512)) {
            m.process(a, b);
        }
        [a, b]
    };
    let far = |x: &[f32], want: &dyn Fn(usize) -> f32| x.iter().enumerate().skip(2400).fold(0f32, |m, (i, x)| m.max((x - want(i)).abs()));
    let plain = Output::default();
    let [a, b] = through(plain, false);
    assert!(a == l && b == r, "nothing chosen changes nothing");
    let [a, b] = through(Output { swap: true, ..plain }, false);
    assert!(far(&a, &|i| r[i]) < 1e-6 && far(&b, &|i| l[i]) < 1e-6, "swapped");
    let [a, b] = through(Output { mono: true, swap: true, ..plain }, false);
    assert!(far(&a, &|i| (l[i] + r[i]) / 2.0) < 1e-6 && a[2400..] == b[2400..], "mono");
    let [a, b] = through(Output { invert: [false, true], headroom_db: 6.0, ..plain }, false);
    let half = 10f32.powf(-0.3);
    assert!(far(&a, &|i| half * l[i]) < 1e-6 && far(&b, &|i| -half * r[i]) < 1e-6, "headroom, and right turned over");
    // 10 ms are 480 frames.
    let [a, b] = through(Output { delay_ms: [10.0, 0.0], ..plain }, false);
    assert!(far(&a, &|i| l[i - 480]) < 1e-6 && far(&b, &|i| r[i]) < 1e-6, "left later");
    // A threshold far below holds the level only without what is made up for it.
    let peak = |x: &[f32]| x[2400..].iter().fold(0f32, |m, x| m.max(x.abs()));
    let limit = |make_up| Output { limit: Limit { threshold_db: -30.0, make_up, ..Limit::default() }, ..plain };
    let (held, made_up) = (peak(&through(limit(false), true)[0]), peak(&through(limit(true), true)[0]));
    assert!(held < 0.06 && (20.0 * (made_up / held).log10() - 17.1).abs() < 0.1, "{held} {made_up}");
}

/// Effects that a user adds behind a whole preset: each is heard as it says, for one side or both.
#[test]
fn added_effects_are_heard() {
    const N: usize = 9600;
    let [l, r] = noise(N);
    let with = |more: Value| {
        let mut s = Settings { limiter: false, ..factory() };
        let mut p = (*s.preset).clone();
        // Its last section is off, and what is in it with it.
        p["pipeline"].as_array_mut().unwrap().splice(12..12, more.as_array().unwrap().iter().cloned());
        s.preset = Arc::new(p);
        mac_core::mixer::render(&s, 48000.0, &l, &r).unwrap()
    };
    let far = |x: &[f32], want: &dyn Fn(usize) -> f32| x.iter().enumerate().skip(2400).fold(0f32, |m, (i, x)| m.max((x - want(i)).abs()));
    let [a, b] = with(json!([]));
    let half = 10f32.powf(-0.3);
    let [c, d] = with(json!([{ "name": "Volume", "enabled": true, "channel": "L", "parameters": { "vl": -6 } }]));
    assert!(far(&c, &|i| half * a[i]) < 1e-5 && far(&d, &|i| b[i]) < 1e-5, "less on the left");
    let [c, d] = with(json!([{ "name": "Polarity Inversion", "enabled": true, "channel": "R" }, { "name": "Time Alignment", "enabled": true, "channel": "L", "parameters": { "dl": 1 } }]));
    assert!(far(&c, &|i| a[i - 48]) < 1e-5 && far(&d, &|i| -b[i]) < 1e-5, "turned over, and later");
    // To mid and side and back is what it was.
    let [c, d] = with(json!([{ "name": "MS Matrix", "enabled": true, "parameters": { "md": "0" } }, { "name": "MS Matrix", "enabled": true, "parameters": { "md": "1" } }]));
    assert!(far(&c, &|i| a[i]) < 1e-5 && far(&d, &|i| b[i]) < 1e-5, "there and back");
    let [c, _] = with(json!([{ "name": "MS Matrix", "enabled": true, "parameters": { "md": "0" } }]));
    assert!(far(&c, &|i| (a[i] + b[i]) / 2.0) < 1e-5, "mid is on the left");
    let [c, d] = with(json!([{ "name": "Mute", "enabled": true }]));
    assert!(far(&c, &|_| 0.0) == 0.0 && far(&d, &|_| 0.0) == 0.0, "silence");
}
