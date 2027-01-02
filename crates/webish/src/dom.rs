//! Elements and events, on the document that `blitz-dom` keeps. The window lends the document with
//! `enter`; only inside of that the page logic may run.

use std::{cell::{Cell, RefCell}, collections::HashMap, ptr::NonNull, rc::Rc, time::Instant};

use blitz_dom::{BaseDocument, LocalName, NodeData, QualName};
use blitz_traits::{events::*, node_id::NodeId};

use crate::{object::{keys, method}, promise, value::{error, Host, JsValue, Kind}};

type R = Result<JsValue, JsValue>;
pub type Id = NodeId;

#[derive(Clone)]
struct Listener {
    kind: Rc<str>,
    f: JsValue,
    capture: bool,
    once: bool,
}

/// Who listens: an element, the document or the window.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Who {
    Node(NodeId),
    Document,
    Window,
}

#[derive(Default)]
struct World {
    doc: Cell<Option<NonNull<BaseDocument>>>,
    /// One value for each element that was asked for, so that properties stay with it.
    nodes: RefCell<HashMap<NodeId, JsValue>>,
    listeners: RefCell<HashMap<Who, Vec<Listener>>>,
    /// The chosen entry of a `select`, once it was set.
    chosen: RefCell<HashMap<NodeId, Option<NodeId>>>,
}

thread_local! {
    static WORLD: World = World::default();
    static WINDOW: JsValue = JsValue::host(Window);
    static DOCUMENT: JsValue = JsValue::host(Document);
}

// ---------------- watching for changes ----------------

struct Watch {
    of: JsValue,
    to: NodeId,
    f: JsValue,
    below: bool,
    children: bool,
    texts: bool,
    /// `None`: no attributes. Empty: all.
    attributes: Option<Vec<String>>,
}
thread_local! {
    static WATCHES: RefCell<Vec<Watch>> = const { RefCell::new(Vec::new()) };
    static CHANGED: RefCell<Vec<(JsValue, JsValue, JsValue)>> = const { RefCell::new(Vec::new()) };
}

/// `kind` as in a browser's record: `attributes`, `childList` or `characterData`.
fn changed(id: NodeId, kind: &'static str, attribute: &str) {
    crate::canvas::back_in_place();
    if WATCHES.with_borrow(Vec::is_empty) {
        return;
    }
    let chain: Vec<NodeId> = std::iter::successors(Some(id), |i| parent(*i)).collect();
    let hit: Vec<(JsValue, JsValue)> = WATCHES.with_borrow(|l| {
        l.iter().filter(|w| (w.to == id || (w.below && chain.contains(&w.to))) && match kind {
            "childList" => w.children,
            "characterData" => w.texts,
            _ => w.attributes.as_ref().is_some_and(|a| a.is_empty() || a.iter().any(|x| x == attribute)),
        }).map(|w| (w.of.clone(), w.f.clone())).collect()
    });
    for (of, f) in hit {
        let record = JsValue::new(Kind::Plain);
        record.set("type", kind);
        record.set("target", element(id));
        record.set("attributeName", attribute);
        // All that happens in one go is told at once.
        if CHANGED.with_borrow_mut(|c| {
            c.push((of, f, record));
            c.len() == 1
        }) {
            promise::spawn_local(async {
                let mut list = CHANGED.take();
                while !list.is_empty() {
                    let (of, f) = (list[0].0.clone(), list[0].1.clone());
                    let (mine, rest): (Vec<_>, Vec<_>) = list.into_iter().partition(|x| x.0 == of);
                    list = rest;
                    let records = JsValue::array(mine.into_iter().map(|x| x.2).collect());
                    if let Err(e) = f.apply(&of, &[records, of.clone()]) {
                        eprintln!("observer: {}", e.text());
                    }
                }
            });
        }
    }
}

pub fn watch(of: &JsValue, f: &JsValue, to: &JsValue, how: &JsValue) {
    let Some(node) = node_of(to) else { return };
    let filter = how.get("attributeFilter");
    let names = crate::object::items(&filter).iter().map(JsValue::text).collect();
    let watch = Watch {
        of: of.clone(), to: node, f: f.clone(), below: how.get("subtree").is_truthy(), children: how.get("childList").is_truthy(), texts: how.get("characterData").is_truthy(),
        attributes: (how.get("attributes").is_truthy() || !filter.is_undefined()).then_some(names),
    };
    WATCHES.with_borrow_mut(|l| l.push(watch));
}

pub fn unwatch(of: &JsValue) {
    let gone: Vec<Watch> = WATCHES.with_borrow_mut(|l| {
        let (gone, stay) = std::mem::take(l).into_iter().partition(|w| w.of == *of);
        *l = stay;
        gone
    });
    drop(gone);
}

struct SizeWatch {
    of: JsValue,
    to: NodeId,
    f: JsValue,
    last: (f64, f64),
}
thread_local!(static SIZES: RefCell<Vec<SizeWatch>> = const { RefCell::new(Vec::new()) });

pub fn watch_size(of: &JsValue, f: &JsValue, to: &JsValue) {
    if let Some(node) = node_of(to) {
        SIZES.with_borrow_mut(|l| l.push(SizeWatch { of: of.clone(), to: node, f: f.clone(), last: (-1.0, -1.0) }));
    }
}
pub fn unwatch_size(of: &JsValue) {
    let gone = SIZES.with_borrow_mut(|l| l.extract_if(.., |w| w.of == *of).collect::<Vec<_>>());
    drop(gone);
}

/// After a layout: tells who watches a size that is another one now. True if anybody was told.
pub fn tell_sizes() -> bool {
    let list: Vec<(NodeId, (f64, f64))> = SIZES.with_borrow(|l| l.iter().map(|w| (w.to, w.last)).collect());
    let mut told = false;
    for (i, (node, last)) in list.into_iter().enumerate() {
        let size = with(|d| d.get_node(node).map(|n| {
            let l = n.final_layout();
            (l.content_box_width() as f64, l.content_box_height() as f64)
        })).flatten().unwrap_or_default();
        if size == last {
            continue;
        }
        let Some((of, f)) = SIZES.with_borrow_mut(|l| l.get_mut(i).filter(|w| w.to == node).map(|w| {
            w.last = size;
            (w.of.clone(), w.f.clone())
        })) else { continue };
        let (entry, rect) = (JsValue::new(Kind::Plain), JsValue::new(Kind::Plain));
        rect.set("width", size.0);
        rect.set("height", size.1);
        entry.set("target", element(node));
        entry.set("contentRect", rect);
        told = true;
        if let Err(e) = f.apply(&of, &[JsValue::array(vec![entry]), of.clone()]) {
            eprintln!("size: {}", e.text());
        }
    }
    told
}

/// Lends the document to everything that runs in `f`.
pub fn enter<T>(doc: &mut BaseDocument, f: impl FnOnce() -> T) -> T {
    struct Back(Option<NonNull<BaseDocument>>);
    impl Drop for Back {
        fn drop(&mut self) {
            WORLD.with(|w| w.doc.set(self.0));
        }
    }
    let _back = Back(WORLD.with(|w| w.doc.replace(Some(NonNull::from(doc)))));
    f()
}

/// The document for one step. `f` must not call the page logic.
pub fn with<T>(f: impl FnOnce(&mut BaseDocument) -> T) -> Option<T> {
    WORLD.with(|w| {
        // Taken out while in use, so that there is never a second one.
        let mut doc = w.doc.take()?;
        // SAFETY: `enter` holds the only borrow for as long as the pointer is set, on this thread.
        let out = f(unsafe { doc.as_mut() });
        w.doc.set(Some(doc));
        Some(out)
    })
}

thread_local! {
    static TOUCHED: Cell<bool> = const { Cell::new(false) };
    /// Goes up with each change of the document by the page's logic.
    static CHANGES: Cell<u64> = const { Cell::new(0) };
}

/// The page looks different now, or may.
pub fn touch() {
    TOUCHED.set(true);
    CHANGES.set(CHANGES.get() + 1);
}

/// Only what is drawn on a canvas is another one.
pub fn drawn() {
    TOUCHED.set(true);
}
pub fn take_touched() -> bool {
    TOUCHED.take()
}

/// Changes the document.
fn edit<T>(f: impl FnOnce(&mut blitz_dom::DocumentMutator) -> T) -> Option<T> {
    touch();
    with(|d| f(&mut d.mutate()))
}

pub fn window() -> JsValue {
    WINDOW.with(JsValue::clone)
}

pub fn document() -> JsValue {
    DOCUMENT.with(JsValue::clone)
}

pub fn element(id: NodeId) -> JsValue {
    WORLD.with(|w| w.nodes.borrow_mut().entry(id).or_insert_with(|| JsValue::host(Element(id))).clone())
}

fn maybe(id: Option<NodeId>) -> JsValue {
    id.map_or(JsValue::Null, element)
}

/// An element's number, for checks that compare it with what lies at a place.
pub fn number_of(id: NodeId) -> f64 {
    id.as_u64() as f64
}

pub fn node_number(v: &JsValue) -> f64 {
    node_of(v).map_or(-1.0, number_of)
}

pub fn node_of(v: &JsValue) -> Option<NodeId> {
    v.host_ref::<Element>().map(|e| e.0)
}

fn name(s: &str) -> QualName {
    QualName::new(None, blitz_dom::ns!(), s.into())
}

