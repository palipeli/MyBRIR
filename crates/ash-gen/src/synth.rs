//! One generation, and what the next one can use of it.

use std::sync::Arc;

use ash_core::chain::EqParams;
use ash_core::engine::{filter_with_stats, LfParams};
use ash_core::session::{Session, AZIMS, DF_HALF, DF_NF, ELEVS, HRIR};

use crate::average::{self, Bins, Modes, Pair, Setting, Tables};
use crate::crew::Crew;
use crate::gpu::{Cells, Gpu};
use crate::grid::{self, Ctf, Curve, Inputs, PAIR};
use crate::room::{self, HighPass, RoomKey};
use crate::*;

/// Azimuths of the peak search besides every 15 degrees (upstream's
/// channel_config_azimuths.csv).
const PEAK_AZIMUTHS: [u32; 34] = [
    0, 5, 15, 20, 25, 30, 35, 40, 45, 60, 75, 90, 105, 120, 135, 150, 165, 180, 195, 210, 225, 240, 255, 270, 285, 300,
    315, 320, 325, 330, 335, 340, 345, 355,
];
/// Outputs before scaling that are kept for returning to a setting.
const RENDERS: usize = 4;
/// Ear pairs of the calibration that a thread takes at a time.
const SLICE: usize = 24;
/// Part of the elevations that the GPU takes, so that it and the threads end together.
/// Measured on an M1 (`examples/stages.rs`, high resolution): 7.8 ms, 11 with the threads
/// alone, 12.8 with the GPU alone, whose clock is still low when a generation begins.
const GPU_SHARE: f64 = 0.36;
/// With the few elevations of the low resolution it would save less than 1 ms of 12, for 20 MB
/// that Metal takes and up to 0.4 s until it is ready.
const GPU_FROM: usize = 9;

/// Elevations of the calibration, as indices.
fn calibration_elevations(resolution: u32) -> Vec<usize> {
    (0..ELEVS).step_by(if resolution == 0 { 3 } else { 1 }).collect()
}

/// Elevations and azimuths of the peak search, in degrees.
fn peak_grid(resolution: u32) -> (Vec<i32>, Vec<u32>) {
    if resolution >= 2 {
        return ((-60..=60).step_by(5).collect(), (0..360).step_by(5).collect());
    }
    let mut azimuths: Vec<u32> = PEAK_AZIMUTHS.into_iter().chain((0..360).step_by(15)).collect();
    azimuths.sort_unstable();
    azimuths.dedup();
    let elevations = match resolution {
        1 => vec![-45, -30, -15, -10, -5, 0, 5, 10, 15, 30, 45],
        _ => vec![-30, -15, 0, 15, 30],
    };
    (elevations, azimuths)
}

/// (elevation index, azimuth index)
fn cell_of(elevation: f64, azimuth: f64) -> [i32; 2] {
    [((elevation + 60.0) / 5.0).trunc() as i32, (azimuth / 5.0).trunc() as i32]
}

/// All that the stages before the EQ depend on.
#[derive(Clone, PartialEq)]
struct PreparedKey {
    grid: GridKey,
    room: RoomKey,
    sub: Option<SubKey>,
    grid_scale: f64,
    mirror: Mirror,
    resolution: u32,
    tail_crop_db: f64,
    /// A bin that is needed besides those that every average has.
    bin: Option<usize>,
}

type GridKey = (u64, GridOpts);
/// Its responses' number, crossover, order, zero phase.
type SubKey = (u64, f64, u32, bool);

struct Prepared {
    key: PreparedKey,
    ctf: Option<Arc<Ctf>>,
    level: f64,
    crop_index: usize,
    average_db: Vec<f64>,
}

/// What the calibration filter is designed from, but for its factor.
#[derive(Clone)]
struct Design {
    prepared: Arc<Prepared>,
    adjust: Option<Shared>,
    ctf: Option<Shared>,
    hz: [f64; 2],
    smooth: f64,
    fir_len: usize,
    method: Method,
}

impl PartialEq for Design {
    fn eq(&self, o: &Design) -> bool {
        Arc::ptr_eq(&self.prepared, &o.prepared)
            && (self.hz, self.smooth, self.fir_len, self.method) == (o.hz, o.smooth, o.fir_len, o.method)
            && self.adjust == o.adjust
            && self.ctf == o.ctf
    }
}

