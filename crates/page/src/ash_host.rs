//! Room generation: the page's settings for `ash_gen`, which works on threads of its own,
//! and its results back as the page's values.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use ash_gen::{DfMode, Generator, GridOpts, Job, Measured, Method, Mirror, Output, Reference, Room, Samples, Speaker, Sub, Tagged};
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use js_sys::{Array, Float32Array};
use wasm_bindgen::JsValue;
use webish::value::{Kind, Ty};

use crate::js::{error, J};

type R<T = J> = Result<T, JsValue>;

const REFERENCE: &str = "data/interim/hrir/intrp/hrir_averaged_reference.npy";

thread_local! {
    /// Works on a thread of its own, with the lock held.
    static GENERATOR: Arc<Mutex<Generator>> = Arc::default();
    /// Calls back into the page: loading datasets, saying something.
    static HOOKS: RefCell<J> = const { RefCell::new(J(JsValue::NULL)) };
    /// One generation or grid at a time.
    static TURN: Rc<futures_util::lock::Mutex<()>> = Rc::default();
    /// Numbers of the datasets seen: the same object, the same data.
    static SEEN: RefCell<Vec<(J, u64)>> = const { RefCell::new(Vec::new()) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// Metal, unless this Mac has none or `MYBRIR_CPU` is set; then the threads do all.
fn use_gpu(g: &mut Generator) {
    static FAILED: std::sync::Once = std::sync::Once::new();
    if FAILED.is_completed() || std::env::var_os("MYBRIR_CPU").is_some() {
        return;
    }
    if let Err(e) = g.use_gpu() {
        FAILED.call_once(|| eprintln!("Rooms are generated without the GPU: {e}"));
    }
}

/// Compile what the GPU runs, in the background: up to half a second the first time on a Mac.
pub fn prepare() {
    let generator = GENERATOR.with(Arc::clone);
    std::thread::spawn(move || {
        if let Ok(mut g) = generator.lock() {
            use_gpu(&mut g);
        }
    });
}

fn number(dataset: &J) -> u64 {
    SEEN.with_borrow_mut(|seen| {
        if let Some((_, n)) = seen.iter().find(|(d, _)| d == dataset) {
            return *n;
        }
        let n = NEXT.replace(NEXT.get() + 1);
        seen.push((dataset.clone(), n));
        n
    })
}

pub fn configure(hooks: &J) {
    HOOKS.set(hooks.clone());
}

fn hooks() -> J {
    HOOKS.with_borrow(Clone::clone)
}

/// `f` with the generator, unless it is at work.
fn idle(f: impl FnOnce(&mut Generator)) {
    GENERATOR.with(|g| if let Ok(mut g) = g.try_lock() { f(&mut g) });
}

/// Free what edits reuse, but for the listener's grid.
pub fn release_caches() {
    idle(|g| {
        g.release();
        let listener = g.listener();
        SEEN.with_borrow_mut(|seen| seen.retain(|(_, n)| Some(*n) == listener));
    });
}

pub fn release_grid() {
    idle(|g| {
        *g = Generator::default();
        SEEN.with_borrow_mut(Vec::clear);
    });
}

fn floats(v: &J) -> Vec<f32> {
    v.to::<Float32Array>().unwrap_or_else(|| Float32Array::new(&v.0)).to_vec()
}

/// The page's arrays that a job reads where they are. The page does not write to a dataset
/// once it is loaded, and an array never moves; so it is enough that they live as long as the job.
#[derive(Default)]
struct Lent(RefCell<Vec<J>>);

impl Lent {
    fn samples(&self, v: &J) -> Samples {
        if let Some(Kind::Typed { ty: Ty::F32, bytes, at, len }) = v.0.kind() {
            let first = bytes.borrow()[*at..].as_ptr().cast::<f32>();
            if first.is_aligned() {
                self.0.borrow_mut().push(v.clone());
                // SAFETY: `on_thread` keeps them until the thread has ended.
                return unsafe { Samples::lent(first, *len) };
            }
        }
        floats(v).into()
    }
}

fn count(v: &J, key: &str) -> usize {
    v.f64_or(key, 0.0).max(0.0) as usize
}

fn measured(sofa: &J, lent: &Lent) -> Measured {
    Measured {
        fs: sofa.f64_or("fs", 0.0),
        positions: sofa.get("sourcePositions").f64s(),
        count: count(sofa, "nMeasurements"),
        ears: count(sofa, "nReceivers"),
        len: count(sofa, "irLen"),
        ir: lent.samples(&sofa.get("irFlat")),
    }
}

/// Responses are let go when they are not needed and loaded again when they are.
async fn with_responses(sofa: &J) -> R {
    if sofa.bool("irFlat") {
        return Ok(sofa.clone());
    }
    let loaded = hooks().ask("ensureSofaIr", &[sofa.0.clone()]).await?;
    [sofa.clone(), loaded].into_iter().find(|s| s.bool("irFlat")).ok_or_else(|| error("The impulse responses could not be loaded again"))
}

fn grid_opts(o: &J) -> GridOpts {
    let fix = o.get("dirFix");
    let offset = |k: &str| Some(fix.f64_or(k, 0.0) as f32).filter(|v| v.is_finite()).unwrap_or(0.0);
    let fix = match (fix.0.as_string().as_deref(), fix.str("kind").as_str()) {
        (Some("flip_azimuth"), _) => (1, 0.0, 0.0),
        (Some("front_back"), _) => (2, 0.0, 0.0),
        (Some("left_start"), _) => (3, 0.0, 0.0),
        (Some("right_start"), _) => (4, 0.0, 0.0),
        (Some("invert_elevation"), _) => (5, 0.0, 0.0),
        (Some("back_cw_start"), _) => (6, 0.0, 0.0),
        (None, "offset") => (7, offset("az"), 0.0),
        (None, "elevation_offset") => (8, 0.0, offset("el")),
        _ => (0, 0.0, 0.0),
    };
    GridOpts {
        fix,
        preprocessed: o.bool("preprocessed"),
        suppress_lf: o.bool("lfSuppression").then(|| (o.f64("suppCutoffHz"), o.bool("suppZeroPhase"))),
    }
}

/// The listener's data if its grid is still to be made, and the reference if that needs it.
async fn listener(sofa: &J, opts: &GridOpts, lent: &Lent) -> R<(Tagged<Option<Measured>>, Option<Reference>)> {
    let id = number(sofa);
    // It is only at work here while it gets ready: then it has none.
    let ready = GENERATOR.with(|g| g.try_lock().is_ok_and(|g| g.has_grid(id, opts)));
    if ready {
        return Ok((Tagged { id, data: None }, None));
    }
    let data = measured(&with_responses(sofa).await?, lent);
    let mut reference = None;
    if ash_gen::needs_reference(&data, opts) {
        let m = hooks().ask("fetchNpy", &[REFERENCE.into()]).await?;
        let shape: Vec<usize> = m.get("shape").iter().map(|d| d.num() as usize).collect();
        let [elevations, azimuths, channels, len] = shape[shape.len().saturating_sub(4)..] else {
            return Err(error("The reference for sparse listeners has an unexpected shape"));
        };
        reference = Some(Reference { dirs: [elevations, azimuths], channels, len, values: lent.samples(&m.get("values")) });
    }
    Ok((Tagged { id, data: Some(data) }, reference))
}

async fn room(room: &J, lent: &Lent) -> R<Option<Tagged<Room>>> {
    if !room.truthy() {
        return Ok(None);
    }
    hooks().ask("ensureRoomSectors", &[room.0.clone()]).await?;
    let (sectors, channels, sofa) = (room.get("sectors"), room.get("channels"), room.get("sofa"));
    let (id, fs) = (number(room), room.f64_or("fs", 0.0));
    let data = if sectors.len() > 0 {
        Room::Sectors { fs, pairs: sectors.iter().map(|s| s.iter().map(|x| lent.samples(&x)).collect()).collect() }
    } else if channels.truthy() {
        Room::Channels { fs, channels: channels.iter().map(|x| if x.truthy() { lent.samples(&x) } else { Vec::new().into() }).collect() }
    } else if sofa.truthy() {
        Room::Measured(measured(&with_responses(&sofa).await?, lent))
    } else {
        return Ok(None);
    };
    Ok(Some(Tagged { id, data }))
}

fn speaker(v: &J) -> Speaker {
    Speaker { azimuth: v.f64("azDeg"), elevation: v.f64("elevDeg"), gain_db: v.f64("gainDb") }
}

async fn job(j: &J, lent: &Lent) -> R<Job> {
    let opts = grid_opts(&j.get("grid"));
    let (listener, reference) = listener(&j.get("sofa"), &opts, lent).await?;
    let rt60_ms = j.f64("measRt60Ms");
    let room = if rt60_ms > 0.0 { room(&j.get("room"), lent).await? } else { None };
    let rows = j.get("subRows");
    let sub = j.bool("useSub").then(|| Sub {
        rows: Tagged { id: number(&rows), data: [floats(&rows.idx(0)), floats(&rows.idx(1))] },
        crossover: j.f64("lfXover"),
        order: count(j, "orderCrossover") as u32,
        zero_phase: j.bool("fbFiltering"),
    });
    // They load alongside.
    let firs = j.get("eqFirs").wait().await?;
    let firs = [0, 1, 2, 3].map(|i| firs.idx(i)).map(|f| f.truthy().then(|| floats(&f)));
    if firs[1].is_none() || firs[3].is_none() {
        return Err(error("ASH EQ dataset missing (driver-ear/loudness FIR) — generation aborted (fail-closed)."));
    }
    let (dirs, gains) = (j.get("captureDirs"), j.get("capturePairGainsDb"));
    let limit = |v: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { 0.0 };
    let capture = dirs.iter().enumerate().map(|(i, d)| Speaker {
        azimuth: limit(d.f64("azimDeg"), 0.0, 355.0),
        elevation: limit(d.f64("elevDeg"), -60.0, 60.0),
        gain_db: Some(gains.idx(i).num()).filter(|v| v.is_finite()).unwrap_or(0.0),
    });
    let method = j.str("calibMethod");
    Ok(Job {
        listener,
        grid: opts,
        reference,
        room,
        sub,
        firs,
        n_fft: count(j, "nFft"),
        fade_start_ms: j.f64("fadeStartMs"),
        rt60_ms,
        delay: count(j, "erDelaySmp"),
        speakers: [speaker(&j.get("spkFl")), speaker(&j.get("spkFr"))],
        resolution: count(j, "spatialRes") as u32,
        mirror: match j.str("forceSym").as_str() {
            "Mirror Left" => Mirror::Left,
            "Mirror Right" => Mirror::Right,
            _ => Mirror::No,
        },
        direct_gain_db: j.f64("directGainDb"),
        grid_scale: j.f64("gridScale"),
        tail_crop_db: j.f64("tailCropDb"),
        max_len: count(j, "maxOutLen"),
        df_mode: match j.str("dfMode").as_str() {
            "Retain Diffuse-field" => DfMode::Retain,
            "Retain and level spectrum ends" => DfMode::RetainLeveled,
            _ => DfMode::Calibrate,
        },
        method: match () {
            _ if method.contains("Parametric") => Method::Parametric,
            _ if method.contains("Simple") => Method::Simple,
            _ => Method::Enhanced,
        },
        calib_hz: [j.f64("calibLowHz"), j.f64("calibHighHz")],
        calib_smooth: j.f64("calibSmoothN"),
        calib_factor: j.f64("calibFactor"),
        fir_len: count(j, "firLen"),
        biquads: j.get("legacy").f64s(),
        export_fs: j.f64("exportFs"),
        capture: capture.collect(),
    })
}

/// A thread, and what it reads of the page's: that goes when the thread has ended, also if
/// nobody waits for the result any more.
struct Work {
    thread: Option<std::thread::JoinHandle<()>>,
    _lent: Lent,
}

impl Drop for Work {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// `f` with the generator, on a thread of its own.
async fn on_thread<T: Send + 'static>(lent: Lent, f: impl FnOnce(&mut Generator) -> T + Send + 'static) -> R<T> {
    let (tx, rx) = oneshot::channel();
    let generator = GENERATOR.with(Arc::clone);
    let thread = std::thread::Builder::new()
        .name("generation".into())
        .spawn(move || {
            let made = generator.lock().map(|mut g| f(&mut g));
            if let Ok(made) = made {
                let _ = tx.send(made);
            }
        })
        .map_err(|e| error(&format!("No thread for the generation: {e}")))?;
    let _work = Work { thread: Some(thread), _lent: lent };
    rx.await.map_err(|_| error("The generation ended unexpectedly"))
}

pub async fn synthesize(j: J) -> R {
    let turn = TURN.with(Rc::clone);
    let _one = turn.lock().await;
    let progress = j.get("progress");
    let lent = Lent::default();
    let job = job(&j, &lent).await?;
    let (say, mut said) = mpsc::unbounded::<(f64, String)>();
    let made = on_thread(lent, move |g| {
        // The finer grids; for the others it is not worth its memory.
        if job.resolution > 0 {
            use_gpu(g);
        }
        g.run(&job, &mut |percent, text| {
            let _ = say.unbounded_send((percent, text.into()));
        })
    });
    let shown = async {
        while let Some((percent, text)) = said.next().await {
            let _ = progress.invoke(&[percent.into(), text.into()]).wait().await;
        }
    };
    let (made, ()) = futures_util::join!(made, shown);
    let out = made?.map_err(|e| error(&e))?;
    if let Some(text) = out.notice {
        hooks().call("warn", &[text.into()]);
    }
    Ok(result(&j, out))
}

fn result(j: &J, out: Output) -> J {
    let list = |channels: &[Vec<f32>]| -> JsValue { channels.iter().map(|c| JsValue::from(Float32Array::from(&c[..]))).collect::<Array>().into() };
    let capture = if j.get("captureDirs").len() > 0 {
        crate::obj! {
            "fs" => j.f64("exportFs"), "taps" => out.pairs.first().map_or(0, |p| p[0].len()) as u32,
            "pairs" => J(out.pairs.iter().map(|p| list(p)).collect::<Array>().into()),
            "exportScale" => out.scale, "peakGlobal" => out.peak, "cropSamples" => out.crop as u32,
        }
    } else {
        J(JsValue::NULL)
    };
    crate::obj! {
        "channels" => J(list(&out.channels)), "exportScale" => out.scale, "peakGlobal" => out.peak,
        "avgMagB" => out.level, "cropSamples" => out.crop as u32, "capture" => capture,
    }
}

/// Integrated loudness of one or two channels.
pub async fn lufs(channels: J, rate: f64) -> R<f64> {
    let first = floats(&channels.idx(0));
    let second = if channels.idx(1).truthy() { floats(&channels.idx(1)) } else { first.clone() };
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(ash_gen::lufs(&first, &second, rate));
    });
    rx.await.map_err(|_| error("The loudness could not be measured"))
}
