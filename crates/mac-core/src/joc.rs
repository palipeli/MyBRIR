//! An E-AC-3 JOC track for the deck: decoded to the speakers of a layout by OpenJOC and folded to
//! two ears by the room's responses of these speakers (`spatial`'s player does both in blocks of
//! 171 ms). What it shows at each moment and what can change while it plays goes through `Link`.

use std::{collections::VecDeque, num::NonZeroU8, sync::{Arc, Mutex}};

use openjoc_wasm::{speaker_layout_for_code, Decoder, DecoderStatus};
use spatial::{fold::Fold, layouts::{self, Layout}, media::{self, Media, Source, UNIT}, player::{self, Player, BLOCK, FRAMES}};
pub use spatial::{objects::Dot, player::Frame};

use crate::deck::Track;

pub type Bytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// How the decoder is made, in the codes of OpenJOC's interface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub dialnorm: u32,
    pub layout: u32,
    pub drc: u32,
    pub boost: u32,
    pub cut: u32,
    pub validation: u32,
    pub trim: u32,
}

/// The room's response of every speaker, left and right ear, one after the other.
pub struct SpeakerSet {
    pub rate: u32,
    pub irs: Vec<f32>,
}

/// What the decoder knows about the track, and how it keeps up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub profile: String,
    pub objects: Option<u16>,
    pub complexity: Option<u8>,
    pub latency: usize,
    pub units: usize,
    /// Mean, 95% and longest time of a unit in ms.
    pub decode: [f64; 3],
    pub render: [f64; 3],
    pub total: [f64; 3],
    pub times_real_time: f64,
}

#[derive(Default)]
struct Shared {
    gains: Option<Vec<f32>>,
    set: Option<Arc<SpeakerSet>>,
    /// What is heard at which second, for what has been given out.
    shown: VecDeque<Frame>,
    stats: Stats,
}

/// The user's side of a track. Never used by the audio thread.
#[derive(Clone, Default)]
pub struct Link(Arc<Mutex<Shared>>);

impl Link {
    /// Of the layout's speakers. Heard from the next block on, like `set_room`.
    pub fn set_gains(&self, gains: Vec<f32>) {
        self.0.lock().unwrap().gains = Some(gains);
    }

    /// Crossfaded over a block.
    pub fn set_room(&self, set: Arc<SpeakerSet>) {
        self.0.lock().unwrap().set = Some(set);
    }

    /// The moments up to `seconds` that were not shown yet.
    pub fn due(&self, seconds: f64, to: &mut Vec<Frame>) {
        let shown = &mut self.0.lock().unwrap().shown;
        while shown.front().is_some_and(|f| f.seconds <= seconds) {
            to.extend(shown.pop_front());
        }
    }

    pub fn stats(&self) -> Stats {
        self.0.lock().unwrap().stats.clone()
    }
}

struct File(Bytes);

impl Source for File {
    fn len(&self) -> u64 {
        (*self.0).as_ref().len() as u64
    }

    fn read(&mut self, at: std::ops::Range<u64>) -> Result<Vec<u8>, String> {
        let all = (*self.0).as_ref();
        let end = (at.end as usize).min(all.len());
        Ok(all[(at.start as usize).min(end)..end].to_vec())
    }
}

/// Format, tags and access units of a file.
pub fn probe(bytes: Bytes) -> Result<Media, String> {
    media::open(&mut File(bytes))
}

struct OpenJoc {
    decoder: Decoder,
    bytes: Bytes,
    units: Vec<(u64, u32)>,
    slots: Vec<usize>,
    first: bool,
}

fn layout(code: u32) -> Result<&'static Layout, String> {
    layouts::by_code(code).ok_or("Unknown speaker layout.".into())
}

