//! The room's responses in the engine: an ear pair per group of azimuths, normalized as
//! upstream `normalize_brir_band`, faded, delayed and high-passed, in this order. An own
//! room has two groups, one per speaker, and each direction takes the nearer speaker's.

use std::f64::consts::PI;

use ash_core::room::RoomParams;
use ash_core::session::{Session, AZIMS};

use crate::crew::Crew;
use crate::{resample, round, Measured, Result, Room, FS};

/// The high-pass of rooms and grids where the sub takes over.
#[derive(Clone, PartialEq, Debug)]
pub struct HighPass {
    pub sos: Vec<f64>,
    pub zero_phase: bool,
}

/// All that a room in the engine depends on.
#[derive(Clone, PartialEq)]
pub struct RoomKey {
    pub id: Option<u64>,
    pub n_fft: usize,
    pub fade_start_ms: f64,
    pub delay: usize,
    /// Azimuths of the speakers, for an own room.
    pub speakers: Option<[f64; 2]>,
    pub hp: Option<HighPass>,
}

/// Sector of an azimuth in a room with `n` of them, as upstream.
fn sector(azimuth: f64, n: usize) -> usize {
    let az = azimuth.rem_euclid(360.0);
    let front = !(15.0..=345.0).contains(&az);
    match n {
        7 if front => 0,
        7 if az <= 240.0 && az >= 180.0 => 4,
        7 => [60.0, 120.0, 180.0].iter().position(|&e| az < e).map_or(if az <= 300.0 { 5 } else { 6 }, |i| i + 1),
        5 if front => 0,
        5 => [120.0, 180.0].iter().position(|&e| az < e).map_or(if az <= 240.0 { 3 } else { 4 }, |i| i + 1),
        _ => {
            let step = (360 / n.max(1)).max(1) as f64;
            let near = round(az / step) * step;
            ((if near >= 360.0 { 0.0 } else { near } / step).floor() as usize).min(n.saturating_sub(1))
        }
    }
}

/// The room's fade-out, `n` factors.
pub fn fade_window(n: usize, start_ms: f64) -> Vec<f64> {
    let hann = |m: f64, k: f64| if m <= 1.0 { 1.0 } else { 0.5 - 0.5 * (2.0 * PI * k / (m - 1.0)).cos() };
    let mut out = vec![0.0; n];
    let start = (start_ms * 0.95 / 1000.0 * FS).trunc();
    // A start behind the end counts as none.
    if start_ms > 0.0 && start < n as f64 {
        let start = start as usize;
        out[..start].fill(1.0);
        out[start..].iter_mut().take(4000).enumerate().for_each(|(j, v)| *v = hann(8000.0, (4000 + j) as f64));
    } else {
        let start = (n as f64 * 0.9).trunc() as usize;
        let size = (n - start) as f64 * 2.0;
        out[..start].fill(1.0);
        out[start..].iter_mut().enumerate().for_each(|(i, v)| *v = hann(size, size / 2.0 + i as f64));
    }
    out
}

/// The part of a window between its leading ones and its trailing zeros, and its start.
fn transition(window: &[f64]) -> (usize, &[f64]) {
    let start = window.iter().position(|&v| v != 1.0).unwrap_or(window.len());
    let end = window.iter().rposition(|&v| v != 0.0).map_or(start, |i| (i + 1).max(start));
    (start, &window[start..end])
}

/// Nearest measurement at ear height, by plain distance of the angles.
fn nearest(m: &Measured, azimuth: f64) -> usize {
    let at = |i: usize| m.positions.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
    let distance = |i: usize| (at(3 * i) - azimuth).hypot(at(3 * i + 1));
    (0..m.count).fold((0, f64::INFINITY), |best, i| if distance(i) < best.1 { (i, distance(i)) } else { best }).0
}

type Pair = [Vec<f32>; 2];

