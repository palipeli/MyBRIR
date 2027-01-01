//! The whole interface in use, for checks: every page with each of its drawers and menus, in both themes and several sizes
//! of the window (`MYBRIR_PART=sweep`), and a long row of clicks, drags, turns of the wheel, keys and sizes by chance
//! (`MYBRIR_PART=chance`, `SEED`, `ROUNDS`). After each step: controls that are cut off, covered or outside of the window,
//! errors on the page, frames that took too long, and pictures that differ from a whole new drawing.

use std::{collections::BTreeMap, time::Instant};

use objc2_app_kit::{NSApplication, NSEventType as E};
use objc2_core_foundation::CGSize;
use blitz_dom::CopyStyleGetters;
use webish::JsValue;
use webish::dom::{document, event, window};

use crate::{check::{as_new, id, page, real, shot, wait, wheel}, window::PageView};

/// A part of the page that can be used, as the user finds it.
#[derive(Clone, Debug)]
struct Control {
    name: String,
    tag: String,
    kind: String,
    /// What of it is seen, and all of it.
    seen: kurbo::Rect,
    all: kurbo::Rect,
    node: f64,
    fault: Option<String>,
}

fn rect(e: &JsValue) -> kurbo::Rect {
    let r = e.call("getBoundingClientRect", &[]).unwrap_or_default();
    let n = |k: &str| r.get(k).number();
    kurbo::Rect::new(n("left"), n("top"), n("right"), n("bottom"))
}

fn list(e: &JsValue, what: &str) -> Vec<JsValue> {
    let l = e.call("querySelectorAll", &[what.into()]).unwrap_or_default();
    (0..webish::object::length(&l)).map(|i| l.get(&i.to_string())).collect()
}

/// How a person would call it.
fn name(e: &JsValue) -> String {
    let short = |t: String| t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(24).collect::<String>();
    let of = |k: &str| e.call("getAttribute", &[k.into()]).ok().and_then(|v| v.as_string()).unwrap_or_default();
    match (e.get("id").text(), of("data-drawer"), of("data-act"), of("aria-label"), short(e.get("textContent").text())) {
        (i, ..) if !i.is_empty() => format!("#{i}"),
        (_, d, ..) if !d.is_empty() => format!("drawer {d}"),
        (_, _, a, ..) if !a.is_empty() => format!("{a} {}", of("data-i")),
        (_, _, _, l, _) if !l.is_empty() => l,
        (.., t) if !t.is_empty() => format!("\"{t}\""),
        _ => format!("<{} {}>", e.get("tagName").text(), short(e.get("className").text())),
    }
}

