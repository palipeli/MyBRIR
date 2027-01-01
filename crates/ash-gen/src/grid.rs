//! The listener's grid `[25 elevations][72 azimuths][2][256]`: peak-aligned measurements,
//! and for raw SOFA data the diffuse-field EQ, the suppression of low frequencies and the
//! dataset's common transfer function.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use ash_core::session::{Session, AZIMS, DF_HALF, ELEVS, HRIR};

use crate::average::{self, Bins, Pair, Setting, Tables};
use crate::crew::Crew;
use crate::{butterworth, round, Measured, Plan, Reference, Result, Shared, FS};

pub const DIRS: usize = ELEVS * AZIMS;
pub const PAIR: usize = 2 * HRIR;
/// Measurements that a thread takes at a time.
const PART: usize = 24;

#[derive(Clone, PartialEq, Debug)]
pub struct GridOpts {
    /// Direction correction: kind of ash-core's `nearest_grid`, azimuth and elevation offset.
    pub fix: (i32, f32, f32),
    /// A precompiled dataset: only aligned.
    pub preprocessed: bool,
    /// Cutoff in Hz, and whether without a phase shift.
    pub suppress_lf: Option<(f64, bool)>,
}

/// Common transfer function of a listener built from a SOFA file.
pub struct Ctf {
    plain: Vec<f64>,
    leveled: Vec<f64>,
    /// In dB, only for sparse datasets.
    adjusted: Option<Vec<f64>>,
    curves: [OnceLock<Shared>; 3],
}

#[derive(Clone, Copy)]
pub enum Curve {
    Plain,
    Leveled,
    Adjusted,
}

impl Ctf {
    /// Minimum-phase dB curve, made once.
    pub fn db(&self, s: &mut Session, which: Curve) -> Option<Shared> {
        let (curve, fraction, len) = match which {
            Curve::Plain => (&self.plain, 6.0, 4096),
            Curve::Leveled => (&self.leveled, 0.0, 4096),
            Curve::Adjusted => (self.adjusted.as_ref()?, 0.0, 1024),
        };
        let made = self.curves[which as usize].get_or_init(|| {
            let mut out = vec![0.0; DF_HALF];
            s.min_phase_db(curve, fraction, len, &mut out);
            Arc::new(out)
        });
        Some(made.clone())
    }
}

/// A precompiled grid whose measurements are in the grid's own order.
fn is_standard(m: &Measured, opts: &GridOpts) -> bool {
    opts.preprocessed
        && opts.fix.0 == 0
        && m.count == DIRS
        && (0..DIRS).all(|i| {
            let (e, a) = (i / AZIMS, i % AZIMS);
            m.positions.get(3 * i) == Some(&(a as f64 * 5.0)) && m.positions.get(3 * i + 1) == Some(&(e as f64 * 5.0 - 60.0))
        })
}

/// Which measurement each direction takes, and the distinct ones with how often.
struct Uses {
    /// Index into `used` for every direction.
    slots: Vec<usize>,
    used: Vec<usize>,
    weight: Vec<i32>,
}

fn uses(m: &Measured, opts: &GridOpts) -> Uses {
    let positions: Vec<f32> = m.positions.iter().map(|&v| v as f32).collect();
    let mut nearest = vec![0; DIRS];
    ash_core::grid::nearest_grid(&positions, opts.fix.0, opts.fix.1, opts.fix.2, &mut nearest);
    let mut slot_of = vec![usize::MAX; m.count];
    let mut uses = Uses { slots: Vec::with_capacity(DIRS), used: Vec::new(), weight: Vec::new() };
    for m in nearest {
        let slot = &mut slot_of[m as usize];
        if *slot == usize::MAX {
            *slot = uses.used.len();
            uses.used.push(m as usize);
            uses.weight.push(0);
        }
        uses.weight[*slot] += 1;
        uses.slots.push(*slot);
    }
    uses
}

fn position(m: &Measured, i: usize) -> f64 {
    m.positions.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0)
}

/// The measured directions in use, on the 5-degree grid.
fn rounded(m: &Measured, used: &[usize]) -> Vec<(i32, i32)> {
    used.iter()
        .map(|&i| {
            let az = (5.0 * round(position(m, 3 * i) / 5.0)).rem_euclid(360.0);
            (az as i32, (5.0 * round(position(m, 3 * i + 1) / 5.0)) as i32)
        })
        .collect()
}

