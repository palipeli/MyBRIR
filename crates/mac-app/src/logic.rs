//! The page logic in the window: hands it the events, lets its timers and tasks run, and opens the
//! dialogs it asks for.

use std::{cell::Cell, path::PathBuf, sync::{atomic::{AtomicBool, Ordering}, Arc}, time::Instant};

use blitz_dom::BaseDocument;
use blitz_traits::{events::*, node_id::NodeId, shell::{ClipboardError, ShellProvider}};
use dispatch2::DispatchQueue;
use objc2::{rc::Retained, MainThreadMarker};
use objc2_app_kit::*;
use objc2_core_foundation::{kCFRunLoopCommonModes, CFAbsoluteTimeGetCurrent, CFRetained, CFRunLoop, CFRunLoopTimer};
use objc2_foundation::*;
use webish::{dom::{self, Wish}, files, object::method, promise, JsValue};

use crate::window::{Logic, PageView};

thread_local! {
    /// The window's view, for what comes from outside of an event.
    static VIEW: std::cell::RefCell<Option<Retained<PageView>>> = const { std::cell::RefCell::new(None) };
    /// When the next look at the timers is planned.
    static PLANNED: Cell<Option<Instant>> = const { Cell::new(None) };
    static TIMER: std::cell::RefCell<Option<CFRetained<CFRunLoopTimer>>> = const { std::cell::RefCell::new(None) };
}

/// The width of a slider's knob.
const KNOB: f64 = 24.0;

pub struct Page {
    /// The slider that is held, and how far beside the middle of its knob.
    held: Option<(NodeId, f64)>,
    /// Where files are held now.
    over: Option<NodeId>,
}

fn run_view() {
    let view = VIEW.with_borrow(Clone::clone);
    if let Some(v) = view {
        v.run();
    }
}

/// Runs what is due and plans the next time.
fn turn() {
    let next = promise::run_ready();
    let Some(next) = next else { return };
    if PLANNED.get().is_some_and(|p| p <= next && p > Instant::now()) {
        return;
    }
    PLANNED.set(Some(next));
    TIMER.with_borrow_mut(|t| {
        let t = t.get_or_insert_with(timer);
        // A moment later: the two clocks are not read at once, and a timer that comes too early does all its work twice.
        t.set_next_fire_date(CFAbsoluteTimeGetCurrent() + next.saturating_duration_since(Instant::now()).as_secs_f64() + 2e-4);
    });
}

/// The one timer of the page's logic, in the main run loop itself. Dispatch's timers woke threads of their own for each tick of the
/// meters: a third of a percent of a core.
fn timer() -> CFRetained<CFRunLoopTimer> {
    unsafe extern "C-unwind" fn due(_: *mut CFRunLoopTimer, _: *mut std::ffi::c_void) {
        PLANNED.set(None);
        run_view();
    }
    /// Without an interval it would be gone after the first time. Seconds.
    const NEVER: f64 = 1e9;
    // SAFETY: no context; the function needs none.
    let t = unsafe { CFRunLoopTimer::new(None, CFAbsoluteTimeGetCurrent() + NEVER, NEVER, 0, 0, Some(due), std::ptr::null_mut()) }.expect("a timer");
    if let Some(l) = CFRunLoop::main() {
        // SAFETY: a constant of the framework. In all common modes, as what is sent to the main queue: also while a menu is open.
        l.add_timer(Some(&t), unsafe { kCFRunLoopCommonModes });
    }
    t
}

/// The clipboard, for text fields.
struct Shell;
impl ShellProvider for Shell {
    fn set_clipboard_text(&self, text: String) -> Result<(), ClipboardError> {
        put_text(&text);
        Ok(())
    }
    fn request_clipboard_text(&self) -> Result<(), ClipboardError> {
        DispatchQueue::main().exec_async(|| {
            let view = VIEW.with_borrow(Clone::clone);
            if let (Some(v), Some(t)) = (view, clipboard()) {
                v.send(UiEventData::Paste(t));
            }
        });
        Ok(())
    }
}

