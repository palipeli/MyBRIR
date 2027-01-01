//! Measurements of headphones from AutoEq (github.com/jaakkopasanen/AutoEq, MIT), each with the diffuse-field response of the rig
//! it was made on. What a measurement shows is headphone and ear together; without the ear's own part it can be compared with
//! a target for loudspeakers and with measurements from other rigs, and that is what the page's headphone slot takes.
//!
//! All of it is one file within the program, 2.3 MB, made by `tools/headphones.py`. It is mapped, not read: memory is used only for
//! what is looked at, and macOS takes that back when it likes.

const FILE: &[u8] = include_bytes!("../data/headphones.bin");

/// Points of a measurement, from 20 Hz on, each 1% above the one before.
pub const POINTS: usize = 695;
pub type Curve = [f32; POINTS];

pub fn frequency(i: usize) -> f64 {
    20.0 * 1.01f64.powi(i as i32)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[repr(u8)]
pub enum Form {
    OverEar,
    InEar,
    Earbud,
}

pub const FORMS: [Form; 3] = [Form::OverEar, Form::InEar, Form::Earbud];

impl Form {
    pub fn name(self) -> &'static str {
        ["Over-ear", "In-ear", "Earbud"][self as usize]
    }
}

/// A headphone, and its measurements from `first` on, the most accurate one first in AutoEq's order.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Model {
    pub name: &'static str,
    pub form: Form,
    pub first: usize,
    pub count: usize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Measurement {
    pub index: usize,
    pub source: &'static str,
    pub form: Form,
    pub rig: &'static str,
    /// Which diffuse field: `field`.
    pub field: usize,
}

/// The response of a rig's ear in a diffuse field.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Field {
    pub name: &'static str,
    pub about: &'static str,
    pub from: &'static str,
}

fn u16_at(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}

fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

const PARTS: usize = 24;
const STRING: usize = 6;
const MODEL: usize = STRING + 3;
const ROW: usize = 8;

/// The parts of the file, in its order.
#[derive(Clone, Copy)]
enum Part {
    Fields,
    Words,
    Models,
    Rows,
    Data,
    Text,
}

fn part(p: Part) -> &'static [u8] {
    let at = |i: usize| u32_at(FILE, PARTS + 4 * i);
    &FILE[at(p as usize)..at(p as usize + 1)]
}

fn string(at: &[u8]) -> &'static str {
    let from = u32_at(at, 0);
    std::str::from_utf8(&part(Part::Text)[from..from + u16_at(at, 4)]).unwrap_or_default()
}

/// Of the words before the models: commit and day, three for each field, the sources, the rigs.
fn word(i: usize) -> &'static str {
    string(&part(Part::Words)[i * STRING..])
}

pub fn models() -> usize {
    u16_at(FILE, 6)
}

pub fn measurements() -> usize {
    u16_at(FILE, 8)
}

fn fields() -> usize {
    u16_at(FILE, 10)
}

/// Who measured.
pub fn sources() -> impl Iterator<Item = &'static str> {
    (0..u16_at(FILE, 12)).map(|i| word(2 + 3 * fields() + i))
}

/// AutoEq's commit, and its day.
pub fn version() -> (&'static str, &'static str) {
    (word(0), word(1))
}

pub fn field(i: usize) -> Field {
    let w = |k| word(2 + 3 * i + k);
    Field { name: w(0), about: w(1), from: w(2) }
}

pub fn model(i: usize) -> Model {
    let m = &part(Part::Models)[i * MODEL..][..MODEL];
    let first = u16_at(m, STRING);
    Model { name: string(m), form: measurement(first).form, first, count: m[STRING + 2] as usize }
}

pub fn measurement(index: usize) -> Measurement {
    let r = &part(Part::Rows)[index * ROW..][..ROW];
    let (sources, before) = (u16_at(FILE, 12), 2 + 3 * fields());
    Measurement { index, source: word(before + r[4] as usize), form: FORMS[r[5] as usize], rig: word(before + sources + r[6] as usize), field: r[7] as usize }
}

/// The model of a measurement.
pub fn model_of(index: usize) -> Model {
    // They are in order.
    let (mut low, mut high) = (0, models());
    while high - low > 1 {
        let middle = (low + high) / 2;
        if model(middle).first <= index { low = middle } else { high = middle }
    }
    model(low)
}