/// Few directions, or a single elevation: such a dataset's average says little.
fn is_sparse(m: &Measured, dirs: &[(i32, i32)]) -> bool {
    let elevations: HashSet<i64> = (0..m.count).map(|i| (position(m, 3 * i + 1) * 1000.0).round() as i64).collect();
    dirs.iter().collect::<HashSet<_>>().len() < 16 || elevations.len() == 1
}

/// Whether `build` needs the averaged reference for this listener.
pub fn needs_reference(m: &Measured, opts: &GridOpts) -> bool {
    !opts.preprocessed && is_sparse(m, &rounded(m, &uses(m, opts).used))
}

pub struct Inputs<'a> {
    pub tables: &'a Tables,
    pub listener: &'a Measured,
    pub opts: &'a GridOpts,
    pub reference: Option<&'a Reference>,
    /// The reference's average over all directions, kept from one listener to the next.
    pub reference_db: &'a mut Option<Vec<f64>>,
}

/// Write the listener's grid to `out`.
pub fn build(crew: &mut Crew, i: Inputs, out: &mut [f32], say: &mut dyn FnMut(f64, &str)) -> Result<Option<Arc<Ctf>>> {
    let (m, opts) = (i.listener, i.opts);
    let per = m.ears * m.len;
    if per == 0 || m.count == 0 || m.ir.len() < m.count * per {
        return Err("The listener has no impulse responses".into());
    }
    say(0.0, "Stage 1/6: Building HRIR grid (nearest-direction mapping)...");
    let lp = butterworth(10000.0, 8, false)?;
    let plan = Plan::new(m.fs, FS);
    let mut keep = HRIR.min(m.len);
    if m.fs != FS {
        keep = round(keep as f64 * FS / m.fs) as usize;
    }
    let align = |s: &mut Session, ir: &[f32], out: &mut [f32]| {
        s.align_pairs(ir, m.ears, m.len, keep, &lp, plan.as_ref().map(Plan::resampler), out);
    };
    if is_standard(m, opts) {
        crew.each(m.ir[..DIRS * per].chunks(PART * per).zip(out.chunks_mut(PART * PAIR)), |s, (ir, out)| align(s, ir, out));
        return Ok(None);
    }

    // Many directions can share a measurement: each distinct one is done once.
    let uses = uses(m, opts);
    let mut pairs = vec![0.0f32; uses.used.len() * PAIR];
    crew.each(uses.used.chunks(PART).zip(pairs.chunks_mut(PART * PAIR)), |s, (used, out)| {
        let ir: Vec<f32> = used.iter().flat_map(|&u| &m.ir[u * per..][..per]).copied().collect();
        align(s, &ir, out);
    });
    let mut ctf = None;
    if !opts.preprocessed {
        say(0.55, "Stage 2/6: HRIR diffuse-field EQ (raw SOFA workflow)...");
        // Measurements that count the same number of times go together.
        let mut order: Vec<usize> = (0..uses.used.len()).collect();
        order.sort_by_key(|&i| uses.weight[i]);
        let parts: Vec<&[usize]> = order.chunk_by(|&a, &b| uses.weight[a] == uses.weight[b]).flat_map(|same| same.chunks(PART)).collect();
        let bins = Bins::new(&[]);
        let setting = Setting { tables: i.tables, bins: &bins, modes: None, rooms: &[], gain: 1.0 };
        let sums = crew.each(parts.into_iter(), |_, part| {
            let ears = part.iter().map(|&i| pairs[i * PAIR..][..PAIR].split_at(HRIR));
            let mut sum = average::sum(&setting, &ears.map(|(l, r)| Pair { ears: [l, r], room: None }).collect::<Vec<_>>());
            sum.iter_mut().for_each(|v| *v *= uses.weight[part[0]] as f32);
            sum
        });
        let average = bins.spread(&mean(sums, (DIRS * 2) as f64));
        let dirs = rounded(m, &uses.used);
        let adjust = if is_sparse(m, &dirs) {
            say(0.78, "Stage 2/6: Sparse-direction CTF adjustment filter...");
            let reference = i.reference.ok_or("The reference for sparse listeners is missing")?;
            Some(adjustment(crew, &dirs, reference, i.reference_db)?)
        } else {
            None
        };
        let (mut fir, mut curves) = (vec![0.0f32; HRIR], vec![0.0f64; 2 * DF_HALF]);
        crew.one().grid_eq(&average, adjust.as_deref().unwrap_or(&[]), &mut fir, &mut curves);
        let (sos, zero_phase) = match opts.suppress_lf {
            Some((cutoff, zero_phase)) if cutoff >= 8.0 => (butterworth(cutoff, if zero_phase { 4 } else { 9 }, true)?, zero_phase),
            _ => (Vec::new(), false),
        };
        crew.each(pairs.chunks_mut(PART * PAIR), |s, pairs| {
            s.pairs.clear();
            s.pairs.extend_from_slice(pairs);
            s.pairs_finish(&fir, &sos, zero_phase);
            pairs.copy_from_slice(&s.pairs);
        });
        let leveled = curves.split_off(DF_HALF);
        let adjusted = adjust.map(|a| a.iter().map(|&v| 20.0 * v.max(1e-12).log10()).collect());
        ctf = Some(Arc::new(Ctf { plain: curves, leveled, adjusted, curves: Default::default() }));
    }
    for (&slot, out) in uses.slots.iter().zip(out.chunks_exact_mut(PAIR)) {
        out.copy_from_slice(&pairs[slot * PAIR..][..PAIR]);
    }
    Ok(ctf)
}

