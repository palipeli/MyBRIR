//! The window: an AppKit view that draws the page and hands it the mouse and the keyboard. Menus
//! are the system's own.

use std::{cell::{Cell, RefCell}, rc::Rc, time::Instant};

use blitz_dom::{BaseDocument, EventDriver, EventHandler, LocalName, NodeData};
use blitz_paint::{paint_scene_again, Kept};
use blitz_traits::{events::*, node_id::NodeId, time::Timestamp};
use objc2::{define_class, msg_send, AnyThread, rc::Retained, runtime::{AnyObject, ProtocolObject, Sel}, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_foundation::*;
use objc2_quartz_core::{CADisplayLink, CATransaction};

use crate::{frame::{Frame, Room}, live::Lives, metal::Painter, page::Size, screen::Resources, slide::Slides, tiles::Tiles, veil::Veils};

/// The page is always shown at 80% of its size, as with a browser's zoom (owner, 2026-12-31).
pub const ZOOM: f64 = 0.8;

/// The middle of the page's top row, in its pixels: beside the rail, and in the narrow layout the rail.
const ROW: f64 = 30.0;
const NARROW_ROW: f64 = 26.0;
/// From the window's left edge to its own buttons.
pub const CORNER: f64 = 13.0;

/// What the app does with the page's events.
pub trait Logic {
    /// A task, a timer or anything else is due.
    fn turn(&mut self, _doc: &mut BaseDocument) {}
    /// The page has been laid out. True: it was changed because of that.
    fn laid_out(&mut self, _doc: &mut BaseDocument) -> bool {
        false
    }
    /// The size or the theme is another one.
    fn resized(&mut self, _doc: &mut BaseDocument) {}
    /// Whether the logic waits for the next frame.
    fn wants_frame(&self) -> bool {
        false
    }
    /// After anything the logic did, with nothing borrowed: dialogs may open.
    fn after(&mut self) -> Option<Box<dyn FnOnce(&PageView)>> {
        None
    }
    /// An event has reached the page. True: the page's own answer to it is not wanted.
    fn event(&mut self, doc: &mut BaseDocument, chain: &[NodeId], event: &DomEvent) -> bool;
    /// An entry of a menu (`select`) was chosen.
    fn chosen(&mut self, doc: &mut BaseDocument, select: NodeId, value: &str);
    /// Files are held over a place of the page (`None`: no longer), or were let go there. True: it takes them.
    fn files(&mut self, _doc: &mut BaseDocument, _at: Option<NodeId>, _dropped: Option<Vec<std::path::PathBuf>>) -> bool {
        false
    }
    /// Nothing has moved for some seconds. True: something of the page that nobody sees has gone.
    fn at_rest(&mut self, _doc: &mut BaseDocument) -> bool {
        false
    }
    /// What has come into view with this layout: see `page::motion`.
    fn moves(&mut self, _doc: &mut BaseDocument) -> page::motion::Moves {
        Default::default()
    }
    /// The page is about to be laid out for the display.
    fn frame(&mut self, _doc: &mut BaseDocument) {}
}

struct Pass<'a>(&'a mut dyn Logic);

impl EventHandler for Pass<'_> {
    fn handle_event(&mut self, chain: &[NodeId], event: &mut DomEvent, doc: &mut dyn blitz_dom::Document, state: &mut EventState) {
        if self.0.event(&mut doc.inner_mut(), chain, event) {
            state.prevent_default();
            if matches!(event.data, DomEventData::KeyDown(_)) {
                KEY_TAKEN.set(true);
            }
        }
    }
}

pub struct State {
    pub doc: RefCell<BaseDocument>,
    logic: RefCell<Box<dyn Logic>>,
    pub frame: RefCell<Frame>,
    res: RefCell<Resources>,
    tiles: RefCell<Tiles>,
    lives: RefCell<Lives>,
    slides: RefCell<Slides>,
    veils: RefCell<Veils>,
    /// What the painter knows of the elements in the frame with this number.
    pub kept: RefCell<(u64, Kept)>,
    room: RefCell<Room>,
    painter: RefCell<Painter>,
    pub size: Cell<Size>,
    /// When it got that.
    sized: Cell<Instant>,
    buttons: Cell<MouseEventButtons>,
    begun: Instant,
    /// The theme whose picture is shown.
    shown: Cell<Option<bool>>,
    /// The display's own clock, as long as something moves.
    link: RefCell<Option<Retained<CADisplayLink>>>,
    /// The next frame has something to do.
    due: Cell<bool>,
    /// And that may be something else than what was scrolled (`only_slides`).
    changed: Cell<bool>,
    /// When the last one was, and until when more are expected.
    last: Cell<Option<Instant>>,
    until: Cell<Instant>,
    /// The view behind the page, and its pictures for the light and the dark theme.
    behind: Retained<NSView>,
    backdrops: RefCell<[Backdrop; 2]>,
    /// Cached fitted/greyscaled backdrop images keyed by source picture to avoid 16 MB re-decodes on theme toggles.
    backdrop_images: RefCell<[Option<(Picture, Option<CFRetained<objc2_core_graphics::CGImage>>)>; 2]>,
    /// Background-prewarmed inactive theme backdrop, consumed on switch and dropped when idle/hidden.
    warm_backdrop: std::sync::Arc<std::sync::Mutex<Option<(Picture, Option<PreparedBackdrop>)>>>,
    /// Shows the picture, below the page.
    picture: Retained<objc2_quartz_core::CALayer>,
    /// Time spent on frames, for measurements.
    pub spent: Cell<(u32, f64)>,
    /// The window is closed, covered or the app hidden, and its picture gone: 21 MB. Nothing is drawn then.
    away: Cell<bool>,
    /// Since when macOS says that nothing of the window can be seen.
    covered: Cell<Option<Instant>>,
    /// A small picture of the page instead of the large one, so that nobody sees an empty window before it is drawn again.
    small: RefCell<Option<Retained<objc2_quartz_core::CALayer>>>,
    /// When the window's picture was last looked at for what it can give back, while something moves.
    looked: Cell<Instant>,
    /// The tooltip shown now.
    hint: RefCell<String>,
    /// While macOS looks at a key: what it says the key means in a text field.
    said: RefCell<Option<Vec<Said>>>,
    /// Text that is still being put together, by an input method or a dead key: where it begins, in UTF-16, and what it is.
    marked: RefCell<Option<(usize, String)>>,
}

/// What macOS makes of keys in a text field. Ranges count UTF-16 units, as macOS does.
#[derive(Clone, PartialEq, Debug)]
enum Said {
    /// Text, in the place of a range if there is one: an accent that was chosen for the letter before.
    Text(String, Option<(usize, usize)>),
    /// Not final yet; the selection within it, and the range that it takes the place of.
    Marked(String, (usize, usize), Option<(usize, usize)>),
    /// What is being put together is final as it is.
    Done,
    /// "deleteWordBackward:" for one.
    Command(String),
}

thread_local! {
    /// The page has an answer of its own to the key that it was last told of.
    static KEY_TAKEN: Cell<bool> = const { Cell::new(false) };
}

