//! What the sound costs at the pace of a device, with the wakeups and cold caches that `fold` leaves out: percent of a core
//! and cycles a frame, of the audio thread alone, user and system. No sound, no device.
//! `cargo run --release -p mac-core --example pace [BLOCK] [SECONDS]`. `PRESET=FILE ROOM=FILE.wav`: with these, not the project's own.

use std::{sync::Arc, time::{Duration, Instant}};

use mac_core::{brir::Brir, mixer::mixer, sound::{load_preset, Settings}};

/// User and system seconds, cycles and instructions of this process: nothing else runs in it.
fn used() -> [f64; 4] {
    extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
    }
    let mut u = [0u64; 64];
    // SAFETY: larger than the structure asked for.
    unsafe { proc_pid_rusage(std::process::id() as i32, 4, u.as_mut_ptr()) };
    let s = 125.0 / 3.0 / 1e9;
    [u[2] as f64 * s, u[3] as f64 * s, u[32] as f64, u[31] as f64]
}

/// As Core Audio's own threads: `REALTIME=1`.
fn realtime(step: usize) {
    extern "C" {
        fn mach_thread_self() -> u32;
        fn thread_policy_set(thread: u32, flavor: u32, policy: *const u32, count: u32) -> i32;
    }
    let ticks = |s: f64| (s * 24e6) as u32;
    let period = step as f64 / 48000.0;
    // Period, computation, constraint, preemptible.
    let policy = [ticks(period), ticks(period * 0.1), ticks(period), 1];
    // SAFETY: `THREAD_TIME_CONSTRAINT_POLICY` with its four values.
    assert_eq!(unsafe { thread_policy_set(mach_thread_self(), 2, policy.as_ptr(), 4) }, 0);
}

fn main() {
    let mut args = std::env::args().skip(1).map(|a| a.parse::<usize>().expect("a number"));
    let only = std::env::var("ONLY").unwrap_or_default();
    let (step, seconds) = (args.next().unwrap_or(512), args.next().unwrap_or(5));
    if std::env::var_os("REALTIME").is_some() {
        realtime(step);
    }
    let read = |own: &str, start: &str| std::env::var_os(own).map(Into::into).unwrap_or_else(|| std::fs::read_dir("test_suite").unwrap().map(|f| f.unwrap().path()).find(|p| p.file_name().unwrap().to_str().unwrap().starts_with(start)).unwrap());
    let preset = Arc::new(load_preset(&std::fs::read_to_string(read("PRESET", "Michelle")).unwrap()).unwrap());
    let room = Arc::new(Brir::from_wav("reference", &std::fs::read(read("ROOM", "BRIR")).unwrap()).unwrap());
    let (mut seed, mut low) = (7u32, 0.0f32);
    let noise: Vec<f32> = (0..48000 + step).map(|i| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        low += 0.15 * (seed as i32 as f32 / 2147483648.0 - low);
        let beat = 1.0 - (i % 24000) as f32 / 24000.0;
        low * (0.1 + beat * beat)
    }).collect();
    let all = Settings { preset, brir: Some(room), gain_db: -12.0, ..Default::default() };
    let off = Settings { on: false, limiter: false, ..Default::default() };
    let cases: [(&str, Option<Settings>, bool); 7] = [
        ("as it is, room, limiter", Some(all.clone()), false),
        ("waking only", None, false),
        ("nothing on", Some(off.clone()), false),
        ("limiter only", Some(Settings { limiter: true, ..off }), false),
        ("effects, limiter", Some(Settings { brir: None, ..all.clone() }), true),
        ("effects, room", Some(Settings { limiter: false, ..all.clone() }), true),
        ("effects, room, limiter", Some(all), true),
    ];
    for (name, settings, fold) in cases.into_iter().filter(|c| c.0.ends_with(&only)) {
        let mut desk = None;
        let mut mixer = settings.map(|s| {
            let (m, mut d) = mixer(&s, 48000.0, step, None).unwrap();
            if fold {
                d.rest().unwrap();
                if d.folded().is_none() {
                    println!("{name}: not folded");
                }
            }
            desk = Some(d);
            m
        });
        let (mut l, mut r) = (vec![0.0f32; step], vec![0.0f32; step]);
        let mut play = |n: usize| {
            let at = n * step % 48000;
            l.copy_from_slice(&noise[at..at + step]);
            r.copy_from_slice(&noise[at..at + step]);
            if let Some(m) = &mut mixer {
                m.process(&mut l, &mut r);
            }
        };
        // Past the change to the folded chain.
        (0..3 * 48000 / step).for_each(&mut play);
        desk.iter_mut().for_each(|d| d.tidy());
        let (begun, before, blocks) = (Instant::now(), used(), seconds * 48000 / step);
        for n in 1..=blocks {
            play(n);
            std::thread::sleep(Duration::from_secs_f64((n * step) as f64 / 48000.0).saturating_sub(begun.elapsed()));
        }
        let [user, system, cycles, instructions] = std::array::from_fn(|i| used()[i] - before[i]);
        let t = begun.elapsed().as_secs_f64();
        println!("{name}: {:.2}% ({:.2} user, {:.2} system), {:.0} cycles a frame at {:.1} GHz, {:.0} instructions", 100.0 * (user + system) / t, 100.0 * user / t, 100.0 * system / t, cycles / (blocks * step) as f64, cycles / (user + system) / 1e9, instructions / (blocks * step) as f64);
    }
}