impl Design {
    fn params(&self, factor: f64) -> EqParams {
        EqParams {
            low_hz: self.hz[0],
            high_hz: self.hz[1],
            fs: FS,
            smooth_n: self.smooth,
            factor,
            fir_len: self.fir_len,
            simple: self.method == Method::Simple,
        }
    }
}

fn values(curve: &Option<Shared>) -> &[f64] {
    curve.as_ref().map_or(&[], |c| c)
}

/// All that the outputs before scaling depend on.
#[derive(Clone, PartialEq)]
struct RenderKey {
    design: Design,
    factor: f64,
    firs: [Option<Vec<f32>>; 4],
    biquads: Vec<f64>,
    directions: [[i32; 2]; 2],
    crop: usize,
}

struct Rendered {
    channels: Vec<Vec<f32>>,
    peak: f64,
}

/// What an edit of the EQ, a target or a gain finds again. The calibration filter's log
/// spectrum is linear in the factor and the EQ is a product, so only the changed part is
/// made anew.
#[derive(Default)]
struct Edits {
    /// Inputs of the factor's basis in the core.
    basis: Option<Design>,
    /// The factor whose filter is the first part of the EQ, if it is one.
    factor: Option<f64>,
    /// The parametric calibration's filter.
    fitted: Option<(Design, f64, Vec<f32>)>,
    fitted_loaded: bool,
    firs: Option<[Option<Vec<f32>>; 4]>,
    /// The product is in the core.
    combined: bool,
    /// Latest first.
    renders: Vec<(RenderKey, Arc<Rendered>)>,
}

#[derive(Default)]
pub struct Generator {
    /// The engine: grid, room, cells and EQ.
    main: Session,
    crew: Crew,
    grid: Option<(GridKey, Option<Arc<Ctf>>)>,
    room: Option<(RoomKey, Vec<u8>)>,
    prepared: Option<Arc<Prepared>>,
    edits: Edits,
    reference_db: Option<Vec<f64>>,
    gpu: Option<Gpu>,
    average: Average,
}

/// What averages are made with, kept from one to the next: 0.3 MB.
struct Average {
    tables: Tables,
    bins: Bins,
    /// Without a bin of the settings' own.
    usual: bool,
    modes: Option<Modes>,
}

impl Average {
    /// Whether every average has this bin.
    fn has(&self, bin: usize) -> bool {
        self.usual && self.bins.has(bin) || !self.usual && Bins::new(&[]).has(bin)
    }
}

impl Default for Average {
    fn default() -> Average {
        Average { tables: Tables::default(), bins: Bins::new(&[]), usual: true, modes: None }
    }
}

impl Generator {
    /// Let the GPU do the calibration from now on.
    pub fn use_gpu(&mut self) -> Result<()> {
        if self.gpu.is_none() {
            self.gpu = Some(Gpu::new()?);
        }
        Ok(())
    }

    /// Whether this listener's grid is ready, so that its responses are not needed.
    pub fn has_grid(&self, listener: u64, opts: &GridOpts) -> bool {
        self.grid.as_ref().is_some_and(|(k, _)| k.0 == listener && k.1 == *opts)
    }

    /// The listener whose grid is held.
    pub fn listener(&self) -> Option<u64> {
        self.grid.as_ref().map(|(k, _)| k.0)
    }

    /// Free what only makes the next generation fast, but for the listener's grid (4 MB).
    pub fn release(&mut self) {
        let grid = std::mem::take(&mut self.main.engine.grid);
        let kept = self.grid.take();
        *self = Generator { grid: kept, reference_db: self.reference_db.take(), gpu: self.gpu.take(), average: std::mem::take(&mut self.average), ..Default::default() };
        self.main.engine.grid = grid;
    }

    /// A listener's grid `[25][72][2][256]` alone, for the surround.
    pub fn grid(&mut self, listener: &Tagged<Option<Measured>>, opts: &GridOpts, reference: Option<&Reference>) -> Result<Vec<f32>> {
        if self.has_grid(listener.id, opts) {
            return Ok(self.main.engine.grid.clone());
        }
        let listener = listener.data.as_ref().ok_or("The listener's responses are missing")?;
        let mut out = vec![0.0; grid::DIRS * PAIR];
        grid::build(&mut self.crew, Inputs { tables: &self.average.tables, listener, opts, reference, reference_db: &mut self.reference_db }, &mut out, &mut |_, _| ())?;
        Ok(out)
    }

