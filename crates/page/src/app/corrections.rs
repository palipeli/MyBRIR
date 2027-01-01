//! Auto EQ and simplification of the "Main Corrections" section.

use app_core::{corrections::{collect_consolidation_bands, consolidated_write_plan, find_main_corrections_range, sort_bands_by_freq, stereo_peq_indices}, parsers};
use ash_core::analyzer::{design_biquad_rbj, eval_biquad_grid_db_trig, fit_refit, fit_within, FitEval, Reach};
use serde_json::{json, Value};

use super::{auto_eq::{self, Plan, Wish}, calc, files, pipeline, state::{grid, sample_rate, target, GRID_SIZE}};
use crate::{args, js::*};

#[derive(Clone, Copy, PartialEq, Debug)]
struct Band {
    kind: i32, // 0 peak, 1 low shelf, 2 high shelf (as in design_biquad_rbj)
    f: f64,
    g: f64,
    q: f64,
}

impl Band {
    fn read(v: &Value) -> Band {
        let num = |k: &str| v[k].as_f64().unwrap_or(0.0);
        let kind = match v["t"].as_str() { Some("ls") => 1, Some("hs") => 2, _ => 0 };
        Band { kind, f: num("f"), g: num("g"), q: num("q") }
    }

    fn kind_name(&self) -> &'static str {
        ["pk", "ls", "hs"][self.kind as usize]
    }

    fn value(&self) -> Value {
        json!({ "t": self.kind_name(), "f": self.f, "g": self.g, "q": self.q })
    }

    /// As it is written into the preset: by this Auto EQ knows its own again.
    fn signature(&self) -> auto_eq::Filter {
        [self.kind as f64, self.f, self.g, self.q]
    }

    fn of(f: &auto_eq::Filter) -> Band {
        Band { kind: f[0] as i32, f: f[1], g: f[2], q: f[3] }
    }
}

/// `[f, g, q, type] * n`, as the fitting kernels take them.
fn flat(bands: &[Band]) -> Vec<f64> {
    bands.iter().flat_map(|b| [b.f, b.g, b.q, b.kind as f64]).collect()
}

fn read_back(bands: &mut [Band], flat: &[f64]) {
    for (b, v) in bands.iter_mut().zip(flat.chunks_exact(4)) {
        (b.f, b.g, b.q) = (v[0], v[1], v[2]);
    }
}

fn values(pipeline: &J) -> Vec<Value> {
    match pipeline.value() {
        Value::Array(v) => v,
        _ => vec![],
    }
}

fn index(v: &Value) -> usize {
    v.as_u64().unwrap_or(0) as usize
}

/// A band's place: the stage, and its number there.
type Slot = (usize, usize);

fn slot_param(pipeline: &J, (stage, band): Slot, key: &str, value: impl Into<wasm_bindgen::JsValue>) {
    pipeline.idx(stage).get("parameters").set(&format!("{key}{band}"), value);
}

/// The bands of the section's PEQs: the places that the fit may use anew, those that are off, and how many stay. In the first are the
/// user's broad filters, and Auto EQ's own.
#[derive(Default, PartialEq, Debug)]
struct Slots {
    locked: usize,
    mutable: Vec<Slot>,
    /// What those have now.
    there: Vec<Band>,
    broad: Vec<Band>,
    mine: Vec<Band>,
    free: Vec<Slot>,
}

/// As `app_core::corrections::partition_slots`, which knows neither a range nor what Auto EQ made itself: that is its to change,
/// however narrow or high it is. What lies outside of the range stays.
fn slots(pipeline: &[Value], blocks: &[usize], own: &[[f64; 4]], wish: &Wish) -> Slots {
    let mut s = Slots::default();
    let number = |v: Option<&Value>, other: f64| v.and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())).filter(|x| *x != 0.0 && !x.is_nan()).unwrap_or(other);
    for &stage in blocks {
        let Some(p) = pipeline.get(stage).and_then(|s| s.get("parameters")) else { continue };
        for band in 0..15 {
            let get = |k: &str| p.get(format!("{k}{band}"));
            let on = get("e").is_some_and(|v| v.as_bool().unwrap_or(v.as_f64().is_some_and(|x| x != 0.0)));
            let kind = get("t").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("pk").to_lowercase();
            let b = Band { kind: match kind.as_str() { "ls" => 1, "hs" => 2, _ => 0 }, f: number(get("f"), 1000.0), g: number(get("g"), 0.0), q: number(get("q"), 1.0) };
            if !on {
                s.free.push((stage, band));
                continue;
            }
            let gains = !parsers::is_non_gain_type(&kind);
            if gains && own.contains(&b.signature()) {
                s.mutable.push((stage, band));
                s.there.push(b);
                s.mine.push(b);
                continue;
            }
            if !gains || !wish.within(b.f) || b.q > 3.0 || b.f >= 4000.0 || b.f >= 2000.0 && b.g.abs() >= 6.0 {
                s.locked += 1;
                continue;
            }
            s.mutable.push((stage, band));
            s.there.push(b);
            s.broad.push(Band { f: b.f.clamp(20.0, 6000.0), g: b.g.clamp(-18.0, 18.0), q: b.q.clamp(0.5, 2.5), ..b });
        }
    }
    s
}

fn round_to(x: f64, steps: f64) -> f64 {
    round(x * steps) / steps
}

fn round_freq(f: f64) -> f64 {
    if f < 100.0 { round_to(f, 2.0) } else { round(f) }
}