/// The room's ear pairs at 44.1 kHz, at most `n` samples, and the pair of every azimuth.
fn load(room: &Room, n: usize, speakers: [f64; 2]) -> Result<(Vec<Pair>, Vec<u8>)> {
    let cut = |x: &[f32], fs: f64| {
        let same = !fs.is_finite() || fs == 0.0 || fs == FS;
        let mut out = if same { x[..x.len().min(n)].to_vec() } else { resample(x, fs, FS) };
        out.truncate(n);
        out
    };
    let azimuths = |f: &dyn Fn(f64) -> usize| (0..AZIMS).map(|a| f(a as f64 * 5.0) as u8).collect();
    let nearer = |az: f64| {
        let apart = |b: f64| (az - b).rem_euclid(360.0).min((b - az).rem_euclid(360.0));
        usize::from(apart(speakers[0]) > apart(speakers[1]))
    };
    Ok(match room {
        Room::Sectors { fs, pairs } => {
            let pairs: Option<Vec<Pair>> = pairs.iter().map(|p| Some([cut(p.first()?, *fs), cut(p.get(1)?, *fs)])).collect();
            let pairs = pairs.filter(|p| !p.is_empty()).ok_or("A sector of the room has no two ears")?;
            let groups = pairs.len();
            (pairs, azimuths(&|az| sector(az, groups)))
        }
        Room::Channels { fs, channels } => {
            let first = channels.first().ok_or("The room has no channels")?;
            let ch = |c: usize| cut(channels.get(c).filter(|x| !x.is_empty()).unwrap_or(first), *fs);
            (vec![[ch(0), ch(1)], [ch(2), ch(3)]], azimuths(&nearer))
        }
        Room::Measured(m) => {
            if m.count * m.ears * m.len == 0 || m.ir.len() < m.count * m.ears * m.len {
                return Err("The room has no impulse responses".into());
            }
            let pair = |az: f64| {
                let at = nearest(m, az);
                [0, 1].map(|ear| {
                    let from = (at * m.ears + ear.min(m.ears - 1)) * m.len;
                    let clean: Vec<f32> = m.ir[from..][..m.len].iter().map(|v| if v.is_nan() { 0.0 } else { *v }).collect();
                    cut(&clean, m.fs)
                })
            };
            (speakers.map(pair).into(), azimuths(&nearer))
        }
    })
}

/// Put `room` (none: only the direct sound) into the engine of `main`. Returns the pair of
/// every azimuth.
pub fn stage(main: &mut Session, crew: &mut Crew, room: Option<&Room>, key: &RoomKey, fade: &[f64], speakers: [f64; 2]) -> Result<Vec<u8>> {
    let n = key.n_fft;
    let (pairs, group_of) = match room {
        Some(room) => load(room, n, speakers)?,
        None => (Vec::new(), vec![0; AZIMS]),
    };
    let e = &mut main.engine;
    e.room_mut(pairs.len(), n, &group_of);
    e.sample.fill(0.0);
    let (fade_start, fade) = transition(fade);
    let params = RoomParams {
        fade,
        fade_start,
        delay: key.delay,
        sos: key.hp.as_ref().map_or(&[], |h| &h.sos),
        fb: key.hp.as_ref().is_some_and(|h| h.zero_phase),
    };
    // The reference direction for levels: 30 degrees to the left.
    let reference = group_of[6] as usize;
    let mut sample = Some(&mut e.sample[..]);
    let parts: Vec<_> = e
        .room
        .chunks_exact_mut(2 * n)
        .zip(&pairs)
        .enumerate()
        .map(|(g, (out, pair))| (out, pair, if g == reference { sample.take().unwrap_or_default() } else { &mut [] }))
        .collect();
    let sums = crew.each(parts.into_iter(), |s, (out, pair, sample)| {
        for (out, x) in out.chunks_exact_mut(n).zip(pair) {
            out[..x.len()].copy_from_slice(x);
            out[x.len()..].fill(0.0);
        }
        let len = pair[0].len().max(pair[1].len());
        s.room_pair(out, len, &params, &mut [], sample)
    });
    let (sum, count) = sums.iter().fold((0.0, 0), |(s, n), r| (s + r.0, n + r.1));
    e.set_room_gain(if count == 0 { 1.0 } else { 1.0 / 10f64.powf(sum / count as f64 / 20.0).max(1e-12) });
    Ok(group_of)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The if-chains of upstream's sector choice.
    fn upstream(az: u32, n: usize) -> usize {
        match (n, az) {
            (_, az) if !(15..=345).contains(&az) => 0,
            (7, ..60) => 1,
            (7, ..120) => 2,
            (7, ..180) => 3,
            (7, ..=240) => 4,
            (7, ..=300) => 5,
            (7, _) => 6,
            (5, ..120) => 1,
            (5, ..180) => 2,
            (5, ..=240) => 3,
            (5, _) => 4,
            _ => unreachable!(),
        }
    }

    #[test]
    fn sectors_are_upstreams() {
        for n in [5, 7] {
            for az in 0..360 {
                assert_eq!(sector(az as f64, n), upstream(az, n), "azimuth {az} of {n}");
            }
        }
        assert_eq!(sector(-30.0, 7), sector(330.0, 7));
        assert_eq!((sector(0.0, 1), sector(358.0, 4), sector(90.0, 4)), (0, 0, 1));
    }

    #[test]
    fn transition_keeps_the_ramp() {
        assert_eq!(transition(&[1.0, 1.0, 0.5, 0.0, 0.25, 0.0, 0.0]), (2, &[0.5, 0.0, 0.25][..]));
        assert_eq!(transition(&[1.0, 1.0]), (2, &[][..]));
    }
}