/// Everything within `root` that can be clicked or typed in and is seen, with what is wrong with it.
fn controls(view: &PageView, root: &str) -> Vec<Control> {
    // Each with the boxes around it, from the inside.
    let (w, h, found) = page(view, || {
        let root = document().call("querySelector", &[root.into()]).unwrap_or_default();
        let found = list(&root, "button, input, select, textarea, a, summary").into_iter().filter_map(|e| {
            let all = rect(&e);
            if all.width() < 0.5 || all.height() < 0.5 || e.get("type").text() == "hidden" || e.get("disabled").is_truthy() {
                return None;
            }
            let around: Vec<_> = std::iter::successors(Some(e.get("parentElement")), |p| Some(p.get("parentElement"))).take_while(JsValue::is_truthy).map(|p| (webish::dom::node_of(&p), rect(&p), p)).collect();
            Some((e, all, around))
        }).collect::<Vec<_>>();
        (window().get("innerWidth").number(), window().get("innerHeight").number(), found)
    });
    let doc = view.state().doc.borrow();
    // How it treats what does not fit: across, down; and whether it is seen and takes the pointer.
    let ways = |n: Option<blitz_traits::node_id::NodeId>| {
        let node = n.and_then(|n| doc.get_node(n))?;
        let s = node.primary_styles()?;
        let on = s.clone_opacity() > 0.0 && format!("{:?}", s.clone_visibility()) == "Visible" && format!("{:?}", s.clone_pointer_events()) != "None";
        Some((format!("{:?}", s.clone_overflow_x()), format!("{:?}", s.clone_overflow_y()), on))
    };
    let mut out = Vec::new();
    for (e, all, around) in found {
        let node = webish::dom::node_of(&e);
        if !ways(node).is_some_and(|w| w.2) {
            continue;
        }
        let (mut seen, mut moves, mut slides, mut on, mut cut) = (all.intersect(kurbo::Rect::new(0.0, 0.0, w, h)), false, false, true, None);
        for (n, r, p) in &around {
            let Some((x, y, there)) = ways(*n) else { continue };
            on &= there;
            if x == "Visible" && y == "Visible" {
                continue;
            }
            moves |= matches!(y.as_str(), "Auto" | "Scroll");
            // "Auto" across is mostly what `overflow-y` brings along; meant to slide is only "Scroll", as the strips of 24 speakers.
            slides |= x == "Scroll";
            if !slides && matches!(x.as_str(), "Hidden" | "Clip" | "Auto") && (all.x0 < r.x0 - 1.5 || all.x1 > r.x1 + 1.5) && seen.intersect(*r).area() > 0.0 {
                cut.get_or_insert_with(|| (p.clone(), *r));
            }
            seen = seen.intersect(*r);
        }
        if !on {
            continue;
        }
        let mut fault = if !slides && (all.x0 < -1.0 || all.x1 > w + 1.0) {
            Some(format!("outside of the window: {:.0} to {:.0} of {w:.0}", all.x0, all.x1))
        } else if !moves && (all.y0 < -1.0 || all.y1 > h + 1.0) {
            Some(format!("outside of the window: {:.0} to {:.0} of {h:.0} down", all.y0, all.y1))
        } else {
            None
        };
        if fault.is_none() && (seen.width() < 2.0 || seen.height() < 2.0) {
            continue;
        }
        if let (None, Some((p, r))) = (&fault, &cut) {
            fault = Some(format!("cut off at the side: {:.0} to {:.0} in {:.0} to {:.0}", all.x0, all.x1, r.x0, r.x1));
            let _ = p;
        }
        // What is really there at its middle. A label or a box around it may take the click for it.
        let p = seen.center();
        if fault.is_none() && seen.width() > 6.0 && seen.height() > 6.0 {
            let above = |p: kurbo::Point| {
                let hit = doc.hit(p.x as f32, p.y as f32).map(|h| h.node_id);
                std::iter::successors(hit, |n| doc.get_node(*n).and_then(|n| n.parent)).collect::<Vec<_>>()
            };
            // A link that goes on in the next line has its middle between both.
            let ends = [seen.center(), kurbo::Point::new(seen.x1 - 4.0, seen.y0 + 6.0), kurbo::Point::new(seen.x0 + 4.0, seen.y1 - 6.0)];
            let wraps = node.and_then(|n| doc.get_node(n)).and_then(|n| n.element_data()).is_some_and(|e| &*e.name.local == "a") && seen.height() > 24.0;
            let up = ends.into_iter().take(if wraps { 3 } else { 1 }).map(above).find(|up| up.iter().any(|n| Some(*n) == node)).unwrap_or_else(|| above(p));
            let label = |n: &blitz_traits::node_id::NodeId| doc.get_node(*n).and_then(|n| n.element_data()).is_some_and(|e| &*e.name.local == "label");
            // The stage finds its speakers by itself.
            let stage = |n: &blitz_traits::node_id::NodeId| doc.get_node(*n).and_then(|n| n.element_data()).and_then(|e| e.id.as_ref()).is_some_and(|i| &**i == "spatialSpeakerStage");
            if !up.iter().any(|n| Some(*n) == node) && !up.iter().any(label) && !up.iter().any(stage) {
                let by = up.iter().find_map(|n| doc.get_node(*n).and_then(|n| n.element_data()).and_then(|e| e.id.as_ref()).map(|i| i.to_string()));
                fault = Some(format!("covered by {}", by.unwrap_or_else(|| "nothing".into())));
            }
        }
        out.push((e, Control { name: String::new(), tag: String::new(), kind: String::new(), seen, all, node: node.map_or(-1.0, webish::dom::number_of), fault }));
    }
    drop(doc);
    page(view, || out.into_iter().map(|(e, mut c)| {
        (c.name, c.tag, c.kind) = (name(&e), e.get("tagName").text().to_lowercase(), e.get("type").text());
        // Its text needs more room than it has. What a rail's button says beside itself is a hint.
        let (needs, has) = (e.get("scrollWidth").number(), e.get("clientWidth").number());
        // One without a text may have something that sticks out, as the recorder's ring.
        if c.fault.is_none() && c.tag == "button" && needs > has + 1.5 && list(&e, ".rail-label").is_empty() && !e.get("textContent").text().trim().is_empty() {
            c.fault = Some(format!("its text needs {needs:.0} and has {has:.0}"));
        }
        c
    }).collect())
}