/// Fit the section's broad filters to the speaker target plus `bias` (dB at Hz).
/// Narrow, high-frequency and non-gain filters stay as they are, unless Auto EQ made them (`auto_eq::own`).
/// How many filters it takes, how narrow they get and where they may be, is the user's (`wish`).
pub fn auto_eq(bias: Option<&dyn Fn(f64) -> f64>, silent: bool) {
    // The blind test's variants differ by their targets alone.
    fit(bias, if silent { None } else { Some(auto_eq::wish()) }, silent);
}

/// By the button.
pub fn run() {
    auto_eq(None, false);
}

/// With another range, without a message.
pub fn fit_again() {
    fit(None, Some(auto_eq::wish()), true);
}

/// Whether the section has filters that Auto EQ made and nobody has touched since.
pub fn made_by_auto_eq() -> bool {
    let ((own, _), pipe) = (auto_eq::own(), state().at("preset.pipeline"));
    if own.is_empty() || !pipe.some() {
        return false;
    }
    let all = values(&pipe);
    let range = find_main_corrections_range(&all);
    if range.is_null() {
        return false;
    }
    let blocks = stereo_peq_indices(&all, index(&range["startIdx"]), index(&range["endIdx"]));
    slots(&all, &blocks, &own, &Wish::default()).mine.len() == own.len()
}

/// Where the fit writes, and what it has to do.
struct Ground {
    pipe: J,
    blocks: Vec<usize>,
    /// Places that are the fit's: those it has, then free ones; and what is there now.
    slots: Vec<Slot>,
    written: Vec<Option<Band>>,
    /// Filters that stay as they are.
    locked: usize,
    /// Its section and blocks that were switched off: they go on with the first filters that are written.
    off: Vec<J>,
    begin: Vec<Band>,
    task: Task,
}

/// The most filters that it sets.
const MOST: usize = 20;

impl Ground {
    /// `theirs`: for the user, whose last run is remembered.
    fn new(bias: Option<&dyn Fn(f64) -> f64>, wish: Wish, theirs: bool) -> Option<Ground> {
        let (own, base) = if theirs { auto_eq::own() } else { Default::default() };
        let pipe = pipeline::ensure();
        let mut off = Vec::new();
        let mut wake = |stage: J| if stage.get("enabled").0 != true {
            stage.set("enabled", true);
            off.push(stage);
        };
        let range = find_main_corrections_range(&values(&pipe));
        let (start, end) = if range.is_null() {
            pipe.push(from_value(&json!({ "name": "Section", "enabled": true, "parameters": { "cm": "Main Corrections" } })));
            (pipe.len(), pipe.len())
        } else {
            wake(pipe.idx(index(&range["sectionIdx"])));
            (index(&range["startIdx"]), index(&range["endIdx"]))
        };
        let mut blocks = stereo_peq_indices(&values(&pipe), start, end);
        for &i in &blocks {
            let stage = pipe.idx(i);
            pipeline::normalize_peq(&stage);
            wake(stage);
        }
        if blocks.is_empty() {
            pipe.call("splice", args![end as u32, 0, pipeline::new_peq()]);
            blocks.push(end);
        }
        let mut now = slots(&values(&pipe), &blocks, &own, &wish);
        // What the fit begins with: the user's broad filters, as they were before the first run if nobody has touched its own since.
        let mut begin = std::mem::take(&mut now.broad);
        if !own.is_empty() && now.mine.len() == own.len() { begin.extend(base.iter().map(Band::of)) } else { begin.append(&mut now.mine) }
        // Off while the rest is measured, which nobody sees or hears.
        let switch = |on: bool| now.mutable.iter().for_each(|&slot| slot_param(&pipe, slot, "e", on));
        switch(false);
        let measured = calc::measure();
        switch(true);
        off.iter().for_each(|s| s.set("enabled", false));
        let [left, right, wanted] = measured?;
        let (inside, outside) = begin.iter().partition(|b| wish.within(b.f));
        let task = Task {
            now: left.iter().zip(&right).map(|(l, r)| 0.5 * (l + r)).collect(),
            wanted: wanted.iter().zip(grid()).map(|(w, f)| w + bias.map_or(0.0, |b| b(*f))).collect(),
            inside,
            outside,
            wish,
            rate: sample_rate(),
            anchored: state().str("anchorMode") != "raw",
        };
        let mut written: Vec<_> = now.there.into_iter().map(Some).collect();
        let slots: Vec<Slot> = now.mutable.into_iter().chain(now.free).collect();
        written.resize(slots.len(), None);
        Some(Ground { pipe, blocks, written, slots, locked: now.locked, off, begin, task })
    }

    /// `exact`: also what lies above the middle. That is the same whether the block that it may need is there already or not.
    fn path(&self, exact: bool) -> Path {
        let places = self.slots.len().saturating_sub(self.task.outside.len());
        Path::find(&self.task, places, exact.then_some(places.max(MOST)))
    }

    /// Writes the filters of a strength, those outside of the range first: they stay where they are. What has changed, and whether the blocks have, too.
    fn write(&mut self, bands: &[Band]) -> (Vec<Slot>, bool) {
        let all: Vec<Band> = self.task.outside.iter().chain(bands).map(|b| {
            Band { f: round_freq(b.f), g: round_to(b.g, 10.0), q: round_to(b.q, 100.0), ..*b }
        }).collect();
        let mut more = !self.off.is_empty();
        self.off.drain(..).for_each(|s| s.set("enabled", true));
        // More than there are places: another block, as the user would add it.
        while all.len() > self.slots.len() {
            more = true;
            let at = self.blocks[self.blocks.len() - 1] + 1;
            self.pipe.call("splice", args![at as u32, 0, pipeline::new_peq()]);
            self.blocks.push(at);
            self.slots.extend((0..15).map(|b| (at, b)));
            self.written.resize(self.slots.len(), None);
        }
        let mut changed = Vec::new();
        for (i, &slot) in self.slots.iter().enumerate() {
            let band = all.get(i).copied();
            if self.written[i] == band {
                continue;
            }
            slot_param(&self.pipe, slot, "e", band.is_some());
            if let Some(b) = band {
                slot_param(&self.pipe, slot, "t", b.kind_name());
                slot_param(&self.pipe, slot, "f", b.f);
                slot_param(&self.pipe, slot, "g", b.g);
                slot_param(&self.pipe, slot, "q", b.q);
            }
            self.written[i] = band;
            changed.push(slot);
        }
        (changed, more)
    }

