//! The service without a window, for tests: `mybrir-engine [--preset FILE] [--apo FILE]
//! [--brir FILE] [--block FRAMES] [--seconds N] --go`. Without `--go` it only says what it
//! would do, and touches no audio device.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    use std::{sync::Arc, time::Duration};

    use mac_audio::{guard, hal, permission};
    use mac_core::{brir::Brir, follow::Event, service::Service, sound::{load_apo, load_preset, Settings}};

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some(guard::ARGUMENT) {
        guard::run();
        return Ok(());
    }
    // Only macOS's question; no audio device is touched.
    if args.iter().any(|a| a == "--ask") {
        println!("before: {:?}", permission::state());
        let (tell, answer) = std::sync::mpsc::channel();
        if !permission::ask(move |yes| tell.send(yes).unwrap_or(())) {
            return Err("this macOS cannot be asked".into());
        }
        println!("answer: {:?}", answer.recv_timeout(Duration::from_secs(90)));
        println!("after: {:?}", permission::state());
        return Ok(());
    }
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    let read = |path: &String| std::fs::read(path).map_err(|e| format!("{path}: {e}"));
    let text = |path: &String| read(path).map(|b| String::from_utf8_lossy(&b).into_owned());
    let mut settings = Settings::default();
    if let Some(p) = arg("--preset") {
        settings.preset = Arc::new(load_preset(&text(p)?)?);
    }
    if let Some(p) = arg("--apo") {
        settings.apo = Arc::new(load_apo(&text(p)?));
    }
    if let Some(p) = arg("--brir") {
        settings.brir = Some(Arc::new(Brir::from_wav(p, &read(p)?)?));
    }
    let output = hal::default_output().map_err(|e| e.to_string())?;
    println!("output: {}, {} Hz; others play: {}; permission: {:?}", output.name, output.rate, hal::others_play(&[std::process::id() as i32]), permission::state());
    let service = Service::start(settings, Default::default(), |r| println!("{r:?}"));
    if args.iter().any(|a| a == "--go") {
        if let Some(n) = arg("--block").and_then(|n| n.parse().ok()) {
            service.send(Event::Block(n));
        }
        service.send(Event::Enable(true));
    }
    let seconds: u64 = arg("--seconds").and_then(|s| s.parse().ok()).unwrap_or(5);
    // CPU time of this process, from getrusage: two timevals.
    let cpu = || {
        extern "C" {
            fn getrusage(who: i32, usage: *mut i64) -> i32;
        }
        let mut u = [0i64; 18];
        // SAFETY: as large as the structure.
        unsafe { getrusage(0, u.as_mut_ptr()) };
        (u[0] + u[2]) as f64 + ((u[1] as i32) as f64 + (u[3] as i32) as f64) / 1e6
    };
    let mut before = cpu();
    for s in 1..=seconds {
        std::thread::sleep(Duration::from_secs(1));
        if s % 5 == 0 {
            let now = cpu();
            println!("{s} s: {:.2}% CPU, {:?}", (now - before) / 5.0 * 100.0, service.report());
            before = now;
        }
    }
    println!("{:?}", service.report());
    Ok(())
}
