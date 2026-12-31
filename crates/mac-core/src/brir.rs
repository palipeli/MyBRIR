//! The room: a WAV file's four channels, and the impulse response as the convolver plays it
//! (`impulse_response` of the web app, ui-core `src/app/briq.rs`).

use std::sync::Arc;

use crate::chain::Shape;
use ash_core::analyzer;

/// Channels of the file in the order LL, LR, RL, RR of its layout.
#[derive(Clone, Debug, PartialEq)]
pub struct Brir {
    pub name: String,
    pub rate: f64,
    pub channels: [Vec<f32>; 4],
    /// Channels in the file.
    pub count: usize,
}

/// How the four channels are read, and how much of them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Reading {
    /// The file has LL, LR, RL, RR, not LL, RL, LR, RR.
    pub left_first: bool,
    pub window: Window,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Window {
    Full,
    Ms20,
    Ms50,
}

impl Window {
    /// The web app's setting.
    pub fn of(text: &str) -> Window {
        match text {
            "20ms" => Window::Ms20,
            "50ms" => Window::Ms50,
            _ => Window::Full,
        }
    }
}

impl Brir {
    /// Two channels are taken for LL and RR, one for both.
    pub fn from_wav(name: &str, data: &[u8]) -> Result<Brir, String> {
        let mut m = [0.0; 8];
        match analyzer::wav_info(data, &mut m) {
            0 => {}
            _ if m[3] != 0.0 => return Err(format!("This WAV format is not supported (format {}, {} bits).", m[3], m[4])),
            _ => return Err("This is not a WAV file.".into()),
        }
        let (count, frames) = (m[1] as usize, m[2] as usize);
        if frames == 0 {
            return Err("The file has no sound in it.".into());
        }
        let code = analyzer::format_code(m[3] as u32, m[4] as u32).ok_or("unknown format")?;
        let mut all = vec![0.0f32; count * frames];
        analyzer::wav_decode(data, &mut all, frames, count, m[5] as usize, m[6] as usize, m[7] as usize, code);
        let ch = |c: usize| all[c * frames..(c + 1) * frames].to_vec();
        let silence = || vec![0.0; frames];
        let channels = match count {
            4.. => [ch(0), ch(1), ch(2), ch(3)],
            2 => [ch(0), silence(), silence(), ch(1)],
            _ => [ch(0), silence(), silence(), ch(0)],
        };
        Ok(Brir { name: name.into(), rate: m[0], channels, count })
    }

    pub fn frames(&self) -> usize {
        self.channels[0].len()
    }

    /// LL, LR, RL, RR one after the other: prepared as EffeTune does, windowed, without a
    /// silent end, at `rate`.
    pub fn impulse(&self, reading: Reading, shape: Shape, rate: f64) -> Result<Impulse, String> {
        let len = self.frames();
        let order = if reading.left_first { [0, 1, 2, 3] } else { [0, 2, 1, 3] };
        let input: Vec<f32> = order.iter().flat_map(|&c| &self.channels[c]).copied().collect();
        let (mut out, mut meta) = (vec![0.0; 4 * len], [0.0; 10]);
        let full = analyzer::prepare_ir(&input, 4, len, self.rate, shape.dc, shape.co, shape.dt, shape.tr, &mut out, &mut meta);
        if full == 0 {
            return Err("The impulse response is empty.".into());
        }
        let (mode, cut) = match reading.window {
            Window::Ms20 => (1, 0.020),
            Window::Ms50 => (2, 0.050),
            Window::Full => (0, f64::INFINITY),
        };
        let mut channels: Vec<Vec<f32>> = out[..4 * full].chunks_exact(full).map(<[f32]>::to_vec).collect();
        if mode != 0 {
            for c in &mut channels {
                let input = std::mem::replace(c, vec![0.0; full]);
                analyzer::apply_auditory_window(&input, self.rate, mode, c);
            }
        }
        let floor = 2f32.powi(-20);
        let audible = channels.iter().filter_map(|c| c.iter().rposition(|x| x.abs() > floor)).max().map_or(0, |i| i + 1);
        let cut = (cut * self.rate + 0.5).floor();
        if audible > 0 {
            let short = (audible as f64).min(cut);
            if short < full as f64 * 0.9 || cut < full as f64 {
                channels.iter_mut().for_each(|c| c.truncate(short as usize));
            }
        }
        if (self.rate - rate).abs() >= 1.0 {
            for c in &mut channels {
                *c = resample(c, self.rate, rate);
            }
        }
        let frames = channels[0].len();
        Ok(Impulse { samples: channels.concat().into(), frames })
    }
}

/// The convolver's four channels, one after the other.
#[derive(Clone, Debug, PartialEq)]
pub struct Impulse {
    pub samples: Arc<[f32]>,
    pub frames: usize,
}

/// As scipy's `resample_poly` (Kaiser 5.0), to the exact length.
pub fn resample(input: &[f32], from: f64, to: f64) -> Vec<f32> {
    fn gcd(a: i64, b: i64) -> i64 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let (from, to) = (from.round() as i64, to.round() as i64);
    let g = gcd(to, from).max(1);
    let (up, down) = (to / g, from / g);
    if up == down {
        return input.to_vec();
    }
    let most = up.max(down);
    let half = 10 * most;
    let mut taps = vec![0.0; 2 * half as usize + 1];
    analyzer::kaiser_lowpass(taps.len(), 1.0 / most as f64, 5.0, &mut taps);
    let taps: Vec<f32> = taps.iter().map(|t| (t * up as f64) as f32).collect();
    let made = (input.len() * up as usize).div_ceil(down as usize);
    let wanted = (input.len() as f64 * to as f64 / from as f64).round_ties_even() as usize;
    let mut out = vec![0.0; made];
    ash_core::dsp::resample_poly(input, &taps, up, down, half, &mut out);
    out.resize(wanted, 0.0);
    out
}