    /// What Auto EQ has to remember of it: its filters as they are written, and those before them.
    fn made(&self, count: usize) {
        let own = self.written.iter().flatten().map(Band::signature).collect();
        auto_eq::made(own, self.begin.iter().map(Band::signature).collect(), count, state().at("computed.targetRmseDb").num());
    }
}

/// `wish`: the user's; without one it is the usual fit, and nothing is remembered of it.
fn fit(bias: Option<&dyn Fn(f64) -> f64>, wish: Option<Wish>, silent: bool) {
    let theirs = wish.is_some();
    let wish = wish.unwrap_or_default();
    let Some(mut ground) = Ground::new(bias, wish, theirs) else { return };
    let bands = ground.path(wish.further() > 0.0).at(&wish);
    let count = bands.len();
    ground.write(&bands);
    if silent && !theirs {
        return;
    }
    refresh();
    ground.made(count);
    if silent {
        return;
    }
    let kept = match ground.locked {
        n if n > 0 => format!(" ({n} narrow/HF HpTF filters preserved)"),
        _ => String::new(),
    };
    toast(&format!(
        "Auto EQ applied {count} broad filter{} → {} dB RMSE vs {}{kept}.",
        if count == 1 { "" } else { "s" }, fix(state().at("computed.targetRmseDb").num(), 2), target().label
    ), "success");
}

thread_local!(static HELD: std::cell::RefCell<Option<(Ground, Path)>> = const { std::cell::RefCell::new(None) });

/// Before the strength moves: finds the way that its filters will go. They stay as they are.
pub fn prepare() {
    HELD.with_borrow_mut(|held| if held.is_none() {
        *held = Ground::new(None, auto_eq::wish(), true).map(|g| { let path = g.path(true); (g, path) });
    });
}

/// The strength is on its way: its filters move along, without another search and without another list of them.
pub fn slide() {
    prepare();
    let wish = auto_eq::wish();
    HELD.with_borrow_mut(|held| {
        let Some((ground, path)) = held else { return };
        let bands = path.at(&wish);
        let (changed, more) = ground.write(&bands);
        if more {
            refresh();
        } else {
            let window = web_sys::window();
            changed.iter().for_each(|s| window.iter().for_each(|w| crate::peq_handlers::sync_row(w, s.0, s.1)));
            calc::recalculate(false);
        }
        ground.made(bands.len());
    });
}

/// The preset is another one now, as after an undo.
pub fn forget() {
    HELD.take();
}

/// It has come to rest. What only says something about the filters follows now.
pub fn let_go() {
    if HELD.take().is_some() {
        files::sync_slots();
        pipeline::render();
    }
}

/// A curve at some of its points.
fn sub_of(curve: &[f64], at: &[usize]) -> Vec<f64> {
    at.iter().map(|&i| curve.get(i).copied().unwrap_or(f64::NAN)).collect()
}

/// What the fit has to do: the graph's curves without the filters that it may change, and what it begins with.
struct Task {
    now: Vec<f64>,
    wanted: Vec<f64>,
    /// Within the range, and outside of it, where they stay as they are.
    inside: Vec<Band>,
    outside: Vec<Band>,
    wish: Wish,
    rate: f64,
    anchored: bool,
}

/// The same at some of the graph's points.
struct Points {
    freqs: Vec<f64>,
    locked: Vec<f64>,
    goal: Vec<f64>,
    weight: Vec<f64>,
    at_1k: Vec<i32>,
    rate: f64,
    anchored: bool,
}

impl Points {
    fn fit<'a>(&'a self, locked: &'a [f64], goal: &'a [f64]) -> FitEval<'a> {
        let n = self.at_1k.iter().sum::<i32>() as f64;
        FitEval::new(locked, goal, &self.weight, &self.freqs, self.rate, &self.at_1k, self.anchored && n > 0.0, n)
    }

    /// The response with some filters on.
    fn with(&self, bands: &[Band]) -> Vec<f64> {
        let zero = vec![0.0; self.freqs.len()];
        let mut fit = self.fit(&self.locked, &zero);
        fit.eval(&flat(bands));
        fit.missing().iter().map(|m| -m).collect()
    }
}

impl Task {
    fn points(&self, plan: &Plan) -> Points {
        let mut at: Vec<usize> = (0..GRID_SIZE).step_by(plan.step).collect();
        if at.last() != Some(&(GRID_SIZE - 1)) {
            at.push(GRID_SIZE - 1);
        }
        let freqs: Vec<f64> = at.iter().map(|&i| grid()[i]).collect();
        // Broad treble is only steered; above 16 kHz it hardly counts.
        let weight = freqs.iter().map(|&f| match f {
            f if !self.wish.within(f) => 1.0,
            f if f <= 4000.0 => plan.weights[0],
            f if f <= 12000.0 => plan.weights[1],
            f if f <= 16000.0 => plan.weights[2],
            _ => plan.weights[3],
        }).collect();
        let at_1k = freqs.iter().map(|f| (891.0..=1122.0).contains(f) as i32).collect();
        let mut p = Points { locked: sub_of(&self.now, &at), goal: sub_of(&self.wanted, &at), freqs, weight, at_1k, rate: self.rate, anchored: self.anchored };
        // What lies outside of the range is to stay as it was, and so do the filters there.
        if !self.wish.whole() {
            let before = p.with(&[&self.inside[..], &self.outside[..]].concat());
            for i in (0..p.freqs.len()).filter(|&i| !self.wish.within(p.freqs[i])) {
                p.goal[i] = before[i];
            }
        }
        if !self.outside.is_empty() {
            p.locked = p.with(&self.outside);
        }
        p
    }
}