impl OpenJoc {
    fn new(bytes: Bytes, units: Vec<(u64, u32)>, c: &Config) -> Result<OpenJoc, String> {
        use openjoc_api::{DialnormMode, DrcPolicy, OamdDecoderConfig, ValidationProfile};
        let refused = || "The decoder refused these settings.".to_string();
        let dialnorm = match c.dialnorm {
            0 => DialnormMode::Default,
            1 => DialnormMode::Analog,
            _ => return Err(refused()),
        };
        let percent = |v: u32| v.min(100) as u8;
        let drc = match c.drc {
            0 => DrcPolicy::Disabled,
            1 => DrcPolicy::Line,
            2 => DrcPolicy::Rf,
            3 => DrcPolicy::Custom { boost_percent: percent(c.boost), cut_percent: percent(c.cut) },
            _ => return Err(refused()),
        };
        let validation = match c.validation {
            0 => ValidationProfile::Auto,
            1 => ValidationProfile::EtsiStrict,
            2 => ValidationProfile::ObservedVendorCompat,
            _ => return Err(refused()),
        };
        let trim = u8::try_from(c.trim).ok().and_then(NonZeroU8::new);
        let name = speaker_layout_for_code(c.layout).ok_or_else(refused)?;
        let slots = layout(c.layout)?.channels.iter().map(|&u| u as usize).collect();
        let oamd = OamdDecoderConfig::with_trim_configuration_count(trim);
        let decoder = Decoder::new_with_speaker_config(dialnorm, name, drc, validation, oamd).map_err(|e| e.detail)?;
        Ok(OpenJoc { decoder, bytes, units, slots, first: true })
    }

    fn error(&self) -> String {
        self.decoder.status().error.map(|e| e.detail).filter(|d| !d.is_empty()).unwrap_or("The decoder stopped.".into())
    }

    fn drain(&mut self, pcm: &mut Vec<f32>) -> Result<(), String> {
        while let Some(frame) = self.decoder.receive_pcm() {
            if frame.channel_count != self.slots.len() {
                return Err("The decoder changed its speaker layout.".into());
            }
            pcm.extend_from_slice(&frame.interleaved_f32);
        }
        Ok(())
    }

    fn stats(&self) -> Stats {
        let s = self.decoder.status();
        Stats {
            profile: s.profile.unwrap_or_default(),
            objects: s.objects,
            complexity: s.complexity_index,
            latency: s.latency_samples,
            units: s.decoded_access_units,
            decode: [s.decode_mean_ms, s.decode_p95_ms, s.decode_max_ms],
            render: [s.render_mean_ms, s.render_p95_ms, s.render_max_ms],
            total: [s.total_mean_ms, s.total_p95_ms, s.total_max_ms],
            times_real_time: s.realtime_factor.unwrap_or(0.0),
        }
    }
}

impl player::Decoder for OpenJoc {
    fn reset(&mut self) -> Result<(), String> {
        self.decoder.reset();
        self.decoder.enable_object_positions();
        self.decoder.clear_object_positions();
        self.first = true;
        Ok(())
    }

    fn unit(&mut self, index: usize, pcm: &mut Vec<f32>) -> Result<(), String> {
        let (at, size) = self.units[index];
        let bytes = self.bytes.clone();
        let unit = (*bytes).as_ref().get(at as usize..at as usize + size as usize).ok_or("The file is cut off.")?;
        // A discontinuity with preroll at the start.
        let first = std::mem::take(&mut self.first);
        if self.decoder.push_packet(unit, None, first, first) == DecoderStatus::Error {
            return Err(self.error());
        }
        self.drain(pcm)
    }

    fn flush(&mut self, pcm: &mut Vec<f32>) -> Result<(), String> {
        // Hands out at most a few frames per call, then says end of stream.
        for _ in 0..64 {
            let status = self.decoder.flush().map_err(|e| e.detail)?;
            self.drain(pcm)?;
            if status == DecoderStatus::EndOfStream {
                break;
            }
        }
        Ok(())
    }

    fn positions(&mut self, records: &mut Vec<f64>) {
        records.extend_from_slice(self.decoder.object_positions());
        self.decoder.clear_object_positions();
    }

    fn latency(&self) -> u64 {
        // Known once the first unit is decoded; the same for every JOC stream.
        match self.decoder.status().latency_samples {
            0 => 609,
            n => n as u64,
        }
    }

    fn slots(&self) -> &[usize] {
        &self.slots
    }
}