    /// Generate. `say` gets the progress in percent and what is being done.
    pub fn run(&mut self, job: &Job, say: &mut dyn FnMut(f64, &str)) -> Result<Output> {
        if job.n_fft < DF_NF || job.fir_len == 0 || job.max_len == 0 {
            return Err("Settings of the generation are out of range".into());
        }
        let prepared = self.prepare(job, say)?;
        let crop = crop(job, prepared.crop_index);
        let (elevations, azimuths) = peak_grid(job.resolution);
        // Another direction is silent, as upstream's `apply_eq` leaves it.
        let direction = |s: &Speaker| {
            let [e, a] = cell_of(s.elevation, s.azimuth);
            let heard = elevations.iter().any(|&e| e as f64 == s.elevation) && azimuths.contains(&(a as u32 * 5));
            [if heard { e } else { -1 }, a]
        };

        say(76.0, "Stage 6/6: Applying EQ chain & export scaling...");
        let ctf = |s: &mut Session, which| prepared.ctf.as_ref().and_then(|c| c.db(s, which));
        let kept = match job.df_mode {
            DfMode::Calibrate => None,
            DfMode::Retain => ctf(&mut self.main, Curve::Plain),
            DfMode::RetainLeveled => ctf(&mut self.main, Curve::Leveled),
        };
        let notice = (job.df_mode != DfMode::Calibrate && kept.is_none())
            .then_some("CTF retain mode needs a SOFA-built HRIR dataset (precompiled NPY has no CTF); using Enable Calibration.");
        let key = RenderKey {
            design: Design {
                adjust: ctf(&mut self.main, Curve::Adjusted),
                ctf: kept,
                prepared: prepared.clone(),
                hz: job.calib_hz,
                smooth: job.calib_smooth,
                fir_len: job.fir_len,
                method: job.method,
            },
            factor: job.calib_factor.max(0.05),
            firs: job.firs.clone().map(|fir| fir.filter(|f| f.len() > 1)),
            biquads: job.biquads.clone(),
            directions: [direction(&job.speakers[0]), direction(&job.speakers[1])],
            crop,
        };
        let known = self.edits.renders.iter().position(|(k, _)| *k == key).map(|at| self.edits.renders.remove(at).1);
        // A capture renders further directions with the EQ in the core.
        if known.is_none() || !job.capture.is_empty() {
            self.load_eq(&key);
        }
        let rendered = known.unwrap_or_else(|| {
            let (floor, channels) = self.render(&key.directions, crop, &job.biquads);
            let dirs: Vec<i32> = elevations.iter().flat_map(|&e| azimuths.iter().flat_map(move |&a| cell_of(e as f64, a as f64))).collect();
            let peak = self.main.engine_peak(&dirs, crop, &job.biquads, floor) as f64;
            Arc::new(Rendered { channels, peak })
        });
        self.edits.renders.truncate(RENDERS - 1);
        self.edits.renders.insert(0, (key, rendered.clone()));

        // As upstream's export: the speakers' own gains come after the scaling.
        let peak = if rendered.peak > 0.0 { rendered.peak } else { 1e-12 };
        let gain = |db: f64| 10f64.powf(db / 20.0);
        let scale = gain((10.0 - job.direct_gain_db) * -0.5) / peak;
        let export = Export::new(job.export_fs);
        let mut pair = |ears: &[Vec<f32>], db: f64| export.pair(&mut self.main, ears, scale * gain(db));
        let ([ll, lr], [rl, rr]) = (pair(&rendered.channels[..2], job.speakers[0].gain_db), pair(&rendered.channels[2..], job.speakers[1].gain_db));
        let mut pairs = Vec::new();
        if !job.capture.is_empty() {
            let dirs: Vec<_> = job.capture.iter().map(direction).collect();
            let (_, channels) = self.render(&dirs, crop, &job.biquads);
            let gains = channels.chunks(2).zip(&job.capture);
            pairs = gains.map(|(ears, s)| export.pair(&mut self.main, ears, scale * gain(s.gain_db))).collect();
        }
        Ok(Output { channels: [ll, lr, rl, rr], pairs, scale, peak, crop, level: prepared.level, notice })
    }