/// From the usual fit to the exact one: the way that the strength goes along. Each state has the filters of the one before it, which have moved a little, and
/// at most one more at its end; between two states lies their mixture. So nothing jumps while the strength is dragged, and one search is enough for it. (Each
/// strength had a search of its own up to 0.4.0b: from one to the next the response changed by up to 5 dB, back and forth, and some had no filters at all.)
struct Path {
    states: Vec<Vec<Band>>,
    /// Where on the way each of them lies, from 0 to 1: as far from the last one as the response changes, in dB where that is most.
    places: Vec<f64>,
}

/// How much of the slider a change gets: with 1 each step of it changes the response by as much as any other, with 0 each new filter has the same share.
const EVEN: f64 = 0.6;

/// Between two states. At their ends it is exactly them.
fn mixed(a: &[Band], b: &[Band], k: f64) -> Vec<Band> {
    if k <= 0.0 {
        return a.to_vec();
    }
    let mix = |x: f64, y: f64| x * (y / x).powf(k);
    b.iter().enumerate().map(|(n, b)| match a.get(n) {
        Some(a) => Band { f: mix(a.f, b.f), g: a.g + k * (b.g - a.g), q: mix(a.q, b.q), ..*a },
        None => Band { g: k * b.g, ..*b },
    }).collect()
}

impl Path {
    /// `places`: for so many filters. `exact`: also what lies above the middle, with places for so many.
    fn find(task: &Task, places: usize, exact: Option<usize>) -> Path {
        let usual = task.wish.usual();
        let p = task.points(&usual);
        let mut fit = p.fit(&p.locked, &p.goal);
        let mut bands = broad(&mut fit, task.inside.clone(), places, &p.freqs, &task.wish, &usual);
        bands.retain(|b| b.g.abs() >= usual.least);
        let mut states = vec![bands.clone()];
        let Some(most) = exact else { return Path { states, places: vec![0.0] } };
        let plan = task.wish.exact();
        let p = task.points(&plan);
        let mut fit = p.fit(&p.locked, &p.goal);
        (fit.near, fit.cost) = (plan.near, plan.cost);
        detail(&mut fit, &mut bands, most, &p.freqs, &plan, &mut states);
        let mut response = |bands: &[Band]| {
            fit.eval(&flat(bands));
            fit.missing().to_vec()
        };
        let most = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max);
        let (mut places, mut last) = (vec![0.0], response(&states[0]));
        for w in states.windows(2) {
            // In quarters: on the way from one to the next a filter may pass by others.
            let far: f64 = (1..=4).map(|n| {
                let next = response(&mixed(&w[0], &w[1], n as f64 / 4.0));
                most(&std::mem::replace(&mut last, next.clone()), &next)
            }).sum();
            places.push(places[places.len() - 1] + far.powf(EVEN) + 1e-3);
        }
        let whole = places[places.len() - 1];
        places.iter_mut().for_each(|p| *p /= whole);
        Path { states, places }
    }

    fn at(&self, wish: &Wish) -> Vec<Band> {
        let (share, further) = (wish.share(), wish.further());
        let i = self.places.iter().rposition(|p| *p <= further).unwrap_or(0);
        let mut bands = match self.places.get(i + 1) {
            Some(next) => mixed(&self.states[i], &self.states[i + 1], (further - self.places[i]) / (next - self.places[i])),
            None => self.states[i].clone(),
        };
        bands.iter_mut().for_each(|b| b.g *= share);
        bands.retain(|b| b.g.abs() >= 0.05);
        bands
    }
}

fn optimize(fit: &mut FitEval, bands: &mut [Band], passes: usize, reach: &Reach, only: Option<&[usize]>) -> [f64; 4] {
    let mut v = flat(bands);
    let result = fit_within(fit, &mut v, passes, reach, only);
    read_back(bands, &v);
    result
}