/// Byte offset of a place that is counted in UTF-16 units.
fn byte_at(text: &str, units: usize) -> usize {
    let mut n = 0;
    text.char_indices().find(|(_, c)| { let here = n >= units; n += c.len_utf16(); here }).map_or(text.len(), |(i, _)| i)
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A range of macOS's; `None` for its "no such place".
fn range(r: NSRange) -> Option<(usize, usize)> {
    (r.location != NSNotFound as usize).then_some((r.location, r.length))
}

/// What macOS gives as text is a string, or one with attributes.
fn string_of(text: &AnyObject) -> String {
    match text.downcast_ref::<NSAttributedString>() {
        Some(a) => a.string().to_string(),
        None => text.downcast_ref::<NSString>().map(|s| s.to_string()).unwrap_or_default(),
    }
}

define_class!(
    // SAFETY: NSView may be subclassed; nothing is done in drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<State>]
    pub struct PageView;

    unsafe impl NSObjectProtocol for PageView {}

    /// Text fields: macOS says what keys mean there, so that all works as in any other app, with the user's own key bindings, dead keys,
    /// accents by holding a key, input methods for Chinese and Japanese, dictation, and the table of characters.
    unsafe impl NSTextInputClient for PageView {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, text: &AnyObject, instead: NSRange) {
            self.says(Said::Text(string_of(text), range(instead)));
        }
        #[unsafe(method(doCommandBySelector:))]
        fn do_command(&self, command: Sel) {
            self.says(Said::Command(command.name().to_string_lossy().into_owned()));
        }
        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked(&self, text: &AnyObject, selected: NSRange, instead: NSRange) {
            self.says(Said::Marked(string_of(text), range(selected).unwrap_or_default(), range(instead)));
        }
        #[unsafe(method(unmarkText))]
        fn unmark(&self) {
            self.says(Said::Done);
        }
        #[unsafe(method(selectedRange))]
        fn selected(&self) -> NSRange {
            self.field(|text, from, to| NSRange { location: units(&text[..from]), length: units(&text[from..to]) }).unwrap_or(NSRange { location: NSNotFound as usize, length: 0 })
        }
        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            self.ivars().marked.borrow().as_ref().map_or(NSRange { location: NSNotFound as usize, length: 0 }, |(at, text)| NSRange { location: *at, length: units(text) })
        }
        #[unsafe(method(hasMarkedText))]
        fn has_marked(&self) -> bool {
            self.ivars().marked.borrow().is_some()
        }
        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn part_of_text(&self, wanted: NSRange, _: NSRangePointer) -> Option<Retained<NSAttributedString>> {
            let part = range(wanted).and_then(|(at, length)| self.field(|text, _, _| text[byte_at(text, at)..byte_at(text, at + length)].to_string()));
            part.map(|p| NSAttributedString::initWithString(NSAttributedString::alloc(), &NSString::from_str(&p)))
        }
        #[unsafe(method_id(validAttributesForMarkedText))]
        fn marks(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }
        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect(&self, _: NSRange, _: NSRangePointer) -> NSRect {
            self.caret()
        }
        #[unsafe(method(characterIndexForPoint:))]
        fn character_at(&self, _: NSPoint) -> NSUInteger {
            NSNotFound as usize
        }
    }

    impl PageView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        /// `bar_down` decides that.
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn moves_window(&self) -> bool {
            false
        }
        #[unsafe(method(acceptsFirstResponder))]
        fn first(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstMouse:))]
        fn first_mouse(&self, _: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(setFrameSize:))]
        fn resized(&self, to: NSSize) {
            // SAFETY: the superclass has this method.
            let _: () = unsafe { msg_send![super(self), setFrameSize: to] };
            self.fit();
        }
        #[unsafe(method(viewDidChangeBackingProperties))]
        fn backing(&self) {
            self.fit();
        }
        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance(&self) {
            self.fit();
        }
        #[unsafe(method(mouseMoved:))]
        fn moved(&self, e: &NSEvent) {
            self.pointer(e, UiEventData::PointerMove, MouseEventButton::Main);
        }
        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, e: &NSEvent) {
            self.pointer(e, UiEventData::PointerMove, MouseEventButton::Main);
        }
        #[unsafe(method(rightMouseDragged:))]
        fn right_dragged(&self, e: &NSEvent) {
            self.pointer(e, UiEventData::PointerMove, MouseEventButton::Secondary);
        }
        #[unsafe(method(mouseExited:))]
        fn left(&self, e: &NSEvent) {
            self.pointer(e, UiEventData::PointerLeave, MouseEventButton::Main);
        }
        #[unsafe(method(mouseDown:))]
        fn down(&self, e: &NSEvent) {
            if self.on_bar(self.at(e)) {
                return self.bar_down(e);
            }
            self.press(MouseEventButtons::Primary, true);
            if !self.menu_under(e) {
                self.pointer(e, UiEventData::PointerDown, MouseEventButton::Main);
            }
        }
        #[unsafe(method(mouseUp:))]
        fn up(&self, e: &NSEvent) {
            self.press(MouseEventButtons::Primary, false);
            self.pointer(e, UiEventData::PointerUp, MouseEventButton::Main);
        }
        #[unsafe(method(rightMouseDown:))]
        fn right_down(&self, e: &NSEvent) {
            self.press(MouseEventButtons::Secondary, true);
            self.pointer(e, UiEventData::PointerDown, MouseEventButton::Secondary);
        }
        #[unsafe(method(rightMouseUp:))]
        fn right_up(&self, e: &NSEvent) {
            self.press(MouseEventButtons::Secondary, false);
            self.pointer(e, UiEventData::PointerUp, MouseEventButton::Secondary);
        }
        #[unsafe(method(scrollWheel:))]
        fn wheel(&self, e: &NSEvent) {
            let (x, y, precise) = (e.scrollingDeltaX(), e.scrollingDeltaY(), e.hasPreciseScrollingDeltas());
            let delta = if precise { BlitzWheelDelta::Pixels(x / ZOOM, y / ZOOM) } else { BlitzWheelDelta::Lines(x, y) };
            let of = |p: NSEventPhase| match () {
                _ if p.intersects(NSEventPhase::Began | NSEventPhase::MayBegin) => BlitzWheelPhase::Started,
                _ if p.contains(NSEventPhase::Ended) => BlitzWheelPhase::Ended,
                _ if p.contains(NSEventPhase::Cancelled) => BlitzWheelPhase::Cancelled,
                _ => BlitzWheelPhase::Moved,
            };
            // Fingers, what goes on after them, a wheel that clicks. A swipe that is not quite straight goes one way only for that.
            let (phase, source) = match (e.phase(), e.momentumPhase()) {
                (_, m) if !m.is_empty() => (of(m), BlitzWheelSource::Momentum),
                (p, _) if !p.is_empty() => (of(p), BlitzWheelSource::Finger),
                _ if precise => (BlitzWheelPhase::Moved, BlitzWheelSource::Unknown),
                _ => (BlitzWheelPhase::Moved, BlitzWheelSource::Wheel),
            };
            if let Ok(mut doc) = self.ivars().doc.try_borrow_mut() {
                doc.glides = !webish::globals::still();
            }
            let p = self.at(e);
            self.send(UiEventData::Wheel(BlitzWheelEvent {
                delta, phase, source, coords: coords(p), buttons: self.ivars().buttons.get(), mods: mods(e), element: Default::default(),
            }));
        }
        #[unsafe(method(updateTrackingAreas))]
        fn track(&self) {
            // SAFETY: as above.
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            for t in self.trackingAreas() {
                self.removeTrackingArea(&t);
            }
            let how = NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveInKeyWindow | NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: the view outlives its areas.
            let t = unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(self.mtm().alloc(), NSRect::ZERO, how, Some(self), None) };
            self.addTrackingArea(&t);
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            if !self.key_in_field(e) {
                self.key(e, true, false);
            }
        }
        /// The Edit menu's entries, whose shortcuts come here as well.
        #[unsafe(method(undo:))]
        fn undo(&self, _: Option<&AnyObject>) {
            self.shortcut("z", keyboard_types::Modifiers::META);
        }
        #[unsafe(method(redo:))]
        fn redo(&self, _: Option<&AnyObject>) {
            self.shortcut("z", keyboard_types::Modifiers::META | keyboard_types::Modifiers::SHIFT);
        }
        #[unsafe(method(cut:))]
        fn cut(&self, _: Option<&AnyObject>) {
            self.shortcut("x", keyboard_types::Modifiers::META);
        }
        #[unsafe(method(copy:))]
        fn copy(&self, _: Option<&AnyObject>) {
            self.shortcut("c", keyboard_types::Modifiers::META);
        }
        #[unsafe(method(paste:))]
        fn paste(&self, _: Option<&AnyObject>) {
            self.shortcut("v", keyboard_types::Modifiers::META);
        }
        #[unsafe(method(selectAll:))]
        fn select_all(&self, _: Option<&AnyObject>) {
            self.shortcut("a", keyboard_types::Modifiers::META);
        }
        #[unsafe(method(keyUp:))]
        fn key_up(&self, e: &NSEvent) {
            self.key(e, false, false);
        }
        #[unsafe(method(draggingEntered:))]
        fn drag_begins(&self, d: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.dragged_files(Some(d), false)
        }
        #[unsafe(method(draggingUpdated:))]
        fn drag_moves(&self, d: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.dragged_files(Some(d), false)
        }
        #[unsafe(method(draggingExited:))]
        fn drag_leaves(&self, _: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.dragged_files(None, false);
        }
        #[unsafe(method(performDragOperation:))]
        fn drag_ends(&self, d: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.dragged_files(Some(d), true) != NSDragOperation::None
        }
        #[unsafe(method(tick:))]
        fn tick(&self, _: &CADisplayLink) {
            let s = self.ivars();
            let waits = s.doc.try_borrow().ok().and_then(|d| d.needs_wakeup_at());
            if s.due.take() || s.slides.borrow().over() || waits.is_some_and(|t| self.now() >= t) {
                self.refresh();
            } else if Instant::now() >= s.until.get() && !s.slides.borrow().any() && waits.is_none() {
                self.still();
            }
        }
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            let s = self.ivars();
            let Some(value) = item.representedObject().and_then(|o| o.downcast::<NSString>().ok()) else { return };
            // The menu belongs to the element it was opened for.
            let node = MENU_OF.take();
            if let Some(node) = node {
                s.logic.borrow_mut().chosen(&mut s.doc.borrow_mut(), node, &value.to_string());
                self.ran();
                self.soon();
            }
        }
    }
);

thread_local!(static MENU_OF: Cell<Option<NodeId>> = const { Cell::new(None) });

fn coords(p: CGPoint) -> PointerCoords {
    let (x, y) = (p.x as f32, p.y as f32);
    PointerCoords { page_x: x, page_y: y, screen_x: x, screen_y: y, client_x: x, client_y: y }
}

fn mods(e: &NSEvent) -> keyboard_types::Modifiers {
    use keyboard_types::Modifiers as M;
    let f = e.modifierFlags();
    [(NSEventModifierFlags::Shift, M::SHIFT), (NSEventModifierFlags::Control, M::CONTROL), (NSEventModifierFlags::Option, M::ALT), (NSEventModifierFlags::Command, M::META)]
        .into_iter()
        .filter(|(a, _)| f.contains(*a))
        .fold(M::empty(), |m, (_, b)| m | b)
}

fn self_text(doc: &BaseDocument, field: NodeId) -> Option<String> {
    Some(doc.get_node(field)?.element_data()?.text_input_data()?.editor.raw_text().to_string())
}

fn attr<'a>(doc: &'a BaseDocument, node: NodeId, name: &str) -> Option<&'a str> {
    doc.get_node(node)?.attr(LocalName::from(name))
}

fn is(doc: &BaseDocument, node: NodeId, tag: &str) -> bool {
    doc.get_node(node).and_then(|n| n.element_data()).is_some_and(|e| &*e.name.local == tag)
}

fn text(doc: &BaseDocument, node: NodeId) -> String {
    let Some(n) = doc.get_node(node) else { return String::new() };
    match &n.data {
        NodeData::Text(t) => t.content.to_string(),
        _ => n.children.iter().map(|c| text(doc, *c)).collect(),
    }
}

/// A menu's entries: value, text, whether they can be chosen; `None` starts a group.
pub fn entries(doc: &BaseDocument, select: NodeId) -> Vec<(Option<String>, String, bool)> {
    let mut out = Vec::new();
    let mut add = |node: NodeId| {
        let name = text(doc, node).split_whitespace().collect::<Vec<_>>().join(" ");
        let value = attr(doc, node, "value").map_or_else(|| name.clone(), Into::into);
        out.push((Some(value), name, attr(doc, node, "disabled").is_none()));
    };
    let mut groups = Vec::new();
    for &c in &doc.get_node(select).map(|n| n.children.clone()).unwrap_or_default() {
        if is(doc, c, "option") {
            add(c);
        } else if is(doc, c, "optgroup") {
            groups.push(c);
        }
    }
    for g in groups {
        out.push((None, attr(doc, g, "label").unwrap_or_default().into(), false));
        let mut add = |node: NodeId| {
            let name = text(doc, node).split_whitespace().collect::<Vec<_>>().join(" ");
            out.push((Some(attr(doc, node, "value").map_or_else(|| name.clone(), Into::into)), name, true));
        };
        for &c in &doc.get_node(g).map(|n| n.children.clone()).unwrap_or_default() {
            if is(doc, c, "option") {
                add(c);
            }
        }
    }
    out
}

impl PageView {
    /// Where the pointer is, in the page's pixels.
    fn at(&self, e: &NSEvent) -> CGPoint {
        let p = self.convertPoint_fromView(e.locationInWindow(), None);
        CGPoint { x: p.x / ZOOM, y: p.y / ZOOM }
    }