fn clipboard() -> Option<String> {
    // SAFETY: a constant of the framework.
    NSPasteboard::generalPasteboard().stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string())
}
fn put_text(text: &str) {
    let p = NSPasteboard::generalPasteboard();
    p.clearContents();
    // SAFETY: as above.
    p.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
}

/// The display stays on until `release` of the result is called.
fn keep_awake() -> JsValue {
    let info = NSProcessInfo::processInfo();
    let held = Cell::new(Some(info.beginActivityWithOptions_reason(NSActivityOptions::IdleDisplaySleepDisabled, &NSString::from_str("Sound is captured"))));
    let lock = JsValue::new(webish::value::Kind::Plain);
    lock.set("release", method(move |_, _| {
        if let Some(h) = held.take() {
            // SAFETY: what `beginActivity` gave, once.
            unsafe { info.endActivity(&h) };
        }
        Ok(promise::resolved(JsValue::Undefined))
    }));
    lock
}

/// A question in the system's way. `field`: with a text to edit. Never while the page is in use: `dom::ask`.
fn ask(text: &str, field: Option<&str>) -> Option<String> {
    // In checks nobody is there: what is asked is said, and the answer is yes.
    if CAUGHT.with_borrow(Option::is_some) {
        println!("asked: {text}");
        return Some(field.unwrap_or_default().into());
    }
    let mtm = MainThreadMarker::new()?;
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(text));
    alert.addButtonWithTitle(&NSString::from_str("OK"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    let input = field.map(|f| {
        let t = NSTextField::textFieldWithString(&NSString::from_str(f), mtm);
        t.setFrame(NSRect { origin: NSPoint::ZERO, size: NSSize { width: 320.0, height: 24.0 } });
        alert.setAccessoryView(Some(&t));
        t
    });
    (alert.runModal() == NSAlertFirstButtonReturn).then(|| input.map(|t| t.stringValue().to_string()).unwrap_or_default())
}

/// A page in the browser, a file of the app's own in the program for its kind, or a place of macOS's own.
fn open(what: &str) {
    if CAUGHT.with_borrow(Option::is_some) {
        return println!("opened: {what}");
    }
    let url = match what.strip_prefix("own:") {
        Some(name) => crate::places::file(name).map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))),
        // Privacy & Security, Screen & System Audio Recording.
        None if what == "mac:permission" => NSURL::URLWithString(ns_string!("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")),
        None if what == "mac:midi" => NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(ns_string!("com.apple.audio.AudioMIDISetup")),
        None if what.starts_with("https://") => NSURL::URLWithString(&NSString::from_str(what)),
        None => None,
    };
    if !url.is_some_and(|u| NSWorkspace::sharedWorkspace().openURL(&u)) {
        ask(&format!("This could not be opened: {what}"), None);
    }
}

/// The window follows, and tells the page (`fit`).
fn set_theme(theme: &str) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    // SAFETY: constants of the framework.
    let name = match theme {
        "light" => Some(unsafe { NSAppearanceNameAqua }),
        "dark" => Some(unsafe { NSAppearanceNameDarkAqua }),
        _ => None,
    };
    NSApplication::sharedApplication(mtm).setAppearance(name.and_then(NSAppearance::appearanceNamed).as_deref());
}

fn set_backdrop(view: &PageView, b: dom::Backdrop) {
    use crate::window::{Backdrop, Picture};
    let picture = match &b.picture {
        dom::Picture::None => Picture::None,
        dom::Picture::File(f) => f.host_ref::<files::File>().map_or(Picture::None, |f| Picture::Bytes(f.bytes().to_vec())),
        dom::Picture::Own => crate::places::own().map_or(Picture::None, |(ui, _)| Picture::File(ui.join(if b.dark { "media/bg-dark.webp" } else { "media/bg-light.webp" }).to_string_lossy().into_owned())),
    };
    view.state().set_backdrop(b.dark, Backdrop { picture, strength: b.strength, colour: b.colour });
}

/// Says something in a dialog.
pub fn tell(text: &str) {
    eprintln!("{text}");
    ask(text, None);
}

fn kind_of(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        "m4a" | "mp4" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        "txt" | "csv" | "tsv" => "text/plain",
        "json" | "effetune_preset" => "application/json",
        _ => "",
    }
}