/// The web app's fit: a few broad filters, one after the other where most is missing, until another one brings little.
fn broad(fit: &mut FitEval, mut bands: Vec<Band>, places: usize, freqs: &[f64], wish: &Wish, plan: &Plan) -> Vec<Band> {
    let reach = plan.reach;
    let initial = bands.clone();
    let initial_loss = fit.eval(&flat(&initial))[0];
    // Its own from a stronger run may be narrower than this one allows, and too many: the widest and strongest stay.
    let too = |b: &Band| b.q > if b.kind == 2 { reach.q_shelf } else if b.f >= 3800.0 { reach.q_treble } else { reach.q };
    if bands.iter().any(too) {
        bands.sort_by(|a, b| (b.g.abs() / b.q).total_cmp(&(a.g.abs() / a.q)));
        bands.truncate(plan.most);
        for b in &mut bands {
            b.q = b.q.min(if b.kind == 2 { reach.q_shelf } else if b.f >= 3800.0 { reach.q_treble } else { reach.q });
            b.f = b.f.clamp(reach.low, if b.kind == 2 { reach.high_shelf } else { reach.high });
        }
    }
    let changed = bands.len() != initial.len();
    if !bands.is_empty() {
        optimize(fit, &mut bands, 5, &reach, None);
    }
    let most = bands.len().max(plan.most).min(places);
    let mut now = fit.eval(&flat(&bands)); // [loss, points out of bounds, worst, its error]
    while now[1] > 0.0 && bands.len() < most {
        // A range may begin above 10.5 kHz.
        let lowest = 25f64.max(reach.low);
        let f = freqs[now[2] as usize].clamp(lowest, 10500f64.min(reach.high).max(lowest));
        let kind = if f <= 95.0 && reach.low < 60.0 { 1 } else if f >= 8500.0 && wish.high > 14000.0 { 2 } else { 0 };
        let q = if kind == 2 { 0.71 } else if f >= 3800.0 { 1.0 } else { 1.1 };
        bands.push(Band { kind, f, g: (now[3] * 0.8).clamp(-12.0, 12.0), q });
        let next = optimize(fit, &mut bands, 3, &reach, None);
        if next[0] > now[0] * plan.better {
            bands.pop();
            break;
        }
        now = next;
    }
    if !changed && fit.eval(&flat(&bands))[0] > initial_loss {
        bands = initial;
    }
    bands
}

/// More and narrower filters, each where most is missing and as wide as that is, until all is near enough or the places are used up. Each state on the way
/// goes to `all`.
fn detail(fit: &mut FitEval, bands: &mut Vec<Band>, places: usize, freqs: &[f64], plan: &Plan, all: &mut Vec<Vec<Band>>) {
    let reach = plan.reach;
    let mut now = if bands.is_empty() { fit.eval(&[]) } else { optimize(fit, bands, 2, &reach, None) };
    all.push(bands.clone());
    // Where a filter brought nothing: an eighth of an octave around it.
    let mut left: Vec<f64> = Vec::new();
    while bands.len() < plan.most.min(places) {
        fit.eval(&flat(bands));
        let (missing, weights) = (fit.missing(), fit.weights());
        let open = |i: &usize| (reach.low..=reach.high).contains(&freqs[*i]) && missing[*i].abs() > fit.near && left.iter().all(|f| (freqs[*i] / f).log2().abs() > 0.125);
        let Some(worst) = (0..freqs.len()).filter(open).max_by(|a, b| (weights[*a] * missing[*a].abs()).total_cmp(&(weights[*b] * missing[*b].abs()))) else { break };
        let f = freqs[worst];
        let q = width(missing, freqs, worst).clamp(0.5, if f >= 3800.0 { reach.q_treble } else { reach.q });
        let g = (0.9 * missing[worst]).clamp(-12.0, 12.0);
        let before = bands.clone();
        bands.push(Band { kind: 0, f, g, q });
        // The new one and those beside it; all of them now and then.
        let new = bands.len() - 1;
        let mut near: Vec<usize> = (0..new).collect();
        near.sort_by(|a, b| (bands[*a].f / f).ln().abs().total_cmp(&(bands[*b].f / f).ln().abs()));
        near.truncate(2);
        near.push(new);
        let only = (bands.len() % 4 != 0).then_some(&near[..]);
        let next = optimize(fit, bands, 3, &reach, only);
        if next[0] > now[0] * plan.better {
            *bands = before;
            left.push(f);
        } else {
            now = next;
            all.push(bands.clone());
        }
    }
    optimize(fit, bands, 3, &reach, None);
    all.push(bands.clone());
}

/// The Q of a filter as wide as the bump at `worst`: from where it has half of its height on one side to there on the other.
fn width(missing: &[f64], freqs: &[f64], worst: usize) -> f64 {
    let half = missing[worst] / 2.0;
    let within = |i: &usize| missing[*i] * half.signum() > half.abs();
    let low = (0..=worst).rev().take_while(within).last().unwrap_or(worst);
    let high = (worst..missing.len()).take_while(within).last().unwrap_or(worst);
    let ratio = freqs[(high + 1).min(freqs.len() - 1)] / freqs[low.saturating_sub(1)];
    ratio.sqrt() / (ratio - 1.0).max(1e-3)
}

fn refresh() {
    files::sync_slots();
    pipeline::keep_scroll(|| {
        pipeline::render();
        pipeline::render_workbench();
    });
    calc::recalculate(false);
}

const POINTS: usize = 220;

/// Fits lists of bands to the summed response of the original ones.
struct Refit {
    fs: f64,
    trig: [Vec<f64>; 4],
    goal: Vec<f64>,
}

impl Refit {
    fn new(bands: &[Band]) -> Refit {
        let fs = sample_rate();
        let w: Vec<f64> = (0..POINTS)
            .map(|k| 2.0 * std::f64::consts::PI * 20.0 * 1000f64.powf(k as f64 / (POINTS - 1) as f64) / fs)
            .collect();
        let of = |f: fn(f64) -> f64, times: f64| w.iter().map(|w| f(times * w)).collect();
        let mut r = Refit { fs, trig: [of(f64::cos, 1.0), of(f64::sin, 1.0), of(f64::cos, 2.0), of(f64::sin, 2.0)], goal: vec![0.0; POINTS] };
        for b in bands {
            let curve = r.curve(b);
            r.goal.iter_mut().zip(curve).for_each(|(g, c)| *g += c);
        }
        r
    }

    fn curve(&self, b: &Band) -> Vec<f64> {
        let mut out = vec![0.0; POINTS];
        let [c, s, c2, s2] = &self.trig;
        eval_biquad_grid_db_trig(&design_biquad_rbj(b.kind, b.f, b.g, b.q, self.fs), c, s, c2, s2, &mut out, false);
        out
    }