    fn dragged_files(&self, d: Option<&ProtocolObject<dyn NSDraggingInfo>>, dropped: bool) -> NSDragOperation {
        let place = d.map(|d| self.convertPoint_fromView(d.draggingLocation(), None));
        let paths = d.filter(|_| dropped).map(|d| {
            let items = d.draggingPasteboard().pasteboardItems();
            // SAFETY: a constant of the framework.
            let kind = unsafe { NSPasteboardTypeFileURL };
            items.iter().flat_map(|l| l.iter()).filter_map(|i| i.stringForType(kind)).filter_map(|s| NSURL::URLWithString(&s)?.path()).map(|p| p.to_string().into()).collect()
        });
        self.files_at(place.map(|p| CGPoint { x: p.x / ZOOM, y: p.y / ZOOM }), paths)
    }

    /// Files over a place of the page, in its pixels, or let go there.
    pub fn files_at(&self, place: Option<CGPoint>, dropped: Option<Vec<std::path::PathBuf>>) -> NSDragOperation {
        let s = self.ivars();
        let taken = {
            let (Ok(mut doc), Ok(mut logic)) = (s.doc.try_borrow_mut(), s.logic.try_borrow_mut()) else { return NSDragOperation::None };
            let node = place.and_then(|p| doc.element_from_point(p.x as f32, p.y as f32));
            logic.files(&mut doc, node, dropped)
        };
        self.run();
        if taken { NSDragOperation::Copy } else { NSDragOperation::None }
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_duration(self.ivars().begun.elapsed())
    }

    fn press(&self, b: MouseEventButtons, on: bool) {
        let held = &self.ivars().buttons;
        held.set(if on { held.get() | b } else { held.get() - b });
    }

    fn pointer(&self, e: &NSEvent, kind: impl FnOnce(BlitzPointerEvent) -> UiEventData, button: MouseEventButton) {
        let p = self.at(e);
        self.send(kind(BlitzPointerEvent {
            id: BlitzPointerId::mouse(), is_primary: true, coords: coords(p), button, buttons: self.ivars().buttons.get(), mods: mods(e), details: Default::default(),
            element: Default::default(), active_pointers: Default::default(),
        }));
    }

    pub fn send(&self, data: UiEventData) {
        let s = self.ivars();
        let wheel = matches!(data, UiEventData::Wheel(_));
        {
            // A dialog of the logic's own is open.
            let (Ok(mut doc), Ok(mut logic)) = (s.doc.try_borrow_mut(), s.logic.try_borrow_mut()) else { return };
            // What is typed may have letters that the page's fonts do not.
            match &data {
                UiEventData::Paste(t) => doc.look_at(t),
                UiEventData::Ime(BlitzImeEvent::Commit(t)) => doc.look_at(t),
                UiEventData::Ime(BlitzImeEvent::Preedit(t, _)) => doc.look_at(t),
                UiEventData::KeyDown(k) => k.text.iter().for_each(|t| doc.look_at(t)),
                _ => {}
            }
            EventDriver::new(&mut *doc, Pass(&mut **logic)).handle_ui_event(UiEvent::new(data, self.now()));
        }
        self.end_marked();
        if !wheel {
            self.look();
        }
        self.ran();
        if wheel {
            // If the page has an answer to it, that has asked for more.
            s.due.set(true);
            self.clock();
        } else {
            self.soon();
        }
    }

    /// Runs what is due in the logic.
    pub fn run(&self) {
        let s = self.ivars();
        {
            let (Ok(mut doc), Ok(mut logic)) = (s.doc.try_borrow_mut(), s.logic.try_borrow_mut()) else { return };
            logic.turn(&mut doc);
        }
        self.ran();
    }

    /// After the logic has run: the window follows.
    fn ran(&self) {
        let s = self.ivars();
        let after = s.logic.borrow_mut().after();
        if let Some(f) = after {
            f(self);
        }
        if s.logic.borrow().wants_frame() {
            self.soon();
        } else if crate::memory::worked() {
            // No frame comes that would do it: something was read, written or computed.
            give_back_soon();
        }
        if webish::canvas::take_live_touched() && !s.away.get() {
            let was = s.lives.borrow().moving();
            s.lives.borrow_mut().show(&s.res.borrow(), &mut s.painter.borrow_mut());
            if !was && s.lives.borrow().moving() {
                // The pictures at rest are cut for a window in which nothing moves.
                RESTS.set(objc2::rc::Weak::from(self));
                rest_later();
            }
            // These come without end while it plays, so not after the last of them.
            thread_local!(static GIVEN: Cell<Option<Instant>> = const { Cell::new(None) });
            if GIVEN.get().is_none_or(|t| t.elapsed().as_secs() >= 15) {
                GIVEN.set(Some(Instant::now()));
                give_back_soon();
            }
        }
    }

    /// At rest: has the page given something up that nobody sees? Then a frame is needed, in which nothing looks different.
    fn gave_up(&self) -> bool {
        let s = self.ivars();
        let any = match (s.doc.try_borrow_mut(), s.logic.try_borrow_mut()) {
            (Ok(mut doc), Ok(mut logic)) => logic.at_rest(&mut doc),
            _ => false,
        };
        if any {
            self.ran();
        }
        any
    }

    /// The pointer's shape, and the hint of what it is over.
    fn look(&self) {
        let doc = self.ivars().doc.borrow();
        use cursor_icon::CursorIcon as C;
        let shape = match doc.get_cursor() {
            // A Mac's buttons and menus keep the arrow; the hand is for links in text, of which there are hardly any.
            Some(C::Pointer) => NSCursor::arrowCursor(),
            Some(C::Text) => NSCursor::IBeamCursor(),
            Some(C::Crosshair) => NSCursor::crosshairCursor(),
            Some(C::Grab) => NSCursor::openHandCursor(),
            Some(C::Grabbing) => NSCursor::closedHandCursor(),
            Some(C::NotAllowed) => NSCursor::operationNotAllowedCursor(),
            _ => NSCursor::arrowCursor(),
        };
        shape.set();
        let mut at = doc.get_hover_node_id();
        let hint = loop {
            match at {
                Some(n) => match attr(&doc, n, "title") {
                    Some(t) => break t.to_string(),
                    None => at = doc.get_node(n).and_then(|n| n.parent),
                },
                None => break String::new(),
            }
        };
        if *self.ivars().hint.borrow() != hint {
            self.setToolTip((!hint.is_empty()).then(|| NSString::from_str(&hint)).as_deref());
            *self.ivars().hint.borrow_mut() = hint;
        }
    }

    /// The text field that has the focus: its text, and the selection in bytes.
    fn field<T>(&self, f: impl FnOnce(&str, usize, usize) -> T) -> Option<T> {
        let doc = self.ivars().doc.try_borrow().ok()?;
        let editor = &doc.get_node(doc.get_focussed_node_id()?)?.element_data()?.text_input_data()?.editor;
        let r = editor.selection_range();
        Some(f(editor.raw_text(), r.start, r.end))
    }

    /// Where the caret is on the screen: an input method shows its choice below it.
    fn caret(&self) -> NSRect {
        let s = self.ivars();
        let place = s.doc.try_borrow().ok().and_then(|doc| {
            let node = doc.get_focussed_node_id()?;
            let (n, all) = (doc.get_node(node)?, doc.get_client_bounding_rect(node)?);
            let (layout, input) = (n.final_layout(), n.element_data()?.text_input_data()?);
            let caret = input.editor.cursor_geometry(1.0);
            // The editor counts in device pixels.
            let scale = input.editor.scale().max(1e-3) as f64;
            let x = caret.map_or(0.0, |c| c.x0 / scale) - if input.is_multiline { 0.0 } else { input.scroll_offset as f64 };
            Some(NSRect { origin: NSPoint { x: (all.x + layout.content_box_x() as f64 + x) * ZOOM, y: all.y * ZOOM }, size: NSSize { width: 1.0, height: all.height * ZOOM } })
        }).unwrap_or(NSRect::ZERO);
        let place = self.convertRect_toView(place, None);
        self.window().map_or(place, |w| w.convertRectToScreen(place))
    }

    /// What macOS says about a key, or by itself: a character from its table, a word that was spoken.
    fn says(&self, what: Said) {
        if let Some(list) = self.ivars().said.borrow_mut().as_mut() {
            return list.push(what);
        }
        self.obey(what);
    }

    fn obey(&self, what: Said) {
        let s = self.ivars();
        let replace = |r: Option<(usize, usize)>| {
            let Some((at, length)) = r else { return };
            let Ok(mut doc) = s.doc.try_borrow_mut() else { return };
            let Some(node) = doc.get_focussed_node_id() else { return };
            let bytes = self_text(&doc, node).map(|t| (byte_at(&t, at), byte_at(&t, at + length)));
            if let Some((a, b)) = bytes {
                doc.with_text_input(node, |mut d| d.select_byte_range(a, b));
            }
        };
        match what {
            Said::Text(text, instead) => {
                let composed = s.marked.take().is_some();
                if !composed {
                    replace(instead);
                }
                self.send(UiEventData::Ime(BlitzImeEvent::Commit(text)));
            }
            Said::Marked(text, (at, length), instead) => {
                if s.marked.borrow().is_none() {
                    replace(instead);
                }
                let from = s.marked.borrow().as_ref().map(|m| m.0).or_else(|| self.field(|t, from, _| units(&t[..from]))).unwrap_or(0);
                let caret = (byte_at(&text, at), byte_at(&text, at + length));
                *s.marked.borrow_mut() = (!text.is_empty()).then(|| (from, text.clone()));
                self.send(UiEventData::Ime(BlitzImeEvent::Preedit(text, Some(caret))));
            }
            Said::Done => {
                let held = s.marked.take();
                if let Some((_, text)) = held {
                    self.send(UiEventData::Ime(BlitzImeEvent::Commit(text)));
                }
            }
            // The page's own answers to these keys do this.
            Said::Command(c) if ["insertNewline:", "insertTab:", "insertBacktab:", "cancelOperation:", "noop:"].contains(&c.as_str()) => {}
            Said::Command(c) => self.send(UiEventData::AppleStandardKeybinding(c.into())),
        }
    }

