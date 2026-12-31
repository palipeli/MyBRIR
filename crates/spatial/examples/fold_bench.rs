//! CPU of the binaural fold by block size, for room sets of 26,424 taps:
//! cargo run --release -p spatial --example fold_bench
use spatial::fold::Fold;
use std::time::Instant;

/// Cycles of this process so far (`ri_cycles` of `rusage_info_v4`).
#[cfg(target_os = "macos")]
fn cycles() -> u64 {
    extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
    }
    let mut usage = [0u64; 64];
    unsafe { proc_pid_rusage(std::process::id() as i32, 4, usage.as_mut_ptr()) };
    usage[32]
}
#[cfg(not(target_os = "macos"))]
fn cycles() -> u64 {
    0
}

fn main() {
    const TAPS: usize = 26424;
    let mut seed = 7u32;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32 - 0.5
    };
    for (name, count, centre, lfes) in [
        ("7.1.4", 12usize, 2usize, vec![3usize]),
        ("9.1.6", 16, 2, vec![3]),
        ("22.2", 24, 2, vec![3, 9]),
    ] {
        let irs: Vec<f32> = (0..count * 2 * TAPS).map(|i| noise() * (-((i % TAPS) as f32) / 5000.0).exp()).collect();
        for block in [1024, 2048, 4096, 8192, 16384] {
            let mut fold = Fold::new(block, 48000.0, &irs, TAPS, count, centre, &lfes).unwrap();
            fold.set_gains(&vec![1.0; count]);
            let input: Vec<f32> = (0..count * block).map(|_| noise()).collect();
            let (mut l, mut r) = (vec![0.0; block], vec![0.0; block]);
            let blocks = 480_000 / block;
            let (start, before) = (Instant::now(), cycles());
            (0..blocks).for_each(|_| fold.process(&input, &mut l, &mut r));
            let seconds = (blocks * block) as f64 / 48000.0;
            println!(
                "{name} block {block:5}: {:.3}% of a core, {} cycles a frame",
                100.0 * start.elapsed().as_secs_f64() / seconds,
                (cycles() - before) / (blocks * block) as u64
            );
        }
    }
}