/// Sums of parts, always in the same order, over `count`.
pub fn mean(parts: Vec<Vec<f32>>, count: f64) -> Vec<f64> {
    let mut all = vec![0.0f64; parts.first().map_or(DF_HALF, Vec::len)];
    for part in parts {
        all.iter_mut().zip(part).for_each(|(a, v)| *a += v as f64);
    }
    all.iter_mut().for_each(|a| *a /= count.max(1.0));
    all
}

/// Upstream `adjust_ctf_based_on_directions`: the reference's mean over all directions
/// against that over the dataset's, smoothed.
fn adjustment(crew: &mut Crew, dirs: &[(i32, i32)], r: &Reference, all: &mut Option<Vec<f64>>) -> Result<Vec<f64>> {
    let [elevations, azimuths] = r.dirs;
    let per = r.channels * r.len;
    if per == 0 || elevations * azimuths == 0 || r.values.len() < elevations * azimuths * per {
        return Err("The reference for sparse listeners has an unexpected shape".into());
    }
    let mut average = |dirs: &[usize]| {
        let sums = crew.each(dirs.chunks(PART), |s, dirs| {
            let values: Vec<f32> = dirs.iter().flat_map(|&d| &r.values[d * per..][..per]).copied().collect();
            let mut sum = vec![0.0f32; DF_HALF];
            s.set_ctf_ref(&values, r.channels, r.len);
            s.ctf_db_sum_dirs(&(0..dirs.len() as i32).collect::<Vec<_>>(), &mut sum);
            sum
        });
        mean(sums, (dirs.len() * r.channels) as f64)
    };
    let all = all.get_or_insert_with(|| average(&(0..elevations * azimuths).collect::<Vec<_>>()));
    let mut selected: Vec<usize> = Vec::new();
    for &(az, el) in dirs {
        let e = (round((el as f64 + 60.0) / 5.0) as i64).clamp(0, elevations as i64 - 1);
        let a = (round(az as f64 / 5.0) as i64).rem_euclid(azimuths as i64);
        let dir = e as usize * azimuths + a as usize;
        if !selected.contains(&dir) {
            selected.push(dir);
        }
    }
    let some = average(&selected);
    let ratio: Vec<f64> = all.iter().zip(&some).map(|(a, s)| 10f64.powf((a - s) / 20.0)).collect();
    let mut out = vec![0.0f32; DF_HALF];
    ash_core::smooth_gaussian_octave(ratio.as_ptr() as usize, DF_HALF as i32, 12.0, out.as_mut_ptr() as usize);
    Ok(out.into_iter().map(f64::from).collect())
}