    /// Listener, room and sub in the engine, and the diffuse-field average.
    fn prepare(&mut self, job: &Job, say: &mut dyn FnMut(f64, &str)) -> Result<Arc<Prepared>> {
        let lf = job.sub.as_ref().map(|s| (s, if s.zero_phase { (s.order / 2).max(1) } else { s.order }));
        let hp = match lf {
            Some((s, order)) => Some(HighPass { sos: butterworth(s.crossover, order, true)?, zero_phase: s.zero_phase }),
            None => None,
        };
        // Without a reverberation time the room is an anechoic one.
        let room = job.room.as_ref().filter(|_| job.rt60_ms > 0.0);
        let azimuths = job.speakers.map(|s| s.azimuth);
        let key = PreparedKey {
            grid: (job.listener.id, job.grid.clone()),
            room: RoomKey {
                id: room.map(|r| r.id),
                n_fft: job.n_fft,
                fade_start_ms: job.fade_start_ms,
                delay: job.delay,
                speakers: room.filter(|r| !matches!(r.data, Room::Sectors { .. })).map(|_| azimuths),
                hp: hp.clone(),
            },
            sub: job.sub.as_ref().map(|s| (s.rows.id, s.crossover, s.order, s.zero_phase)),
            grid_scale: job.grid_scale,
            mirror: job.mirror,
            resolution: job.resolution,
            tail_crop_db: job.tail_crop_db,
            // Above it the calibration holds its value (`level_ends` of ash-core).
            bin: Some(((job.calib_hz[1] / (FS / DF_NF as f64)).floor() as usize).clamp(1, DF_HALF - 1) - 1).filter(|&b| !self.average.has(b)),
        };
        if let Some(p) = self.prepared.as_ref().filter(|p| p.key == key) {
            return Ok(p.clone());
        }
        self.prepared = None;
        self.main.engine.lean = true;

        if self.grid.as_ref().is_none_or(|(k, _)| *k != key.grid) {
            let listener = job.listener.data.as_ref().ok_or("The listener's responses are missing")?;
            self.grid = None;
            let inputs = Inputs { tables: &self.average.tables, listener, opts: &job.grid, reference: job.reference.as_ref(), reference_db: &mut self.reference_db };
            let ctf = grid::build(&mut self.crew, inputs, self.main.engine.grid_mut(), &mut |part, text| say(8.0 + 16.0 * part, text))?;
            self.grid = Some((key.grid.clone(), ctf));
        }
        let fade = room::fade_window(job.n_fft, job.fade_start_ms);
        if self.room.as_ref().is_none_or(|(k, _)| *k != key.room) {
            say(26.0, "Stage 3/6: Room responses...");
            self.room = None;
            let groups = room::stage(&mut self.main, &mut self.crew, room.map(|r| &r.data), &key.room, &fade, azimuths)?;
            self.room = Some((key.room.clone(), groups));
        }

        say(34.0, "Stage 4/6: Integrating HRIRs and reverberation...");
        let elevations = calibration_elevations(job.resolution);
        let mask = elevations.iter().fold(1 << 12, |m, e| m | 1 << e);
        self.filter_cells(hp.as_ref(), job.mirror, mask);
        let (rows, align, low);
        let params = match (lf, &hp) {
            (Some((s, order)), Some(hp)) => {
                // Upstream only fills the first 65,536 samples.
                rows = s.rows.data.iter().flat_map(|row| (0..job.n_fft).map(|i| if i < DF_NF { row.get(i).copied().unwrap_or(0.0) } else { 0.0 })).collect::<Vec<f32>>();
                align = butterworth(s.crossover, (s.order / 2).max(1), false)?;
                low = butterworth(s.crossover, order, false)?;
                Some(LfParams { sub: &rows, align_lp: &align, lp: &low, hp: &hp.sos, fb: s.zero_phase, fc: s.crossover })
            }
            _ => None,
        };
        let mirror = match job.mirror {
            Mirror::No => 0,
            Mirror::Left => 1,
            Mirror::Right => 2,
        };
        let (level, crop_index) = self.main.engine_prepare(job.grid_scale, mirror, params, &fade, job.tail_crop_db, mask, false);

        say(58.0, "Stage 5/6: Integrated DF calibration...");
        let average_db = self.calibrate(&elevations, key.bin)?;
        let ctf = self.grid.as_ref().and_then(|g| g.1.clone());
        let prepared = Arc::new(Prepared { key, ctf, level, crop_index, average_db });
        self.prepared = Some(prepared.clone());
        Ok(prepared)
    }