fn arg(a: &[JsValue], i: usize) -> JsValue {
    a.get(i).cloned().unwrap_or_default()
}

pub fn attr(id: NodeId, key: &str) -> Option<String> {
    with(|d| d.get_node(id)?.attr(LocalName::from(key)).map(String::from)).flatten()
}

/// Styles by `:has(> [aria-selected])` and `:has(> [hidden])` belong to the parent, which the layout
/// library does not look at again by itself.
fn restyle_around(id: NodeId, key: &str) {
    // A drawer asks for what is hidden deep in it.
    let drawer = if key == "hidden" && attr(id, "data-room-panel").is_some() { closest(id, "aside") } else { None };
    if let ("aria-selected" | "aria-expanded" | "hidden", Some(p)) = (key, drawer.or_else(|| parent(id))) {
        with(|d| {
            if let Some(n) = d.get_node_mut(p) {
                n.set_restyle_hint(blitz_dom::RestyleHint::restyle_subtree());
            }
        });
    }
}

thread_local! {
    /// What `innerHTML` has replaced. An event may be on its way through it: it is freed before the next frame.
    static REPLACED: RefCell<Vec<NodeId>> = const { RefCell::new(Vec::new()) };
    /// Taken out of the page in another way, or made and not put in yet: each is the first of what may be needed no longer.
    static LOOSE: RefCell<Vec<NodeId>> = const { RefCell::new(Vec::new()) };
    /// How many of them were still held at the last look, and when that was.
    static LOOKED: Cell<(usize, Option<Instant>)> = const { Cell::new((0, None)) };
}

/// Frees what was replaced and has not been put in again. Never while an event is handled.
pub fn free_replaced() {
    let list = REPLACED.take();
    if !list.is_empty() {
        let mut gone = Vec::new();
        with(|d| {
            let mut m = d.mutate();
            list.into_iter().for_each(|id| m.remove_node_if_unparented_with(id, &mut |n| gone.push(n)));
        });
        forget(&gone);
    }
}

/// Frees what was taken out of the page if nobody holds any of it, as a browser does in the end: a list that is emptied and filled again
/// left all its rows behind, 5,000 elements after some minutes of use. Never while an event is handled. It looks once a second at most.
pub fn collect() {
    let ((held, at), n) = (LOOKED.get(), LOOSE.with_borrow(Vec::len));
    if n <= held || n < held + 500 && at.is_some_and(|t| t.elapsed().as_millis() < 1000) {
        return;
    }
    let mut list = LOOSE.take();
    list.sort_unstable_by_key(|id| id.as_u64());
    list.dedup();
    // Put in again, or freed with something else.
    list.retain(|id| there(*id) && parent(*id).is_none());
    let wanted = |id: NodeId| WORLD.with(|w| matches!(w.nodes.borrow().get(&id), Some(JsValue::Obj(o)) if Rc::strong_count(o) > 1));
    let (free, stay): (Vec<_>, Vec<_>) = list.into_iter().partition(|id| !within(*id).into_iter().any(wanted));
    LOOKED.set((stay.len(), Some(Instant::now())));
    LOOSE.with_borrow_mut(|l| l.extend(stay));
    let mut gone = Vec::new();
    with(|d| {
        let mut m = d.mutate();
        free.into_iter().for_each(|id| m.remove_node_if_unparented_with(id, &mut |n| gone.push(n)));
    });
    forget(&gone);
}

/// An element with all that is in it.
fn within(id: NodeId) -> Vec<NodeId> {
    with(|d| {
        let (mut all, mut at) = (vec![id], 0);
        while at < all.len() {
            all.extend(d.get_node(all[at]).into_iter().flat_map(|n| n.children.iter().copied()));
            at += 1;
        }
        all
    }).unwrap_or_default()
}

/// What was known of elements that are freed now.
fn forget(gone: &[NodeId]) {
    // Dropped after the borrows: a listener may own others.
    let kept: Vec<(Option<JsValue>, Option<Vec<Listener>>)> = WORLD.with(|w| gone.iter().map(|id| {
        w.chosen.borrow_mut().remove(id);
        (w.nodes.borrow_mut().remove(id), w.listeners.borrow_mut().remove(&Who::Node(*id)))
    }).collect());
    drop(kept);
}

/// For checks: what was taken out and is still held, each with how many elements and texts are in it.
pub fn held() -> Vec<(String, usize)> {
    let list = LOOSE.with_borrow(Clone::clone);
    list.into_iter().filter(|id| there(*id) && parent(*id).is_none()).map(|id| (format!("{} {} {}", tag(id), attr(id, "id").unwrap_or_default(), attr(id, "class").unwrap_or_default()), within(id).len())).collect()
}

/// Whether this element still exists. One that `innerHTML` has replaced does not, while the page may still hold it: in a
/// browser it lives on unseen, here all that is done to it does nothing.
fn there(id: NodeId) -> bool {
    with(|d| d.get_node(id).is_some()) == Some(true)
}

pub fn set_attr(id: NodeId, key: &str, value: &str) {
    if there(id) && attr(id, key).as_deref() != Some(value) {
        edit(|d| d.set_attribute(id, name(key), value));
        restyle_around(id, key);
        changed(id, "attributes", key);
    }
}

pub fn clear_attr(id: NodeId, key: &str) {
    if attr(id, key).is_some() {
        edit(|d| d.clear_attribute(id, name(key)));
        restyle_around(id, key);
        changed(id, "attributes", key);
    }
}

fn tag(id: NodeId) -> String {
    with(|d| d.get_node(id).and_then(|n| n.element_data()).map(|e| e.name.local.to_string())).flatten().unwrap_or_default()
}

fn text_of(d: &BaseDocument, id: NodeId) -> String {
    match d.get_node(id).map(|n| (&n.data, &n.children)) {
        Some((NodeData::Text(t), _)) => t.content.to_string(),
        Some((_, children)) => children.iter().map(|c| text_of(d, *c)).collect(),
        None => String::new(),
    }
}

fn children(id: NodeId, elements: bool) -> Vec<NodeId> {
    with(|d| {
        let list = d.get_node(id).map(|n| n.children.to_vec()).unwrap_or_default();
        list.into_iter().filter(|c| !elements || d.get_node(*c).is_some_and(|n| n.is_element())).collect()
    })
    .unwrap_or_default()
}

fn parent(id: NodeId) -> Option<NodeId> {
    with(|d| d.get_node(id)?.parent).flatten()
}

fn all(scope: Option<NodeId>, selector: &str) -> Vec<NodeId> {
    with(|d| {
        let scope = scope.unwrap_or(d.root_node().id);
        // What was asked may be gone by now: `blitz-dom` would end the app.
        d.get_node(scope)?;
        Some(d.query_selector_all_in(scope, selector).map(|l| l.to_vec()).unwrap_or_default())
    })
    .flatten()
    .unwrap_or_default()
}

fn closest(id: NodeId, selector: &str) -> Option<NodeId> {
    with(|d| {
        d.get_node(id)?;
        d.closest(id, selector).ok().flatten()
    })
    .flatten()
}

fn first(scope: Option<NodeId>, selector: &str) -> Option<NodeId> {
    with(|d| {
        let scope = scope.unwrap_or(d.root_node().id);
        d.get_node(scope)?;
        d.query_selector_in(scope, selector).ok().flatten()
    })
    .flatten()
}

fn make(kind: &str) -> NodeId {
    let svg = matches!(kind, "svg" | "path" | "g" | "circle" | "line" | "rect" | "text");
    with(|d| {
        let space = if svg { blitz_dom::ns!(svg) } else { blitz_dom::ns!(html) };
        d.mutate().create_element(QualName::new(None, space, kind.into()), Vec::new())
    })
    .map(loose)
    .expect("outside of the window's `enter`")
}

/// It is in no page yet, or no longer.
fn loose(id: NodeId) -> NodeId {
    LOOSE.with_borrow_mut(|l| l.push(id));
    id
}

fn make_text(text: &str) -> NodeId {
    edit(|d| d.create_text_node(text)).map(loose).expect("outside of the window's `enter`")
}

/// Elements and texts to put in.
fn given(a: &[JsValue]) -> Vec<NodeId> {
    a.iter().flat_map(|v| match node_of(v) {
        Some(n) if tag(n) == FRAGMENT => children(n, false),
        Some(n) => if there(n) { vec![n] } else { vec![] },
        None => vec![make_text(&v.text())],
    }).collect()
}

const FRAGMENT: &str = "x-fragment";

fn detach(ids: &[NodeId]) {
    for id in ids {
        if let Some(p) = parent(*id) {
            crate::canvas::taken_out(&element(*id));
            edit(|d| d.remove_node(*id));
            loose(*id);
            changed(p, "childList", "");
        }
    }
}

fn append(to: NodeId, ids: &[NodeId]) {
    detach(ids);
    edit(|d| d.append_children(to, ids));
    if !ids.is_empty() {
        changed(to, "childList", "");
    }
}

fn set_text(id: NodeId, text: &str) {
    let list = children(id, false);
    let is_text = |n: NodeId| with(|d| d.get_node(n).is_some_and(|n| n.is_text_node())) == Some(true);
    if with(|d| text_of(d, id)).as_deref() == Some(text) && list.len() <= 1 {
        return;
    }
    if is_text(id) {
        edit(|d| d.set_node_text(id, text));
    } else if let [only] = list[..] {
        if is_text(only) && !text.is_empty() {
            edit(|d| d.set_node_text(only, text));
            changed(only, "characterData", "");
            return;
        }
        detach(&list);
        if !text.is_empty() {
            append(id, &[make_text(text)]);
        }
    } else {
        detach(&list);
        if !text.is_empty() {
            append(id, &[make_text(text)]);
        }
    }
}