    /// A key while a text field has the focus: macOS says what it means, then the page hears of the key, and if it has no answer of its own,
    /// it is done. `false`: this key is none of the field's.
    fn key_in_field(&self, e: &NSEvent) -> bool {
        let s = self.ivars();
        // Backspace, home, delete, end, and the arrows: with the command key they move and delete, too. All else with it is a shortcut.
        let edits = matches!(e.keyCode(), 51 | 115 | 117 | 119 | 123..=126);
        if self.field(|_, _, _| ()).is_none() || e.modifierFlags().contains(NSEventModifierFlags::Command) && !edits {
            return false;
        }
        let composed = s.marked.borrow().is_some();
        *s.said.borrow_mut() = Some(Vec::new());
        self.interpretKeyEvents(&NSArray::from_slice(&[e]));
        let said = s.said.take().unwrap_or_default();
        let typed = e.characters().map(|c| c.to_string()).unwrap_or_default();
        // As typed: the page's usual way, with all events that belong to it.
        if !composed && matches!(&said[..], [Said::Text(t, None)] if *t == typed) {
            self.key(e, true, false);
            return true;
        }
        let parts = composed || said.iter().any(|x| matches!(x, Said::Marked(..) | Said::Text(..)));
        // Nothing was said of a letter: it is held, and macOS shows its accents.
        let waits = said.is_empty() && !typed.is_empty() && typed.chars().all(|c| !c.is_control() && !('\u{f700}'..='\u{f8ff}').contains(&c));
        if !self.key(e, true, parts || waits) {
            said.into_iter().for_each(|x| self.obey(x));
        }
        true
    }

    /// As if these keys were pressed.
    fn shortcut(&self, key: &str, modifiers: keyboard_types::Modifiers) {
        for state in [KeyState::Pressed, KeyState::Released] {
            let event = BlitzKeyEvent {
                code: if key == "z" { keyboard_types::Code::KeyZ } else { keyboard_types::Code::Unidentified }, key: keyboard_types::Key::Character(key.into()), modifiers,
                location: Default::default(), is_auto_repeating: false, is_composing: false, state, text: None,
            };
            self.send(if state == KeyState::Pressed { UiEventData::KeyDown(event) } else { UiEventData::KeyUp(event) });
        }
    }

    /// `composing`: the key belongs to text that is being put together, so the page does nothing by itself. True: the page has an answer of its own.
    fn key(&self, e: &NSEvent, down: bool, composing: bool) -> bool {
        use keyboard_types::{Key, NamedKey as N};
        let text = e.characters().map(|c| c.to_string()).unwrap_or_default();
        let bare = e.charactersIgnoringModifiers().map(|c| c.to_string()).unwrap_or_default();
        let key = match e.keyCode() {
            36 | 76 => Key::Named(N::Enter),
            48 => Key::Named(N::Tab),
            51 => Key::Named(N::Backspace),
            53 => Key::Named(N::Escape),
            115 => Key::Named(N::Home),
            116 => Key::Named(N::PageUp),
            117 => Key::Named(N::Delete),
            119 => Key::Named(N::End),
            121 => Key::Named(N::PageDown),
            123 => Key::Named(N::ArrowLeft),
            124 => Key::Named(N::ArrowRight),
            125 => Key::Named(N::ArrowDown),
            126 => Key::Named(N::ArrowUp),
            _ if bare.is_empty() => return false,
            _ if e.modifierFlags().contains(NSEventModifierFlags::Command) => Key::Character(bare),
            _ => Key::Character(text.clone()),
        };
        let printed = matches!(key, Key::Character(_)) && !e.modifierFlags().contains(NSEventModifierFlags::Command);
        let event = BlitzKeyEvent {
            code: match (&key, e.keyCode()) {
                (_, 49) => keyboard_types::Code::Space,
                (_, 6) => keyboard_types::Code::KeyZ,
                (_, 16) => keyboard_types::Code::KeyY,
                _ => keyboard_types::Code::Unidentified,
            },
            key, modifiers: mods(e), location: Default::default(), is_auto_repeating: down && e.isARepeat(), is_composing: composing,
            state: if down { KeyState::Pressed } else { KeyState::Released }, text: printed.then(|| text.as_str().into()),
        };
        KEY_TAKEN.set(false);
        self.send(if down { UiEventData::KeyDown(event) } else { UiEventData::KeyUp(event) });
        KEY_TAKEN.get()
    }

    /// What was being put together in a field is over when that loses the focus.
    fn end_marked(&self) {
        let s = self.ivars();
        if s.marked.borrow().is_some() && self.field(|_, _, _| ()).is_none() {
            s.marked.take();
            if let Some(c) = self.inputContext() {
                c.discardMarkedText();
            }
        }
    }

    /// Whether a place, in the page's pixels, is in the row at the top and nothing there wants the click.
    pub fn on_bar(&self, p: CGPoint) -> bool {
        if p.y >= if self.is_wide() { 2.0 * ROW } else { 2.0 * NARROW_ROW } {
            return false;
        }
        let doc = self.ivars().doc.borrow();
        let mut at = doc.element_from_point(p.x as f32, p.y as f32);
        while let Some(n) = at {
            if ["button", "input", "select", "label", "a", "textarea", "canvas"].iter().any(|t| is(&doc, n, t)) {
                return false;
            }
            at = doc.get_node(n).and_then(|n| n.parent);
        }
        true
    }

    /// What a title bar does: moves the window, and with two clicks what the user has chosen in macOS.
    fn bar_down(&self, e: &NSEvent) {
        // An open menu of the page closes, a field loses the focus.
        for (kind, on) in [(UiEventData::PointerDown as fn(_) -> _, true), (UiEventData::PointerUp, false)] {
            self.press(MouseEventButtons::Primary, on);
            self.pointer(e, kind, MouseEventButton::Main);
        }
        let Some(window) = self.window() else { return };
        if e.clickCount() != 2 {
            return window.performWindowDragWithEvent(e);
        }
        let wish = NSUserDefaults::standardUserDefaults().stringForKey(&NSString::from_str("AppleActionOnDoubleClick")).map(|s| s.to_string());
        match wish.as_deref() {
            Some("None") => {}
            Some("Minimize") => window.performMiniaturize(None),
            _ => window.performZoom(None),
        }
    }

    /// The page's wide layout, by the limit in its styles.
    fn is_wide(&self) -> bool {
        self.ivars().size.get().width >= 1024.0
    }

    /// Puts macOS's own close, minimize and zoom buttons into the page's top row. To be called whenever
    /// AppKit may have put them back: after a new size, and after full screen.
    pub fn place_buttons(&self) {
        let Some(window) = self.window() else { return };
        let full = window.styleMask().contains(NSWindowStyleMask::FullScreen);
        {
            let mut doc = self.ivars().doc.borrow_mut();
            let (root, name) = (doc.root_element().id, crate::page::name("data-lights"));
            if attr(&doc, root, "data-lights").is_none() != full {
                let mut m = doc.mutate();
                if full { m.clear_attribute(root, name) } else { m.set_attribute(root, name, "") }
                drop(m);
                drop(doc);
                self.soon();
            }
        }
        if full {
            return;
        }
        let (left, middle) = if self.is_wide() { (CORNER * ZOOM, ROW * ZOOM) } else { (14.0 * ZOOM, NARROW_ROW * ZOOM) };
        let buttons = [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton].map(|b| window.standardWindowButton(b));
        // The box that holds the title bar: as high as the row, with the buttons in its middle.
        // SAFETY: only looks up the views around the buttons.
        let holder = buttons[0].as_ref().and_then(|b| unsafe { b.superview()?.superview() });
        let Some(holder) = holder else { return };
        let (mut f, height) = (holder.frame(), 2.0 * middle);
        f.origin.y += f.size.height - height;
        f.size.height = height;
        // Nothing where it is already: this is also called whenever one of them moves.
        if holder.frame() != f {
            holder.setFrame(f);
        }
        for (i, b) in buttons.iter().flatten().enumerate() {
            let to = CGPoint { x: left + 20.0 * i as f64, y: ((height - b.frame().size.height) / 2.0).round() };
            if b.frame().origin != to {
                b.setFrameOrigin(to);
            }
        }
    }

    fn menu_under(&self, e: &NSEvent) -> bool {
        let s = self.ivars();
        let p = self.at(e);
        let doc = s.doc.borrow();
        let hit = doc.element_from_point(p.x as f32, p.y as f32);
        let Some(select) = hit.filter(|n| is(&doc, *n, "select") && attr(&doc, *n, "disabled").is_none()) else { return false };
        let (list, now) = (entries(&doc, select), attr(&doc, select, "data-value").unwrap_or_default().to_string());
        let place = doc.get_client_bounding_rect(select);
        drop(doc);
        let menu = NSMenu::new(self.mtm());
        menu.setAutoenablesItems(false);
        let mut current = None;
        for (value, name, enabled) in list {
            let item = NSMenuItem::new(self.mtm());
            item.setTitle(&NSString::from_str(&name));
            item.setEnabled(enabled && value.is_some());
            if let Some(v) = value {
                // SAFETY: the action exists above; the value is an object.
                unsafe {
                    item.setTarget(Some(self));
                    item.setAction(Some(sel!(choose:)));
                    item.setRepresentedObject(Some(&NSString::from_str(&v)));
                }
                if name == now {
                    item.setState(NSControlStateValueOn);
                    current = Some(item.clone());
                }
            }
            menu.addItem(&item);
        }
        MENU_OF.set(Some(select));
        let r = place.map_or(CGPoint { x: p.x, y: p.y }, |r| CGPoint { x: r.x - 6.0, y: r.y + 4.0 });
        let r = CGPoint { x: r.x * ZOOM, y: r.y * ZOOM };
        menu.popUpMenuPositioningItem_atLocation_inView(current.as_deref(), r, Some(self));
        self.press(MouseEventButtons::Primary, false);
        true
    }

    /// Takes over the view's size, the display's scale and the system's colours.
    fn fit(&self) {
        let s = self.ivars();
        let f = self.bounds().size;
        let scale = self.window().map_or(2.0, |w| w.backingScaleFactor());
        let names = NSArray::from_slice(&[unsafe { NSAppearanceNameAqua }, unsafe { NSAppearanceNameDarkAqua }]);
        let dark = self.effectiveAppearance().bestMatchFromAppearancesWithNames(&names).is_some_and(|n| &*n == unsafe { NSAppearanceNameDarkAqua });
        let size = Size { width: f.width / ZOOM, height: f.height / ZOOM, scale: scale * ZOOM, dark };
        if f.width < 1.0 || s.size.replace(size) == size {
            return;
        }
        s.changed.set(true);
        s.sized.set(Instant::now());
        {
            let mut doc = s.doc.borrow_mut();
            doc.set_viewport(size.viewport());
            let root = doc.root_element().id;
            doc.mutate().set_attribute(root, crate::page::name("data-theme"), if dark { "dark" } else { "light" });
            s.logic.borrow_mut().resized(&mut doc);
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        s.picture.setFrame(CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: f });
        CATransaction::commit();
        if s.shown.replace(Some(dark)) != Some(dark) {
            s.backdrop(dark);
        }
        self.refresh();
        RESTS.set(objc2::rc::Weak::from(self));
        settle_later();
    }