/// The page has to fill its window, from its top on, whatever was done to it. What is wrong, if it does not.
pub fn moved(view: &PageView) -> Option<String> {
    let at = view.state().doc.borrow().viewport_scroll();
    if at.x != 0.0 || at.y != 0.0 {
        return Some(format!("the whole page is scrolled by {:.1}, {:.1}", at.x, at.y));
    }
    let (window, own) = (view.window()?, view.frame());
    let (around, all) = (window.contentView()?.frame(), window.frame());
    if own.origin.x != 0.0 || own.origin.y != 0.0 || own.size != around.size || around.size != all.size || around.origin.y != 0.0 {
        return Some(format!("the view lies at {own:?} in {around:?} of a window of {:?}", all.size));
    }
    // What does not scroll has not been scrolled.
    {
        let doc = view.state().doc.borrow();
        let mut list = vec![doc.root_element().id];
        while let Some(n) = list.pop() {
            let Some(node) = doc.get_node(n) else { continue };
            list.extend(node.children.iter().copied());
            if node.element_data().is_none() {
                continue;
            }
            let o = *node.scroll_offset();
            if o.x == 0.0 && o.y == 0.0 {
                continue;
            }
            let ways = node.primary_styles().map(|s| (format!("{:?}", s.clone_overflow_x()), format!("{:?}", s.clone_overflow_y())));
            if ways.as_ref().is_none_or(|w| !matches!(w.1.as_str(), "Auto" | "Scroll") && !matches!(w.0.as_str(), "Auto" | "Scroll")) {
                return Some(format!("{:?} is scrolled by {:.1}, {:.1}, {ways:?}", node.element_data().and_then(|e| e.id.clone()), o.x, o.y));
            }
        }
    }
    let r = page(view, || rect(&id("app")));
    let (w, h) = (own.size.width / crate::window::ZOOM, own.size.height / crate::window::ZOOM);
    (r.x0.abs() > 0.6 || r.y0.abs() > 0.6 || (r.width() - w).abs() > 1.1 || (r.height() - h).abs() > 1.1).then(|| format!("the page lies at {r:?} in {w}x{h}"))
}

/// What went wrong, once each, with the first place where it did.
#[derive(Default)]
struct Faults(BTreeMap<String, (usize, String)>);

impl Faults {
    fn add(&mut self, what: String, place: &str) {
        self.0.entry(what).or_insert_with(|| (0, place.into())).0 += 1;
    }

    fn look(&mut self, view: &PageView, root: &str, place: &str) {
        for c in controls(view, root) {
            if let Some(f) = &c.fault {
                self.add(format!("{}: {f}", c.name), place);
            }
        }
        if let Some(m) = moved(view) {
            self.add(m, place);
        }
        // Errors that the page says itself.
        let said = page(view, || list(&document(), "#toastContainer > *").iter().filter(|t| t.get("className").text().contains("rose")).map(|t| t.get("textContent").text()).collect::<Vec<_>>());
        said.into_iter().for_each(|t| self.add(format!("the page says: {}", t.trim()), place));
    }

    fn tell(&self, check: &dyn Fn(bool, String)) {
        for (what, (times, place)) in &self.0 {
            println!("     {times:3} x {what}   [{place}]");
        }
        check(self.0.is_empty(), format!("{} kinds of faults", self.0.len()));
    }
}

/// From a click to the picture of what it does, in ms; and the longest frame after it.
fn timed(app: &NSApplication, view: &PageView, act: impl FnOnce(), after: f64) -> (f64, f64) {
    crate::window::LONGEST.set(0.0);
    let begun = Instant::now();
    act();
    view.refresh();
    let first = begun.elapsed().as_secs_f64() * 1e3;
    crate::window::LONGEST.set(0.0);
    wait(app, after);
    (first, crate::window::LONGEST.get() * 1e3)
}

fn click(view: &PageView, what: &str) {
    page(view, || document().call("querySelector", &[what.into()]).unwrap_or_default().call("click", &[])).ok();
    view.run();
}

const SIZES: [(f64, f64); 5] = [(1440.0, 900.0), (1280.0, 720.0), (1100.0, 860.0), (900.0, 700.0), (560.0, 800.0)];

/// The pages with what opens on each: a click for each step, from the page at rest.
const PLACES: [(&str, &[&str]); 4] = [
    ("analyze", &["", "[data-drawer=room]", "[data-room-open=space]", "#roomBack", "[data-room-open=listener]", "#roomBack", "[data-room-open=speakers]", "#roomBack", "[data-room-open=more]", "#roomBack", "[data-drawer=files]", "[data-drawer=surround][data-tabs=analyze]", "[data-drawer=peq]", "#tabApoWorkbench", "[data-call=addApoFilterRow]", "#tabEffeTuneWorkbench", "#displayPopoverBtn", "#sumPopoverBtn", "#effetunePopoverBtn", "#settingsBtn"]),
    ("live", &["", "#settingsBtn", "#settingsPanel [data-value=backup]"]),
    ("mushra", &["", "[data-drawer=setup]"]),
    ("spatial", &["", "[data-drawer=renderer]", "[data-drawer=playlist]", "[data-drawer=spatial-details]"]),
];