/// Bits from the highest down.
struct Bits<'a> {
    from: &'a [u8],
    held: u64,
    count: u32,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.count <= 56 {
            let (next, rest) = self.from.split_first().map_or((0, &[][..]), |(b, r)| (*b, r));
            self.from = rest;
            self.held |= (next as u64) << (56 - self.count);
            self.count += 8;
        }
    }

    fn take(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.fill();
        let x = (self.held >> (64 - n)) as u32;
        self.held <<= n;
        self.count -= n;
        x
    }

    /// Ones up to a zero, which goes with them; 24 have none.
    fn ones(&mut self) -> u32 {
        self.fill();
        let n = self.held.leading_ones().min(24);
        self.take(if n < 24 { n + 1 } else { 24 });
        n
    }
}

/// In hundredths of a dB, as AutoEq has them. See `squeeze` in `tools/headphones.py`.
fn unpack(index: usize) -> [i16; POINTS] {
    let mut b = Bits { from: &part(Part::Data)[u32_at(part(Part::Rows), index * ROW)..], held: 0, count: 0 };
    let mut out = [0i16; POINTS];
    (out[0], out[1]) = (b.take(16) as i16, b.take(16) as i16);
    let mut mean = 128i32;
    for i in 2..POINTS {
        let k = (mean * 11 >> 7).max(1).ilog2();
        let q = b.ones();
        let u = if q < 24 { (q << k | b.take(k)) as i32 } else { b.take(20) as i32 };
        let off = u >> 1 ^ -(u & 1);
        out[i] = (2 * out[i - 1] as i32 - out[i - 2] as i32 + off) as i16;
        mean += u - (mean >> 3);
    }
    out
}

/// As measured, in dB.
pub fn raw(index: usize) -> Curve {
    unpack(index).map(|v| v as f32 * 0.01)
}

/// A diffuse field in dB, 0 at 1 kHz.
pub fn field_curve(i: usize) -> Curve {
    let b = &part(Part::Fields)[2 * POINTS * i..];
    std::array::from_fn(|k| i16::from_le_bytes([b[2 * k], b[2 * k + 1]]) as f32 * 0.01)
}

/// Without what the rig's ear adds in a diffuse field: for the page's headphone slot.
pub fn compensated(index: usize) -> Curve {
    let (raw, ear) = (raw(index), field_curve(measurement(index).field));
    std::array::from_fn(|i| raw[i] - ear[i])
}

/// Letters and digits only, small: "HD-650" is found as "hd 650" and as "hd650".
fn squash(s: &str, to: &mut String) {
    to.clear();
    for c in s.chars() {
        if c.is_ascii() {
            if c.is_ascii_alphanumeric() {
                to.push(c.to_ascii_lowercase());
            }
        } else if c.is_alphanumeric() {
            to.extend(c.to_lowercase());
        }
    }
}