// ---------------- form fields ----------------

fn options(select: NodeId) -> Vec<NodeId> {
    all(Some(select), "option")
}

fn option_text(id: NodeId) -> String {
    with(|d| text_of(d, id)).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn option_value(id: NodeId) -> String {
    attr(id, "value").unwrap_or_else(|| option_text(id))
}

/// The chosen entry: what was set, else what the page says, else the first.
fn chosen(select: NodeId) -> Option<NodeId> {
    let list = options(select);
    if let Some(set) = WORLD.with(|w| w.chosen.borrow().get(&select).copied()) {
        if set.is_none_or(|o| list.contains(&o)) {
            return set;
        }
    }
    list.iter().rev().find(|o| attr(**o, "selected").is_some()).or(list.iter().find(|o| attr(**o, "disabled").is_none())).copied()
}

fn choose(select: NodeId, option: Option<NodeId>) {
    WORLD.with(|w| w.chosen.borrow_mut().insert(select, option));
    show_chosen(select);
}

/// The text a closed menu shows is an attribute, which our style sheet draws.
fn show_chosen(select: NodeId) {
    set_attr(select, "data-value", &chosen(select).map(option_text).unwrap_or_default());
}

/// Every menu of the page shows its entry. Before a frame, if the document has changed since the last time: to look for them took a tenth of
/// each frame while a list was scrolled.
pub fn show_menus() {
    thread_local!(static SEEN: Cell<u64> = const { Cell::new(u64::MAX) });
    if SEEN.get() != CHANGES.get() {
        let menus: Vec<NodeId> = with(|d| d.selects.iter().copied().collect()).unwrap_or_default();
        menus.into_iter().for_each(show_chosen);
        SEEN.set(CHANGES.get());
    }
}

fn checked(id: NodeId) -> bool {
    with(|d| {
        let e = d.get_node(id)?.element_data()?;
        Some(e.checkbox_input_checked().unwrap_or_else(|| e.has_attr(LocalName::from("checked"))))
    })
    .flatten()
    .unwrap_or(false)
}

fn set_checked(id: NodeId, on: bool) {
    touch();
    with(|d| {
        let known = d.get_node(id).and_then(|n| n.element_data()).is_some_and(|e| e.checkbox_input_checked().is_some());
        // The attribute also has the element styled anew.
        if on { d.mutate().set_attribute(id, name("checked"), "true") } else { d.mutate().clear_attribute(id, name("checked")) }
        if known {
            if let Some(e) = d.get_node_mut(id).and_then(|n| n.element_data_mut()) {
                e.set_checkbox_input_checked(on);
            }
        }
    });
}

fn value(id: NodeId) -> String {
    match tag(id).as_str() {
        "select" => chosen(id).map(option_value).unwrap_or_default(),
        "option" => option_value(id),
        "input" if attr(id, "type").as_deref() == Some("range") => allowed(id, &attr(id, "value").unwrap_or_default()),
        _ => with(|d| d.get_node(id)?.element_data()?.text_input_data().map(|t| t.editor.raw_text().to_string())).flatten()
            .or_else(|| attr(id, "value"))
            .unwrap_or_else(|| if tag(id) == "textarea" { with(|d| text_of(d, id)).unwrap_or_default() } else { String::new() }),
    }
}

/// As a browser keeps it: a number field holds numbers only, a slider stays in its range.
fn allowed(id: NodeId, value: &str) -> String {
    let limit = |k: &str| attr(id, k).and_then(|v| v.parse::<f64>().ok());
    match attr(id, "type").as_deref() {
        Some("number") if crate::value::text_number(value).is_nan() => String::new(),
        Some("range") => {
            let (min, max) = (limit("min").unwrap_or(0.0), limit("max").unwrap_or(100.0));
            let x = crate::value::text_number(value);
            let x = if x.is_nan() { (min + max) / 2.0 } else { x.clamp(min, max.max(min)) };
            let step = limit("step").unwrap_or(1.0);
            if attr(id, "step").as_deref() == Some("any") {
                return crate::value::number_text(x);
            }
            let mut n = ((x - min) / step + 0.5).floor();
            if min + n * step > max + 1e-9 {
                n -= 1.0;
            }
            // As many decimals as the step and the start have.
            let digits = [attr(id, "step"), attr(id, "min")].iter().flatten().map(|s| s.split_once('.').map_or(0, |p| p.1.len())).max().unwrap_or(0);
            crate::value::number_text(format!("{:.digits$}", min + n * step).parse().unwrap_or(x))
        }
        _ => value.into(),
    }
}

fn set_value(id: NodeId, v: &str) {
    if tag(id) == "select" {
        let option = options(id).into_iter().find(|o| option_value(*o) == v);
        return choose(id, option);
    }
    let v = allowed(id, v);
    // The field's own text can differ from the attribute, after typing.
    if value(id) != v || attr(id, "value").is_none() {
        edit(|d| d.set_attribute(id, name("value"), &v));
    }
}

/// An entry of a menu was chosen by hand.
pub fn chosen_by_hand(select: NodeId, v: &str) {
    if value(select) != v {
        set_value(select, v);
        for kind in ["input", "change"] {
            fire(select, kind);
        }
    }
}

// ---------------- events ----------------

/// An event on its way. Its fields are plain properties.
pub struct Event {
    prevented: Cell<bool>,
    stopped: Cell<bool>,
    at_once: Cell<bool>,
}

impl Host for Event {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        fn of(t: &JsValue, f: impl Fn(&Event)) -> R {
            t.host_ref::<Event>().map(f);
            Ok(JsValue::Undefined)
        }
        Some(match key {
            "defaultPrevented" => self.prevented.get().into(),
            "preventDefault" => method(|t, _| of(t, |e| e.prevented.set(true))),
            "stopPropagation" => method(|t, _| of(t, |e| e.stopped.set(true))),
            "stopImmediatePropagation" => method(|t, _| of(t, |e| {
                e.stopped.set(true);
                e.at_once.set(true);
            })),
            _ => return None,
        })
    }
    fn classes(&self) -> &[&'static str] {
        &["Event", "MouseEvent", "PointerEvent", "WheelEvent", "KeyboardEvent", "DragEvent"]
    }
}

pub fn event(kind: &str, bubbles: bool) -> JsValue {
    let e = JsValue::host(Event { prevented: Cell::new(false), stopped: Cell::new(false), at_once: Cell::new(false) });
    e.set("type", kind);
    e.set("bubbles", bubbles);
    e
}

fn listen(who: Who, a: &[JsValue]) -> R {
    let (kind, f, how) = (arg(a, 0).text(), arg(a, 1), arg(a, 2));
    let capture = how == true || how.get("capture").is_truthy();
    if f.is_function() {
        WORLD.with(|w| {
            let mut l = w.listeners.borrow_mut();
            let l = l.entry(who).or_default();
            if !l.iter().any(|x| *x.kind == *kind && x.f == f && x.capture == capture) {
                l.push(Listener { kind: kind.into(), f, capture, once: how.get("once").is_truthy() });
            }
        });
    }
    Ok(JsValue::Undefined)
}

fn unlisten(who: Who, a: &[JsValue]) -> R {
    let (kind, f) = (arg(a, 0).text(), arg(a, 1));
    let capture = arg(a, 2) == true || arg(a, 2).get("capture").is_truthy();
    // Dropped after the borrow: a closure may own other listeners.
    let gone = WORLD.with(|w| {
        let mut l = w.listeners.borrow_mut();
        l.get_mut(&who).and_then(|l| l.iter().position(|x| *x.kind == *kind && x.f == f && x.capture == capture).map(|i| l.remove(i)))
    });
    drop(gone);
    Ok(JsValue::Undefined)
}

pub fn listens(kind: &str) -> bool {
    WORLD.with(|w| w.listeners.borrow().values().flatten().any(|l| &*l.kind == kind))
}

thread_local!(static QUIET: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) });

/// Events of this kind concern nobody for now, although somebody listens: none are made. For those that come with each frame.
pub fn quiet(kind: &'static str, on: bool) {
    QUIET.with_borrow_mut(|q| {
        q.retain(|k| *k != kind);
        if on {
            q.push(kind);
        }
    });
}

/// Whether anybody on an event's way listens to its kind.
fn heard(kind: &str, chain: &[NodeId]) -> bool {
    !QUIET.with_borrow(|q| q.contains(&kind)) && WORLD.with(|w| {
        let all = w.listeners.borrow();
        let listens = |who: &Who| all.get(who).is_some_and(|l| l.iter().any(|l| &*l.kind == kind));
        chain.iter().any(|n| listens(&Who::Node(*n))) || listens(&Who::Document) || listens(&Who::Window)
    })
}

