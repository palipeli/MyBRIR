//! Milliseconds of each stage of a new generation, medians of 15; one warms up.
//! `cargo run --release -p ash-gen --example stages [RESOLUTION]`, `GPU=1` with Metal,
//! `MEMORY=1`: the largest footprint of a first generation instead, over what the data takes.
use std::time::Instant;

use ash_gen::{Generator, Tagged};

#[path = "../tests/common/mod.rs"]
mod common;

/// Footprint in MB now and the largest since the last call.
fn footprint() -> [f64; 2] {
    extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
        fn proc_reset_footprint_interval(pid: i32) -> i32;
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    let (mut info, pid) = ([0u64; 64], std::process::id() as i32);
    // SAFETY: larger than `rusage_info_v4`.
    unsafe {
        proc_pid_rusage(pid, 4, info.as_mut_ptr());
        let most = info[35];
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        proc_pid_rusage(pid, 4, info.as_mut_ptr());
        proc_reset_footprint_interval(pid);
        [info[9], most].map(|b| b as f64 / 1048576.0)
    }
}

fn main() {
    let mut job = common::job();
    job.resolution = std::env::args().nth(1).and_then(|r| r.parse().ok()).unwrap_or(2);
    let mut g = Generator::default();
    if std::env::var_os("GPU").is_some() {
        let t = Instant::now();
        g.use_gpu().unwrap();
        println!("Metal ready in {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    }
    if std::env::var_os("MEMORY").is_some() {
        let [before, _] = footprint();
        g.run(&job, &mut |_, text| {
            let [now, most] = footprint();
            println!("{:6.1} MB, at most {:6.1} before  {text}", now - before, most - before);
        })
        .unwrap();
        let [now, most] = footprint();
        println!("{:6.1} MB, at most {:6.1}  at the end", now - before, most - before);
        g.release();
        println!("{:6.1} MB  released", footprint()[0] - before);
        return;
    }
    let mut stages: Vec<(String, Vec<f64>)> = Vec::new();
    for round in 0..16u64 {
        // Other numbers: nothing of the last round fits.
        job.listener = Tagged { id: round, data: job.listener.data.take() };
        job.room.as_mut().unwrap().id = round;
        let (mut at, mut last) = (Vec::new(), (Instant::now(), "start".to_string()));
        g.run(&job, &mut |_, text| {
            at.push((std::mem::replace(&mut last.1, text.into()), last.0.elapsed().as_secs_f64() * 1e3));
            last.0 = Instant::now();
        })
        .unwrap();
        at.push((last.1, last.0.elapsed().as_secs_f64() * 1e3));
        if round > 0 {
            for (i, (text, ms)) in at.into_iter().enumerate() {
                if stages.len() <= i {
                    stages.push((text, Vec::new()));
                }
                stages[i].1.push(ms);
            }
        }
    }
    let mut whole = 0.0;
    for (text, ms) in &mut stages {
        ms.sort_by(f64::total_cmp);
        whole += ms[ms.len() / 2];
        println!("{:7.2} ms  {text}", ms[ms.len() / 2]);
    }
    println!("{whole:7.2} ms  together");
}