/// The part that is in front, if one is: only that can be used then.
fn front(view: &PageView) -> &'static str {
    let open = |n: &str| page(view, || { let r = rect(&id(n)); r.width() > 1.0 && !id(n).get("className").text().split(' ').any(|c| c == "hidden") });
    for (name, root) in [("pasteModal", "#pasteModal"), ("settingsSection", "#settingsSection"), ("displayPopover", "#displayPopover"), ("sumPopover", "#sumPopover"), ("effetunePopover", "#effetunePopover")] {
        if open(name) {
            return root;
        }
    }
    // In narrow windows a drawer lies over the page.
    let narrow = page(view, || window().get("innerWidth").number()) < 1024.0;
    if narrow {
        for (dock, root) in [("sideDrawer", "#sideDrawer"), ("bottomDrawer", "#bottomDrawer")] {
            if open(dock) {
                return root;
            }
        }
    }
    "body"
}

fn calm(app: &NSApplication, view: &PageView) {
    // Hints and toasts lie over other things for a while, which is as it should be.
    page(view, || id("toastContainer").set("innerHTML", ""));
    real(view, E::MouseMoved, (3.0, 3.0));
    view.run();
    wait(app, 0.15);
}

/// Every page, drawer, tab and menu once, Settings with all of its pages, then the graph.
pub fn open_all(app: &NSApplication, view: &PageView) {
    for (tab, steps) in PLACES {
        for step in steps {
            click(view, if step.is_empty() { format!("#uiTabBtn-{tab}") } else { step.to_string() }.as_str());
            wait(app, 0.2);
            match front(view) {
                "#settingsSection" => {
                    let pages = page(view, || list(&id("settingsPages"), "button").len());
                    for i in (0..pages).rev() {
                        page(view, || list(&id("settingsPages"), "button")[i].call("click", &[])).ok();
                        view.run();
                        wait(app, 0.2);
                    }
                    click(view, "#settingsClose");
                }
                "body" => {}
                _ => click(view, step),
            }
            wait(app, 0.05);
        }
    }
    click(view, "#uiTabBtn-analyze");
}

/// Pictures of all places, for the eye: `MYBRIR_PART=look`, `THEME=light`, `ACCENT=#0ea5e9`, `SIZE` as for the sweep.
pub fn look(app: &NSApplication, view: &PageView, dir: &str) {
    let env = |k: &str| std::env::var(k).ok();
    if let Some((w, h)) = env("SIZE").and_then(|s| s.parse::<usize>().ok()).and_then(|i| SIZES.get(i)) {
        if let Some(window) = view.window() {
            window.setContentSize(CGSize { width: *w, height: *h });
        }
    }
    let data = format!("{}/target/ash-data/8e36665b24880e4abd73f6dd924f1d839a2aab0e/data", crate::check::project());
    page(view, || webish::net::set_network(move |url| crate::check::local(&data, url)));
    let theme = env("THEME").unwrap_or("dark".into());
    click(view, "#settingsBtn");
    click(view, &format!("#settingsPanel [data-set=theme][data-value={theme}]"));
    if let Some(accent) = env("ACCENT") {
        click(view, &format!("#settingsPanel [data-set=accent][data-value='{accent}']"));
    }
    wait(app, 0.6);
    let pages = page(view, || list(&id("settingsPages"), "button").len());
    for i in 0..pages {
        page(view, || list(&id("settingsPages"), "button")[i].call("click", &[])).ok();
        view.run();
        wait(app, 0.7);
        crate::check::shot(view, &format!("{dir}/settings-{i}.png"));
    }
    click(view, "#settingsClose");
    for (tab, steps) in PLACES {
        for (i, step) in steps.iter().enumerate() {
            if step.contains("settings") || *step == "#roomBack" {
                click(view, if *step == "#roomBack" { step } else { "body" });
                continue;
            }
            click(view, if step.is_empty() { format!("#uiTabBtn-{tab}") } else { step.to_string() }.as_str());
            wait(app, 0.7);
            crate::check::shot(view, &format!("{dir}/{tab}-{i:02}.png"));
            if front(view) != "body" {
                click(view, step);
            }
        }
    }
}