    /// High-pass the grid's cells on all threads. Mirrored ones are left to the engine.
    fn filter_cells(&mut self, hp: Option<&HighPass>, mirror: Mirror, elevations: u32) {
        let e = &mut self.main.engine;
        let (sos, zero_phase) = hp.map_or((&[][..], false), |h| (&h.sos, h.zero_phase));
        e.set_model(sos, zero_phase);
        if mirror != Mirror::No || e.ready & elevations == elevations {
            return;
        }
        e.alloc_cells();
        let (model, grid, cells, stats) = e.cells_mut();
        let row = cells.len() / ELEVS;
        let rows: Vec<_> = grid
            .chunks(AZIMS * 2 * HRIR)
            .zip(cells.chunks_mut(row))
            .zip(stats.chunks_mut(AZIMS * 2))
            .enumerate()
            .filter(|(e, _)| elevations >> e & 1 == 1)
            .map(|(_, row)| row)
            .collect();
        self.crew.each(rows.into_iter(), |_, ((grid, cells), stats)| filter_with_stats(model, grid, cells, stats));
        self.main.engine.ready = elevations;
    }

    /// Mean dB spectrum over the directions as heard: cells, room and sub. With Metal, the
    /// GPU takes the first elevations while the threads do the others. The shares are fixed:
    /// the same settings always give the same bits.
    fn calibrate(&mut self, elevations: &[usize], bin: Option<usize>) -> Result<Vec<f64>> {
        let (e, a) = (&self.main.engine, &mut self.average);
        if bin.is_some() || !a.usual {
            *a = Average { bins: Bins::new(bin.as_slice()), usual: bin.is_none(), modes: None, tables: std::mem::take(&mut a.tables) };
        }
        a.modes = match (&e.model, a.modes.take()) {
            (Some(model), kept) => Some(kept.filter(|k| k.key == model.key).unwrap_or_else(|| Modes::new(&mut self.main.fft64_cache, model, &a.bins))),
            (None, _) => None,
        };
        let rooms = average::rooms(&mut self.crew, &a.bins, e.base_channels(), |c, x| e.base_into(c, x));
        let groups = self.room.as_ref().map_or(&[][..], |r| &r.1);
        let stride = e.cells.len() / (ELEVS * AZIMS * 2);
        let share = if self.gpu.is_some() && elevations.len() > GPU_FROM { (elevations.len() as f64 * GPU_SHARE).round() as usize } else { 0 };
        let (on_gpu, on_threads) = elevations.split_at(share);
        let room_of: Vec<u32> = if rooms.is_empty() { vec![0; AZIMS] } else { groups.iter().map(|&g| g as u32).collect() };
        let running = match &self.gpu {
            Some(gpu) if share > 0 => {
                let modes = a.modes.as_ref();
                Some(gpu.start(&Cells { tables: &a.tables, bins: &a.bins, modes, cells: &e.cells, scale: e.scale as f32, rooms: &rooms, room_of: &room_of, elevations: on_gpu })?)
            }
            _ => None,
        };
        let pairs: Vec<Pair> = on_threads
            .iter()
            .flat_map(|el| (0..AZIMS).map(move |az| (el * AZIMS + az, az)))
            .map(|(cell, az)| {
                let (left, right) = e.cells[cell * 2 * stride..][..2 * stride].split_at(stride);
                Pair { ears: [left, right], room: (!rooms.is_empty()).then(|| groups[az] as usize) }
            })
            .collect();
        let setting = Setting { tables: &a.tables, bins: &a.bins, modes: a.modes.as_ref(), rooms: &rooms, gain: e.scale as f32 };
        let mut sums = self.crew.each(pairs.chunks(SLICE), |_, pairs| average::sum(&setting, pairs));
        if let Some(running) = running {
            sums.extend(running.finish()?);
        }
        Ok(a.bins.spread(&grid::mean(sums, (elevations.len() * AZIMS * 2) as f64)))
    }

