//! `ash-check DATA [KEY...]`: room generation through the page's own logic, without a window,
//! sound or network, against the BRIRs of upstream in `golden/` (as the web app's
//! `tests/ash-wasm.py`, with its limits). DATA: `data/` of ASH-Toolset at the commit that
//! `golden/README.md` names; `tests/ash-golden.sh` takes it from a local repository.
//! `ash-check DATA --sofa FILE OUT`: with a listener from a SOFA file; the four channels to OUT.
//! `REPEAT=n`: generate again, with nothing kept, for times. `MEMORY=1`: MB before, right after and
//! up to 20 s after a generation, the largest while the data was loaded and while it ran, and its CPU time.
use std::time::{Duration, Instant};

use mac_app::{check::{local, usage}, page::{load, name, Size}};
use serde_json::Value;
use webish::{dom, net, object, promise, JsValue};

/// Largest error against upstream, as its RMS against the BRIR's.
const LIMIT_DB: f64 = -80.0;

fn id(name: &str) -> JsValue {
    let e = dom::document().call("getElementById", &[name.into()]).unwrap();
    assert!(!e.is_null(), "no element {name}");
    e
}

fn tell(e: &JsValue) {
    for kind in ["change", "input"] {
        let _ = e.call("dispatchEvent", &[dom::event(kind, true)]);
    }
}

fn set(name: &str, value: &str) {
    let e = id(name);
    e.set("value", value);
    tell(&e);
}

fn choose(name: &str, text: &str) {
    let e = id(name);
    let options = object::items(&e.get("options"));
    let option = options.iter().find(|o| o.get("textContent").text().trim() == text).unwrap_or_else(|| panic!("no option {text} in {name}"));
    e.set("value", option.get("value"));
    tell(&e);
}

fn name_of(file: &str) -> String {
    std::path::Path::new(file).file_name().unwrap().to_string_lossy().into()
}