/// Movements: something is on its way, no frame of ours is drawn for it, and it ends at the page as drawn anew. `MYBRIR_PART=motion`.
pub fn motion(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    let layers = || view.layer().map_or(0, |l| crate::motion::running(&l));
    click(view, "#uiTabBtn-analyze");
    wait(app, 4.0);
    drawers(app, view, dir, check);
    if std::env::var("ONLY").as_deref() == Ok("drawers") {
        return;
    }
    for (name, what) in [("room", "[data-drawer=room]"), ("deeper", "[data-room-open=space]"), ("back", "#roomBack"), ("opened", "[data-drawer=files]"), ("below", "[data-drawer=surround][data-tabs=analyze]"), ("menu", "#effetunePopoverBtn"), ("no menu", "#effetunePopoverBtn"), ("settings", "#settingsBtn"), ("part", "#settingsPanel [data-value=backup]"), ("no settings", "#settingsClose"), ("spatial", "#uiTabBtn-spatial"), ("graph", "#uiTabBtn-analyze")] {
        let begun = Instant::now();
        click(view, what);
        // From the click until it is on its way: a frame for the new page, and the GPU for its picture.
        while layers() == 0 && begun.elapsed().as_secs_f64() < 0.2 {
            wait(app, 0.004);
        }
        let started = begun.elapsed().as_secs_f64() * 1e3;
        view.state().spent.take();
        let (during, more) = (view.state().spent.get(), layers());
        crate::check::shot(view, &format!("{dir}/{name}.png"));
        wait(app, 0.12);
        let drawn = view.state().spent.get().0 - during.0;
        wait(app, 0.5);
        check(more > 0 && layers() == 0 && started < 100.0, format!("{name}: after {started:.0} ms {more} layers on their way, {} left; {drawn} frames of ours meanwhile", layers()));
        as_new(app, view, dir, name, false, check);
    }
    page(view, || webish::globals::set_still(true));
    click(view, "#settingsBtn");
    wait(app, 0.05);
    check(layers() == 0, format!("with less motion asked for, nothing moves: {} layers", layers()));
    click(view, "#settingsClose");
    page(view, || webish::globals::set_still(false));
}

/// Every drawer, from each other one and from a closed one, in a wide and a narrow window: one thing slides, the right one, from the side where
/// its button lies. The drawers are taken from the page's own buttons, so that one that comes later is looked at without being named here.
fn drawers(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    let Some(window) = view.window() else { return };
    let old = view.bounds().size;
    let on_the_way = || view.layer().map_or(Vec::new(), |l| crate::motion::on_the_way(&l));
    let place = |what: &str| page(view, || rect(&document().call("querySelector", &[what.into()]).unwrap_or_default()));
    for (w, h) in [(1440.0, 900.0), (900.0, 700.0)] {
        window.setContentSize(CGSize { width: w, height: h });
        wait(app, 0.6);
        for tab in ["analyze", "spatial", "mushra"] {
            click(view, &format!("#uiTabBtn-{tab}"));
            wait(app, 0.5);
            for dock in ["side", "bottom"] {
                let button = |name: &str| format!("[data-drawer=\"{name}\"][data-tabs=\"{tab}\"]");
                let open = |name: &str| page(view, || document().call("querySelector", &[button(name).into()]).unwrap_or_default().call("getAttribute", &["aria-expanded".into()]).is_ok_and(|v| v.text() == "true"));
                let names = page(view, || list(&document(), &format!("[data-drawer][data-dock-target=\"{dock}\"][data-tabs=\"{tab}\"]")).iter().filter(|b| rect(b).width() > 0.0).map(|b| b.call("getAttribute", &["data-drawer".into()]).unwrap_or_default().text()).collect::<Vec<_>>());
                let (mut faults, mut seen) = (Vec::new(), 0);
                // What came on its way after a click: once, from there, within its place.
                let mut look = |name: &str, what: &str, from: (f64, f64), all: kurbo::Rect| {
                    seen += 1;
                    let (z, begun) = (crate::window::ZOOM, Instant::now());
                    // It begins when the GPU has the new picture.
                    while view.layer().map_or(0, |l| crate::motion::running(&l)) == 0 && begun.elapsed().as_secs_f64() < 0.2 {
                        wait(app, 0.003);
                    }
                    let moves: Vec<_> = on_the_way().into_iter().map(|(r, x, y)| (kurbo::Rect::new(r.x0 / z, r.y0 / z, r.x1 / z, r.y1 / z), x / z, y / z)).collect();
                    let near = |a: kurbo::Rect, b: kurbo::Rect| [a.x0 - b.x0, a.y0 - b.y0, a.x1 - b.x1, a.y1 - b.y1].iter().all(|d| d.abs() < 2.0);
                    let right = matches!(moves[..], [(r, x, y)] if near(r, all) && (x - from.0).abs() < 2.0 && (y - from.1).abs() < 2.0);
                    if !right {
                        let told: Vec<_> = moves.iter().map(|(r, x, y)| format!("{:.0} x {:.0} from {x:.0}, {y:.0}", r.width(), r.height())).collect();
                        faults.push(format!("{what}: {} instead of {:.0} x {:.0} from {:.0}, {:.0}", if told.is_empty() { "nothing slides".into() } else { told.join(" and ") }, all.width(), all.height(), from.0, from.1));
                    }
                    let area = kurbo::Rect::new(0.0, 0.0, w / z, h / z).intersect(all.union(place(&format!("[data-dock=\"{dock}\"]"))).inflate(60.0, 0.0));
                    crate::check::film(app, view, area, 0.4, &format!("{dir}/film-{w:.0}-{tab}-{name}"));
                };
                let seen_of = |r: kurbo::Rect| r.intersect(kurbo::Rect::new(0.0, 0.0, w / crate::window::ZOOM, h / crate::window::ZOOM));
                let go = |name: &str| {
                    click(view, &button(name));
                    view.refresh();
                };
                let dockside = format!("[data-dock=\"{dock}\"]");
                for (i, a) in names.iter().enumerate() {
                    // From a closed one, where it can be closed.
                    if !open(a) {
                        go(a);
                        wait(app, 0.35);
                    }
                    go(a);
                    wait(app, 0.35);
                    if !open(a) {
                        go(a);
                        let all = place(&dockside);
                        // The blind test's results are there only after a test.
                        if all.width() < 1.0 {
                            continue;
                        }
                        look(&format!("opened-{a}"), &format!("{a} opened"), if dock == "side" { (-all.width(), 0.0) } else { (0.0, all.height()) }, seen_of(all));
                    }
                    for (j, b) in names.iter().enumerate().filter(|(j, _)| *j != i) {
                        if !open(a) {
                            go(a);
                            wait(app, 0.35);
                        }
                        go(b);
                        let all = place(&format!("{dockside} > .drawer-body > [data-drawer-panel=\"{b}\"]"));
                        look(&format!("{a}-{b}"), &format!("{a} to {b}"), (if j > i { 30.0 } else { -30.0 }, 0.0), seen_of(all));
                    }
                }
                if seen > 0 {
                    check(faults.is_empty(), format!("{w:.0} wide, {tab}, {dock}: {}: {seen} ways, {} wrong{}{}", names.join(", "), faults.len(), if faults.is_empty() { "" } else { ":\n       " }, faults.join("\n       ")));
                }
            }
        }
        click(view, "#uiTabBtn-analyze");
        wait(app, 0.3);
    }
    // As it was: the last one was the room, and what comes next opens that.
    click(view, "[data-drawer=files]");
    window.setContentSize(old);
    wait(app, 0.6);
}