/// Calls the listeners along `chain` (the target first), then the document's and the window's.
fn carry(e: &JsValue, chain: &[Who]) -> bool {
    let Some(event) = e.host_ref::<Event>() else { return false };
    let kind = e.get("type").text();
    let bubbles = e.get("bubbles").is_truthy();
    // The pointer's ways change nothing by themselves: a slider that is dragged sends "input", and every press ends.
    if !["pointer", "mouse"].iter().any(|p| kind.strip_prefix(p).is_some_and(|k| ["move", "over", "out", "enter", "leave"].contains(&k))) {
        crate::promise::done_something();
    }
    let at = |who: Who, phase: Option<bool>| {
        let list: Vec<Listener> = WORLD.with(|w| {
            w.listeners.borrow().get(&who).map(|l| l.iter().filter(|l| *l.kind == *kind && phase.is_none_or(|c| c == l.capture)).cloned().collect()).unwrap_or_default()
        });
        if list.is_empty() {
            return;
        }
        let this = match who {
            Who::Node(n) => element(n),
            Who::Document => document(),
            Who::Window => window(),
        };
        e.set("currentTarget", this.clone());
        for l in list {
            if event.at_once.get() {
                break;
            }
            if l.once {
                let _ = unlisten(who, &[JsValue::from(&*kind), l.f.clone(), l.capture.into()]);
            }
            if let Err(x) = l.f.apply(&this, std::slice::from_ref(e)) {
                eprintln!("{kind}: {}", x.text());
            }
        }
    };
    for who in chain.iter().skip(1).rev() {
        at(*who, Some(true));
        if event.stopped.get() {
            return event.prevented.get();
        }
    }
    if let Some(who) = chain.first() {
        at(*who, None);
    }
    for who in chain.iter().skip(1) {
        if !bubbles || event.stopped.get() {
            break;
        }
        at(*who, Some(false));
    }
    event.prevented.get()
}

fn way(id: NodeId) -> Vec<Who> {
    let mut chain: Vec<Who> = std::iter::successors(Some(id), |i| parent(*i)).filter(|n| !tag(*n).is_empty()).map(Who::Node).collect();
    chain.extend([Who::Document, Who::Window]);
    chain
}

/// Sends an event made here. True: its default is not wanted.
pub fn send(to: &JsValue, e: &JsValue) -> bool {
    let chain = match node_of(to) {
        Some(n) => way(n),
        None if *to == document() => vec![Who::Document, Who::Window],
        None => vec![Who::Window],
    };
    if e.get("target").is_undefined() {
        e.set("target", to.clone());
    }
    carry(e, &chain)
}

pub fn fire(id: NodeId, kind: &str) -> bool {
    send(&element(id), &event(kind, true))
}

/// What only the window can do, once the page logic has finished its turn.
pub enum Wish {
    /// Files for this field.
    Files(NodeId),
    /// Keep a file under this name.
    Save(String, JsValue),
    /// A question, a text to edit with it, and the promise for the answer: the text, or null when cancelled.
    Ask(String, Option<String>, JsValue),
    /// A web address for the browser, or `own:NAME` for a file that comes with the app.
    Open(String),
    /// "light" or "dark"; anything else follows the system.
    Theme(String),
    Backdrop(Backdrop),
    /// Pre-decode the inactive theme wallpaper on a background thread when Settings opens.
    WarmBackdrop,
}

/// What lies behind the page in one theme.
pub struct Backdrop {
    pub dark: bool,
    pub picture: Picture,
    /// Of the picture over the colour, 0 to 1.
    pub strength: f64,
    /// Red, green and blue, 0 to 1.
    pub colour: [f64; 3],
}

pub enum Picture {
    /// The app's.
    Own,
    None,
    File(JsValue),
}

/// For the window, once the page logic has finished its turn.
pub fn wish(w: Wish) {
    WISHES.with_borrow_mut(|l| l.push(w));
}
thread_local!(static WISHES: RefCell<Vec<Wish>> = const { RefCell::new(Vec::new()) });

/// No text is selected, and moving the pointer selects none: something else is dragged.
pub fn select_nothing() {
    with(|d| d.clear_text_selection());
}

/// Asks once the page logic has finished its turn. A dialog that opens at once would run the window while the page is in use.
pub fn ask(text: String, field: Option<String>) -> JsValue {
    let answer = crate::promise::new();
    WISHES.with_borrow_mut(|w| w.push(Wish::Ask(text, field, answer.clone())));
    answer
}

pub fn wishes() -> Vec<Wish> {
    WISHES.take()
}

/// A click on a field for files, a label of one or a link to a download. True: that was all.
pub fn asks_window(id: NodeId) -> bool {
    let find = |s: &str| closest(id, s);
    if let Some(href) = find("a[href]:not([download])").and_then(|l| attr(l, "href")).filter(|h| h.starts_with("https://")) {
        wish(Wish::Open(href));
        return true;
    }
    if let Some(link) = find("a[download]") {
        let href = attr(link, "href").unwrap_or_default();
        if let Ok(file) = window().call(" blobs", &[href.into()]) {
            if file.is_truthy() {
                WISHES.with_borrow_mut(|w| w.push(Wish::Save(attr(link, "download").unwrap_or_default(), file)));
            }
        }
        return true;
    }
    let field = if tag(id) == "input" { Some(id) } else {
        find("label").and_then(|l| attr(l, "for").and_then(|f| with(|d| d.get_element_by_id(&f)).flatten()).or_else(|| first(Some(l), "input")))
    };
    match field.filter(|f| attr(*f, "type").as_deref() == Some("file")) {
        Some(f) => {
            WISHES.with_borrow_mut(|w| w.push(Wish::Files(f)));
            true
        }
        None => false,
    }
}

/// The files chosen for a field.
pub fn give_files(id: NodeId, files: Vec<JsValue>) {
    element(id).set("files", JsValue::array(files));
    fire(id, "input");
    fire(id, "change");
}

/// A slider or number field moved by hand.
pub fn move_to(id: NodeId, v: &str) {
    let v = allowed(id, v);
    if value(id) != v {
        set_value(id, &v);
        fire(id, "input");
    }
}

/// The least and the most of a slider.
fn ends(id: NodeId) -> (f64, f64) {
    let limit = |k: &str, d: f64| attr(id, k).and_then(|v| v.parse().ok()).unwrap_or(d);
    (limit("min", 0.0), limit("max", 100.0))
}

/// Where the middle of a slider's knob is, of `knob` pixels.
pub fn knob_of(id: NodeId, knob: f64) -> f64 {
    let (r, (min, max)) = (rect(id), ends(id));
    let part = ((crate::value::text_number(&value(id)) - min) / (max - min).max(1e-9)).clamp(0.0, 1.0);
    r.get("left").number() + knob / 2.0 + part * (r.get("width").number() - knob).max(1.0)
}

/// The value of a slider at a place across it, for a knob of `knob` pixels.
pub fn slide(id: NodeId, x: f64, knob: f64) {
    let (r, (min, max)) = (rect(id), ends(id));
    let part = ((x - r.get("left").number() - knob / 2.0) / (r.get("width").number() - knob).max(1.0)).clamp(0.0, 1.0);
    move_to(id, &crate::value::number_text(min + part * (max - min)));
}

/// `by` steps of a slider or number field.
pub fn step(id: NodeId, by: f64) {
    let limit = |k: &str| attr(id, k).and_then(|v| v.parse::<f64>().ok());
    let size = limit("step").unwrap_or(1.0);
    let now = crate::value::text_number(&value(id));
    let next = (if now.is_nan() { 0.0 } else { now }) + by * size;
    let next = next.clamp(limit("min").unwrap_or(f64::MIN), limit("max").unwrap_or(f64::MAX));
    let digits = [attr(id, "step"), attr(id, "min"), Some(value(id))].iter().flatten().map(|s| s.split_once('.').map_or(0, |p| p.1.len())).max().unwrap_or(0);
    move_to(id, &crate::value::number_text(format!("{next:.digits$}").parse().unwrap_or(next)));
}

/// The tag, for the window.
pub fn tag_of(id: NodeId) -> String {
    tag(id)
}

/// A click made here, with what it does by itself.
fn click(id: NodeId) {
    if attr(id, "disabled").is_some() {
        return;
    }
    let kind = (tag(id) == "input").then(|| attr(id, "type").unwrap_or_default()).unwrap_or_default();
    let before = checked(id);
    let toggles = kind == "checkbox" || (kind == "radio" && !before);
    if toggles {
        set_checked(id, !before);
    }
    let prevented = fire(id, "click");
    if !prevented && asks_window(id) {
        return;
    }
    if prevented {
        if toggles {
            set_checked(id, before);
        }
    } else if toggles {
        fire(id, "input");
        fire(id, "change");
    } else if tag(id) == "summary" {
        if let Some(p) = parent(id) {
            with(|d| d.toggle_details_open(p));
        }
    }
}

fn mods(e: &JsValue, m: keyboard_types::Modifiers) {
    use keyboard_types::Modifiers as M;
    for (k, b) in [("shiftKey", M::SHIFT), ("ctrlKey", M::CONTROL), ("altKey", M::ALT), ("metaKey", M::META)] {
        e.set(k, m.contains(b));
    }
}

fn place(e: &JsValue, c: &PointerCoords) {
    for (k, v) in [("clientX", c.client_x), ("clientY", c.client_y), ("pageX", c.page_x), ("pageY", c.page_y), ("x", c.client_x), ("y", c.client_y)] {
        e.set(k, v);
    }
}