    /// `refresh` with the display's next frame, once for all that happens before.
    pub fn soon(&self) {
        self.ivars().changed.set(true);
        self.ivars().due.set(true);
        self.clock();
    }

    /// The display's own clock goes, if it does not yet.
    fn clock(&self) {
        let mut link = self.ivars().link.borrow_mut();
        if link.is_none() {
            // SAFETY: the method exists above; the mode is a constant of the framework.
            let l = unsafe { self.displayLinkWithTarget_selector(self, sel!(tick:)) };
            unsafe { l.addToRunLoop_forMode(&NSRunLoop::currentRunLoop(), NSRunLoopCommonModes) };
            *link = Some(l);
        }
    }

    /// Nothing moves any more: the display's clock stops, and what was only for that goes.
    fn still(&self) {
        let s = self.ivars();
        if let Some(l) = s.link.borrow_mut().take() {
            l.invalidate();
        }
        s.tiles.borrow_mut().rest();
        s.lives.borrow_mut().rest();
        s.veils.borrow_mut().rest();
        s.slides.borrow_mut().rest();
        RESTS.set(objc2::rc::Weak::from(self));
        give_back_soon();
        rest_later();
        settle_later();
    }

    /// A frame in which lists were scrolled and nothing else has happened: their layers move. False: a whole frame is needed.
    fn only_slides(&self) -> bool {
        let s = self.ivars();
        let begun = Instant::now();
        if s.changed.get() || PROOF.get().is_some() || !s.slides.borrow().any() || s.slides.borrow().over() {
            return false;
        }
        let Ok(mut doc) = s.doc.try_borrow_mut() else { return false };
        let Some(moved) = doc.scroll_frame(self.now()) else { return false };
        let (size, mut painter) = (s.size.get(), s.painter.borrow_mut());
        // As `blitz-paint` has it: whole device pixels.
        let by = |n: NodeId| doc.get_node(n).map(|n| kurbo::Vec2::new((n.scroll_offset().x * size.scale).round(), (n.scroll_offset().y * size.scale).round()));
        if !s.slides.borrow_mut().follow(&moved, by, size.scale / ZOOM, &mut painter) {
            return false;
        }
        if !painter.is_empty() {
            painter.flush(&Frame::default(), &s.res.borrow(), None);
        }
        // A wheel that still turns.
        if doc.is_animating() {
            s.due.set(true);
        }
        s.last.set(Some(begun));
        s.until.set(begun + std::time::Duration::from_millis(GOES_ON as u64));
        FRAMES.with_borrow_mut(|f| f.iter_mut().for_each(|f| f.push((begun, begun.elapsed().as_secs_f64()))));
        true
    }

    /// For checks: what the next frame has to do, by a name.
    pub fn waits(&self) -> Option<&'static str> {
        let doc = self.ivars().doc.borrow();
        if self.ivars().changed.get() { Some("page") } else { doc.waits_for(self.now()) }
    }

    /// Lays out what has changed and has it drawn.
    pub fn refresh(&self) {
        let s = self.ivars();
        if s.away.get() {
            if let Some(l) = s.link.borrow_mut().take() {
                l.invalidate();
            }
            return;
        }
        if self.only_slides() {
            return;
        }
        WHOLE.set(WHOLE.get() + 1);
        // `MYBRIR_WHY=1`: why a whole frame is drawn.
        if std::env::var_os("MYBRIR_WHY").is_some() {
            let doc = s.doc.borrow();
            let named = |n: NodeId| doc.get_node(n).and_then(|n| n.element_data()).map_or("?".into(), |e| format!("{}#{} .{}", e.name.local, e.attr(LocalName::from("id")).unwrap_or(""), e.attr(LocalName::from("class")).unwrap_or("")));
            let animated: Vec<_> = doc.animated().into_iter().map(|(n, what)| format!("{}: {what}", named(n))).collect();
            println!("whole: {:?} {}{}{} {animated:?}", doc.waits_for(self.now()), if s.changed.get() { "changed " } else { "" }, if s.slides.borrow().any() { "scrolled " } else { "" }, if s.slides.borrow().over() { "over" } else { "" });
        }
        let begun = Instant::now();
        let (Ok(mut doc), Ok(mut logic)) = (s.doc.try_borrow_mut(), s.logic.try_borrow_mut()) else { return s.due.set(true) };
        let only_scrolled = !s.changed.replace(false) && doc.waits_for(self.now()).is_none();
        logic.frame(&mut doc);
        doc.handle_messages();
        doc.resolve_frame(self.now());
        // What depends on the layout can change it, but not for ever.
        for _ in 0..3 {
            if !logic.laid_out(&mut doc) {
                break;
            }
            logic.frame(&mut doc);
            doc.handle_messages();
            doc.resolve_frame(self.now());
        }
        if PROOF.get().is_some() {
            // What the pointer is over by now gets its style with the next frame: for the comparison below with this one.
            doc.resolve_at_frame_time();
        }
        let moves = logic.moves(&mut doc);
        let size = s.size.get();
        let (w, h) = ((size.width * size.scale).round() as u32, (size.height * size.scale).round() as u32);
        // What has not changed comes from the last frame, if its commands are still there.
        let (mut last, mut kept) = (s.frame.take(), s.kept.borrow_mut());
        if kept.0 != last.number || last.rests() {
            kept.1.forget();
        }
        kept.1.further = s.slides.borrow().further();
        let mut next = Frame::record_after(&mut last, &mut s.room.borrow_mut(), |scene| paint_scene_again(scene, &mut doc, w, h, &mut kept.1));
        kept.0 = next.number;
        // For checks: the same from nothing. What the page's canvases show has not changed since.
        if let Some(n) = PROOF.get() {
            doc.lay_out_anew();
            doc.resolve_at_frame_time();
            let anew = Frame::record(|scene| blitz_paint::paint_scene(scene, &mut doc, 1.0, w, h, 0, 0));
            PROOF.set(Some((n.0 + 1, n.1 + next.differs(&anew).map(|d| println!("FAIL not as recorded anew: {d}")).is_some() as u32)));
        }
        DRAWN.set(kept.1.drawn);
        drop(kept);
        let recorded = begun.elapsed().as_secs_f64() * 1e3;
        // What is scrolled gets layers of its own, if nothing else of the window moves.
        let first = last.is_empty();
        let mut slides = s.slides.borrow_mut();
        if first || moves.layout || s.sized.get().elapsed().as_millis() < 300 {
            slides.forget();
        } else {
            next.let_slide(&slides.look(&last, &next));
        }
        next.find_veils(kurbo::Rect::new(0.0, 0.0, w as f64, h as f64));
        let changes = next.changes(&last);
        let dirty = changes.at(0, &next);
        s.room.borrow_mut().take(last);
        let compared = begun.elapsed().as_secs_f64() * 1e3;
        if let Some(layer) = self.layer() {
            let (mut painter, res) = (s.painter.borrow_mut(), s.res.borrow());
            // Nothing moves that nobody sees, or where macOS is asked for less of it.
            let before = (moves.layout && !webish::globals::still() && !first).then(|| s.picture_now(&slides));
            // First what has its own frame, then this one's: tiles and what lies on the live canvases go together.
            s.lives.borrow_mut().canvases(&layer, size.scale / ZOOM, &next, &res, &mut painter);
            let empty = s.tiles.borrow_mut().show(&layer, (w, h), size.scale / ZOOM, &next, dirty, &mut painter);
            s.lives.borrow_mut().on_top(&layer, size.scale / ZOOM, &next, &changes, &mut painter);
            slides.show(&layer, size.scale / ZOOM, &next, &changes, only_scrolled, &mut painter);
            s.veils.borrow_mut().show(&layer, size.scale / ZOOM, &next, &changes, &mut painter);
            // What changes with the window's edge is shown together with it, if there is time for that in this frame.
            let changes = s.sized.get().elapsed().as_millis() < 100 && !first;
            let most = std::time::Duration::from_micros(if changes { 14_500 } else { 1_000_000 });
            if let (Some(before), Some(ground)) = (before, s.behind.layer()) {
                let k = size.scale;
                let list: Vec<_> = moves.list.iter().map(|m| (kurbo::Rect::new(m.area[0] * k, m.area[1] * k, m.area[2] * k, m.area[3] * k), m.from.0 * k, m.from.1 * k)).collect();
                let stage = crate::motion::Stage { parent: layer.clone(), ground: (ground, s.picture.clone()), scale: k / ZOOM, quick: moves.quick };
                // The pictures are there already, and filled by the time they are shown: nobody waits for that.
                let after = s.picture_now(&slides);
                painter.then = Some(Box::new(move || stage.play(before, &after, kurbo::Rect::new(0.0, 0.0, w as f64, h as f64), &list)));
            }
            painter.flush(&next, &res, empty.then(|| begun + most));
        }
        let slide = slides.any();
        drop(slides);
        *s.frame.borrow_mut() = next;
        // The display calls only while something moves.
        let before = s.last.replace(Some(Instant::now()));
        let wants = logic.wants_frame();
        if doc.is_animating() || wants {
            s.changed.set(s.changed.get() || wants);
            s.due.set(true);
            self.clock();
            // Something may move for minutes in a small part of the window.
            if s.looked.get().elapsed().as_secs() >= 4 {
                s.looked.set(Instant::now());
                RESTS.set(objc2::rc::Weak::from(self));
                rest_later();
            }
        } else if slide || doc.needs_wakeup_at().is_some() || before.is_some_and(|t| t.elapsed().as_millis() < GOES_ON) {
            // One of many, as when it is scrolled: a new clock for each would cost more, and come a frame late now and then.
            s.until.set(Instant::now() + std::time::Duration::from_millis(GOES_ON as u64));
            // A frame that was drawn at once, without the clock, has to come to rest as well.
            self.clock();
        } else if !s.due.get() {
            self.still();
        }
        if std::env::var_os("MYBRIR_TIMES").is_some() {
            let dirty: Vec<_> = changes.all().collect();
            let area: f64 = dirty.iter().map(|r| r.area()).sum();
            if std::env::var("MYBRIR_TIMES").as_deref() == Ok("2") {
                println!("       {:?}", dirty.iter().map(|r| [r.x0, r.y0, r.x1, r.y1].map(|v| v as i32)).collect::<Vec<_>>());
            }
            println!("frame: laid out and recorded {recorded:.1}, compared {compared:.1}, shown {:.1} ms; {} areas, {:.0}% of the window", begun.elapsed().as_secs_f64() * 1e3, dirty.len(), 100.0 * area / (w as f64 * h as f64));
        }
        let (n, t) = s.spent.get();
        s.spent.set((n + 1, t + begun.elapsed().as_secs_f64()));
        LONGEST.set(LONGEST.get().max(begun.elapsed().as_secs_f64()));
        FRAMES.with_borrow_mut(|f| f.iter_mut().for_each(|f| f.push((begun, begun.elapsed().as_secs_f64()))));
    }
}

