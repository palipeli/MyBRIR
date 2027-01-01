//! What comes into view with a movement: drawers, pages, menus, dialogs. The window does the moving (`mac-app/src/motion.rs`) with
//! the pictures it has anyway; here is only said, after a layout, what is another one than before, where, and where it comes from.

use std::cell::RefCell;

use crate::{args, js::*};

/// In page pixels: left, top, right, bottom; and how far off its place it begins.
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub area: [f64; 4],
    pub from: (f64, f64),
}

/// What happened since the last layout. `layout`: the page is arranged in another way, as at a narrower width. `quick`: only a menu came or went.
#[derive(Default, Debug)]
pub struct Moves {
    pub list: Vec<Move>,
    pub layout: bool,
    pub quick: bool,
}

#[derive(Clone, PartialEq, Default)]
struct Seen {
    /// The page; each drawer's panel, and how deep one is in it; menus and dialogs; the part of the settings.
    shown: [Option<usize>; 7],
    wide: usize,
}

const TABS: [&str; 4] = ["analyze", "live", "spatial", "mushra"];
const MENUS: [&str; 3] = ["displayPopover", "sumPopover", "effetunePopover"];
const DIALOGS: [(&str, &str); 3] = [("settingsSection", "settingsPanel"), ("dataAsk", "dataAskPanel"), ("pasteModal", "pasteModal")];
const SETTINGS: [&str; 5] = ["settingsLook", "settingsSound", "settingsData", "settingsBackup", "settingsAbout"];
/// Widths at which the styles arrange the page anew.
const WIDTHS: [f64; 5] = [740.0, 1024.0, 1197.0, 1400.0, 1560.0];

thread_local!(static LAST: RefCell<Option<Seen>> = const { RefCell::new(None) });

fn place(el: &J) -> [f64; 4] {
    let r = el.call("getBoundingClientRect", &[]);
    [r.get("left").num(), r.get("top").num(), r.get("right").num(), r.get("bottom").num()]
}

fn visible(el: &J) -> bool {
    el.some() && place(el)[2] - place(el)[0] > 1.0
}

/// Switched off by itself: asked for each layout, so without places.
fn off(el: &J) -> bool {
    !el.some() || el.bool("hidden") || el.get("classList").call("contains", args!["hidden"]).truthy()
}

/// The elements are there from the start and stay.
struct Parts {
    tabs: Vec<J>,
    /// The panels of each drawer as the page has them, which is the order of their buttons. They were named here up to 0.4.0b, and the headphones were not:
    /// that drawer counted as closed.
    panels: Vec<J>,
    below: Vec<J>,
    /// The one that one can go deeper in.
    room: Option<usize>,
    back: J,
    menus: Vec<J>,
    dialogs: Vec<J>,
    settings: Vec<J>,
    drawers: [J; 2],
}

thread_local!(static PARTS: std::cell::OnceCell<Parts> = const { std::cell::OnceCell::new() });

fn panels(drawer: &str) -> Vec<J> {
    doc().all(&format!("#{drawer} > .drawer-body > [data-drawer-panel]"))
}

impl Parts {
    fn new() -> Parts {
        let ids = |l: &[&str]| l.iter().map(|n| id(n)).collect::<Vec<_>>();
        let side = panels("sideDrawer");
        Parts {
            tabs: TABS.iter().map(|n| doc().find(&format!("[data-ui-tab-panel=\"{n}\"]"))).collect(),
            room: side.iter().position(|p| p.at("dataset.drawerPanel").text() == "room"),
            panels: side,
            below: panels("bottomDrawer"),
            back: id("roomBack"),
            menus: ids(&MENUS),
            dialogs: ids(&DIALOGS.map(|d| d.0)),
            settings: ids(&SETTINGS),
            drawers: [id("sideDrawer"), id("bottomDrawer")],
        }
    }

    fn seen(&self) -> Seen {
        let open = |l: &[J]| l.iter().position(|e| !off(e));
        let within = |drawer: &J, l: &[J]| if off(drawer) { None } else { open(l) };
        let side = within(&self.drawers[0], &self.panels);
        let dialog = open(&self.dialogs);
        Seen {
            shown: [
                open(&self.tabs),
                side,
                // A place has to tell here: it goes with what is around it.
                if side.is_some() && side == self.room && visible(&self.back) { Some(0) } else { None },
                within(&self.drawers[1], &self.below),
                open(&self.menus),
                dialog,
                if dialog == Some(0) { open(&self.settings) } else { None },
            ],
            wide: WIDTHS.iter().filter(|w| win().get("innerWidth").num() >= **w).count(),
        }
    }
}

fn parts<T>(f: impl FnOnce(&Parts) -> T) -> T {
    PARTS.with(|p| f(p.get_or_init(Parts::new)))
}

/// Call it after a layout, inside of `webish::dom::enter`.
pub fn moves() -> Moves {
    let now = parts(Parts::seen);
    let Some(was) = LAST.replace(Some(now.clone())).filter(|w| *w != now) else { return Moves::default() };
    let (mut list, [tab, side, deep, below, menu, dialog, part]) = (Vec::new(), now.shown);
    let changed = |i: usize| now.shown[i] != was.shown[i];
    let mut add = |el: J, from: (f64, f64)| {
        let area = place(&el);
        if area[2] - area[0] > 1.0 && area[3] - area[1] > 1.0 {
            list.push(Move { area, from });
        }
    };
    /// From the side on which the new one lies in the row of its switch.
    fn along(to: Option<usize>, was: Option<usize>, by: f64) -> f64 {
        if to > was { by } else { -by }
    }
    if let (true, Some(i)) = (changed(0), tab) {
        add(doc().find(&format!("[data-ui-tab-panel=\"{}\"]", TABS[i])), (0.0, along(tab, was.shown[0], 26.0)));
    }
    let drawer = |name: &str| doc().find(&format!("#{name} > .drawer-body"));
    // Another page has other drawers: they come with it.
    if let (true, Some(i), Some(_)) = (changed(1), side, Some(())) {
        if was.shown[1].is_none() {
            let r = place(&id("sideDrawer"));
            add(id("sideDrawer"), (r[0] - r[2], 0.0));
        } else if !changed(0) {
            add(parts(|p| p.panels[i].clone()), (along(side, was.shown[1], 30.0), 0.0));
        }
    } else if changed(2) {
        add(drawer("sideDrawer"), (if deep.is_some() { 30.0 } else { -30.0 }, 0.0));
    }
    if let (true, Some(i)) = (changed(3), below) {
        if was.shown[3].is_none() && !changed(0) {
            let r = place(&id("bottomDrawer"));
            add(id("bottomDrawer"), (0.0, r[3] - r[1]));
        } else if !changed(0) {
            add(parts(|p| p.below[i].clone()), (along(below, was.shown[3], 30.0), 0.0));
        }
    }
    if let (true, Some(i)) = (changed(4), menu) {
        add(id(MENUS[i]), (0.0, -14.0));
    }
    if let (true, Some(i)) = (changed(5), dialog) {
        add(id(DIALOGS[i].1), (0.0, 22.0));
    } else if let (true, Some(_)) = (changed(6), part) {
        add(doc().find("#settingsPanel > .set-body"), (along(part, was.shown[6], 30.0), 0.0));
    }
    let quick = now.wide == was.wide && (0..now.shown.len()).all(|i| i == 4 || now.shown[i] == was.shown[i]);
    Moves { list, layout: true, quick }
}