fn read(path: &std::path::Path) -> Option<JsValue> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    match files::taken(path, &name, kind_of(&name)) {
        Ok(f) => Some(f),
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            None
        }
    }
}

fn open_files(view: &PageView, field: NodeId) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let s = view.state().clone();
    let (many, accept) = dom::enter(&mut s.doc.borrow_mut(), || (dom::attr(field, "multiple").is_some(), dom::attr(field, "accept").unwrap_or_default()));
    // Checks choose nothing.
    if CAUGHT.with_borrow(Option::is_some) {
        return println!("asked for files: {accept}");
    }
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setAllowsMultipleSelection(many);
    panel.setCanChooseDirectories(false);
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let wanted: Vec<String> = accept.split(',').map(|a| a.trim().to_lowercase()).filter(|a| a.starts_with('.')).collect();
    let chosen: Vec<PathBuf> = panel.URLs().iter().filter_map(|u| u.path()).map(|p| PathBuf::from(p.to_string())).collect();
    // The page checks what it gets; endings it never takes are left out here.
    let fits = |p: &PathBuf| wanted.is_empty() || accept.contains("/*") || wanted.iter().any(|w| p.to_string_lossy().to_lowercase().ends_with(w.as_str()));
    let list: Vec<JsValue> = chosen.iter().filter(|p| fits(p)).filter_map(|p| read(p)).collect();
    if !list.is_empty() {
        dom::enter(&mut s.doc.borrow_mut(), || dom::give_files(field, list));
        view.run();
    }
}

thread_local!(static CAUGHT: std::cell::RefCell<Option<Vec<(String, Vec<u8>)>>> = const { std::cell::RefCell::new(None) });

/// For checks: from now on nobody is asked where to save, and what would be saved comes from here.
pub fn catch_saved() -> Vec<(String, Vec<u8>)> {
    CAUGHT.with_borrow_mut(|c| c.replace(Vec::new()).unwrap_or_default())
}

/// For checks: questions are shown again.
pub fn stop_catching() {
    CAUGHT.set(None);
}

fn save(name: &str, file: &JsValue) {
    if let Some(f) = file.host_ref::<files::File>() {
        let caught = CAUGHT.with_borrow_mut(|c| c.as_mut().map(|c| c.push((name.into(), f.bytes().to_vec()))));
        if caught.is_some() {
            return;
        }
    }
    let (Some(mtm), Some(f)) = (MainThreadMarker::new(), file.host_ref::<files::File>()) else { return };
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(&NSString::from_str(name));
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let Some(path) = panel.URL().and_then(|u| u.path()) else { return };
    if let Err(e) = std::fs::write(path.to_string(), f.bytes()) {
        ask(&format!("Not saved: {e}"), None);
    }
}