/// Milliseconds after a frame in which another one makes it a movement.
const GOES_ON: u128 = 120;

thread_local! {
    /// For checks (`MYBRIR_PROOF=1`): frames that were compared with the same recorded from nothing, and those that differed.
    pub static PROOF: Cell<Option<(u32, u32)>> = Cell::new(std::env::var_os("MYBRIR_PROOF").map(|_| (0, 0)));
    /// For checks: elements that the last frame drew anew, and that it took over.
    pub static DRAWN: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    /// Seconds of the longest frame, for checks.
    pub static LONGEST: Cell<f64> = const { Cell::new(0.0) };
    /// For checks: frames that were more than lists on their way.
    pub static WHOLE: Cell<u32> = const { Cell::new(0) };
    /// For checks: when each frame began, and how long it took.
    pub static FRAMES: RefCell<Option<Vec<(Instant, f64)>>> = const { RefCell::new(None) };
}

/// One pixel over another, both multiplied by their alpha.
fn laid_over(a: u32, b: u32) -> u32 {
    let left = 255 - (a >> 24);
    (0..4).fold(0, |all, i| {
        let (a, b) = (a >> (8 * i) & 255, b >> (8 * i) & 255);
        all | (a + (b * left + 127) / 255).min(255) << (8 * i)
    })
}

impl State {
    /// What lies over the page's own picture, from below to above, without what lives on canvases.
    fn over_it(&self, slides: &Slides) -> Vec<crate::tiles::Picture> {
        let mut all: Vec<_> = self.lives.borrow().tops().chain(slides.pictures()).chain(self.veils.borrow().pictures()).collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        all.into_iter().map(|p| p.1).collect()
    }

    /// The page as it is on the screen, without what lives on canvases of its own.
    fn picture_now(&self, slides: &Slides) -> crate::motion::Pictures {
        let mut all: crate::motion::Pictures = self.tiles.borrow().pictures().collect();
        all.extend(self.over_it(slides));
        all
    }

    /// The GPU scales the picture and puts it behind the page, which never draws it.
    fn backdrop(&self, dark: bool) {
        let Some(layer) = self.behind.layer() else { return };
        // What was decoded in colour goes at once.
        objc2::rc::autoreleasepool(|_| self.put_backdrop(&layer, dark));
    }

    /// Another one for a theme.
    pub fn set_backdrop(&self, dark: bool, b: Backdrop) {
        let same = self.backdrops.borrow()[dark as usize] == b;
        if !same {
            let clear_cache = self.backdrops.borrow()[dark as usize].picture != b.picture;
            if clear_cache {
                self.backdrop_images.borrow_mut()[dark as usize] = None;
            }
            self.backdrops.borrow_mut()[dark as usize] = b;
            if self.shown.get() == Some(dark) {
                self.backdrop(dark);
            }
        }
    }

    /// Pre-decode the inactive theme wallpaper on a background thread so toggling themes never stalls the click.
    pub fn warm_backdrop(&self) {
        let Some(dark) = self.shown.get() else { return };
        let other = (!dark) as usize;
        let pic = self.backdrops.borrow()[other].picture.clone();
        if pic == Picture::None || self.backdrop_images.borrow()[other].as_ref().is_some_and(|(p, _)| *p == pic) {
            return;
        }
        if self.warm_backdrop.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|(p, _)| *p == pic) {
            return;
        }
        let slot = self.warm_backdrop.clone();
        std::thread::spawn(move || {
            let prepared = objc2::rc::autoreleasepool(|_| decode_prepared(&pic));
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((pic, prepared));
        });
    }

    fn put_backdrop(&self, layer: &objc2_quartz_core::CALayer, dark: bool) {
        let b = self.backdrops.borrow();
        let b = &b[dark as usize];
        let cached = self.backdrop_images.borrow()[dark as usize].as_ref().filter(|(p, _)| *p == b.picture).map(|(_, img)| img.clone());
        let image = match cached {
            Some(img) => img,
            None => {
                let warmed = {
                    let mut w = self.warm_backdrop.lock().unwrap_or_else(|e| e.into_inner());
                    if w.as_ref().is_some_and(|(p, _)| *p == b.picture) {
                        w.take().map(|(_, p)| p)
                    } else {
                        None
                    }
                };
                let prepared = warmed.unwrap_or_else(|| decode_prepared(&b.picture));
                let small = prepared.and_then(to_cgimage);
                self.backdrop_images.borrow_mut()[dark as usize] = Some((b.picture.clone(), small.clone()));
                small
            }
        };
        let [r, g, bl] = b.colour;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layer.setBackgroundColor(Some(&objc2_core_graphics::CGColor::new_srgb(r, g, bl, 1.0)));
        layer.setMasksToBounds(true);
        let layer = &self.picture;
        layer.setOpacity(b.strength as f32);
        unsafe { layer.setContents(image.as_deref().map(|i| &*(i as *const objc2_core_graphics::CGImage as *const AnyObject))) };
        // SAFETY: a constant of the framework.
        layer.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
        layer.setMasksToBounds(true);
        CATransaction::commit();
    }
}

/// What lies behind the page in one theme.
#[derive(PartialEq)]
pub struct Backdrop {
    pub picture: Picture,
    /// Of the picture over the colour.
    pub strength: f64,
    pub colour: [f64; 3],
}

#[derive(Clone, PartialEq)]
pub enum Picture {
    File(String),
    Bytes(Vec<u8>),
    None,
}

enum PreparedBackdrop {
    Grey { w: usize, h: usize, data: std::sync::Arc<dyn AsRef<[u8]> + Send + Sync> },
    Rgba { w: usize, h: usize, data: Vec<u8> },
}

fn decode_prepared(pic: &Picture) -> Option<PreparedBackdrop> {
    let picture = match pic {
        Picture::File(path) => NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path)),
        Picture::Bytes(bytes) => NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes)),
        Picture::None => None,
    };
    // SAFETY: no proposed area, context or hints are given; a layer takes an image as its contents.
    let decoded = picture.and_then(|p| unsafe { p.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) });
    decoded.as_deref().and_then(prepare_backdrop)
}

/// No more pixels than 1,920 a side: a photograph would take 50 MB and more. It lies behind everything, and softly.
/// Draws the image once into a single buffer, converting greyscale images to 1 byte/pixel (`set_aside`).
fn prepare_backdrop(image: &objc2_core_graphics::CGImage) -> Option<PreparedBackdrop> {
    use objc2_core_graphics::*;
    let (sw, sh) = (CGImage::width(Some(image)) as f64, CGImage::height(Some(image)) as f64);
    let k = (1920.0 / sw.max(sh)).min(1.0);
    let (w, h) = ((sw * k).round().max(1.0) as usize, (sh * k).round().max(1.0) as usize);
    let mut pixels = vec![0u8; w * h * 4];
    // SAFETY: the buffer is sized for w * h * 4 bytes and outlives the context.
    unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB));
        let c = CGBitmapContextCreate(pixels.as_mut_ptr().cast(), w, h, 8, 4 * w, space.as_deref(), CGImageAlphaInfo::NoneSkipLast.0)?;
        CGContext::set_interpolation_quality(Some(&c), CGInterpolationQuality::High);
        CGContext::draw_image(Some(&c), CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w as f64, height: h as f64 } }, Some(image));
    }
    // The picture was compressed: a step of colour here and there is no colour.
    let is_grey = !pixels.chunks_exact(4).any(|p| p[0].abs_diff(p[1]) > 2 || p[1].abs_diff(p[2]) > 2);
    if is_grey {
        let curve: [u8; 256] = std::array::from_fn(|i| {
            let x = i as f64 / 255.0;
            let light = if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
            (255.0 * light.powf(1.0 / 2.2)).round() as u8
        });
        let levels: Vec<u8> = pixels.chunks_exact(4).map(|p| curve[p[1] as usize]).collect();
        drop(pixels);
        // 2.7 MB that macOS can take back. Core Graphics reads them where they are, and lets go of them at the end.
        return Some(PreparedBackdrop::Grey { w, h, data: mac_core::deck::set_aside(&levels).ok()? });
    }
    Some(PreparedBackdrop::Rgba { w, h, data: pixels })
}

fn to_cgimage(prepared: PreparedBackdrop) -> Option<CFRetained<objc2_core_graphics::CGImage>> {
    use objc2_core_graphics::*;
    match prepared {
        PreparedBackdrop::Grey { w, h, data } => {
            let len = w * h;
            let held = Box::new(data);
            let at = (**held).as_ref().as_ptr();
            unsafe extern "C-unwind" fn gone(held: *mut std::ffi::c_void, _: std::ptr::NonNull<std::ffi::c_void>, _: usize) {
                // SAFETY: the box from below, once.
                drop(unsafe { Box::from_raw(held.cast::<std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>>()) });
            }
            // SAFETY: the bytes live until `gone` is called.
            let provider = unsafe { CGDataProvider::with_data(Box::into_raw(held).cast(), at.cast(), len, Some(gone)) }?;
            // SAFETY: one byte for each of w x h pixels, and no decode array.
            unsafe {
                let space = CGColorSpace::with_name(Some(kCGColorSpaceGenericGrayGamma2_2));
                CGImage::new(w, h, 8, 8, w, space.as_deref(), CGBitmapInfo(CGImageAlphaInfo::None.0), Some(&provider), std::ptr::null(), true, CGColorRenderingIntent::RenderingIntentDefault)
            }
        }
        PreparedBackdrop::Rgba { w, h, data } => {
            let len = data.len();
            let held = Box::new(data);
            let at = held.as_ptr();
            unsafe extern "C-unwind" fn gone_rgba(held: *mut std::ffi::c_void, _: std::ptr::NonNull<std::ffi::c_void>, _: usize) {
                // SAFETY: the box from below, once.
                drop(unsafe { Box::from_raw(held.cast::<Vec<u8>>()) });
            }
            // SAFETY: the bytes live until `gone_rgba` is called.
            let provider = unsafe { CGDataProvider::with_data(Box::into_raw(held).cast(), at.cast(), len, Some(gone_rgba)) }?;
            // SAFETY: four bytes per pixel, matching the context above.
            unsafe {
                let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB));
                CGImage::new(w, h, 8, 32, 4 * w, space.as_deref(), CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0), Some(&provider), std::ptr::null(), true, CGColorRenderingIntent::RenderingIntentDefault)
            }
        }
    }
}