/// An event of the window. True: the page's own answer to it is not wanted.
pub fn dispatch(chain: &[NodeId], from: &DomEvent) -> bool {
    let kind = from.name();
    if !heard(kind, chain) {
        return false;
    }
    let e = event(kind, from.bubbles);
    use DomEventData as D;
    match &from.data {
        D::Wheel(w) => {
            place(&e, &w.coords);
            mods(&e, w.mods);
            let (x, y, mode) = match w.delta {
                BlitzWheelDelta::Pixels(x, y) => (x, y, 0),
                BlitzWheelDelta::Lines(x, y) => (x, y, 1),
            };
            // The window's deltas move the content, the page's the view.
            e.set("deltaX", -x);
            e.set("deltaY", -y);
            e.set("deltaMode", mode);
        }
        D::KeyDown(k) | D::KeyUp(k) | D::KeyPress(k) => {
            mods(&e, k.modifiers);
            e.set("key", k.key.to_string());
            e.set("code", k.code.to_string());
            e.set("repeat", k.is_auto_repeating);
        }
        D::PointerMove(p) | D::PointerDown(p) | D::PointerUp(p) | D::PointerCancel(p) | D::GotPointerCapture(p) | D::LostPointerCapture(p)
        | D::PointerEnter(p) | D::PointerLeave(p) | D::PointerOver(p) | D::PointerOut(p) | D::MouseMove(p) | D::MouseDown(p) | D::MouseUp(p)
        | D::MouseEnter(p) | D::MouseLeave(p) | D::MouseOver(p) | D::MouseOut(p) | D::Click(p) | D::AuxClick(p) | D::ContextMenu(p) | D::DoubleClick(p) => {
            place(&e, &p.coords);
            mods(&e, p.mods);
            e.set("button", p.button as u8 as f64);
            e.set("buttons", p.buttons.bits() as f64);
            e.set("pointerId", 1);
            e.set("pointerType", "mouse");
        }
        _ => {}
    }
    // The page's own chain has the nodes of text and generated boxes too.
    let mut nodes: Vec<Who> = chain.iter().filter(|n| !tag(**n).is_empty()).map(|n| Who::Node(*n)).collect();
    if let Some(Who::Node(n)) = nodes.first() {
        e.set("target", element(*n));
    }
    nodes.extend([Who::Document, Who::Window]);
    carry(&e, &nodes)
}

// ---------------- the values ----------------

fn camel_to_dash(s: &str) -> String {
    s.chars().fold(String::new(), |mut o, c| {
        if c.is_ascii_uppercase() {
            o.push('-');
        }
        o.push(c.to_ascii_lowercase());
        o
    })
}

fn rect(id: NodeId) -> JsValue {
    let of = |id: NodeId| with(|d| {
        d.get_node(id).filter(|n| n.has_boxes())?;
        // Within something that is not shown the last layout is still there.
        let mut around = d.get_node(id).and_then(|n| n.parent);
        while let Some(n) = around.and_then(|p| d.get_node(p)) {
            if n.primary_styles().is_some_and(|s| s.slow_clone_display().is_none()) {
                return None;
            }
            around = n.parent;
        }
        // `blitz-dom` takes off the element's own scrolling, too, which moves only what is in it.
        let own = d.get_node(id).map_or(blitz_dom::Point::ZERO, |n| *n.scroll_offset());
        d.get_client_bounding_rect(id).map(|r| [r.x + own.x, r.y + own.y, r.width, r.height])
    }).flatten();
    let r = match tag(id).as_str() {
        // Only the cells of a table are laid out: a row is what they cover.
        "tr" => children(id, true).into_iter().filter_map(of).reduce(|a, b| {
            let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
            [x, y, (a[0] + a[2]).max(b[0] + b[2]) - x, (a[1] + a[3]).max(b[1] + b[3]) - y]
        }),
        _ => of(id),
    }
    .unwrap_or_default();
    let o = JsValue::new(Kind::Plain);
    for (k, v) in [("x", r[0]), ("y", r[1]), ("left", r[0]), ("top", r[1]), ("width", r[2]), ("height", r[3]), ("right", r[0] + r[2]), ("bottom", r[1] + r[3])] {
        o.set(k, v);
    }
    o
}

struct Element(NodeId);

impl Element {
    fn search(id: Option<NodeId>, key: &str) -> Option<JsValue> {
        Some(match key {
            "querySelector" => method(move |_, a| Ok(maybe(first(id, &arg(a, 0).text())))),
            "querySelectorAll" => method(move |_, a| Ok(JsValue::array(all(id, &arg(a, 0).text()).into_iter().map(element).collect()))),
            _ => return None,
        })
    }

    fn listening(who: Who, key: &str) -> Option<JsValue> {
        Some(match key {
            "addEventListener" => method(move |_, a| listen(who, a)),
            "removeEventListener" => method(move |_, a| unlisten(who, a)),
            "dispatchEvent" => method(|t, a| Ok((!send(t, &arg(a, 0))).into())),
            _ => return None,
        })
    }
}

/// Attributes that are properties of the same name.
const TEXTS: &[&str] = &["id", "title", "type", "name", "placeholder", "min", "max", "step", "href", "src", "download", "accept", "label", "role"];
const SWITCHES: &[&str] = &["hidden", "disabled", "open", "multiple", "readonly", "draggable", "required", "selected"];

