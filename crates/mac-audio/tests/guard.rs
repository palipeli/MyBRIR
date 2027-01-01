//! The guard as a program of its own. No device is opened or changed: the only one named does not exist.
#![cfg(target_os = "macos")]

use std::{io::Write, process::{Command, Stdio}, time::{Duration, Instant}};

use mac_audio::guard::{Guard, PROGRAM};

const GUARD: &str = env!("CARGO_BIN_EXE_mybrir-guard");

#[test]
fn it_says_when_it_is_missing() {
    let mut guard = Guard::with("/nowhere/mybrir-guard".into());
    // Nothing to watch over: nothing is started.
    assert_eq!(guard.set(None), Ok(()));
    let why = guard.set(Some("no such device")).unwrap_err();
    assert!(why.contains("/nowhere/mybrir-guard"), "{why}");
    assert_eq!(guard.pid(), None);
}

#[test]
fn it_waits_and_ends_with_us() {
    assert!(GUARD.ends_with(PROGRAM));
    let mut guard = Guard::with(GUARD.into());
    guard.set(Some("no such device")).unwrap();
    let pid = guard.pid().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    // Still the same one, told again.
    guard.set(None).unwrap();
    guard.set(Some("no such device")).unwrap();
    assert_eq!(guard.pid(), Some(pid));
    let begun = Instant::now();
    drop(guard);
    assert!(begun.elapsed() < Duration::from_millis(900), "it was given up");
}

/// As after `kill -9` of ours: its input closes with a device in it.
#[test]
fn it_does_its_work_when_its_input_closes() {
    let mut child = Command::new(GUARD).stdin(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.as_mut().unwrap(), "no such device").unwrap();
    assert!(child.try_wait().unwrap().is_none());
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}

/// What looking for players costs, which the service does once a second or two. Only asks, opens nothing.
#[test]
#[ignore]
fn cost_of_looking() {
    extern "C" {
        fn clock_gettime_nsec_np(clock: u32) -> u64;
    }
    // SAFETY: `CLOCK_PROCESS_CPUTIME_ID`.
    let used = || unsafe { clock_gettime_nsec_np(12) } as f64 / 1e6;
    mac_audio::hal::others_play(&[]);
    let (cpu, begun) = (used(), Instant::now());
    for _ in 0..50 {
        mac_audio::hal::others_play(&[0]);
    }
    println!("{:.3} ms of ours, {:.3} ms in all", (used() - cpu) / 50.0, begun.elapsed().as_secs_f64() * 20.0);
}
