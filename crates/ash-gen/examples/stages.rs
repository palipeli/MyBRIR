//! Milliseconds of each stage of a new generation, medians of 15; one warms up.
//! `cargo run --release -p ash-gen --example stages [RESOLUTION]`
use std::time::Instant;

use ash_gen::{Generator, Tagged};

#[path = "../tests/common/mod.rs"]
mod common;

fn main() {
    let mut job = common::job();
    job.resolution = std::env::args().nth(1).and_then(|r| r.parse().ok()).unwrap_or(2);
    let mut g = Generator::default();
    if std::env::var_os("GPU").is_some() {
        let t = Instant::now();
        g.use_gpu().unwrap();
        println!("Metal ready in {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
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