    /// Put the EQ of `key` into the core, making only what differs from the one there.
    fn load_eq(&mut self, key: &RenderKey) {
        let (s, held) = (&mut self.main, &mut self.edits);
        let design = &key.design;
        let (average, adjust, ctf) = (&design.prepared.average_db, values(&design.adjust), values(&design.ctf));
        if design.method == Method::Parametric {
            if held.fitted.as_ref().is_none_or(|f| f.0 != *design || f.1 != key.factor) {
                let curve = s.eq_curve(average, &design.params(key.factor), adjust, ctf);
                let inverse: Vec<f64> = curve.iter().map(|&db| 10f64.powf(db as f64 / 20.0)).collect();
                let mut fir = vec![0.0f32; 8192];
                ash_core::parametric::build_parametric_eq(&inverse, design.hz[0], design.hz[1], &mut fir);
                held.fitted = Some((design.clone(), key.factor, fir));
                held.fitted_loaded = false;
            }
            if !held.fitted_loaded {
                s.chain.set_part(0, held.fitted.as_ref().map_or(Vec::new(), |f| f.2.clone()));
                (held.fitted_loaded, held.factor, held.combined) = (true, None, false);
            }
        } else {
            if held.basis.as_ref() != Some(design) {
                s.eq_basis(average, &design.params(0.0), adjust, ctf);
                (held.basis, held.factor) = (Some(design.clone()), None);
            }
            if held.factor != Some(key.factor) {
                s.eq_factor(key.factor);
                (held.factor, held.fitted_loaded, held.combined) = (Some(key.factor), false, false);
            }
        }
        for (i, fir) in key.firs.iter().enumerate() {
            if held.firs.as_ref().is_none_or(|f| f[i] != *fir) {
                s.chain.set_part(i + 1, fir.clone().unwrap_or_default());
                held.combined = false;
            }
        }
        held.firs = Some(key.firs.clone());
        if !held.combined {
            s.eq_combine();
            held.combined = true;
        }
    }

    /// Both ears of `dirs` with the EQ, before scaling, and their peak.
    fn render(&mut self, dirs: &[[i32; 2]], crop: usize, biquads: &[f64]) -> (f32, Vec<Vec<f32>>) {
        let mask = dirs.iter().filter(|d| d[0] >= 0).fold(0, |m, d| m | 1 << d[0]);
        self.main.engine.filter_cells(mask);
        let (e, eq) = (&self.main.engine, &self.main.chain.eq);
        let made = self.crew.each(0..dirs.len() * 2, |s, i| {
            let mut out = vec![0.0f32; crop];
            let [elevation, azimuth] = dirs[i / 2];
            if elevation >= 0 {
                s.render_channel(&e.channel(elevation as usize, azimuth as usize, i % 2, crop), eq, &mut out);
                ash_core::dsp::legacy_eq_inplace(&mut out, biquads);
            }
            out
        });
        (made.iter().fold(0.0, |m, x| m.max(ash_core::dsp::max_abs_f32(x))), made)
    }
}

/// Length of the result: up to where it is heard, within limits by the reverberation time.
fn crop(job: &Job, index: usize) -> usize {
    let most = match job.rt60_ms {
        ms if ms <= 0.0 => 512,
        ms if ms <= 400.0 => 33075,
        ms if ms <= 1250.0 => 64500,
        ms if ms <= 1500.0 => 99225,
        _ => 127890,
    };
    let most = most.min(job.n_fft.max(4000));
    if index < 2000 || index > most { most } else { index }.min(job.max_len)
}

/// From 44.1 kHz to the export rate.
struct Export {
    fs: f64,
    /// Rates that ash-core has a fast way for.
    fast: Option<Plan>,
}

impl Export {
    fn new(fs: f64) -> Export {
        Export { fs, fast: Plan::new(FS, fs).filter(|p| matches!((p.up, p.down), (160 | 320, 147))) }
    }

    fn pair(&self, s: &mut Session, ears: &[Vec<f32>], gain: f64) -> [Vec<f32>; 2] {
        if let Some(p) = &self.fast {
            let frames = round(ears[0].len() as f64 * self.fs / FS) as usize;
            let mut out = vec![0.0; 2 * frames];
            ash_core::dsp::export_pair(&ears[0], &ears[1], gain, &p.taps, p.up, p.down, &mut out, &mut s.phases);
            let right = out.split_off(frames);
            return [out, right];
        }
        [0, 1].map(|ear| {
            let scaled: Vec<f32> = ears[ear].iter().map(|&x| (x as f64 * gain) as f32).collect();
            resample(&scaled, FS, self.fs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sizes of upstream's grids.
    #[test]
    fn direction_grids_are_upstreams() {
        assert_eq!((calibration_elevations(0).len(), calibration_elevations(2).len()), (9, 25));
        let (elevations, azimuths) = peak_grid(0);
        assert_eq!((elevations.len(), azimuths.len()), (5, 34));
        assert_eq!((peak_grid(1).0.len(), peak_grid(2).1.len()), (11, 72));
        assert!(azimuths.windows(2).all(|w| w[0] < w[1]));
    }
}