fn fold(set: &SpeakerSet, rate: u32, code: u32) -> Result<Fold, String> {
    if set.rate != rate {
        return Err("The speaker set has another sample rate than the track.".into());
    }
    let (layout, samples) = (layout(code)?, set.irs.len());
    let count = layout.channels.len();
    if samples == 0 || samples % (2 * count) != 0 {
        return Err("The speaker set has the wrong number of channels.".into());
    }
    let mut fold = Fold::read(BLOCK, rate as f64, samples, samples / (2 * count), count, layout.fold_centre(), &layout.fold_lfes(), |at, pair| {
        pair.copy_from_slice(&set.irs[at..at + pair.len()]);
    })?;
    // The decoder's thread reads them, a second ahead. The audio thread never does.
    fold.set_aside(crate::deck::set_aside).map_err(|e| format!("The room's responses cannot be stored: {e}"))?;
    Ok(fold)
}

pub struct Joc {
    player: Player<OpenJoc>,
    link: Link,
    rate: u32,
    layout: u32,
    seconds: f64,
    /// The present block, and the frames of it that were taken.
    block: [Vec<f32>; 2],
    taken: usize,
}

impl Joc {
    /// `gains` and `set` are for the speakers of the layout in `config`, `set` at the track's rate.
    pub fn open(bytes: Bytes, config: &Config, gains: Vec<f32>, set: &SpeakerSet, link: Link) -> Result<Joc, String> {
        let media = probe(bytes.clone())?;
        let (rate, count) = (media.rate, media.units.len());
        let decoder = OpenJoc::new(bytes, media.units, config)?;
        if gains.len() != decoder.slots.len() {
            return Err("The speakers' levels do not fit the layout.".into());
        }
        let player = Player::new(decoder, count, rate, rate, fold(set, rate, config.layout)?, gains);
        let block = [vec![0.0; BLOCK], vec![0.0; BLOCK]];
        Ok(Joc { player, link, rate, layout: config.layout, seconds: count as f64 * UNIT as f64 / rate as f64, block, taken: BLOCK })
    }

    /// Take over what was changed while it plays.
    fn changes(&mut self) -> Result<(), String> {
        let (gains, set) = {
            let mut s = self.link.0.lock().unwrap();
            (s.gains.take(), s.set.take())
        };
        if let Some(gains) = gains {
            self.player.set_gains(&gains);
        }
        if let Some(set) = set {
            self.player.set_fold(fold(&set, self.rate, self.layout)?);
        }
        Ok(())
    }
}

impl Track for Joc {
    fn seconds(&self) -> f64 {
        self.seconds
    }

    fn set_rate(&mut self, rate: f64) -> Result<(), String> {
        self.player.set_output_rate(rate.round() as u32);
        Ok(())
    }

    fn seek(&mut self, seconds: f64) -> Result<(), String> {
        self.changes()?;
        self.player.seek(seconds)?;
        self.link.0.lock().unwrap().shown.clear();
        self.taken = BLOCK;
        Ok(())
    }

    fn read(&mut self, to: &mut [f32]) -> Result<usize, String> {
        if self.taken == BLOCK {
            self.changes()?;
            let [left, right] = &mut self.block;
            let Some(frames) = self.player.render(left, right)? else { return Ok(0) };
            self.taken = 0;
            let shown = &mut self.link.0.lock().unwrap().shown;
            shown.extend(frames);
            // Nobody looks: only the latest are kept.
            while shown.len() > 16 * FRAMES {
                shown.pop_front();
            }
        }
        let n = (to.len() / 2).min(BLOCK - self.taken);
        for (i, pair) in to.chunks_exact_mut(2).take(n).enumerate() {
            (pair[0], pair[1]) = (self.block[0][self.taken + i], self.block[1][self.taken + i]);
        }
        self.taken += n;
        Ok(n)
    }

    fn idle(&mut self) -> Result<(), String> {
        self.player.prepare()?;
        let stats = self.player.decoder.stats();
        self.link.0.lock().unwrap().stats = stats;
        Ok(())
    }
}

/// The decoder's sound of a whole file, interleaved, and its position records: to compare.
pub fn decode_all(bytes: Bytes, config: &Config) -> Result<(Vec<f32>, Vec<f64>), String> {
    use player::Decoder as _;
    let units = probe(bytes.clone())?.units;
    let mut d = OpenJoc::new(bytes, units, config)?;
    let (mut pcm, mut records) = (Vec::new(), Vec::new());
    d.reset()?;
    for i in 0..d.units.len() {
        d.unit(i, &mut pcm)?;
        d.positions(&mut records);
    }
    d.flush(&mut pcm)?;
    Ok((pcm, records))
}