pub fn sweep(app: &NSApplication, view: &PageView, dir: &str, check: &dyn Fn(bool, String)) {
    let Some(window) = view.window() else { return };
    let old = (view.bounds().size.width, view.bounds().size.height);
    crate::logic::catch_saved();
    // With rooms and listeners, if they are here.
    let data = format!("{}/target/ash-data/8e36665b24880e4abd73f6dd924f1d839a2aab0e/data", crate::check::project());
    if std::path::Path::new(&data).exists() {
        page(view, || webish::net::set_network(move |url| crate::check::local(&data, url)));
    }
    let (mut faults, mut slow, mut seen, mut looks) = (Faults::default(), Vec::new(), 0, 0);
    // Rooms, listeners and filters are read from files once.
    let (first, longest) = timed(app, view, || click(view, "[data-drawer=room]"), 2.0);
    println!("     the Room drawer for the first time, with its files: {first:.1} ms, then {longest:.1}");
    click(view, "[data-drawer=files]");
    wait(app, 0.4);
    // The speakers alone: `SIZE=9`.
    let only: Option<usize> = std::env::var("SIZE").ok().and_then(|s| s.parse().ok());
    for (i, (w, h)) in SIZES.into_iter().enumerate().filter(|(i, _)| only.is_none_or(|o| o == *i)) {
        window.setContentSize(CGSize { width: w, height: h });
        wait(app, 0.8);
        for theme in ["dark", "light"] {
            click(view, &format!("#settingsPanel [data-set=theme][data-value={theme}]"));
            wait(app, 0.5);
            for (tab, steps) in PLACES {
                for step in steps {
                    let place = format!("{w:.0}x{h:.0} {theme} {tab} {step}");
                    let there = step.is_empty() || page(view, || document().call("querySelector", &[(*step).into()]).is_ok_and(|e| e.is_truthy() && rect(&e).width() > 0.0));
                    if !there {
                        continue;
                    }
                    let what = if step.is_empty() { format!("#uiTabBtn-{tab}") } else { step.to_string() };
                    let (first, longest) = timed(app, view, || click(view, &what), 0.35);
                    slow.push((first.max(longest), format!("{place}: {first:.1} ms to answer, then {longest:.1} at most")));
                    calm(app, view);
                    let root = front(view);
                    faults.look(view, root, &place);
                    seen += 1;
                    // The pictures take a second each: every one at the usual size, some at the others.
                    if i == 0 || seen % 5 == 0 {
                        looks += 1;
                        let bad = std::cell::Cell::new(None);
                        as_new(app, view, dir, &place, true, &|ok, t| if !ok { bad.set(Some(t)) });
                        if let Some(t) = bad.take() {
                            faults.add(format!("drawn wrongly: {t}"), &place);
                        }
                    }
                    let file = place.replace(|c: char| !c.is_alphanumeric(), "-");
                    shot(view, &format!("{dir}/{file}.png"));
                    // Closed again.
                    match root {
                        "#settingsSection" => click(view, "#settingsClose"),
                        "body" => {}
                        _ => click(view, step),
                    }
                    wait(app, 0.1);
                }
            }
            click(view, "#uiTabBtn-analyze");
        }
    }
    // The speakers on the stage are chosen by a click on their names, as on themselves.
    if only.is_none_or(|o| o == 0 || o == 9) {
        window.setContentSize(CGSize { width: old.0, height: old.1 });
        click(view, "#uiTabBtn-spatial");
        wait(app, 0.6);
        for name in ["TBR", "SL", "C", "FL"] {
            // Where it is drawn: moved there from the stage's corner.
            let p = page(view, || {
                let (stage, moved) = (rect(&id("spatialSpeakerStage")), id(&format!("spatialSpk-{name}")).get("style").get("transform").text());
                let mut n = moved.trim_start_matches("translate(").split(['p', ',', ')']).filter_map(|x| x.trim_start_matches("x").trim().parse::<f64>().ok());
                kurbo::Point::new(stage.x0 + n.next().unwrap_or(0.0), stage.y0 + n.next().unwrap_or(0.0))
            });
            for kind in [E::MouseMoved, E::LeftMouseDown, E::LeftMouseUp] {
                real(view, kind, (p.x, p.y));
            }
            wait(app, 0.2);
            let now = page(view, || id("spatialSelSpk").get("textContent").text());
            if now != name {
                faults.add(format!("a click on {name} chooses {now}"), &format!("the stage at {:.0}, {:.0}", p.x, p.y));
            }
        }
        click(view, "#uiTabBtn-analyze");
    }
    click(view, "#settingsPanel [data-set=theme][data-value=system]");
    window.setContentSize(CGSize { width: old.0, height: old.1 });
    wait(app, 0.5);
    slow.sort_by(|a, b| b.0.total_cmp(&a.0));
    slow.iter().take(12).for_each(|s| println!("     {}", s.1));
    check(slow.first().is_none_or(|s| s.0 < 50.0), format!("the slowest of {seen} answers took {:.1} ms", slow.first().map_or(0.0, |s| s.0)));
    println!("     {seen} states looked at, {looks} of them compared with a new drawing");
    faults.tell(check);
}