    /// Adjust the bands at `only` (all if empty); returns `(rmse, largest error)`.
    fn fit(&self, bands: &mut [Band], passes: usize, only: &[i32]) -> (f64, f64) {
        let mut curves: Vec<f64> = bands.iter().flat_map(|b| self.curve(b)).collect();
        let mut v = flat(bands);
        let [c, s, c2, s2] = &self.trig;
        let [rmse, worst] = fit_refit(&mut curves, &self.goal, &mut v, only, passes, self.fs, c, s, c2, s2);
        read_back(bands, &v);
        (rmse, worst)
    }
}

fn close_enough((rmse, worst): (f64, f64)) -> bool {
    rmse <= 0.12 && worst <= 0.35
}

/// Fewer bands with the same response within `close_enough`.
fn reduce(bands: &[Band]) -> (Vec<Band>, (f64, f64)) {
    let refit = Refit::new(bands);
    let mut working = bands.to_vec();
    working.sort_by(|a, b| a.f.total_cmp(&b.f));

    // Merge neighbouring peaks.
    loop {
        let mut best: Option<(f64, Vec<Band>)> = None;
        for i in 0..working.len().saturating_sub(1) {
            let (a, b) = (working[i], working[i + 1]);
            if a.kind != 0 || b.kind != 0 || b.f / a.f > 1.45 {
                continue;
            }
            let (wa, wb) = (a.g.abs() + 0.1, b.g.abs() + 0.1);
            let merged = Band {
                kind: 0,
                f: ((wa * a.f.ln() + wb * b.f.ln()) / (wa + wb)).exp(),
                g: (a.g + b.g).clamp(-24.0, 24.0),
                q: (0.5 * (a.q + b.q) * 0.85).clamp(0.3, 20.0),
            };
            let mut list = working.clone();
            list.splice(i..i + 2, [merged]);
            let mut near = vec![i.saturating_sub(1) as i32, i as i32, (i + 1).min(list.len() - 1) as i32];
            near.dedup();
            let err = refit.fit(&mut list, 3, &near);
            if close_enough(err) && best.as_ref().is_none_or(|b| err.0 < b.0) {
                best = Some((err.0, list));
            }
        }
        match best {
            Some((_, list)) => working = list,
            None => break,
        }
    }

    // Drop bands whose effect the others can take over, the weakest first.
    while working.len() > 1 {
        let mut order: Vec<(f64, usize)> = working.iter().enumerate()
            .map(|(i, b)| (refit.curve(b).iter().map(|v| v * v).sum(), i))
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut best: Option<(f64, Vec<Band>)> = None;
        for (_, i) in order {
            let mut list = working.clone();
            list.remove(i);
            let n = list.len() as i32;
            let i = i as i32;
            let near: Vec<i32> = [i - 1, i, i - 2, i + 1].into_iter().filter(|j| (0..n).contains(j)).collect();
            let err = refit.fit(&mut list, 3, &near);
            if close_enough(err) && best.as_ref().is_none_or(|b| err.0 < b.0) {
                best = Some((err.0, list));
                if err.0 < 0.03 {
                    break;
                }
            }
        }
        match best {
            Some((_, list)) => working = list,
            None => break,
        }
    }
    let err = refit.fit(&mut working, 4, &[]);
    (working, err)
}

fn simplify() {
    let pipe = state().at("preset.pipeline");
    let range = find_main_corrections_range(&values(&pipe));
    if range.is_null() {
        return toast("No Main Corrections section found to simplify.", "warn");
    }
    let mut blocks = stereo_peq_indices(&values(&pipe), index(&range["startIdx"]), index(&range["endIdx"]));
    for &i in &blocks {
        pipeline::normalize_peq(&pipe.idx(i));
    }
    blocks.retain(|&i| pipe.idx(i).bool("enabled"));
    if blocks.is_empty() {
        return toast("No enabled stereo 15Band PEQ blocks in Main Corrections.", "warn");
    }
    let found = collect_consolidation_bands(&values(&pipe), &blocks);
    let list = |key: &str| found[key].as_array().cloned().unwrap_or_default();
    let (gains, mut all) = (list("gainBands"), list("nonGainBands"));
    let before = gains.len() + all.len();
    if before == 0 {
        return toast("No active Main Corrections filters to simplify.", "warn");
    }
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    if gains.len() <= 1 {
        all.splice(0..0, gains);
        write(&pipe, blocks, all);
        return toast(&format!("Sorted {before} filter{} by frequency (exact 0.00 dB Δ).", plural(before)), "success");
    }
    let (bands, (rmse, worst)) = reduce(&gains.iter().map(Band::read).collect::<Vec<_>>());
    all.splice(0..0, bands.iter().filter(|b| b.g.abs() >= 0.08).map(Band::value));
    let after = all.len();
    write(&pipe, blocks, all);
    toast(&format!(
        "Simplified & sorted Main Corrections: {before} → {after} filter{} | RMSE: {} dB, Max Δ: {} dB",
        plural(after), fix(rmse, 2), fix(worst, 2)
    ), "success");
}

/// Write the bands into the PEQ blocks at `blocks`, with as many blocks as needed.
fn write(pipe: &J, mut blocks: Vec<usize>, mut bands: Vec<Value>) {
    sort_bands_by_freq(&mut bands);
    let plan = consolidated_write_plan(&bands);
    let needed = index(&plan["neededBlocks"]);
    while blocks.len() < needed {
        let at = blocks[blocks.len() - 1] + 1;
        pipe.call("splice", args![at as u32, 0, pipeline::new_peq()]);
        blocks.push(at);
    }
    for (block, slots) in blocks.iter().zip(plan["blocks"].as_array().into_iter().flatten()) {
        let p = pipe.idx(*block).get("parameters");
        for (b, slot) in slots.as_array().into_iter().flatten().enumerate() {
            for (key, value) in slot.as_object().into_iter().flatten() {
                p.set(&format!("{key}{b}"), from_value(value));
            }
        }
    }
    for &block in blocks[needed..].iter().rev() {
        pipe.call("splice", args![block as u32, 1]);
    }
    refresh();
}