/// 24-bit samples of a WAV file with four channels.
fn golden(file: &str) -> Vec<f64> {
    let b = std::fs::read(format!("{}/../../golden/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut at = 12;
    while &b[at..at + 4] != b"data" {
        at += 8 + u32::from_le_bytes(b[at + 4..at + 8].try_into().unwrap()) as usize;
    }
    let len = u32::from_le_bytes(b[at + 4..at + 8].try_into().unwrap()) as usize;
    b[at + 8..][..len].chunks_exact(3).map(|s| (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f64 / 8388607.0).collect()
}

/// Samples of a WAV file as it would be saved, and its rate, channels and format.
fn saved(b: &[u8]) -> (Vec<f32>, [u32; 3]) {
    let word = |at: usize, n: usize| (0..n).fold(0u32, |v, i| v | (b[at + i] as u32) << (8 * i));
    assert!(&b[..4] == b"RIFF" && &b[36..40] == b"data" && b.len() == 44 + word(40, 4) as usize && word(4, 4) as usize == b.len() - 8, "header");
    let bits = word(34, 2);
    let samples = match bits {
        24 => b[44..].chunks_exact(3).map(|s| (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8388607.0).collect(),
        32 => b[44..].chunks_exact(4).map(|s| f32::from_le_bytes(s.try_into().unwrap())).collect(),
        _ => panic!("{bits} bits"),
    };
    (samples, [word(24, 4), word(22, 2), bits])
}

/// Largest footprint in MB since the last call.
fn most() -> f64 {
    extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
        fn proc_reset_footprint_interval(pid: i32) -> i32;
    }
    let (mut info, pid) = ([0u64; 64], std::process::id() as i32);
    // SAFETY: larger than `rusage_info_v4`, whose last number but one this is.
    unsafe {
        proc_pid_rusage(pid, 4, info.as_mut_ptr());
        proc_reset_footprint_interval(pid);
    }
    info[35] as f64 / 1048576.0
}

fn give_back() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // As the window does after its last frame.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}

fn check(data: &str, key: &str, exp: &Value, sofa: Option<(&str, &str)>) -> bool {
    let ui = concat!(env!("CARGO_MANIFEST_DIR"), "/ui");
    let read = |n: &str| std::fs::read_to_string(format!("{ui}/{n}")).unwrap();
    let html = read("index.html").replacen("</head>", &format!("<style>{}{}</style></head>", read("style.css"), read("app.css")), 1);
    let mut doc = load(&html, ui.into(), Vec::new(), Size { width: 1440.0, height: 900.0, scale: 1.0, dark: true });
    let root = doc.root_element().id;
    doc.mutate().set_attribute(root, name("data-theme"), "dark");
    let folder = data.to_string();
    if std::env::var_os("MEMORY").is_some() {
        // As in the app: what is let go is read again from the page's own folder.
        let own = std::env::temp_dir().join(format!("ash-check-{}", std::process::id()));
        std::fs::create_dir_all(&own).unwrap();
        webish::files::keep_in(own);
    }
    dom::enter(&mut doc, || {
        webish::globals::install(vec![ui.into(), concat!(env!("CARGO_MANIFEST_DIR"), "/../..").into()]);
        net::set_network(move |url| local(&folder, url));
        page::start();
    });
    let mut wait = |seconds: f64, until: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end {
            if dom::enter(&mut doc, || { promise::run_ready(); until() }) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    };
    wait(1.0, &|| false); // the page sets up its panels
    let mut run = |f: &mut dyn FnMut()| {
        wait(0.15, &|| false);
        let f = std::cell::RefCell::new(f);
        wait(1.0, &|| { (f.borrow_mut())(); true });
    };
    let (text, number) = (|k: &str| exp[k].as_str().unwrap_or("").to_string(), |k: &str| exp[k].as_f64().unwrap_or(0.0));
    let space = text("space").split(' ').next().unwrap().to_string();
    run(&mut || {
        set("ashSpaceSelect", &space);
        match sofa {
            Some((file, _)) => {
                set("ashListenerTypeSelect", "user_sofa");
                let field = id("ashUserSofaInput");
                field.set("files", JsValue::array(vec![webish::files::file(&name_of(file), "", std::fs::read(file).unwrap())]));
                let _ = field.call("dispatchEvent", &[dom::event("change", true)]);
            }
            None => set("ashListenerTypeSelect", "dummy"),
        }
    });
    run(&mut || if sofa.is_none() { set("ashDatasetSelect", "SADIE") });
    run(&mut || {
        if sofa.is_none() {
            set("ashListenerSelect", "0");
        }
        choose("ashRoomTargetSelect", &text("room_target"));
        set("ashDriverEarSelect", &text("hp_comp").to_lowercase());
        set("ashLoudnessSelect", if text("elf") == "ISO100-50" { "iso100_50" } else { "none" });
        let sub = text("sub").strip_prefix("LFR-").and_then(|s| s.chars().next()).unwrap_or('I').to_ascii_lowercase();
        set("ashLfExtSelect", &format!("resp_{sub}"));
        set("ashSampleRateSelect", &number("export_fs").to_string());
        set("advSpatialRes", &number("spatial_res").to_string());
    });
    run(&mut || {
        set("advCalibMethod", match text("df_mode").as_str() {
            "Simple" => "Min. Phase FIR - Simple",
            "Parametric" => "Parametric EQ",
            _ => "Min. Phase FIR - Enhanced",
        });
        id("advGeneralFirLen").set("value", number("fir_len").to_string());
        set("ashLfXoverSlider", &number("crossover_f").to_string());
        set("ashDirectGainSlider", &number("direct_gain_db").to_string());
        id("advZeroPhaseLfExt").set("checked", exp["fb_filtering"].as_bool().unwrap_or(true));
        id("ashHpRolloffCheck").set("checked", exp["hp_rolloff_comp"].as_bool().unwrap_or(false));
        for (side, k, azimuth) in [("Fl", "fl", 30.0), ("Fr", "fr", 330.0)] {
            let of = |n: &str, d: f64| exp[k][n].as_f64().unwrap_or(d).to_string();
            set(&format!("ash{side}AzimSelect"), &of("az", azimuth));
            set(&format!("ash{side}ElevSelect"), &of("elev", 0.0));
            id(&format!("ash{side}GainInput")).set("value", of("gain_db", 0.0));
        }
        give_back();
        most();
        if std::env::var_os("MEMORY").is_some() {
            println!("before any data: {:.1} MB", most());
        }
        let _ = dom::window().call("wantAshDatasets", &[]);
    });
    let listener = || dom::window().get("ashState").get("loadedListenerSofa").get("loadedListenerKey").text();
    if !wait(30.0, &|| listener().starts_with(if sofa.is_some() { "user|" } else { "SADIE-KU-100|" })) {
        let said = dom::enter(&mut doc, || object::items(&dom::document().call("querySelectorAll", &["#toastContainer, #ashSofaMetaBox, [id*=oast]".into()]).unwrap()).iter().map(|e| e.get("textContent").text().trim().to_string()).collect::<Vec<_>>().join(" | "));
        println!("FAIL {key}: the listener did not load: {said}");
        return false;
    }
    wait(1.0, &|| false); // a generation by itself, if there is one
    let memory = |when: &str| if std::env::var_os("MEMORY").is_some() {
        let out = std::process::Command::new("footprint").arg(std::process::id().to_string()).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        println!("{when}: {}", text.lines().find_map(|l| l.split_once("Footprint: ").map(|(_, r)| r.split(" (").next().unwrap_or(r).to_string())).unwrap_or_default());
    };
    if std::env::var_os("MEMORY").is_some() {
        wait(8.0, &|| false); // until that has given its own back
    }
    give_back();
    memory("before");
    if std::env::var_os("MEMORY").is_some() {
        println!("while the data was loaded: at most {:.1} MB", most());
        most();
    }
    let cpu = usage().0;
    let repeat: usize = std::env::var("REPEAT").ok().and_then(|r| r.parse().ok()).unwrap_or(1);
    let mut times = Vec::new();
    for _ in 0..repeat {
        let begun = Instant::now();
        let made = std::cell::RefCell::new(None);
        wait(1.0, &|| {
            page::ash_host::release_grid();
            page::ash_host::release_caches();
            *made.borrow_mut() = Some(dom::window().call("synthesizeAsh4chBrir", &[]).unwrap());
            true
        });
        let promise = made.take().unwrap();
        if !wait(120.0, &|| promise::is_settled(&promise)) {
            println!("FAIL {key}: no BRIR within two minutes");
            return false;
        }
        times.push(begun.elapsed().as_secs_f64() * 1e3);
    }
    if std::env::var_os("MEMORY").is_some() {
        println!("while it ran: at most {:.1} MB; {:.0} ms of CPU each", most(), (usage().0 - cpu) * 1e3 / repeat as f64);
    }
    memory("right after");
    if std::env::var_os("MEMORY").is_some() {
        for s in 1..=10 {
            wait(2.0, &|| false);
            memory(&format!("{} s later", 2 * s));
        }
        give_back();
        memory("given back");
    }
    let (channels, peak) = dom::enter(&mut doc, || {
        let state = dom::window().get("state");
        let channels: Vec<Vec<f32>> = object::items(&state.get("brirRawChannels")).iter().map(|c| webish::js::Float32Array::new(c).to_vec()).collect();
        (channels, state.get("brirMaxAmpEst").number())
    });
    if let Some((_, out)) = sofa {
        times.sort_by(f64::total_cmp);
        println!("{:.0} ms", times[times.len() / 2]);
        std::fs::write(out, channels.concat().iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).unwrap();
        return true;
    }
    // The button of the panel, in both formats: what would be saved is what was made.
    for (format, bits, limit) in [("32f", 32, 0.0), ("24", 24, 1.3e-7)] {
        dom::enter(&mut doc, || {
            let field = id("ashExportBitDepthSelect");
            let options = object::items(&field.get("options"));
            let value = options.iter().map(|o| o.get("value").text()).find(|v| v.starts_with(format)).unwrap_or_else(|| panic!("no format {format}"));
            field.set("value", value);
            id("ashExport4chBtn").call("click", &[]).unwrap();
        });
        let end = Instant::now() + Duration::from_secs(5);
        let mut file = None;
        while file.is_none() && Instant::now() < end {
            file = dom::enter(&mut doc, || {
                promise::run_ready();
                dom::wishes().into_iter().find_map(|w| match w {
                    dom::Wish::Save(name, f) => Some((name, f.host_ref::<webish::files::File>().unwrap().bytes().to_vec())),
                    _ => None,
                })
            });
            std::thread::sleep(Duration::from_millis(1));
        }
        let Some((name, bytes)) = file else {
            println!("FAIL {key}: nothing to save as {format}");
            return false;
        };
        let (samples, about) = saved(&bytes);
        let far = samples.iter().enumerate().fold(0.0f32, |m, (i, v)| m.max((v - channels[i % 4][i / 4]).abs()));
        let right = name.ends_with(".wav") && samples.len() == 4 * channels[0].len() && about == [number("export_fs") as u32, 4, bits] && far <= limit;
        if !right {
            println!("FAIL {key}: saved {name} {about:?}, {} samples, at most {far:.1e} apart", samples.len());
            return false;
        }
    }
    let want = golden(&text("file"));
    let frames = want.len() / 4;
    if channels.len() != 4 || channels[0].len() != frames {
        println!("FAIL {key}: {} channels, {:?} frames, not {frames}", channels.len(), channels.first().map(Vec::len));
        return false;
    }
    let (mut error, mut whole, mut most) = (0.0f64, 0.0f64, 0.0f64);
    for (i, w) in want.iter().enumerate() {
        let d = channels[i % 4][i / 4] as f64 - w;
        (error, whole, most) = (error + d * d, whole + w * w, most.max(d.abs()));
    }
    let db = 10.0 * (error / whole).log10();
    // The parametric fit is another one than upstream's, on purpose (golden/README.md).
    let known = key == "G10_AS043_parametric";
    let ok = db <= LIMIT_DB || known;
    times.sort_by(f64::total_cmp);
    println!("{} {key}: {db:.1} dB, at most {most:.1e}; peak {peak:.6} for {:.6}; {:.0} ms", if known { "note" } else if ok { "ok  " } else { "FAIL" }, number("max_amp"), times[times.len() / 2]);
    ok
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let data = a.first().expect("ash-check DATA [KEY...]");
    let all: Value = serde_json::from_slice(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../golden/expectations.json")).unwrap()).unwrap();
    if let [_, _, file, out] = &a[..] {
        // The settings of G1, as `tests/ash-sofa.py` makes them in the web app.
        std::process::exit(!check(data, "sofa", &all["G1_AS043"], Some((file, out))) as i32);
    }
    if let [_, key] = &a[..] {
        std::process::exit(!check(data, key, &all[key], None) as i32);
    }
    // G1u is built from a SOFA file that is not in the toolset.
    let keys: Vec<&String> = all.as_object().unwrap().keys().filter(|k| if a.len() > 1 { a.contains(k) } else { !k.starts_with("G1u") }).collect();
    let me = std::env::current_exe().unwrap();
    // Four at a time; for times, one alone.
    let together = if std::env::var_os("REPEAT").is_some() { 1 } else { 4 };
    let mut failed = 0;
    for keys in keys.chunks(together) {
        let running: Vec<_> = keys.iter().map(|k| std::process::Command::new(&me).args([data, k]).spawn().unwrap()).collect();
        failed += running.into_iter().filter_map(|mut c| c.wait().ok()).filter(|s| !s.success()).count();
    }
    println!("{failed} of {} failed (BRIR, and its export as 32-bit float and 24-bit); \"note\": differs from upstream on purpose", keys.len());
    std::process::exit((failed > 0) as i32);
}