impl Page {
    /// Starts the logic. `assets`: folders with the page's files. `keep`: where settings live;
    /// without it nothing outlasts the app.
    pub fn start(doc: &mut BaseDocument, assets: Vec<PathBuf>, keep: Option<PathBuf>) -> Page {
        doc.set_shell_provider(Arc::new(Shell));
        // Checks keep nothing and load nothing from the web.
        if let Some(folder) = keep {
            files::keep_in(folder);
            webish::net::set_loader(crate::download::load);
        }
        // Tasks can become ready on any thread.
        let rung = Arc::new(AtomicBool::new(false));
        promise::on_ready(move || {
            if !rung.swap(true, Ordering::AcqRel) {
                let rung = rung.clone();
                DispatchQueue::main().exec_async(move || {
                    rung.store(false, Ordering::Release);
                    run_view();
                });
            }
        });
        dom::enter(doc, || {
            webish::globals::install(assets);
            let w = dom::window();
            let text = |a: &[JsValue], i: usize| a.get(i).map(JsValue::text).unwrap_or_default();
            w.set("confirm", method(move |_, a| {
                let yes = method(|_, a| Ok((!a[0].is_null()).into()));
                Ok(promise::then(&dom::ask(text(a, 0), None), yes, JsValue::Undefined))
            }));
            w.set("alert", method(move |_, a| Ok(dom::ask(text(a, 0), None))));
            w.set("prompt", method(move |_, a| Ok(dom::ask(text(a, 0), Some(text(a, 1))))));
            w.set("openLink", method(move |_, a| {
                dom::wish(Wish::Open(text(a, 0)));
                Ok(JsValue::Undefined)
            }));
            w.set("setNativeTheme", method(move |_, a| {
                dom::wish(Wish::Theme(text(a, 0)));
                Ok(JsValue::Undefined)
            }));
            w.set("warmBackdrop", method(move |_, _| {
                dom::wish(Wish::WarmBackdrop);
                Ok(JsValue::Undefined)
            }));
            // Theme, "own", "none" or a file, strength, red, green, blue.
            w.set("setBackdrop", method(move |_, a| {
                let n = |i: usize| a.get(i).map_or(0.0, JsValue::number);
                let picture = match a.get(1) {
                    Some(f) if f.host_ref::<files::File>().is_some() => dom::Picture::File(f.clone()),
                    Some(k) if k.text() == "own" => dom::Picture::Own,
                    _ => dom::Picture::None,
                };
                dom::wish(Wish::Backdrop(dom::Backdrop { dark: text(a, 0) == "dark", picture, strength: n(2), colour: [n(3), n(4), n(5)] }));
                Ok(JsValue::Undefined)
            }));
            let board = JsValue::new(webish::value::Kind::Plain);
            board.set("writeText", method(move |_, a| {
                put_text(&text(a, 0));
                Ok(promise::resolved(JsValue::Undefined))
            }));
            board.set("readText", method(|_, _| Ok(promise::resolved(clipboard().unwrap_or_default().into()))));
            w.get("navigator").set("clipboard", board);
            let awake = JsValue::new(webish::value::Kind::Plain);
            awake.set("request", method(|_, _| Ok(promise::resolved(keep_awake()))));
            w.get("navigator").set("wakeLock", awake);
            page::start();
            page::live_layers();
        });
        Page { held: None, over: None }
    }

    /// The view exists: timers and tasks may run.
    pub fn shown_in(view: &Retained<PageView>) {
        VIEW.set(Some(view.clone()));
        view.run();
    }

    /// What the layout library does not do by itself: sliders and the arrows of number fields.
    fn field(&mut self, chain: &[NodeId], event: &DomEvent) -> bool {
        let Some(&target) = chain.iter().find(|n| !dom::tag_of(**n).is_empty()) else { return false };
        let kind = (dom::tag_of(target) == "input").then(|| dom::attr(target, "type")).flatten().unwrap_or_default();
        if dom::attr(target, "disabled").is_some() && self.held.is_none() {
            return false;
        }
        match &event.data {
            DomEventData::PointerDown(p) if p.button == MouseEventButton::Main => match kind.as_str() {
                "range" => {
                    dom::with(|d| d.set_pointer_capture(target, p.id));
                    // Taken by its knob it stays where it is, as a Mac's sliders do. The seek bar goes to where it is clicked.
                    let off = p.coords.client_x as f64 - dom::knob_of(target, KNOB);
                    let on = off.abs() <= KNOB / 2.0 && !dom::attr(target, "class").unwrap_or_default().split(' ').any(|c| c == "scrub");
                    self.held = Some((target, if on { off } else { 0.0 }));
                    if !on {
                        dom::slide(target, p.coords.client_x as f64, KNOB);
                    }
                }
                "number" => {
                    let r = webish::web::Element::from(dom::element(target)).get_bounding_client_rect();
                    // The arrows, at the end of the field.
                    let (x, y) = (p.coords.client_x as f64, p.coords.client_y as f64);
                    if (r.right() - 20.0..r.right() - 5.0).contains(&x) {
                        dom::step(target, if y < r.top() + r.height() / 2.0 { 1.0 } else { -1.0 });
                        dom::fire(target, "change");
                        return true;
                    }
                }
                _ => {}
            },
            DomEventData::PointerMove(p) => {
                if let Some((s, off)) = self.held {
                    dom::slide(s, p.coords.client_x as f64 - off, KNOB);
                }
            }
            DomEventData::PointerUp(_) | DomEventData::PointerCancel(_) => {
                if let Some((s, _)) = self.held.take() {
                    dom::fire(s, "change");
                }
            }
            DomEventData::KeyDown(k) if kind == "range" || kind == "number" => {
                use keyboard_types::{Key, NamedKey as N};
                let by = match &k.key {
                    Key::Named(N::ArrowUp) => 1.0,
                    Key::Named(N::ArrowDown) => -1.0,
                    Key::Named(N::ArrowRight) if kind == "range" => 1.0,
                    Key::Named(N::ArrowLeft) if kind == "range" => -1.0,
                    _ => return false,
                };
                dom::step(target, by);
                dom::fire(target, "change");
                return true;
            }
            DomEventData::Click(_) => return dom::asks_window(target),
            _ => {}
        }
        false
    }
}