/// Models that fit all words of a query, by name, reviewer, rig or form; those whose name begins with it come first. `form`: only these.
pub fn search(query: &str, form: Option<Form>) -> Vec<u16> {
    let mut held = String::new();
    let words: Vec<String> = query.split_whitespace().filter_map(|w| { squash(w, &mut held); (!held.is_empty()).then(|| held.clone()) }).collect();
    let whole = words.concat();
    // What a row may say about itself, each once: 22 reviewers, 12 rigs.
    let squashed = |s: &'static str| { let mut t = String::new(); squash(s, &mut t); t };
    let before = 2 + 3 * fields();
    let about: Vec<String> = (before..before + u16_at(FILE, 12) + u16_at(FILE, 14)).map(|i| squashed(word(i))).collect();
    let forms = FORMS.map(|f| squashed(f.name()));
    let (rows, sources) = (part(Part::Rows), u16_at(FILE, 12));
    let mut ranked: [Vec<u16>; 3] = Default::default();
    for i in 0..models() {
        let m = model(i);
        if form.is_some_and(|f| f != m.form) {
            continue;
        }
        if words.is_empty() {
            ranked[0].push(i as u16);
            continue;
        }
        squash(m.name, &mut held);
        let other = |w: &String| forms[m.form as usize].contains(w.as_str()) || (m.first..m.first + m.count).any(|r| {
            about[rows[r * ROW + 4] as usize].contains(w.as_str()) || about[sources + rows[r * ROW + 6] as usize].contains(w.as_str())
        });
        if !words.iter().all(|w| held.contains(w.as_str()) || other(w)) {
            continue;
        }
        let begins = |w: &str| m.name.split(|c: char| !c.is_alphanumeric()).any(|p| p.len() >= w.len() && p.is_char_boundary(w.len()) && p[..w.len()].eq_ignore_ascii_case(w));
        ranked[if held.starts_with(&whole) { 0 } else if held.contains(&whole) || begins(&words[0]) { 1 } else { 2 }].push(i as u16);
    }
    ranked.concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    fn sum() -> u64 {
        u64::from_le_bytes(FILE[16..24].try_into().unwrap())
    }

    #[test]
    fn every_value_as_it_was() {
        assert_eq!(&FILE[..6], b"MBHP\x01\0");
        let all = (0..measurements()).flat_map(unpack).fold(0u64, |s, v| s.wrapping_mul(31).wrapping_add(v as u16 as u64));
        assert_eq!(all, sum(), "a measurement is not what AutoEq has");
    }

    #[test]
    fn every_measurement_has_its_ear() {
        let mut next = 0;
        for i in 0..models() {
            let m = model(i);
            assert_eq!(m.first, next, "{}", m.name);
            next += m.count;
            assert!(!m.name.is_empty() && m.count > 0);
            assert_eq!(model_of(m.first + m.count - 1), m);
            for r in m.first..next {
                let r = measurement(r);
                let f = field(r.field);
                assert!(!r.source.is_empty() && !r.rig.is_empty() && !f.name.is_empty() && !f.about.is_empty() && !f.from.is_empty());
                assert_eq!(r.form, m.form);
                // The ear that is taken away is of the same kind as the one that heard.
                let pinna = r.form != Form::InEar && !["IEC 711 coupler", "GRAS RA0045", "GRAS 43AC"].contains(&r.rig);
                let wanted = match r.rig {
                    "B&K 5128" if pinna => "B&K 5128",
                    "B&K 5128" => "5128 ear canal, human pinnae",
                    _ if !pinna => "711 ear canal, human pinnae",
                    "HMS II.3" if r.source == "Rtings" => "HMS II.3 (ITU-T P.58)",
                    "HMS II.3" => "HMS II.3",
                    "KB006x pinna, 711" => "KEMAR, KB006x pinnae",
                    _ => "KEMAR, KB500x pinnae",
                };
                assert_eq!(f.name, wanted, "{} by {} on {}", m.name, r.source, r.rig);
                let c = compensated(r.index);
                assert!(c.iter().all(|v| v.is_finite()));
                let at = (0..POINTS).min_by(|a, b| (frequency(*a) - 1000.0).abs().total_cmp(&(frequency(*b) - 1000.0).abs())).unwrap();
                assert!(c[at].abs() < 0.3, "{} by {}: {} dB at 1 kHz", m.name, r.source, c[at]);
            }
        }
        assert_eq!(next, measurements());
    }

    /// What is left of a headphone without the ear has to be the same on every rig, as far as rigs agree at all. In the middle of many.
    /// The limits are a fifth above what was measured on 2027-01-01.
    #[test]
    fn rigs_agree() {
        type Group = HashMap<String, Vec<Curve>>;
        let mut groups: HashMap<(Form, &str, &str), Group> = HashMap::new();
        for i in 0..models() {
            let m = model(i);
            for r in m.first..m.first + m.count {
                let r = measurement(r);
                let rig = if r.rig.starts_with("GRAS K") || r.rig == "GRAS 43AG" { "GRAS" } else if r.form == Form::InEar && r.rig != "B&K 5128" && r.rig != "HMS II.3" { "711" } else { r.rig };
                let source = if ["GRAS", "711", "B&K 5128"].contains(&rig) { "" } else { r.source };
                groups.entry((r.form, rig, source)).or_default().entry(m.name.to_lowercase()).or_default().push(compensated(r.index));
            }
        }
        let median = |mut v: Vec<f32>| { v.sort_by(f32::total_cmp); v[v.len() / 2] };
        let middle = |c: &[Curve]| -> Curve { std::array::from_fn(|i| median(c.iter().map(|c| c[i]).collect())) };
        let within = |low: f64, high: f64| (0..POINTS).filter(move |&i| (low..=high).contains(&frequency(i)));
        let mut good = true;
        // Most of one rig that are also on the other, and the largest rms of the middle difference, from 1 to 5 and from 5 to 10 kHz.
        for (form, a, source, reference, least, most, high) in [
            (Form::OverEar, "B&K 5128", "", "GRAS", 40, 1.5, 1.9),
            (Form::OverEar, "KB501x pinna, 711", "Kuulokenurkka", "GRAS", 60, 0.6, 1.0),
            (Form::OverEar, "KB501x pinna, 711", "kr0mka", "GRAS", 20, 0.8, 1.8),
            (Form::OverEar, "KB006x pinna, 711", "Super Review", "GRAS", 50, 1.2, 4.6),
            (Form::OverEar, "HMS II.3", "Headphone.com Legacy", "GRAS", 30, 1.0, 3.8),
            (Form::OverEar, "HMS II.3", "Innerfidelity", "GRAS", 70, 1.3, 5.8),
            (Form::OverEar, "HMS II.3", "Rtings", "GRAS", 75, 2.3, 2.6),
            (Form::InEar, "B&K 5128", "", "711", 35, 0.3, 2.9),
            (Form::InEar, "HMS II.3", "Rtings", "711", 45, 1.8, 1.4),
            (Form::InEar, "HMS II.3", "Innerfidelity", "711", 18, 0.7, 5.1),
        ] {
            let (x, y) = (&groups[&(form, a, source)], &groups[&(form, reference, "")]);
            let both: Vec<Curve> = x.iter().filter_map(|(n, c)| Some((middle(c), middle(y.get(n)?)))).map(|(c, d)| {
                let off: Vec<f32> = within(200.0, 2000.0).map(|i| c[i] - d[i]).collect();
                let level = off.iter().sum::<f32>() / off.len() as f32;
                std::array::from_fn(|i| c[i] - d[i] - level)
            }).collect();
            let m = middle(&both);
            let rms = |low, high| { let v: Vec<f32> = within(low, high).map(|i| m[i] * m[i]).collect(); (v.iter().sum::<f32>() / v.len() as f32).sqrt() };
            let (mid, top) = (rms(1000.0, 5000.0), rms(5000.0, 10000.0));
            println!("{:8} {a:18} {source:20} and {reference:4}: {:3} headphones, {mid:.2} dB from 1 to 5 kHz, {top:.2} dB from 5 to 10", form.name(), both.len());
            good &= both.len() >= least && mid <= most && top <= high;
        }
        assert!(good, "rigs are further apart than they were: has one got another diffuse field?");
    }

    #[test]
    fn finds() {
        let names = |q: &str, f| search(q, f).into_iter().map(|i| model(i as usize).name).collect::<Vec<_>>();
        assert_eq!(search("", None).len(), models());
        for q in ["hd650", "HD 650", "sennheiser hd-650", " hd  650 "] {
            assert!(names(q, None).contains(&"Sennheiser HD 650"), "{q}");
        }
        assert_eq!(names("Sennheiser HD 650", None)[0], "Sennheiser HD 650");
        // The reviewer and the rig are words, too.
        let all = search("hd 800 oratory1990", None);
        assert!(!all.is_empty() && all.iter().all(|&i| { let m = model(i as usize); (m.first..m.first + m.count).any(|r| measurement(r).source == "oratory1990") }));
        assert!(search("5128", Some(Form::OverEar)).iter().all(|&i| model(i as usize).form == Form::OverEar));
        assert!(names("no such headphone", None).is_empty());
        let forms: usize = FORMS.iter().map(|f| search("", Some(*f)).len()).sum();
        assert_eq!(forms, models());
        // Names count upwards, not letter by letter.
        let all = names("", Some(Form::OverEar));
        let at = |n: &str| all.iter().position(|x| *x == n).unwrap_or_else(|| panic!("{n}"));
        assert!(at("Sennheiser HD 25") < at("Sennheiser HD 600") && at("Sennheiser HD 600") < at("Sennheiser HD 800 S"));
    }

    #[test]
    fn known_by_their_label() {
        let mut seen = HashSet::new();
        for i in 0..measurements() {
            let (m, r) = (model_of(i), measurement(i));
            assert!(seen.insert((m.name, r.form, r.source, r.rig)), "two of {} by {} on {}", m.name, r.source, r.rig);
        }
        assert_eq!(sources().count(), 22);
        assert_eq!(version().0.len(), 40);
    }

    #[test]
    #[ignore = "only measures"]
    fn speed() {
        let begun = std::time::Instant::now();
        let n: f32 = (0..measurements()).map(|i| compensated(i)[300]).sum();
        println!("{:.2} us a measurement ({n})", begun.elapsed().as_secs_f64() * 1e6 / measurements() as f64);
        for q in ["", "s", "sennheiser hd 6", "oratory1990", "zzz"] {
            let begun = std::time::Instant::now();
            let n = search(q, None).len();
            println!("\"{q}\": {n} models in {:.2} ms", begun.elapsed().as_secs_f64() * 1e3);
        }
    }
}