pub fn init() {
    id("graphAutoEqBtn").on("click", |_| auto_eq(None, false));
    id("consolidateMainEqBtn").on("click", |_| simplify());
    expose("streamlineMainCorrectionsToBounds", |[opts, ..]| {
        let bias = opts.get("targetBiasFn");
        let of = |f: f64| bias.invoke(args![f]).num();
        auto_eq(bias.is_fn().then_some(&of as &dyn Fn(f64) -> f64), opts.bool("silent"));
        DONE
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset() -> Vec<Value> {
        let text = include_str!("../../../../test_suite/Michelle's RED tuning.effetune_preset");
        let mut all: Vec<Value> = serde_json::from_str::<Value>(text).unwrap()["pipeline"].as_array().unwrap().clone();
        all.iter_mut().for_each(app_core::parsers::normalize_peq_stage);
        all
    }

    #[test]
    fn bands_are_sorted_as_the_web_app_does() {
        let all = preset();
        let blocks: Vec<usize> = (0..all.len()).filter(|&i| all[i]["name"] == "15Band PEQ").collect();
        assert!(blocks.len() > 2);
        let theirs = app_core::corrections::partition_slots(&all, &blocks);
        let ours = slots(&all, &blocks, &[], &Wish::default());
        let list = |k: &str| theirs[k].as_array().unwrap().iter().map(|s| (index(&s["stageIdx"]), index(&s["bandIdx"]))).collect::<Vec<Slot>>();
        assert_eq!((ours.locked, &ours.mutable, &ours.free), (index(&theirs["lockedCount"]), &list("mutableSlots"), &list("freeSlots")));
        assert_eq!(ours.broad, theirs["broadBands"].as_array().unwrap().iter().map(Band::read).collect::<Vec<_>>());
        // Its own are its to change, those outside of the range stay.
        let narrow = Band { kind: 0, f: 5603.0, g: -9.3, q: 1.0 };
        let all = vec![json!({ "name": "15Band PEQ", "parameters": { "e0": true, "t0": "pk", "f0": 5603, "g0": -9.3, "q0": 1, "e1": true, "t1": "pk", "f1": 100, "g1": 2, "q1": 1 } })];
        assert_eq!(slots(&all, &[0], &[], &Wish::default()).mutable, [(0, 1)]);
        assert_eq!(slots(&all, &[0], &[narrow.signature()], &Wish::default()).mutable, [(0, 0), (0, 1)]);
        // Also outside of a range, where it only takes them away; the user's stay there.
        let s = slots(&all, &[0], &[narrow.signature()], &Wish { high: 1000.0, ..Wish::default() });
        assert_eq!((s.mutable, s.mine, s.there.len(), s.broad.len()), (vec![(0, 0), (0, 1)], vec![narrow], 2, 1));
        assert_eq!(slots(&all, &[0], &[], &Wish { low: 1000.0, ..Wish::default() }).mutable, []);
    }

    /// The fit of a headphone towards a flat response, and its milliseconds.
    fn path(name: &str, wish: Wish) -> (Task, Path, f64) {
        let index = (0..headphones::models()).map(headphones::model).find(|m| m.name == name).unwrap().first;
        let curve = headphones::compensated(index);
        let now = grid().iter().map(|f| curve[((f / 20.0).ln() / 1.01f64.ln()).round().min(694.0) as usize] as f64).collect();
        let task = Task { now, wanted: vec![0.0; GRID_SIZE], inside: Vec::new(), outside: Vec::new(), wish, rate: 48000.0, anchored: false };
        let begun = std::time::Instant::now();
        let path = Path::find(&task, 30, Some(30));
        (task, path, begun.elapsed().as_secs_f64() * 1e3)
    }

    /// Of one of its strengths: rms of what is left of it within the range, and of what has changed outside; the filters. All up to 10 kHz.
    fn fitted((task, path, _): &(Task, Path, f64), strength: f64) -> (f64, f64, Vec<Band>) {
        let wish = Wish { strength, ..task.wish };
        let p = Task { now: task.now.clone(), wanted: task.wanted.clone(), inside: Vec::new(), outside: Vec::new(), ..*task }.points(&wish.exact());
        let bands = path.at(&wish);
        let now = p.with(&bands);
        let rms = |inside: bool| {
            let v: Vec<f64> = (0..p.freqs.len()).filter(|&i| p.freqs[i] <= 10000.0 && wish.within(p.freqs[i]) == inside).map(|i| if inside { now[i] } else { now[i] - p.locked[i] }).map(|m| m * m).collect();
            (v.iter().sum::<f64>() / v.len().max(1) as f64).sqrt()
        };
        (rms(true), rms(false), bands)
    }

    #[test]
    fn stronger_comes_nearer() {
        let all = path("Audeze LCD-2", Wish::default());
        let (mut last, mut good) = (f64::INFINITY, true);
        for strength in [0.0, 10.0, 25.0, 40.0, 50.0, 60.0, 75.0, 90.0, 100.0] {
            let (left, _, bands) = fitted(&all, strength);
            let plan = if strength > 50.0 { Wish::default().exact() } else { Wish::default().usual() };
            println!("strength {strength:3}: {} filters, Q up to {:.1}, {left:.2} dB left up to 10 kHz", bands.len(), bands.iter().map(|b| b.q).fold(0.0, f64::max));
            good &= bands.len() <= plan.most && left < last;
            assert!(bands.iter().all(|b| b.q <= plan.reach.q.max(plan.reach.q_shelf) + 1e-9 && b.g.abs() <= plan.reach.gain));
            last = left;
        }
        assert!(good, "a stronger one is not nearer to the target");
    }

    /// Many headphones, as they come: each strength is nearer than the one before, in the middle of them.
    #[test]
    fn stronger_comes_nearer_for_many() {
        let some: Vec<_> = (0..headphones::models()).map(headphones::model).filter(|m| m.count > 2).step_by(23).map(|m| path(m.name, Wish::default())).collect();
        let mut last = f64::INFINITY;
        println!("{} headphones, {:.1} ms at most for the whole way", some.len(), some.iter().map(|p| p.2).fold(0.0, f64::max));
        for strength in [0.0, 25.0, 50.0, 62.0, 75.0, 88.0, 100.0] {
            let all: Vec<_> = some.iter().map(|p| fitted(p, strength)).collect();
            let mean = |f: &dyn Fn(&(f64, f64, Vec<Band>)) -> f64| all.iter().map(f).sum::<f64>() / all.len() as f64;
            let (left, count, q) = (mean(&|a| a.0), mean(&|a| a.2.len() as f64), mean(&|a| a.2.iter().map(|b| b.q).fold(0.0, f64::max)));
            println!("strength {strength:3}: {left:.2} dB left, {count:.1} filters, Q up to {q:.1}");
            assert!(left < last);
            last = left;
        }
    }

    /// What is seen and heard while the strength is dragged: from one value to the next the response changes a little everywhere, and does not go back again.
    #[test]
    fn the_strength_is_even() {
        let f: Vec<f64> = (0..240).map(|i| 20.0 * 1000f64.powf(i as f64 / 239.0)).collect();
        let (zero, one, none) = (vec![0.0; f.len()], vec![1.0; f.len()], vec![0; f.len()]);
        for m in (0..headphones::models()).map(headphones::model).filter(|m| m.count > 2).step_by(11) {
            let whole = path(m.name, Wish::default());
            let of = |strength: f64| {
                let (left, _, bands) = fitted(&whole, strength);
                let mut e = FitEval::new(&zero, &zero, &one, &f, 48000.0, &none, false, 0.0);
                e.eval(&flat(&bands));
                (e.missing().iter().map(|m| -m).collect::<Vec<f64>>(), bands.len(), left)
            };
            let all: Vec<_> = (0..=100).map(|s| of(s as f64)).collect();
            let most = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max);
            let steps: Vec<f64> = all.windows(2).map(|w| most(&w[0].0, &w[1].0)).collect();
            let back = all.windows(3).map(|w| w[0].0.iter().zip(&w[1].0).zip(&w[2].0).map(|((a, b), c)| if (b - a) * (c - b) < 0.0 { (b - a).abs().min((c - b).abs()) } else { 0.0 }).fold(0.0, f64::max)).fold(0.0, f64::max);
            let (step, at) = steps.iter().zip(0..).map(|(s, i)| (*s, i)).fold((0.0, 0), |a, b| if b.0 > a.0 { b } else { a });
            let worse = all.windows(2).map(|w| w[1].2 - w[0].2).fold(0.0, f64::max);
            println!("{}: {step:.2} dB at most, at {at}; back and forth {back:.2}; {} to {} filters; worse by {worse:.3} dB at most", m.name, all[0].1, all[100].1);
            // With a search for each strength it was up to 5 dB and 3.7.
            assert!(step < 2.5 && back < 1.8 && worse < 0.05, "{}: uneven", m.name);
            assert!(all.iter().all(|a| a.1 > 0) || all[50].1 == 0, "{}: a strength without filters", m.name);
        }
    }

    /// Above 10.5 kHz, where the usual fit sets no new filters, the app ended (up to 0.4.0b).
    #[test]
    fn a_range_may_lie_anywhere() {
        for (low, high) in [(12000.0, 20000.0), (13300.0, 20000.0), (20.0, 30.0), (10400.0, 15600.0)] {
            let all = path("Audeze LCD-2", Wish { low, high, ..Wish::default() });
            for strength in [0.0, 50.0, 75.0, 100.0] {
                let (.., bands) = fitted(&all, strength);
                assert!(bands.iter().all(|b| b.f >= 0.98 * low && b.f <= 1.02 * high), "{low} to {high}: {bands:?}");
            }
        }
    }

    #[test]
    fn a_range_leaves_the_rest_alone() {
        for (low, high) in [(20.0, 300.0), (200.0, 3000.0), (1000.0, 8000.0), (2000.0, 20000.0)] {
            let wish = Wish { strength: 70.0, low, high };
            let all = path("Audeze LCD-2", wish);
            let (inside, outside, bands) = fitted(&all, 70.0);
            let v: Vec<f64> = grid().iter().zip(&all.0.now).filter(|(f, _)| wish.within(**f) && **f <= 10000.0).map(|(_, c)| c * c).collect();
            let without = (v.iter().sum::<f64>() / v.len() as f64).sqrt();
            println!("{low} to {high} Hz: {without:.2} dB before, {inside:.2} after; outside changed by {outside:.2} dB; {} filters", bands.len());
            assert!(bands.iter().all(|b| wish.within(b.f)), "{bands:?}");
            assert!(inside < 0.6 * without && outside < 0.5, "{low} to {high}: {inside} of {without} dB, outside {outside}");
        }
    }
}