thread_local!(static RESTS: RefCell<objc2::rc::Weak<PageView>> = RefCell::default());

/// Not at once: closing it is still being shown.
pub fn put_away_later(view: &PageView) {
    put_away_in(view, 1);
}

/// macOS says whether anything of the window can be seen. A covered one keeps its picture for some seconds: it may only be passed over.
pub fn covered(view: &PageView, covered: bool) {
    let since = &view.ivars().covered;
    since.set(covered.then(|| since.get().unwrap_or_else(Instant::now)));
    if covered {
        put_away_in(view, COVERED + 1);
    } else {
        view.bring_back();
    }
}

/// Seconds.
const COVERED: u64 = 5;

fn put_away_in(view: &PageView, seconds: u64) {
    RESTS.set(objc2::rc::Weak::from(view));
    let Ok(at) = dispatch2::DispatchTime::try_from(std::time::Duration::from_secs(seconds)) else { return };
    let _ = dispatch2::DispatchQueue::main().after(at, || {
        if let Some(v) = RESTS.with_borrow(objc2::rc::Weak::load) {
            v.put_away();
        }
    });
}

/// Half a second after the window's last new size.
fn settle_later() {
    let Ok(at) = dispatch2::DispatchTime::try_from(std::time::Duration::from_millis(500)) else { return };
    let _ = dispatch2::DispatchQueue::main().after(at, || {
        let Some(v) = RESTS.with_borrow(objc2::rc::Weak::load) else { return };
        let s = v.ivars();
        // Held still for a moment is not let go.
        if s.sized.get().elapsed().as_millis() < 450 || v.inLiveResize() {
            if v.inLiveResize() {
                settle_later();
            }
            return;
        }
        if s.tiles.borrow_mut().settle() {
            v.soon();
        }
    });
}

/// See `Tiles::compact`.
fn compact_later(milliseconds: u64) {
    let Ok(at) = dispatch2::DispatchTime::try_from(std::time::Duration::from_millis(milliseconds)) else { return };
    let _ = dispatch2::DispatchQueue::main().after(at, || {
        let Some(v) = RESTS.with_borrow(objc2::rc::Weak::load) else { return };
        let s = v.ivars();
        let more = match (s.tiles.try_borrow_mut(), s.lives.try_borrow_mut(), s.veils.try_borrow_mut()) {
            (Ok(mut t), Ok(mut l), Ok(mut v)) => t.compact(&mut l, &mut v),
            _ => false,
        };
        if more {
            compact_later(20);
        }
    });
}

/// Some seconds after the last frame the GPU's part of the drawing goes. What is live does not need it.
fn rest_later() {
    let Ok(at) = dispatch2::DispatchTime::try_from(std::time::Duration::from_millis(3200)) else { return };
    let _ = dispatch2::DispatchQueue::main().after(at, || {
        if let Some(v) = RESTS.with_borrow(objc2::rc::Weak::load) {
            // Only if nothing has moved in the meantime: else there is another turn of this.
            let still = v.ivars().link.borrow().is_none() && v.ivars().last.get().is_none_or(|t| t.elapsed().as_secs() >= 3);
            if still && v.gave_up() {
                // Here as well: a frame comes now, for which the last one is still here.
                return;
            }
            if let Ok(mut p) = v.ivars().painter.try_borrow_mut() {
                if p.rest(false) {
                    v.ivars().res.borrow().rest();
                }
            }
            if let (true, Ok(mut f)) = (still, v.ivars().frame.try_borrow_mut()) {
                f.rest();
                v.ivars().kept.borrow_mut().1.rest();
                v.ivars().room.take();
            }
            if still {
                if let Ok(mut t) = v.ivars().tiles.try_borrow_mut() {
                    t.rest();
                }
                if let Ok(mut l) = v.ivars().lives.try_borrow_mut() {
                    l.rest();
                }
                if let Ok(mut x) = v.ivars().veils.try_borrow_mut() {
                    x.rest();
                }
                if let Ok(mut sl) = v.ivars().slides.try_borrow_mut() {
                    sl.rest();
                }
                if let Some(dark) = v.ivars().shown.get() {
                    if let Ok(mut imgs) = v.ivars().backdrop_images.try_borrow_mut() {
                        imgs[(!dark) as usize] = None;
                    }
                    *v.ivars().warm_backdrop.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
            }
            compact_later(20);
            give_back_soon();
        }
    });
}

/// A second after the last frame the memory that was freed goes back to macOS: the allocator would keep
/// tens of MB for later. Routine idle calls skip zone scans when little was allocated.
fn give_back_soon() {
    give_back_inner(1, false);
}

pub fn give_back_in(seconds: u64) {
    give_back_inner(seconds, true);
}

fn give_back_inner(seconds: u64, force: bool) {
    thread_local! {
        static ASKED: Cell<u32> = const { Cell::new(0) };
        static GIVEN: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    /// Seconds, where others keep coming: a clock that goes on is a frame each second.
    const AT_LEAST: u64 = 5;
    ASKED.set(ASKED.get().wrapping_add(1));
    let turn = ASKED.get();
    let Ok(at) = dispatch2::DispatchTime::try_from(std::time::Duration::from_secs(seconds)) else { return };
    let _ = dispatch2::DispatchQueue::main().after(at, move || {
        if force || ASKED.get() == turn || GIVEN.get().is_none_or(|t| t.elapsed().as_secs() >= AT_LEAST) {
            GIVEN.set(Some(Instant::now()));
            crate::memory::give_back_if_needed(force);
        }
    });
}

/// Immediately releases idle caches and spare surfaces when macOS reports memory pressure.
pub fn pressure_relief(view: &PageView) {
    let s = view.ivars();
    let still = s.link.borrow().is_none();
    if let Ok(mut p) = s.painter.try_borrow_mut() {
        if p.rest(false) {
            s.res.borrow().rest();
        }
    }
    if still {
        if let Ok(mut f) = s.frame.try_borrow_mut() {
            f.rest();
            s.kept.borrow_mut().1.rest();
            s.room.take();
        }
        if let Ok(mut t) = s.tiles.try_borrow_mut() {
            t.rest();
        }
        if let Ok(mut l) = s.lives.try_borrow_mut() {
            l.rest();
        }
        if let Ok(mut x) = s.veils.try_borrow_mut() {
            x.rest();
        }
        if let Ok(mut sl) = s.slides.try_borrow_mut() {
            sl.rest();
        }
    }
    if let Some(dark) = s.shown.get() {
        if let Ok(mut imgs) = s.backdrop_images.try_borrow_mut() {
            imgs[(!dark) as usize] = None;
        }
        *s.warm_backdrop.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    crate::memory::give_back_if_needed(true);
}



/// Opens the window. The app runs until `NSApplication::run` ends.
pub fn open(mtm: MainThreadMarker, doc: BaseDocument, logic: Box<dyn Logic>, title: &str, pictures: [String; 2], size: (f64, f64)) -> (Retained<NSWindow>, Retained<PageView>) {
    let frame = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: size.0, height: size.1 } };
    let how = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable | NSWindowStyleMask::FullSizeContentView;
    // SAFETY: a plain window; we keep it.
    let window = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(mtm.alloc(), frame, how, NSBackingStoreType::Buffered, false) };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str(title));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
    window.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
    window.setContentMinSize(CGSize { width: 480.0, height: 480.0 });
    let behind = NSView::initWithFrame(NSView::alloc(mtm), frame);
    behind.setWantsLayer(true);
    let picture = objc2_quartz_core::CALayer::new();
    // Below the page, which is a layer above it.
    picture.setZPosition(-1.0);
    if let Some(l) = behind.layer() {
        l.addSublayer(&picture);
    }
    // The page's own colour of each theme (`--bg-dark`).
    let [light, dark] = pictures.map(Picture::File);
    let backdrops = RefCell::new([Backdrop { picture: light, strength: 1.0, colour: [0.965, 0.961, 0.957] }, Backdrop { picture: dark, strength: 1.0, colour: [0.071; 3] }]);
    let state = State {
        behind: behind.clone(), picture: picture.clone(), backdrops, backdrop_images: RefCell::default(), warm_backdrop: std::sync::Arc::default(), shown: Cell::new(None),
        doc: RefCell::new(doc), logic: RefCell::new(logic), frame: RefCell::default(), res: RefCell::default(), tiles: RefCell::default(), lives: RefCell::default(), slides: RefCell::default(), veils: RefCell::default(), kept: RefCell::default(), room: RefCell::default(), painter: RefCell::default(),
        sized: Cell::new(Instant::now()), size: Cell::new(Size { width: 0.0, height: 0.0, scale: 2.0, dark: true }), buttons: Cell::new(MouseEventButtons::None), begun: Instant::now(), link: RefCell::default(), due: Cell::new(false), changed: Cell::new(true), last: Cell::default(), until: Cell::new(Instant::now()), spent: Cell::default(), away: Cell::new(false), covered: Cell::default(), small: RefCell::default(), looked: Cell::new(Instant::now()), hint: RefCell::default(), said: RefCell::default(), marked: RefCell::default(),
    };
    let view = PageView::alloc(mtm).set_ivars(Rc::new(state));
    // SAFETY: the superclass's initializer.
    let view: Retained<PageView> = unsafe { msg_send![super(view), initWithFrame: frame] };
    view.setWantsLayer(true);
    view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::Never);
    view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    behind.addSubview(&view);
    // SAFETY: a constant of the framework.
    view.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
    window.setContentView(Some(&behind));
    window.makeFirstResponder(Some(&view));
    let _: Option<&ProtocolObject<dyn NSObjectProtocol>> = None;
    let _: Option<&AnyObject> = None;
    window.center();
    view.fit();
    view.place_buttons();
    (window, view)
}