impl Host for Element {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        let id = self.0;
        const CHANGES: [&str; 13] = ["appendChild", "append", "prepend", "insertBefore", "before", "after", "replaceWith", "insertAdjacentHTML", "removeChild", "remove", "replaceChildren", "cloneNode", "click"];
        if CHANGES.contains(&key) && !there(id) {
            return Some(method(|_, a| Ok(arg(a, 0))));
        }
        if TEXTS.contains(&key) {
            return Some(attr(id, key).unwrap_or_default().into());
        }
        if SWITCHES.contains(&key) && !(key == "selected" && tag(id) == "option") {
            return Some(attr(id, key).is_some().into());
        }
        let size = |f: fn(&blitz_dom::Node) -> f32| with(|d| d.get_node(id).filter(|n| n.primary_styles().is_some()).map(f)).flatten().unwrap_or(0.0).round().into();
        let sibling = |step: isize, elements: bool| {
            let list = parent(id).map(|p| children(p, elements)).unwrap_or_default();
            maybe(list.iter().position(|c| *c == id).and_then(|i| i.checked_add_signed(step)).and_then(|i| list.get(i).copied()))
        };
        Some(match key {
            "tagName" => tag(id).to_uppercase().into(),
            "nodeType" => (if with(|d| d.get_node(id).is_some_and(|n| n.is_text_node())) == Some(true) { 3 } else { 1 }).into(),
            "isConnected" => with(|d| d.get_node(id).is_some_and(|n| n.flags.is_in_document())).unwrap_or(false).into(),
            "className" => attr(id, "class").unwrap_or_default().into(),
            "textContent" | "innerText" | "nodeValue" | "text" => with(|d| text_of(d, id)).unwrap_or_default().into(),
            "value" => value(id).into(),
            "valueAsNumber" => value(id).parse().unwrap_or(f64::NAN).into(),
            "checked" => checked(id).into(),
            "defaultValue" => attr(id, "value").unwrap_or_default().into(),
            "selected" => (parent_select(id).and_then(chosen) == Some(id)).into(),
            "options" => JsValue::array(options(id).into_iter().map(element).collect()),
            "selectedIndex" => chosen(id).and_then(|c| options(id).iter().position(|o| *o == c)).map_or(-1.0, |i| i as f64).into(),
            "selectedOptions" => JsValue::array(chosen(id).into_iter().map(element).collect()),
            "width" | "height" if tag(id) == "canvas" => {
                let c: crate::web::HtmlCanvasElement = element(id).into();
                (if key == "width" { c.width() } else { c.height() }).into()
            }
            "getContext" if tag(id) == "canvas" => method(|t, a| crate::web::HtmlCanvasElement::from(t.clone()).get_context(&arg(a, 0).text()).map(Option::unwrap_or_default)),
            "ownerDocument" => document(),
            "parentNode" | "parentElement" => maybe(parent(id).filter(|p| !tag(*p).is_empty())),
            "children" => JsValue::array(children(id, true).into_iter().map(element).collect()),
            "childNodes" => JsValue::array(children(id, false).into_iter().map(element).collect()),
            "childElementCount" => children(id, true).len().into(),
            "firstElementChild" => maybe(children(id, true).first().copied()),
            "lastElementChild" => maybe(children(id, true).last().copied()),
            "firstChild" => maybe(children(id, false).first().copied()),
            "lastChild" => maybe(children(id, false).last().copied()),
            "nextElementSibling" => sibling(1, true),
            "previousElementSibling" => sibling(-1, true),
            "nextSibling" => sibling(1, false),
            "clientWidth" => size(|n| n.client_width()),
            "clientHeight" => size(|n| n.client_height()),
            "scrollWidth" => size(|n| n.scroll_width()),
            "scrollHeight" => size(|n| n.scroll_height()),
            "scrollTop" => with(|d| d.get_node(id).map(|n| n.scroll_offset().y)).flatten().unwrap_or(0.0).into(),
            "scrollLeft" => with(|d| d.get_node(id).map(|n| n.scroll_offset().x)).flatten().unwrap_or(0.0).into(),
            "offsetWidth" => with(|d| d.offset_rect(id).map(|r| r.width)).flatten().unwrap_or(0.0).round().into(),
            "offsetHeight" => with(|d| d.offset_rect(id).map(|r| r.height)).flatten().unwrap_or(0.0).round().into(),
            "offsetTop" => with(|d| d.get_node(id).map(|n| n.offset_top_left().y)).flatten().unwrap_or(0.0).round().into(),
            "offsetLeft" => with(|d| d.get_node(id).map(|n| n.offset_top_left().x)).flatten().unwrap_or(0.0).round().into(),
            "offsetParent" => maybe(with(|d| d.get_node(id)?.offset_parent().map(|n| n.id)).flatten()),
            "getBoundingClientRect" => method(move |_, _| Ok(rect(id))),
            "style" => JsValue::host(Style(id)),
            "classList" => JsValue::host(Classes(id)),
            "dataset" => JsValue::host(Data(id)),
            "getAttribute" => method(move |_, a| Ok(attr(id, &arg(a, 0).text()).map_or(JsValue::Null, Into::into))),
            "hasAttribute" => method(move |_, a| Ok(attr(id, &arg(a, 0).text()).is_some().into())),
            "setAttribute" => method(move |_, a| {
                set_attr(id, &arg(a, 0).text(), &arg(a, 1).text());
                Ok(JsValue::Undefined)
            }),
            "removeAttribute" => method(move |_, a| {
                clear_attr(id, &arg(a, 0).text());
                Ok(JsValue::Undefined)
            }),
            "toggleAttribute" => method(move |_, a| {
                let k = arg(a, 0).text();
                let on = if a.len() > 1 { arg(a, 1).is_truthy() } else { attr(id, &k).is_none() };
                if on { set_attr(id, &k, "") } else { clear_attr(id, &k) }
                Ok(on.into())
            }),
            "matches" => method(move |_, a| Ok(with(|d| d.matches_selector(id, &arg(a, 0).text()).unwrap_or(false)).unwrap_or(false).into())),
            "closest" => method(move |_, a| Ok(maybe(closest(id, &arg(a, 0).text())))),
            "contains" => method(move |_, a| Ok(node_of(&arg(a, 0)).is_some_and(|n| std::iter::successors(Some(n), |i| parent(*i)).any(|p| p == id)).into())),
            "appendChild" | "append" => method(move |_, a| {
                append(id, &given(a));
                Ok(arg(a, 0))
            }),
            "prepend" => method(move |_, a| {
                let ids = given(a);
                detach(&ids);
                edit(|d| d.prepend_nodes(id, &ids));
                Ok(JsValue::Undefined)
            }),
            "insertBefore" => method(move |_, a| {
                let ids = given(&a[..1]);
                match node_of(&arg(a, 1)) {
                    Some(before) if parent(before) == Some(id) => {
                        detach(&ids);
                        edit(|d| d.insert_nodes_before(before, &ids));
                        changed(id, "childList", "");
                    }
                    // Also before something that is not here any more: at the end.
                    _ => append(id, &ids),
                }
                Ok(arg(a, 0))
            }),
            "before" | "after" | "replaceWith" => {
                let key = key.to_string();
                method(move |_, a| {
                    let ids = given(a);
                    detach(&ids);
                    touch();
                    let around = parent(id);
                    // Without a place there is nothing before or after it.
                    if around.is_none() {
                        return Ok(JsValue::Undefined);
                    }
                    with(|d| match key.as_str() {
                        "before" => d.mutate().insert_nodes_before(id, &ids),
                        "after" => d.mutate().insert_nodes_after(id, &ids),
                        _ => {
                            let mut m = d.mutate();
                            m.insert_nodes_before(id, &ids);
                            m.remove_node(id);
                            loose(id);
                        }
                    });
                    if let Some(p) = around {
                        changed(p, "childList", "");
                    }
                    Ok(JsValue::Undefined)
                })
            }
            // Only what is needed: right after an element.
            "insertAdjacentHTML" => method(move |_, a| {
                if arg(a, 0) != "afterend" {
                    return Err(error("insertAdjacentHTML: only afterend"));
                }
                let new = make("div");
                edit(|d| d.set_inner_html(new, &arg(a, 1).text()));
                let ids = children(new, false);
                detach(&ids);
                edit(|d| d.insert_nodes_after(id, &ids));
                if let Some(p) = parent(id) {
                    changed(p, "childList", "");
                }
                Ok(JsValue::Undefined)
            }),
            "removeChild" => method(|_, a| {
                detach(&node_of(&arg(a, 0)).into_iter().collect::<Vec<_>>());
                Ok(arg(a, 0))
            }),
            "remove" => method(move |_, _| {
                detach(&[id]);
                Ok(JsValue::Undefined)
            }),
            "replaceChildren" => method(move |_, a| {
                detach(&children(id, false));
                append(id, &given(a));
                Ok(JsValue::Undefined)
            }),
            "cloneNode" => method(move |_, _| Ok(maybe(edit(|d| d.deep_clone_node(id)).map(loose)))),
            "click" => method(move |_, _| {
                click(id);
                Ok(JsValue::Undefined)
            }),
            "focus" => method(move |_, _| {
                with(|d| d.set_focus_to(id));
                Ok(JsValue::Undefined)
            }),
            "blur" => method(move |_, _| {
                with(|d| if d.get_focussed_node_id() == Some(id) { d.clear_focus() });
                Ok(JsValue::Undefined)
            }),
            "select" => method(|_, _| Ok(JsValue::Undefined)),
            "setPointerCapture" => method(move |_, _| Ok(with(|d| d.set_pointer_capture(id, BlitzPointerId::mouse())).unwrap_or(false).into())),
            "releasePointerCapture" => method(move |_, _| {
                with(|d| d.release_pointer_capture(BlitzPointerId::mouse(), Some(id)));
                Ok(JsValue::Undefined)
            }),
            "hasPointerCapture" => method(move |_, _| Ok(with(|d| d.has_pointer_capture(id, BlitzPointerId::mouse())).unwrap_or(false).into())),
            "scrollIntoView" | "scrollTo" => method(|_, _| Ok(JsValue::Undefined)),
            _ => return Element::search(Some(id), key).or_else(|| Element::listening(Who::Node(id), key)),
        })
    }

    fn set(&self, _: &JsValue, key: &str, v: &JsValue) -> bool {
        let id = self.0;
        if !there(id) {
            return true;
        }
        if TEXTS.contains(&key) {
            set_attr(id, key, &v.text());
            return true;
        }
        match key {
            "className" => set_attr(id, "class", &v.text()),
            "textContent" | "innerText" | "nodeValue" | "text" => set_text(id, &if v.is_null() { String::new() } else { v.text() }),
            "innerHTML" => {
                let old = children(id, false);
                old.iter().for_each(|c| {
                    edit(|d| d.remove_node(*c));
                });
                REPLACED.with_borrow_mut(|r| r.extend(old));
                edit(|d| d.set_inner_html(id, &v.text()));
                changed(id, "childList", "");
            }
            "value" => set_value(id, &if v.is_null() { String::new() } else { v.text() }),
            "checked" => set_checked(id, v.is_truthy()),
            "selectedIndex" => choose(id, options(id).get(v.number() as usize).copied()),
            "selected" => {
                if let (Some(select), true) = (parent_select(id), v.is_truthy()) {
                    choose(select, Some(id));
                } else if v.is_truthy() {
                    set_attr(id, "selected", "");
                }
            }
            "width" | "height" if tag(id) == "canvas" => {
                let c: crate::web::HtmlCanvasElement = element(id).into();
                if key == "width" { c.set_width(v.number() as u32) } else { c.set_height(v.number() as u32) }
            }
            "tabIndex" => set_attr(id, "tabindex", &v.text()),
            "scrollTop" | "scrollLeft" => {
                touch();
                with(|d| {
                    let most = d.get_node(id).map_or((0.0, 0.0), |n| ((n.scroll_width() - n.client_width()) as f64, (n.scroll_height() - n.client_height()) as f64));
                    if let Some(n) = d.get_node_mut(id) {
                        let at = n.scroll_offset_mut();
                        if key == "scrollTop" { at.y = v.number().clamp(0.0, most.1.max(0.0)) } else { at.x = v.number().clamp(0.0, most.0.max(0.0)) }
                    }
                });
            }
            _ if SWITCHES.contains(&key) => if v.is_truthy() { set_attr(id, key, "") } else { clear_attr(id, key) },
            _ => return false,
        }
        true
    }

    fn classes(&self) -> &[&'static str] {
        match tag(self.0).as_str() {
            "input" => &["HTMLInputElement", "HTMLElement", "Element", "Node", "EventTarget"],
            "select" => &["HTMLSelectElement", "HTMLElement", "Element", "Node", "EventTarget"],
            "canvas" => &["HTMLCanvasElement", "HTMLElement", "Element", "Node", "EventTarget"],
            "button" => &["HTMLButtonElement", "HTMLElement", "Element", "Node", "EventTarget"],
            "" => &["Text", "Node", "EventTarget"],
            _ => &["HTMLElement", "Element", "Node", "EventTarget"],
        }
    }
    fn same(&self, other: &dyn Host) -> bool {
        (other as &dyn std::any::Any).downcast_ref::<Element>().is_some_and(|o| o.0 == self.0)
    }
}

fn parent_select(option: NodeId) -> Option<NodeId> {
    std::iter::successors(parent(option), |p| parent(*p)).find(|p| tag(*p) == "select")
}

struct Style(NodeId);

