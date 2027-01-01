//! What a chain costs, and folded into one convolution: cycles a frame, on a fast and on an efficiency core, and how far
//! the two are apart. `cargo run --release -p mac-core --example fold [BLOCK]`. `PRESET=FILE ROOM=FILE.wav`: with these.

use std::sync::Arc;

use briq::{MAX_CHANNELS, MAX_FRAMES};
use mac_core::{brir::Brir, sound::{load_preset, Program, Settings}};

fn cycles() -> u64 {
    extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
    }
    let mut u = [0u64; 64];
    // SAFETY: larger than the structure asked for; the last value read is the cycles of `rusage_info_v4`.
    unsafe { proc_pid_rusage(std::process::id() as i32, 4, u.as_mut_ptr()) };
    u[32]
}

fn main() {
    extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, priority: i32) -> i32;
    }
    let step: usize = std::env::args().nth(1).map_or(512, |s| s.parse().expect("frames"));
    let read = |own: &str, start: &str| std::env::var_os(own).map(Into::into).unwrap_or_else(|| std::fs::read_dir("test_suite").unwrap().map(|f| f.unwrap().path()).find(|p| p.file_name().unwrap().to_str().unwrap().starts_with(start)).unwrap());
    let preset = Arc::new(load_preset(&std::fs::read_to_string(read("PRESET", "Michelle")).unwrap()).unwrap());
    let room = Arc::new(Brir::from_wav("reference", &std::fs::read(read("ROOM", "BRIR")).unwrap()).unwrap());
    let seconds = 20;
    let mut seed = 7u32;
    let noise: Vec<f32> = (0..2 * 48000).map(|_| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as i32 as f32 / 2147483648.0 * 0.1
    }).collect();
    for (name, brir) in [("without a room", None), ("with the reference room", Some(room))] {
        let settings = Settings { preset: preset.clone(), brir, ..Default::default() };
        let plain = Program::effects(&settings, 48000.0, step, &mut None).unwrap().unwrap();
        let begun = std::time::Instant::now();
        let folded = plain.folded().unwrap();
        println!("{name}: folded in {:.1} ms, {:?} frames", begun.elapsed().as_secs_f64() * 1e3, folded.as_ref().map(Program::room));
        let run = |p: &Program, seconds: usize| {
            let mut e = p.engine().unwrap();
            let mut work = Box::new([0.0f32; MAX_CHANNELS * MAX_FRAMES]);
            let mut out = Vec::new();
            let before = cycles();
            for at in 0..seconds * 48000 / step {
                for c in 0..2 {
                    for i in 0..step {
                        work[c * MAX_FRAMES + i] = noise[(at * step + i + c * 48000) % noise.len()];
                    }
                }
                e.process(&mut work, step);
                if at * step < 3 * 48000 {
                    out.extend_from_slice(&work[..step]);
                    out.extend_from_slice(&work[MAX_FRAMES..][..step]);
                }
            }
            ((cycles() - before) as f64 / (seconds * 48000) as f64, out)
        };
        for (core, class) in [("fast", 0x21), ("efficiency", 0x09)] {
            // SAFETY: only this thread's class.
            unsafe { pthread_set_qos_class_self_np(class, 0) };
            let (a, x) = run(&plain, seconds);
            print!("  {core}: {a:.0} cycles a frame");
            if let Some(f) = &folded {
                let (b, y) = run(f, seconds);
                let power = |x: &mut dyn Iterator<Item = f64>| x.map(|x| x * x).sum::<f64>();
                let off = 10.0 * (power(&mut x.iter().zip(&y).map(|(a, b)| (a - b) as f64)) / power(&mut x.iter().map(|&a| a as f64))).log10();
                print!(", folded {b:.0}, {off:.1} dB apart");
            }
            println!();
        }
    }
}