impl PageView {
    /// Gives the picture's memory back while nobody can see the window, not even macOS among all windows.
    pub fn put_away(&self) {
        let s = self.ivars();
        let Some(window) = self.window() else { return };
        // The Dock goes on showing a minimized one.
        if window.isMiniaturized() || s.away.get() {
            return;
        }
        if window.isVisible() {
            if s.covered.get().is_none_or(|t| t.elapsed().as_secs() < COVERED) {
                return;
            }
            // For Mission Control and for the moment in which the window in front goes away.
            let small = s.tiles.borrow().small(&s.over_it(&s.slides.borrow()));
            if let (Some(small), Some(parent)) = (small, self.layer()) {
                small.setFrame(self.bounds());
                parent.addSublayer(&small);
                *s.small.borrow_mut() = Some(small);
            }
        }
        s.away.set(true);
        let off = !window.isVisible();
        s.tiles.borrow_mut().clear(off);
        s.lives.borrow_mut().clear(off);
        s.slides.borrow_mut().clear(off);
        s.veils.borrow_mut().clear(off);
        crate::tiles::empty_old(off);
        *s.backdrop_images.borrow_mut() = [None, None];
        *s.warm_backdrop.lock().unwrap_or_else(|e| e.into_inner()) = None;
        s.kept.borrow_mut().1.forget();
        if off {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            // SAFETY: clearing layer contents when the window is hidden/closed.
            unsafe { s.picture.setContents(None) };
            CATransaction::commit();
            s.shown.set(None);
        }
        s.frame.take();
        s.room.take();
        if s.painter.borrow_mut().rest(true) {
            s.res.borrow().rest();
        } else {
            // The GPU is still at work on the last picture. Once more in a few seconds, or its memory would stay until the window is seen again.
            RESTS.set(objc2::rc::Weak::from(self));
            rest_later();
        }
        give_back_in(1);
    }

    /// Draws all of it again. Before the window is shown, so that it never comes up empty.
    pub fn bring_back(&self) {
        let s = self.ivars();
        if s.away.replace(false) {
            s.changed.set(true);
            // It goes in the moment in which the large one is there.
            if let Some(small) = s.small.take() {
                s.painter.borrow_mut().remove(small);
            }
            if s.shown.get().is_none() {
                let dark = s.size.get().dark;
                s.shown.set(Some(dark));
                s.backdrop(dark);
            }
            self.refresh();
        }
    }

    /// The pixels of every tile as they are, for checks: `tile-X-Y-WIDTH-HEIGHT.bgra`.
    pub fn write_tiles(&self, dir: &str) {
        use objc2_io_surface::IOSurfaceLockOptions as Lock;
        for p in self.ivars().picture_now(&self.ivars().slides.borrow()) {
            let (s, r) = (p.surface, p.area);
            let (w, h, row) = (s.width(), s.height(), s.bytes_per_row());
            // SAFETY: the memory is only read between lock and unlock, within its size.
            let all: Vec<u8> = unsafe {
                s.lock(Lock::ReadOnly, std::ptr::null_mut());
                let p = std::slice::from_raw_parts(s.base_address().as_ptr() as *const u8, row * h);
                let all = p.chunks(row).flat_map(|l| &l[..4 * w]).copied().collect();
                s.unlock(Lock::ReadOnly, std::ptr::null_mut());
                all
            };
            let _ = std::fs::write(format!("{dir}/tile-{}-{}-{w}-{h}.bgra", r.x0, r.y0), all);
        }
    }

    /// The page's own pixels as its layers show them, put together without the window server: for checks of `Tiles::compact`.
    pub fn own_pixels(&self) -> Vec<u32> {
        use objc2_io_surface::IOSurfaceLockOptions as Lock;
        let size = self.state().size.get();
        let (w, h) = ((size.width * size.scale).round() as usize, (size.height * size.scale).round() as usize);
        let mut all = vec![0u32; w * h];
        // Without what lies on the live canvases, which is over the others. What is scrolled is put over the page.
        let s = self.ivars();
        let tiles: Vec<_> = s.tiles.borrow().pictures().map(|p| (false, p)).collect();
        for (over, p) in tiles.into_iter().chain(s.slides.borrow().pictures().into_iter().chain(s.veils.borrow().pictures()).map(|(_, p)| (true, p))) {
            let ([x, y, kw, kh], [x0, y0, x1, y1]) = (p.kept, [p.area.x0, p.area.y0, p.area.x1, p.area.y1].map(|v| v as usize));
            // SAFETY: the memory is only read between lock and unlock, within its size.
            unsafe {
                p.surface.lock(Lock::ReadOnly, std::ptr::null_mut());
                for row in y0..y1.min(h) {
                    let line = (p.surface.base_address().as_ptr() as *const u8).add((y + (row - y0).min(kh - 1)) * p.surface.bytes_per_row()).cast::<u32>().add(x);
                    for column in x0..x1.min(w) {
                        let new = *line.add((column - x0).min(kw - 1));
                        let to = &mut all[row * w + column];
                        *to = if over { laid_over(new, *to) } else { new };
                    }
                }
                p.surface.unlock(Lock::ReadOnly, std::ptr::null_mut());
            }
        }
        all
    }

    /// For checks: the last frame drawn in one go, against what the layers show of it together. Values that are more than a few steps
    /// apart, the largest distance, a place for that, and how many lists had layers of their own. Without what lives on canvases.
    pub fn as_one(&self) -> Result<(usize, u32, [usize; 2], usize), String> {
        use crate::{metal::{Metal, To}, tiles};
        use objc2_io_surface::IOSurfaceLockOptions as Lock;
        let (s, size) = (self.ivars(), self.state().size.get());
        let (w, h) = ((size.width * size.scale).round() as usize, (size.height * size.scale).round() as usize);
        // Lists may have gone on since the last whole frame: what was shown until now has to be right for where they are.
        let any = s.slides.borrow().any();
        let on_their_way = any.then(|| {
            let shown = self.own_pixels();
            s.changed.set(true);
            self.refresh();
            shown
        });
        // After some seconds at rest its commands are gone: then there is nothing to compare with.
        if s.frame.borrow().rests() {
            return Ok((0, 0, [0, 0], 0));
        }
        let (frame, res, shown) = (s.frame.borrow(), s.res.borrow(), on_their_way.unwrap_or_else(|| self.own_pixels()));
        const SIDE: usize = 1024;
        let areas: Vec<_> = (0..h).step_by(SIDE).flat_map(|y| (0..w).step_by(SIDE).map(move |x| (x, y))).map(|(x, y)| kurbo::Rect::new(x as f64, y as f64, (x + SIDE).min(w) as f64, (y + SIDE).min(h) as f64)).collect();
        let (mut off, mut most, mut place) = (0, 0, [0, 0]);
        let mut whole = shown.clone();
        // A new one each time: letters and shadows are known by their addresses, and `Resources` may have others there by now.
        let mut gpu = Metal::new()?;
        for area in areas {
            let to = tiles::surface(area.width() as u32, area.height() as u32).ok_or("no surface")?;
            let ready = gpu.prepare(&frame, &res, &[area]);
            gpu.draw(&frame, &ready, &[To { surface: &to, area, parts: &frame.all_parts(area), onto: false }])?;
            // SAFETY: the memory is only read between lock and unlock, within its size.
            unsafe {
                to.lock(Lock::ReadOnly, std::ptr::null_mut());
                for y in 0..to.height() {
                    let line = std::slice::from_raw_parts((to.base_address().as_ptr() as *const u8).add(y * to.bytes_per_row()).cast::<u32>(), to.width());
                    for (x, right) in line.iter().enumerate() {
                        let at = [area.x0 as usize + x, area.y0 as usize + y];
                        let is = shown[at[1] * w + at[0]];
                        whole[at[1] * w + at[0]] = *right;
                        if is == *right || frame.lives.iter().any(|l| l.hole.contains((at[0] as f64, at[1] as f64))) {
                            continue;
                        }
                        let far = (0..4).map(|i| (is >> (8 * i) & 255).abs_diff(right >> (8 * i) & 255)).max().unwrap_or(0);
                        off += (far > 3) as usize;
                        if far > most {
                            (most, place) = (far, at);
                        }
                    }
                }
                to.unlock(Lock::ReadOnly, std::ptr::null_mut());
            }
        }
        if off > 0 && std::env::var_os("MYBRIR_WHY").is_some() {
            println!("WRONG: {off} values at {place:?}");
        }
        // `DUMP=DIR`: both, if they differ, as they are in memory.
        if let (Ok(dir), true) = (std::env::var("DUMP"), off > 0) {
            for (name, p) in [("layers", &shown), ("once", &whole)] {
                let bytes: Vec<u8> = p.iter().flat_map(|p| p.to_le_bytes()).collect();
                std::fs::write(format!("{dir}/{name}-{w}x{h}.bgra"), bytes).map_err(|e| e.to_string())?;
            }
            println!("     {} veils, live {:?}", frame.veils.len(), frame.lives.iter().map(|l| l.hole).collect::<Vec<_>>());
        }
        Ok((off, most, place, frame.slides.len()))
    }

    /// What takes them, for checks.
    pub fn pictures_by_part(&self) -> String {
        let (tiles, lives) = (self.ivars().tiles.borrow(), self.ivars().lives.borrow());
        format!("page {:.1} ({} layers, {} below), spare {:.1} MB; {}", crate::tiles::bytes(tiles.surfaces()) as f64 / 1048576.0, tiles.layers(&[]), tiles.layers(&lives.holes()), tiles.spare() as f64 / 1048576.0, lives.details())
    }

    /// Bytes of all pictures of the window, for checks.
    pub fn pictures(&self) -> usize {
        let (tiles, lives) = (self.ivars().tiles.borrow(), self.ivars().lives.borrow());
        let (slides, veils) = (self.ivars().slides.borrow(), self.ivars().veils.borrow());
        crate::tiles::bytes(tiles.surfaces().chain(lives.surfaces()).chain(slides.surfaces()).chain(veils.surfaces())) + tiles.spare() + lives.spare() + slides.spare() + veils.spare()
    }

    pub fn state(&self) -> &Rc<State> {
        self.ivars()
    }
}
