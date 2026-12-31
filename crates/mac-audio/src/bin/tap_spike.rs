//! Phase 0 of the native app: proves the tap and measures it.
//!
//!   tap-spike list
//!   tap-spike surround | layout [restore]      (`tap_spike/surround.rs`)
//!   tap-spike guard route ...      (restarts the device if the route dies)
//!   tap-spike route --out DEVICE (--global | --pid N | --stream DEVICE)
//!       [--mute read|never] [--split | --split-free] [--chain FILE.json] [--ir FILE.wav] [--buffer N]
//!       [--seconds N] [--loopback FILE.f32] [--levels] [--log FILE] [--crash]
//!
//! `--loopback` records what arrives at the output device, which only a virtual device
//! such as BlackHole can give back (asks for the microphone).
#[cfg(target_os = "macos")]
fn main() {
    if let Err(e) = spike::run() {
        spike::say(&format!("FAILED {e}"));
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
#[path = "tap_spike/surround.rs"]
mod surround;

#[cfg(target_os = "macos")]
mod spike {
    use std::{error::Error, ffi::c_void, fs, io::Write, ptr::NonNull, sync::{atomic::Ordering::Relaxed, OnceLock}, time::{Duration, Instant}};

    use mac_audio::{chain::{Chain, Response}, hal::{self, check}, route::{Mute, Process, Route, Source, Wiring}};
    use objc2_core_audio::*;
    use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};

    static LOG: OnceLock<String> = OnceLock::new();

    pub fn say(line: &str) {
        println!("{line}");
        if let Some(mut f) = LOG.get().and_then(|p| fs::OpenOptions::new().create(true).append(true).open(p).ok()) {
            let _ = writeln!(f, "{line}");
        }
    }

    struct Through;
    impl Process for Through {
        fn process(&mut self, input: &[f32], channels: usize, left: &mut [f32], right: &mut [f32]) {
            for ((frame, l), r) in input.chunks_exact(channels).zip(left).zip(right) {
                (*l, *r) = (frame[0], frame[(channels > 1) as usize]);
            }
        }
    }

    /// Prints the peak of every channel, for the surround test.
    struct Levels {
        peaks: std::sync::Arc<Vec<std::sync::atomic::AtomicU32>>,
    }
    impl Process for Levels {
        fn process(&mut self, input: &[f32], channels: usize, left: &mut [f32], right: &mut [f32]) {
            for frame in input.chunks_exact(channels) {
                for (x, p) in frame.iter().zip(self.peaks.iter()) {
                    if x.abs() > f32::from_bits(p.load(Relaxed)) {
                        p.store(x.abs().to_bits(), Relaxed);
                    }
                }
            }
            left.fill(0.0);
            right.fill(0.0);
        }
    }

    fn wav(path: &str) -> Result<Response, Box<dyn Error>> {
        let b = fs::read(path)?;
        let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
        let (mut at, mut form, mut data) = (12, 0, 0..0);
        while at + 8 <= b.len() {
            let n = u32_at(at + 4);
            match &b[at..at + 4] {
                b"fmt " => form = at + 8,
                b"data" => data = at + 8..(at + 8 + n).min(b.len()),
                _ => {}
            }
            at += 8 + n + (n & 1);
        }
        if form == 0 || data.is_empty() {
            return Err("not a WAV file".into());
        }
        let (channels, bytes) = (u16_at(form + 2), u16_at(form + 14) / 8);
        let frames = data.len() / channels / bytes;
        let mut samples = vec![0.0; channels * frames];
        for (i, x) in b[data].chunks_exact(bytes).take(channels * frames).enumerate() {
            samples[i % channels * frames + i / channels] = match bytes {
                4 => f32::from_le_bytes([x[0], x[1], x[2], x[3]]),
                3 => (i32::from_le_bytes([0, x[0], x[1], x[2]]) >> 8) as f32 / 8388608.0,
                _ => i16::from_le_bytes([x[0], x[1]]) as f32 / 32768.0,
            };
        }
        Ok(Response { channels, samples })
    }

    struct Tape {
        samples: Vec<f32>,
        at: usize,
    }

    unsafe extern "C-unwind" fn record(_: u32, _: NonNull<AudioTimeStamp>, input: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, _: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, tape: *mut c_void) -> i32 {
        let tape = &mut *(tape as *mut Tape);
        let b = &(*input.as_ptr()).mBuffers[0];
        if !b.mData.is_null() {
            let data = std::slice::from_raw_parts(b.mData as *const f32, b.mDataByteSize as usize / 4);
            let n = data.len().min(tape.samples.len() - tape.at);
            tape.samples[tape.at..tape.at + n].copy_from_slice(&data[..n]);
            tape.at += n;
        }
        0
    }

    unsafe extern "C-unwind" fn click(_: u32, _: NonNull<AudioTimeStamp>, _: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, output: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, at: *mut c_void) -> i32 {
        let at = &mut *(at as *mut u64);
        let b = &(*output.as_ptr()).mBuffers[0];
        let wide = b.mNumberChannels as usize;
        for frame in std::slice::from_raw_parts_mut(b.mData as *mut f32, b.mDataByteSize as usize / 4).chunks_exact_mut(wide) {
            frame.fill(0.0);
            frame[0] = if at.is_multiple_of(48000) { 0.5 } else { 0.0 };
            *at += 1;
        }
        0
    }

    /// Noise through a chain.
    unsafe extern "C-unwind" fn filtered(_: u32, _: NonNull<AudioTimeStamp>, _: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, output: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, state: *mut c_void) -> i32 {
        let (chain, seed) = &mut *(state as *mut (Chain, u32));
        let b = &(*output.as_ptr()).mBuffers[0];
        let wide = b.mNumberChannels as usize;
        let out = std::slice::from_raw_parts_mut(b.mData as *mut f32, b.mDataByteSize as usize / 4);
        let frames = (out.len() / wide).min(2048);
        let (mut input, mut l, mut r) = ([0.0f32; 4096], [0.0f32; 2048], [0.0f32; 2048]);
        for x in &mut input[..2 * frames] {
            *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *x = (*seed as i32) as f32 / 2147483648.0 * 0.1;
        }
        chain.process(&input[..2 * frames], 2, &mut l[..frames], &mut r[..frames]);
        out.fill(0.0);
        for (i, frame) in out.chunks_exact_mut(wide).take(frames).enumerate() {
            (frame[0], frame[1]) = (l[i], r[i]);
        }
        0
    }

    fn cpu() -> f64 {
        #[repr(C)]
        struct Usage([i64; 18]);
        extern "C" {
            fn getrusage(who: i32, usage: *mut Usage) -> i32;
        }
        let mut u = Usage([0; 18]);
        unsafe { getrusage(0, &mut u) };
        // Two timevals: seconds, then microseconds in the low half of the next word.
        (u.0[0] + u.0[2]) as f64 + ((u.0[1] as i32) as f64 + (u.0[3] as i32) as f64) / 1e6
    }

    pub fn run() -> Result<(), Box<dyn Error>> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let has = |k: &str| args.iter().any(|a| a == k);
        let arg = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
        if let Some(p) = arg("--log") {
            let _ = LOG.set(p);
        }
        if args.first().map(String::as_str) == Some("list") {
            for d in hal::devices()? {
                say(&format!("{:4} {:<28} in {:2} out {:2} {} Hz  {}", d.id, d.name, d.inputs, d.outputs, d.rate, d.uid));
            }
            say(&format!("default output: {}", hal::default_output()?.name));
            for (id, pid, bundle) in hal::playing()? {
                say(&format!("playing: object {id} pid {pid} {bundle}"));
            }
            return Ok(());
        }
        match args.first().map(String::as_str) {
            Some("layout") => return super::surround::layout(args.get(1).is_some_and(|a| a == "restore")),
            Some("surround") => return super::surround::run(),
            Some("surround-play") => return super::surround::play(args.get(1).ok_or("what?")?),
            _ => {}
        }
        if args.first().map(String::as_str) == Some("play") {
            // A click of 0.5 on the first channel every second, with a buffer of our choice.
            let out = hal::devices()?.into_iter().find(|d| Some(&d.name) == arg("--out").as_ref()).ok_or("no such device")?;
            let buffer: u32 = arg("--buffer").and_then(|x| x.parse().ok()).unwrap_or(512);
            unsafe { hal::set(out.id, kAudioDevicePropertyBufferFrameSize, hal::GLOBAL, &buffer, "buffer size")? };
            // With a chain: noise through it, to measure what it costs without a tap.
            if let Some(chain) = arg("--chain") {
                let response = arg("--ir").map(|p| wav(&p)).transpose()?;
                let mut state = (Chain::load(&fs::read_to_string(chain)?, response.as_ref(), out.rate, buffer as usize)?, 1u32);
                let mut id = None;
                check(unsafe { AudioDeviceCreateIOProcID(out.id, Some(filtered), (&raw mut state).cast(), NonNull::from(&mut id)) }, "player")?;
                check(unsafe { AudioDeviceStart(out.id, id) }, "start the player")?;
                std::thread::sleep(Duration::from_secs(1));
                let seconds = arg("--seconds").and_then(|x| x.parse().ok()).unwrap_or(10);
                let (before, at) = (cpu(), Instant::now());
                std::thread::sleep(Duration::from_secs(seconds));
                say(&format!("process CPU {:.2}%", (cpu() - before) / at.elapsed().as_secs_f64() * 100.0));
                unsafe {
                    AudioDeviceStop(out.id, id);
                    AudioDeviceDestroyIOProcID(out.id, id);
                }
                return Ok(());
            }
            let (mut at, mut id) = (0u64, None);
            check(unsafe { AudioDeviceCreateIOProcID(out.id, Some(click), (&raw mut at).cast(), NonNull::from(&mut id)) }, "player")?;
            check(unsafe { AudioDeviceStart(out.id, id) }, "start the player")?;
            std::thread::sleep(Duration::from_secs(arg("--seconds").and_then(|x| x.parse().ok()).unwrap_or(10)));
            // Without this the last buffer goes on sounding.
            unsafe {
                AudioDeviceStop(out.id, id);
                AudioDeviceDestroyIOProcID(out.id, id);
            }
            return Ok(());
        }
        // `guard route ...`: the route as a child; if that dies, the others must be heard again.
        if args.first().map(String::as_str) == Some("guard") {
            let status = std::process::Command::new(std::env::current_exe()?).args(&args[1..]).status()?;
            if !status.success() {
                let begun = Instant::now();
                for d in hal::devices()?.into_iter().filter(|d| Some(&d.name) == arg("--out").as_ref()) {
                    let done = hal::restart(d.id)?;
                    say(&format!("the route died ({status}); device restarted: {done}, {} ms", begun.elapsed().as_millis()));
                }
            }
            return Ok(());
        }
        let find = |name: &str| -> Result<hal::Device, Box<dyn Error>> { hal::devices()?.into_iter().find(|d| d.name == name).ok_or(format!("no device {name}").into()) };
        let out = find(&arg("--out").ok_or("--out is missing")?)?;
        let only_record = args.first().map(String::as_str) == Some("record");
        let source = if only_record {
            Source::Processes(vec![])
        } else if let Some(name) = arg("--stream") {
            Source::Stream { uid: find(&name)?.uid, stream: 0 }
        } else if let Some(pid) = arg("--pid") {
            let pid = pid.parse()?;
            // A player needs a moment until it has an audio object.
            let since = Instant::now();
            let id = loop {
                match hal::process(pid)? {
                    Some(id) => break id,
                    None if since.elapsed().as_secs() > 5 => return Err("the process does not play".into()),
                    None => std::thread::sleep(Duration::from_millis(20)),
                }
            };
            Source::Processes(vec![id])
        } else if has("--global") {
            Source::Everything
        } else {
            return Err("nothing to tap".into());
        };
        let mute = match arg("--mute").as_deref() {
            Some("never") => Mute::Never,
            _ => Mute::WhileRead,
        };
        let number = |k: &str, d: u32| arg(k).and_then(|x| x.parse().ok()).unwrap_or(d);
        let seconds = number("--seconds", 10);
        let chain = arg("--chain").map(fs::read_to_string).transpose()?;
        let response = arg("--ir").map(|p| wav(&p)).transpose()?;
        let mut failed = None;
        let peaks: std::sync::Arc<Vec<std::sync::atomic::AtomicU32>> = std::sync::Arc::new((0..64).map(|_| 0.into()).collect());

        let mut tape = Tape { samples: Vec::new(), at: 0 };
        let mut tape_proc: AudioDeviceIOProcID = None;
        if has("--loopback") {
            tape.samples = vec![0.0; out.rate as usize * out.inputs as usize * (seconds as usize + 1)];
            check(unsafe { AudioDeviceCreateIOProcID(out.id, Some(record), (&raw mut tape).cast(), NonNull::from(&mut tape_proc)) }, "loopback")?;
            check(unsafe { AudioDeviceStart(out.id, tape_proc) }, "start the loopback")?;
        }
        let wiring = if has("--split") { Wiring::Split } else if has("--split-free") { Wiring::SplitFree } else { Wiring::Joined };
        if only_record {
            std::thread::sleep(Duration::from_secs(seconds as u64));
            unsafe {
                AudioDeviceStop(out.id, tape_proc);
                AudioDeviceDestroyIOProcID(out.id, tape_proc);
            }
            let bytes: Vec<u8> = tape.samples[..tape.at].iter().flat_map(|x| x.to_le_bytes()).collect();
            fs::write(arg("--loopback").ok_or("--loopback is missing")?, bytes)?;
            return Ok(());
        }
        let begun = Instant::now();
        let route = Route::start(source, mute, &out, number("--buffer", 512), wiring, |rate, block| -> Option<Box<dyn Process>> {
            if has("--levels") {
                return Some(Box::new(Levels { peaks: peaks.clone() }));
            }
            match &chain {
                None => Some(Box::new(Through)),
                Some(c) => match Chain::load(c, response.as_ref(), rate, block) {
                    Ok(c) => Some(Box::new(c)),
                    Err(e) => {
                        failed = Some(e);
                        None
                    }
                },
            }
        });
        if let Some(e) = failed {
            return Err(e.into());
        }
        let route = route?;
        drop(response);
        say(&format!(
            "running after {:.0} ms: {} Hz, {} frames, tap {} channels\n{}",
            begun.elapsed().as_secs_f64() * 1e3, route.rate, route.buffer, route.channels, route.latencies(out.id)
        ));
        let (cpu0, at0) = (cpu(), Instant::now());
        for s in 0..seconds {
            std::thread::sleep(Duration::from_secs(1));
            if has("--crash") && s == 2 {
                std::process::abort();
            }
            if has("--levels") {
                let line: Vec<String> = peaks.iter().take(route.channels as usize).map(|p| format!("{:5.0}", 20.0 * f32::from_bits(p.swap(0, Relaxed)).max(1e-6).log10())).collect();
                say(&line.join(" "));
            }
        }
        let spent = (cpu() - cpu0) / at0.elapsed().as_secs_f64() * 100.0;
        let s = &route.stats;
        let calls = s.calls.load(Relaxed).max(1);
        say(&format!(
            "calls {calls}, silent {}, gaps {}, trims {}, odd {}, input peak {:.4}, callback mean {:.3} ms, slowest {:.3} ms, process CPU {spent:.2}%, input to output stamp {} frames, tapped sound {:.1} ms old, queue mean {} most {} frames",
            s.silent.load(Relaxed), s.gaps.load(Relaxed), s.trims.load(Relaxed), s.odd.load(Relaxed), f32::from_bits(s.peak.load(Relaxed)),
            hal::ticks_to_ms(s.ticks.load(Relaxed)) / calls as f64, hal::ticks_to_ms(s.slowest.load(Relaxed)), f64::from_bits(s.span.load(Relaxed)), hal::ticks_to_ms(s.age.load(Relaxed)), s.waiting.load(Relaxed) / calls, s.waiting_most.load(Relaxed)
        ));
        drop(route);
        if tape_proc.is_some() {
            unsafe {
                AudioDeviceStop(out.id, tape_proc);
                AudioDeviceDestroyIOProcID(out.id, tape_proc);
            }
            let bytes: Vec<u8> = tape.samples[..tape.at].iter().flat_map(|x| x.to_le_bytes()).collect();
            let path = arg("--loopback").unwrap();
            fs::write(&path, bytes)?;
            say(&format!("loopback: {} frames of {} channels", tape.at / out.inputs as usize, out.inputs));
        }
        say("done");
        Ok(())
    }
}