impl Logic for Page {
    fn event(&mut self, doc: &mut BaseDocument, chain: &[NodeId], event: &DomEvent) -> bool {
        dom::enter(doc, || {
            let stop = dom::dispatch(chain, event) || self.field(chain, event);
            turn();
            stop
        })
    }
    fn chosen(&mut self, doc: &mut BaseDocument, select: NodeId, value: &str) {
        dom::enter(doc, || {
            dom::chosen_by_hand(select, value);
            turn();
        });
    }
    fn files(&mut self, doc: &mut BaseDocument, at: Option<NodeId>, dropped: Option<Vec<PathBuf>>) -> bool {
        dom::enter(doc, || {
            let send = |to: NodeId, kind: &str, files: Vec<JsValue>| {
                let e = dom::event(kind, true);
                let data = JsValue::new(webish::value::Kind::Plain);
                data.set("files", JsValue::array(files));
                e.set("dataTransfer", data);
                dom::send(&dom::element(to), &e)
            };
            if let Some(old) = self.over.take().filter(|o| Some(*o) != at) {
                send(old, "dragleave", Vec::new());
            }
            let Some(at) = at else { return false };
            let Some(paths) = dropped else {
                self.over = Some(at);
                return send(at, "dragover", Vec::new());
            };
            let list: Vec<JsValue> = paths.iter().filter_map(|p| read(p)).collect();
            !list.is_empty() && send(at, "drop", list)
        })
    }
    fn frame(&mut self, doc: &mut BaseDocument) {
        dom::enter(doc, || {
            dom::free_replaced();
            dom::collect();
            dom::run_frames();
            turn();
            dom::show_menus();
        });
        dom::take_touched();
    }
    fn turn(&mut self, doc: &mut BaseDocument) {
        dom::enter(doc, turn);
    }
    fn laid_out(&mut self, doc: &mut BaseDocument) -> bool {
        dom::enter(doc, page::laid_out)
    }
    fn at_rest(&mut self, doc: &mut BaseDocument) -> bool {
        dom::enter(doc, page::at_rest)
    }
    fn moves(&mut self, doc: &mut BaseDocument) -> page::motion::Moves {
        dom::enter(doc, page::motion::moves)
    }
    fn resized(&mut self, doc: &mut BaseDocument) {
        dom::enter(doc, webish::globals::surroundings_changed);
    }
    fn wants_frame(&self) -> bool {
        dom::frames_wanted() || dom::take_touched()
    }
    fn after(&mut self) -> Option<Box<dyn FnOnce(&PageView)>> {
        let list = dom::wishes();
        (!list.is_empty()).then(|| Box::new(move |view: &PageView| {
            for w in list {
                match w {
                    Wish::Files(field) => open_files(view, field),
                    Wish::Save(name, file) => save(&name, &file),
                    Wish::Open(what) => open(&what),
                    Wish::Theme(theme) => set_theme(&theme),
                    Wish::Backdrop(b) => set_backdrop(view, b),
                    Wish::WarmBackdrop => view.state().warm_backdrop(),
                    Wish::Ask(text, field, answer) => {
                        promise::settle(&answer, Ok(ask(&text, field.as_deref()).map_or(JsValue::Null, Into::into)));
                        view.run();
                    }
                }
            }
        }) as Box<dyn FnOnce(&PageView)>)
    }
}