impl Style {
    fn own(&self, key: &str) -> Option<String> {
        let text = attr(self.0, "style").unwrap_or_default();
        text.split(';').filter_map(|p| p.split_once(':')).find(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().to_string())
    }
    /// Kept in the attribute, which is what the styles are computed from.
    fn put(&self, key: &str, value: &str) {
        let text = attr(self.0, "style").unwrap_or_default();
        if self.own(key).unwrap_or_default() == value {
            return;
        }
        let mut parts: Vec<String> = text.split(';').map(str::trim).filter(|p| !p.is_empty() && p.split_once(':').is_none_or(|(k, _)| k.trim() != key)).map(Into::into).collect();
        if !value.is_empty() {
            parts.push(format!("{key}: {value}"));
        }
        if parts.is_empty() { clear_attr(self.0, "style") } else { set_attr(self.0, "style", &parts.join("; ")) }
    }
}

impl Host for Style {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        fn of(t: &JsValue, f: impl Fn(&Style) -> JsValue) -> R {
            t.host_ref::<Style>().map(f).ok_or_else(|| error("not a style"))
        }
        Some(match key {
            "cssText" => attr(self.0, "style").unwrap_or_default().into(),
            "setProperty" => method(|t, a| of(t, |s| {
                s.put(&arg(a, 0).text(), &arg(a, 1).text());
                JsValue::Undefined
            })),
            "removeProperty" => method(|t, a| of(t, |s| {
                s.put(&arg(a, 0).text(), "");
                JsValue::Undefined
            })),
            "getPropertyValue" => method(|t, a| of(t, |s| s.own(&arg(a, 0).text()).unwrap_or_default().into())),
            _ => self.own(&camel_to_dash(key)).unwrap_or_default().into(),
        })
    }
    fn set(&self, _: &JsValue, key: &str, v: &JsValue) -> bool {
        let v = if v.is_null() { String::new() } else { v.text() };
        if key == "cssText" { set_attr(self.0, "style", &v) } else { self.put(&camel_to_dash(key), &v) }
        true
    }
    fn classes(&self) -> &[&'static str] {
        &["CSSStyleDeclaration"]
    }
}

/// `getComputedStyle`
struct Computed(NodeId);

impl Host for Computed {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        let id = self.0;
        Some(match key {
            "getPropertyValue" => method(move |_, a| Ok(computed_value(id, &arg(a, 0).text()).into())),
            "addEventListener" | "then" => return None,
            _ => computed_value(id, &camel_to_dash(key)).into(),
        })
    }
    fn classes(&self) -> &[&'static str] {
        &["CSSStyleDeclaration"]
    }
}

pub fn computed(e: &JsValue) -> JsValue {
    JsValue::host(Computed(node_of(e).unwrap_or_default()))
}

/// A property's value as the styles give it, as text; `--name` too.
pub fn computed_value(id: NodeId, key: &str) -> String {
    with(|d| d.resolved_style_value(id, key)).unwrap_or_default().trim().to_string()
}

struct Classes(NodeId);

impl Classes {
    fn has(&self, c: &str) -> bool {
        attr(self.0, "class").is_some_and(|a| a.split_whitespace().any(|x| x == c))
    }
    fn put(&self, c: &str, on: bool) {
        if self.has(c) == on {
            return;
        }
        let now = attr(self.0, "class").unwrap_or_default();
        let list: Vec<&str> = now.split_whitespace().filter(|x| *x != c).chain(on.then_some(c)).collect();
        set_attr(self.0, "class", &list.join(" "));
    }
}

impl Host for Classes {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        let c = Classes(self.0);
        Some(match key {
            "add" | "remove" => {
                let on = key == "add";
                method(move |_, a| {
                    a.iter().for_each(|x| c.put(&x.text(), on));
                    Ok(JsValue::Undefined)
                })
            }
            "contains" => method(move |_, a| Ok(c.has(&arg(a, 0).text()).into())),
            "toggle" => method(move |_, a| {
                let k = arg(a, 0).text();
                let on = if a.len() > 1 && !arg(a, 1).is_undefined() { arg(a, 1).is_truthy() } else { !c.has(&k) };
                c.put(&k, on);
                Ok(on.into())
            }),
            _ => return None,
        })
    }
    fn classes(&self) -> &[&'static str] {
        &["DOMTokenList"]
    }
}

struct Data(NodeId);

impl Host for Data {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        Some(attr(self.0, &format!("data-{}", camel_to_dash(key))).into())
    }
    fn set(&self, _: &JsValue, key: &str, v: &JsValue) -> bool {
        set_attr(self.0, &format!("data-{}", camel_to_dash(key)), &v.text());
        true
    }
    fn remove(&self, key: &str) {
        clear_attr(self.0, &format!("data-{}", camel_to_dash(key)));
    }
    fn classes(&self) -> &[&'static str] {
        &["DOMStringMap"]
    }
}

struct Document;

impl Host for Document {
    fn get(&self, _: &JsValue, key: &str) -> Option<JsValue> {
        Some(match key {
            "getElementById" => method(|_, a| Ok(maybe(with(|d| d.get_element_by_id(&arg(a, 0).text())).flatten()))),
            "elementFromPoint" => method(|_, a| Ok(maybe(with(|d| d.element_from_point(arg(a, 0).number() as f32, arg(a, 1).number() as f32)).flatten()))),
            "createElement" => method(|_, a| Ok(element(make(&arg(a, 0).text())))),
            "createElementNS" => method(|_, a| Ok(element(make(&arg(a, 1).text())))),
            "createTextNode" => method(|_, a| Ok(element(make_text(&arg(a, 0).text())))),
            "createDocumentFragment" => method(|_, _| Ok(element(make(FRAGMENT)))),
            "documentElement" => maybe(with(|d| d.root_element().id)),
            "body" | "head" => maybe(first(None, key)),
            "baseURI" => "http://app/index.html".into(),
            "activeElement" => maybe(with(|d| d.get_focussed_node_id()).flatten().or_else(|| first(None, "body"))),
            _ => return Element::search(None, key).or_else(|| Element::listening(Who::Document, key)),
        })
    }
    fn classes(&self) -> &[&'static str] {
        &["Document", "Node", "EventTarget"]
    }
}

/// What it holds beyond this (`state`, `audioEngine`, ...) are plain properties.
struct Window;

impl Host for Window {
    fn get(&self, this: &JsValue, key: &str) -> Option<JsValue> {
        let sizes = |f: fn((u32, u32), f64) -> f64| with(|d| f(d.viewport().window_size, d.viewport().scale_f64())).unwrap_or(0.0).into();
        Some(match key {
            "window" | "self" | "globalThis" => this.clone(),
            "document" => document(),
            "innerWidth" => sizes(|s, k| s.0 as f64 / k),
            "innerHeight" => sizes(|s, k| s.1 as f64 / k),
            "devicePixelRatio" => sizes(|_, k| k),
            "requestAnimationFrame" => method(|_, a| {
                let f = arg(a, 0);
                Ok(next_frame(move |t| {
                    let _ = f.apply(&JsValue::Undefined, &[t.into()]);
                }).into())
            }),
            "cancelAnimationFrame" => method(|_, a| {
                cancel_frame(arg(a, 0).number() as i32);
                Ok(JsValue::Undefined)
            }),
            _ => return Element::listening(Who::Window, key),
        })
    }
    fn remove(&self, _: &str) {}
    fn classes(&self) -> &[&'static str] {
        &["Window", "EventTarget"]
    }
}

type Frame = (i32, Box<dyn FnOnce(f64)>);
thread_local!(static FRAMES: (Cell<i32>, RefCell<Vec<Frame>>) = Default::default());

pub fn next_frame(f: impl FnOnce(f64) + 'static) -> i32 {
    // Has the window woken up.
    promise::spawn_local(async {});
    FRAMES.with(|(n, l)| {
        n.set(n.get() + 1);
        l.borrow_mut().push((n.get(), Box::new(f)));
        n.get()
    })
}

pub fn cancel_frame(id: i32) {
    let gone: Vec<Frame> = FRAMES.with(|(_, l)| {
        let mut l = l.borrow_mut();
        let (gone, stay) = std::mem::take(&mut *l).into_iter().partition(|f| f.0 == id);
        *l = stay;
        gone
    });
    drop(gone);
}

pub fn frames_wanted() -> bool {
    FRAMES.with(|(_, l)| !l.borrow().is_empty())
}

/// Before a frame is laid out.
pub fn run_frames() {
    let list = FRAMES.with(|(_, l)| std::mem::take(&mut *l.borrow_mut()));
    let now = crate::time::since_start();
    list.into_iter().for_each(|(_, f)| f(now));
}

/// Whether a value is of a class, by the class's name.
pub fn is_a(v: &JsValue, class: &str) -> bool {
    match v.kind() {
        Some(Kind::Host(h)) => h.classes().contains(&class),
        Some(Kind::Array(_)) => class == "Array",
        Some(Kind::Promise(_)) => class == "Promise",
        Some(Kind::Error) => class == "Error",
        Some(Kind::Buffer(_)) => class == "ArrayBuffer",
        Some(Kind::Map(_)) => class == "Map",
        Some(Kind::Set(_)) => class == "Set",
        Some(Kind::Date(_)) => class == "Date",
        _ => false,
    }
}