/// Numbers by chance that are the same again with the same seed.
struct Chance(u64);

impl Chance {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn part(&mut self) -> f64 {
        (self.next() % 10000) as f64 / 10000.0
    }
}

pub fn chance(app: &NSApplication, view: &PageView, dir: &str, other: &mac_core::simulated::Simulated, check: &dyn Fn(bool, String)) {
    let Some(window) = view.window() else { return };
    let number = |name: &str, usual: u64| std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(usual);
    let (seed, rounds) = (number("SEED", 1), number("ROUNDS", 400) as usize);
    let mut dice = Chance(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    crate::logic::catch_saved();
    other.plays.store(true, std::sync::atomic::Ordering::Relaxed);
    other.lively.store(true, std::sync::atomic::Ordering::Relaxed);
    let (mut faults, mut times, mut done) = (Faults::default(), Vec::new(), Vec::<String>::new());
    let mut held = std::collections::BTreeSet::new();
    for round in 0..rounds {
        let root = front(view);
        let all = controls(view, root);
        let kind = dice.below(100);
        let begun = Instant::now();
        crate::window::LONGEST.set(0.0);
        let what = if kind < 62 && !all.is_empty() {
            let c = &all[dice.below(all.len())];
            held.insert(c.name.clone());
            let p = c.seen.center();
            match (c.tag.as_str(), c.kind.as_str()) {
                ("select", _) => {
                    // macOS's own menu is not opened by a check: a choice from it.
                    let pick = dice.next();
                    page(view, || {
                        let e = list(&document(), "select").into_iter().find(|e| webish::dom::node_number(e) == c.node).unwrap_or_default();
                        let options = list(&e, "option");
                        if let Some(o) = options.get(pick as usize % options.len().max(1)) {
                            e.set("value", o.get("value"));
                            let _ = e.call("dispatchEvent", &[event("change", true)]);
                        }
                    });
                    view.run();
                }
                ("input", "range") => {
                    let to = (c.seen.x0 + c.seen.width() * dice.part(), p.y);
                    real(view, E::MouseMoved, (p.x, p.y));
                    real(view, E::LeftMouseDown, (p.x, p.y));
                    for i in 1..=6 {
                        real(view, E::LeftMouseDragged, (p.x + (to.0 - p.x) * i as f64 / 6.0, p.y));
                        wait(app, 0.012);
                    }
                    real(view, E::LeftMouseUp, to);
                }
                _ => {
                    real(view, E::MouseMoved, (p.x, p.y));
                    real(view, E::LeftMouseDown, (p.x, p.y));
                    real(view, E::LeftMouseUp, (p.x, p.y));
                }
            }
            format!("{} {}", c.tag, c.name)
        } else if kind < 78 {
            let (w, h) = (view.bounds().size.width / crate::window::ZOOM, view.bounds().size.height / crate::window::ZOOM);
            let (x, y) = (w * dice.part(), h * dice.part());
            let way = if dice.below(3) == 0 { 1.0 } else { -1.0 };
            for _ in 0..10 {
                wheel(view, x, y, way * 60.0);
                wait(app, 0.01);
            }
            format!("wheel at {x:.0}, {y:.0}")
        } else if kind < 88 {
            let r = page(view, || rect(&id("frCanvas")));
            if r.width() > 50.0 && root == "body" {
                let at = |d: &mut Chance| (r.x0 + 40.0 + (r.width() - 80.0) * d.part(), r.y0 + 40.0 + (r.height() - 80.0) * d.part());
                let (a, b) = (at(&mut dice), at(&mut dice));
                real(view, E::MouseMoved, a);
                real(view, E::LeftMouseDown, a);
                for i in 1..=12 {
                    let t = i as f64 / 12.0;
                    real(view, E::LeftMouseDragged, (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
                    wait(app, 0.01);
                }
                real(view, E::LeftMouseUp, b);
            }
            "drag on the graph".into()
        } else if kind < 93 {
            let key = ["Escape", "Tab", "z"][dice.below(3)];
            page(view, || {
                let e = event("keydown", true);
                e.set("key", key);
                let _ = document().call("dispatchEvent", &[e]);
            });
            view.run();
            format!("key {key}")
        } else if kind < 97 {
            let (w, h) = SIZES[dice.below(SIZES.len())];
            window.setContentSize(CGSize { width: w, height: h });
            format!("size {w}x{h}")
        } else {
            let tab = PLACES[dice.below(4)].0;
            click(view, &format!("#uiTabBtn-{tab}"));
            format!("page {tab}")
        };
        wait(app, 0.05 + 0.1 * dice.part());
        times.push((crate::window::LONGEST.get() * 1e3, format!("{round}: {what}")));
        let _ = begun;
        done.push(what.clone());
        if let Some(m) = moved(view) {
            if faults.0.keys().all(|k| *k != m) {
                shot(view, &format!("{dir}/moved-{seed}-{round}.png"));
            }
            faults.add(m, &format!("round {round}: {what}, after {}", done[done.len().saturating_sub(4)..].join("; ")));
        }
        if round % 10 == 9 {
            calm(app, view);
            wait(app, 0.3);
            let size = view.bounds().size;
            let place = format!("round {round} at {}x{}, after {}", size.width, size.height, done[done.len().saturating_sub(4)..].join("; "));
            let known = faults.0.len();
            faults.look(view, front(view), &place);
            if faults.0.len() > known {
                shot(view, &format!("{dir}/fault-{seed}-{round}.png"));
            }
            let bad = std::cell::Cell::new(None);
            // The Live page is full of numbers that run.
            // Without pictures it shows what the app itself needs: each of them is 20 MB, several times.
            let bare = std::env::var_os("MYBRIR_NO_PICTURES").is_some();
            if bare && round % 50 == 49 {
                let at_work = crate::check::usage().1;
                wait(app, 5.0);
                println!("     round {round}: {at_work:.1} MB at work, {:.1} MB after 5 s", crate::check::usage().1);
            }
            if !bare && page(view, || rect(&id("liveRoutingPanel"))).width() < 1.0 {
                as_new(app, view, dir, &format!("seed{seed}-{round}"), false, &|ok, t| if !ok { bad.set(Some(t)) });
            }
            // A full screen of another app, or the desktops on their way.
            if let Some(t) = bad.take().filter(|t| !t.starts_with("no picture")) {
                faults.add(format!("drawn wrongly: {t}"), &place);
            }
        }
    }
    times.sort_by(|a, b| b.0.total_cmp(&a.0));
    times.iter().take(10).for_each(|t| println!("     {:.1} ms: {}", t.0, t.1));
    let under = |ms: f64| 100.0 * times.iter().filter(|t| t.0 < ms).count() as f64 / times.len().max(1) as f64;
    println!("     seed {seed}: {rounds} rounds, {} different controls used; longest frame below 16.7 ms in {:.1}% of them, below 33 in {:.1}%", held.len(), under(16.7), under(33.4));
    faults.tell(check);
}