/// `Object.assign(to, from)`
pub fn assign(to: &JsValue, from: &JsValue) {
    keys(from).iter().for_each(|k| to.set(k, from.get(k)));
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use blitz_dom::DocumentConfig;
    use blitz_html::HtmlDocument;

    use super::*;

    const PAGE: &str = r#"<html><body><div id=box class="a b" data-old-name=x><button id=b><span id=in>Go</span></button>
        <select id=s><option value=1>One</option><optgroup label=G><option value=2 selected>Two  words</option></optgroup></select>
        <input id=n type=number value=3><input id=r type=range min=-12 max=12 step=0.5 value=0><input id=c type=checkbox></div></body></html>"#;

    fn on_page(f: impl FnOnce()) {
        let mut doc = HtmlDocument::from_html(PAGE, DocumentConfig { html_parser_provider: Some(std::sync::Arc::new(blitz_html::HtmlProvider)), ..Default::default() }).into_inner();
        doc.resolve_frame(Default::default());
        enter(&mut doc, f);
    }

    fn id(s: &str) -> JsValue {
        document().call("getElementById", &[s.into()]).unwrap()
    }

    #[test]
    fn elements_are_found_changed_and_moved() {
        on_page(|| {
            let b = id("box");
            assert!(id("nothing").is_null() && b == id("box") && b != id("b"));
            b.set("kept", 5);
            assert_eq!(id("box").get("kept").number(), 5.0);
            b.get("classList").call("toggle", &["b".into(), false.into()]).unwrap();
            b.get("classList").call("add", &["c".into()]).unwrap();
            assert_eq!(b.get("className").text(), "a c");
            assert_eq!(b.get("dataset").get("oldName").text(), "x");
            assert!(b.get("dataset").get("none").is_undefined());
            b.get("dataset").set("newName", 1);
            assert_eq!(b.call("getAttribute", &["data-new-name".into()]).unwrap().text(), "1");
            b.get("style").set("backgroundColor", "red");
            b.get("style").call("setProperty", &["--x".into(), "2px".into()]).unwrap();
            assert_eq!(b.get("style").get("cssText").text(), "background-color: red; --x: 2px");
            b.get("style").set("backgroundColor", "");
            assert_eq!(b.get("style").get("cssText").text(), "--x: 2px");
            let new = document().call("createElement", &["p".into()]).unwrap();
            new.set("textContent", "new");
            b.call("insertBefore", &[new.clone(), id("b")]).unwrap();
            assert!(b.get("firstElementChild") == new && new.get("nextElementSibling") == id("b"));
            b.call("appendChild", &[new.clone()]).unwrap();
            assert!(b.get("lastElementChild") == new && b.get("childElementCount").number() == 6.0);
            new.set("innerHTML", "<i class=q>1</i><i>2</i>");
            assert_eq!(new.call("querySelectorAll", &["i".into()]).unwrap().get("length").number(), 2.0);
            assert!(id("in").call("closest", &[".a".into()]).unwrap() == b && b.call("contains", &[id("in")]).unwrap() == true);
            new.call("remove", &[]).unwrap();
            assert!(new.get("isConnected") == false && is_a(&new, "HTMLElement"));
        });
    }

    /// A list that is made anew by a click on itself: the event goes on with an element that is gone.
    #[test]
    fn what_is_gone_can_still_be_asked() {
        on_page(|| {
            let (b, inside) = (id("b"), node_of(&id("in")).unwrap());
            b.set("innerHTML", "<i>new</i>");
            // As long as an event may be on its way through it, it is there, though not on the page.
            assert!(there(inside) && element(inside).get("isConnected") == false);
            free_replaced();
            assert!(!there(inside));
            assert!(!asks_window(inside) && closest(inside, "button").is_none() && first(Some(inside), "i").is_none() && all(Some(inside), "i").is_empty());
            // Nor does changing it end the app.
            let gone = element(inside);
            for key in ["className", "textContent", "innerHTML", "value", "checked", "scrollTop", "hidden"] {
                gone.set(key, "x");
            }
            gone.get("style").set("opacity", "0");
            gone.get("style").call("setProperty", &["color".into(), "red".into()]).unwrap();
            gone.get("classList").call("add", &["x".into()]).unwrap();
            gone.get("dataset").set("a", "b");
            for key in ["append", "before", "after", "replaceWith", "remove", "cloneNode", "click", "replaceChildren"] {
                gone.call(key, &["x".into()]).unwrap();
            }
            b.call("appendChild", &[gone.clone()]).unwrap();
            b.call("insertBefore", &[element(make_text("y")), gone]).unwrap();
            assert_eq!(b.get("textContent").text(), "newy");
        });
    }

    #[test]
    fn what_scrolls_stays_where_it_is() {
        let page = r#"<html><body style="margin:0"><div id=a style="height:50px;overflow:auto"><p id=b style="margin:0;height:500px">x</p></div></body></html>"#;
        let mut doc = HtmlDocument::from_html(page, DocumentConfig { html_parser_provider: Some(std::sync::Arc::new(blitz_html::HtmlProvider)), ..Default::default() }).into_inner();
        doc.resolve_frame(Default::default());
        enter(&mut doc, || {
            let top = |s: &str| id(s).call("getBoundingClientRect", &[]).unwrap().get("top").number();
            assert_eq!((top("a"), top("b")), (0.0, 0.0));
            id("a").set("scrollTop", 120);
            assert_eq!((top("a"), top("b")), (0.0, -120.0));
        });
    }

    #[test]
    fn a_canvas_that_is_moved_keeps_its_picture() {
        on_page(|| {
            let (canvas, home) = (document().call("createElement", &["canvas".into()]).unwrap(), document().call("createElement", &["p".into()]).unwrap());
            home.call("appendChild", &[canvas.clone()]).unwrap();
            id("box").call("appendChild", &[home.clone()]).unwrap();
            canvas.call("getContext", &["2d".into()]).ok();
            let c: crate::web::HtmlCanvasElement = canvas.clone().into();
            c.set_width(20);
            let shows = || with(|d| d.get_node(node_of(&canvas).unwrap()).unwrap().element_data().unwrap().custom_widget_data().is_some()).unwrap();
            assert!(shows());
            // With its parent, by itself, and after a time outside of the page.
            id("box").call("insertBefore", &[home.clone(), id("b")]).unwrap();
            assert!(shows() && c.width() == 20);
            id("box").call("appendChild", &[canvas.clone()]).unwrap();
            assert!(shows());
            canvas.call("remove", &[]).unwrap();
            assert!(!shows());
            id("b").call("before", &[canvas.clone()]).unwrap();
            assert!(shows() && c.width() == 20);
        });
    }

    #[test]
    fn fields_keep_values_as_a_browser_does() {
        on_page(|| {
            let (s, n, r, c) = (id("s"), id("n"), id("r"), id("c"));
            assert_eq!(s.get("value").text(), "2");
            show_menus();
            assert_eq!(s.get("dataset").get("value").text(), "Two words");
            s.set("value", "1");
            assert_eq!((s.get("selectedIndex").number(), s.get("dataset").get("value").text()), (0.0, "One".into()));
            s.set("value", "no such");
            assert_eq!((s.get("value").text(), s.get("selectedIndex").number()), ("".into(), -1.0));
            n.set("value", "4.5");
            assert_eq!(n.get("value").text(), "4.5");
            n.set("value", "abc");
            assert_eq!(n.get("value").text(), "");
            for (given, kept) in [("3.3", "3.5"), ("99", "12"), ("-12.2", "-12"), ("x", "0")] {
                r.set("value", given);
                assert_eq!(r.get("value").text(), kept);
            }
            assert!(c.get("checked") == false);
            let seen: Rc<RefCell<Vec<String>>> = Rc::default();
            for k in ["click", "input", "change"] {
                let (seen, c2) = (seen.clone(), c.clone());
                c.call("addEventListener", &[k.into(), JsValue::function(move |_, _| {
                    seen.borrow_mut().push(format!("{k} {:?}", c2.get("checked")));
                    Ok(JsValue::Undefined)
                })]).unwrap();
            }
            c.call("click", &[]).unwrap();
            assert_eq!(*seen.borrow(), ["click true", "input true", "change true"]);
            c.set("checked", false);
            assert!(c.get("checked") == false && seen.borrow().len() == 3);
        });
    }

    #[test]
    fn events_go_down_and_up_and_can_be_stopped() {
        on_page(|| {
            let seen: Rc<RefCell<Vec<&'static str>>> = Rc::default();
            let note = |s: &'static str, stop: bool| {
                let seen = seen.clone();
                JsValue::function(move |_, a| {
                    seen.borrow_mut().push(s);
                    if stop {
                        a[0].call("stopPropagation", &[])?;
                        a[0].call("preventDefault", &[])?;
                    }
                    Ok(JsValue::Undefined)
                })
            };
            let on = |to: JsValue, f: JsValue, how: JsValue| to.call("addEventListener", &["click".into(), f, how]).unwrap();
            on(document(), note("down", false), true.into());
            on(id("in"), note("target", false), JsValue::Undefined);
            on(window(), note("window", false), JsValue::Undefined);
            let once = JsValue::new(Kind::Plain);
            once.set("once", true);
            on(id("box"), note("box once", true), once);
            let target = node_of(&id("in")).unwrap();
            assert!(fire(target, "click"));
            assert_eq!(*seen.borrow(), ["down", "target", "box once"]);
            seen.borrow_mut().clear();
            assert!(!fire(target, "click"));
            assert_eq!(*seen.borrow(), ["down", "target", "window"]);
        });
    }
}
