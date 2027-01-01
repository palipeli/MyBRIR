//! The menu bar: the app's own menu, and an item that is there while the window is closed. Its entries press the
//! page's buttons and move its controls. They are made when it is opened and go after it has closed: at rest it
//! costs nothing. What is drawn in it (`menu_views.rs`) moves only while it is open and something plays.

use std::{cell::{Cell, RefCell}, time::Instant};

use block2::RcBlock;
use objc2::{define_class, msg_send, AnyThread, rc::Retained, runtime::{ProtocolObject, Sel}, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::*;
use objc2_core_foundation::{CFRetained, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver};
use objc2_foundation::*;
use page::menubar as bar;
use webish::dom;

use crate::{menu_views::{Meter, Slider, SliderRow}, window::PageView};

/// Seconds between two looks at what plays, and while nothing does.
const FAST: f64 = 1.0 / 20.0;
const SLOW: f64 = 0.5;

/// What exists only while the menu is open.
struct Open {
    status: Retained<NSMenuItem>,
    toggles: [Retained<NSMenuItem>; 4],
    rows: Vec<(Retained<NSMenuItem>, SliderRow)>,
    meter: Meter,
    /// The row under the pointer, or where the arrow keys are.
    lit: Option<usize>,
}

pub struct State {
    window: Retained<NSWindow>,
    view: Retained<PageView>,
    open: RefCell<Option<Open>>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    keys: RefCell<Option<CFRetained<CFRunLoopObserver>>>,
    /// A slider is being dragged.
    held: Cell<bool>,
    pretended: Cell<bool>,
    looked: Cell<Option<Instant>>,
    looks: Cell<u32>,
    /// Counts openings, so that what an older one left to do is not done to a newer one.
    turn: Cell<u32>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses; nothing is done in drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    pub struct Menus;

    unsafe impl NSObjectProtocol for Menus {}

    unsafe impl NSApplicationDelegate for Menus {
        /// A click on the Dock's icon.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _: &NSApplication, _: bool) -> bool {
            self.show();
            false
        }
    }

    unsafe impl NSMenuDelegate for Menus {
        #[unsafe(method(menuNeedsUpdate:))]
        fn fill(&self, menu: &NSMenu) {
            self.entries(menu);
        }
        #[unsafe(method(menuWillOpen:))]
        fn opens(&self, _: &NSMenu) {
            self.begin();
        }
        #[unsafe(method(menuDidClose:))]
        fn closed(&self, menu: &NSMenu) {
            self.end(menu);
        }
        #[unsafe(method(menu:willHighlightItem:))]
        fn lights(&self, _: &NSMenu, item: Option<&NSMenuItem>) {
            self.light(item);
        }
    }

    impl Menus {
        #[unsafe(method(openWindow:))]
        fn open_window(&self, _: Option<&NSMenuItem>) {
            self.show();
        }
        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _: Option<&NSMenuItem>) {
            self.show();
            self.act(bar::show_settings);
        }
        #[unsafe(method(toggleLive:))]
        fn toggle_live(&self, _: Option<&NSMenuItem>) {
            self.act(bar::toggle_live);
        }
        #[unsafe(method(toggleDsp:))]
        fn toggle_dsp(&self, _: Option<&NSMenuItem>) {
            self.act(bar::toggle_dsp);
        }
        #[unsafe(method(toggleLimiter:))]
        fn toggle_limiter(&self, _: Option<&NSMenuItem>) {
            self.act(bar::toggle_limiter);
        }
        /// Of the entry, and of the button by the volume.
        #[unsafe(method(toggleMute:))]
        fn toggle_mute(&self, _: Option<&NSObject>) {
            self.act(bar::toggle_mute);
        }
        #[unsafe(method(slid:))]
        fn slid(&self, slider: &Slider) {
            self.slide(slider.tag() as usize, slider.doubleValue());
        }
        #[unsafe(method(choosePreset:))]
        fn choose_preset(&self, item: &NSMenuItem) {
            // SAFETY: `entries` gives strings only.
            let id = unsafe { item.representedObject() }.and_then(|o| o.downcast::<NSString>().ok()).map_or(String::new(), |s| s.to_string());
            self.act(|| bar::load_preset(&id));
        }
        #[unsafe(method(toggleEffect:))]
        fn toggle_effect(&self, item: &NSMenuItem) {
            self.act(|| bar::set_effect(item.tag() as usize, item.state() != NSControlStateValueOn));
        }
        #[unsafe(method(allEffects:))]
        fn all_effects(&self, item: &NSMenuItem) {
            self.act(|| bar::all_effects(item.tag() == 1));
        }
        #[unsafe(method(showRooms:))]
        fn show_rooms(&self, _: Option<&NSMenuItem>) {
            self.show();
            self.act(bar::show_rooms);
        }
        #[unsafe(method(askForRoom:))]
        fn ask_for_room(&self, _: Option<&NSMenuItem>) {
            self.show();
            self.act(bar::ask_for_room);
        }
        #[unsafe(method(unloadRoom:))]
        fn unload_room(&self, _: Option<&NSMenuItem>) {
            self.act(bar::unload_room);
        }
    }
);

fn item(mtm: MainThreadMarker, title: &str, action: Option<Sel>, key: &str) -> Retained<NSMenuItem> {
    // SAFETY: the actions given exist, in `Menus` or in AppKit.
    unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), &NSString::from_str(title), action, &NSString::from_str(key)) }
}

fn mark(on: bool) -> NSControlStateValue {
    if on { NSControlStateValueOn } else { NSControlStateValueOff }
}

/// macOS gives the marks a column only while there is one, and all texts would move when the last one goes.
pub fn keep_column(i: &NSMenuItem) {
    i.setOffStateImage(Some(&NSImage::initWithSize(NSImage::alloc(), NSSize { width: 13.0, height: 13.0 })));
}

/// Names of files can be very long: the menu is not to grow with them.
fn short(name: &str) -> String {
    if name.chars().count() <= 44 { name.into() } else { name.chars().take(28).chain(['…']).chain(name.chars().rev().take(14).collect::<Vec<_>>().into_iter().rev()).collect() }
}

impl Menus {
    fn show(&self) {
        let s = self.ivars();
        s.view.bring_back();
        s.window.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(self.mtm()).activate();
    }

    fn page<T>(&self, f: impl FnOnce() -> T) -> T {
        dom::enter(&mut self.ivars().view.state().doc.borrow_mut(), f)
    }

    /// Changes something on the page, and shows here what has become of it.
    fn act(&self, f: impl FnOnce()) {
        self.page(f);
        self.ivars().view.run();
        self.sync();
    }

    /// A drag begins or ends: one step to undo.
    pub fn held(&self, on: bool) {
        if !on && self.pressed() {
            return;
        }
        if self.ivars().held.replace(on) != on {
            self.page(if on { bar::begins } else { bar::ends });
        }
    }

    fn pressed(&self) -> bool {
        self.ivars().pretended.get() || NSEvent::pressedMouseButtons() & 1 != 0
    }

    /// For checks: the pointer's button is held down.
    pub fn pretend(&self, on: bool) {
        self.ivars().pretended.set(on);
    }

    /// The slider of row `at` has this value now.
    pub fn slide(&self, at: usize, value: f64) {
        let Some(control) = self.ivars().open.borrow().as_ref().and_then(|o| o.rows.get(at)).map(|r| r.1.control) else { return };
        self.held(true);
        let text = self.page(|| bar::set(control, value));
        // At once by key, wheel or VoiceOver, else when the pointer lets go.
        self.held(false);
        self.ivars().view.run();
        if let Some(o) = &*self.ivars().open.borrow() {
            o.rows[at].1.read(&text);
        }
        if control == bar::Control::Volume {
            self.sync();
        }
    }

    /// The marks and the first line follow the page.
    fn sync(&self) {
        let s = self.ivars();
        if s.open.borrow().is_none() {
            return;
        }
        let (m, volume) = self.page(|| (bar::marks(), bar::rows().into_iter().find(|r| r.control == bar::Control::Volume)));
        let open = s.open.borrow();
        let Some(o) = &*open else { return };
        let status = NSString::from_str(&short(&m.status));
        if *o.status.title() != *status {
            o.status.setTitle(&status);
        }
        for (i, on) in o.toggles.iter().zip([m.live, m.dsp, m.limiter, m.muted]) {
            if i.state() != mark(on) {
                i.setState(mark(on));
            }
        }
        if let Some(((_, row), v)) = o.rows.iter().find(|r| r.1.control == bar::Control::Volume).zip(volume) {
            row.read(&v.text);
            row.muted(m.muted);
        }
    }

    pub fn light(&self, item: Option<&NSMenuItem>) {
        let mut open = self.ivars().open.borrow_mut();
        let Some(o) = &mut *open else { return };
        o.lit = o.rows.iter().position(|(i, r)| r.slider.isEnabled() && item.is_some_and(|x| std::ptr::eq(x, &**i)));
        for (n, (_, r)) in o.rows.iter().enumerate() {
            r.light(o.lit == Some(n));
        }
    }

    /// The left and right arrows move the slider of the row they are in; in all others they are the menu's.
    pub fn arrow(&self, code: u16) -> bool {
        let by = match code { 123 => -1.0, 124 => 1.0, _ => return false };
        let to = {
            let open = self.ivars().open.borrow();
            let Some((at, (_, r))) = open.as_ref().and_then(|o| o.lit.map(|n| (n, &o.rows[n]))) else { return false };
            r.slider.setDoubleValue(r.slider.doubleValue() + by * r.step);
            (at, r.slider.doubleValue())
        };
        self.slide(to.0, to.1);
        true
    }

    /// A menu gives its keys to nobody: they are taken from the queue before it looks there.
    pub fn take_keys(&self) {
        let app = NSApplication::sharedApplication(self.mtm());
        // SAFETY: a constant of the framework.
        let next = |take: bool| app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::KeyDown, None, unsafe { NSEventTrackingRunLoopMode }, take);
        while next(false).is_some_and(|e| self.arrow(e.keyCode())) {
            next(true);
        }
    }

    /// The menu is on the screen: what moves begins.
    pub fn begin(&self) {
        let s = self.ivars();
        s.turn.set(s.turn.get().wrapping_add(1));
        self.page(|| page::listen(true));
        s.looked.set(None);
        self.look();
        let (this, busy) = (objc2::rc::Weak::from(self), Cell::new(false));
        let block = RcBlock::new(move |_: *mut CFRunLoopObserver, _: CFRunLoopActivity| {
            // Looking into the queue runs the loop.
            if !busy.replace(true) {
                if let Some(m) = this.load() {
                    m.take_keys();
                }
                busy.set(false);
            }
        });
        // SAFETY: the block and the loop are the main thread's; the mode is a constant.
        unsafe {
            let keys = CFRunLoopObserver::with_handler(None, CFRunLoopActivity::BeforeSources.0 | CFRunLoopActivity::BeforeWaiting.0, true, 0, Some(&block));
            if let (Some(k), Some(l)) = (&keys, CFRunLoop::main()) {
                l.add_observer(Some(k), Some(&*(NSEventTrackingRunLoopMode as *const NSString).cast()));
            }
            s.keys.replace(keys);
        }
    }

    /// One look at what plays, and when the next one comes.
    fn look(&self) {
        let s = self.ivars();
        // The pointer let go of a slider.
        self.held(false);
        // Not while the page is busy: the next look comes soon enough.
        let rate = s.view.state().doc.try_borrow_mut().ok().and_then(|mut d| dom::enter(&mut d, bar::playing));
        let since = s.looked.replace(Some(Instant::now())).map_or(0.0, |t| t.elapsed().as_secs_f32());
        let rests = {
            let mut open = s.open.borrow_mut();
            let Some(o) = &mut *open else { return };
            o.meter.look(rate, since);
            rate.is_none() && o.meter.rests
        };
        // The first line changes by itself, too.
        s.looks.set(s.looks.get().wrapping_add(1));
        if rests || s.looks.get() % 20 == 0 {
            self.sync();
        }
        let gap = if rests { SLOW } else { FAST };
        if s.timer.borrow().as_ref().is_some_and(|t| t.timeInterval() == gap) {
            return;
        }
        let this = objc2::rc::Weak::from(self);
        let block = RcBlock::new(move |t: std::ptr::NonNull<NSTimer>| match this.load() {
            Some(m) => m.look(),
            // SAFETY: the timer that calls this.
            None => unsafe { t.as_ref() }.invalidate(),
        });
        // SAFETY: the block and the loop are the main thread's. An open menu has a mode of its own: the common ones.
        let timer = unsafe {
            let t = NSTimer::timerWithTimeInterval_repeats_block(gap, true, &block);
            t.setTolerance(gap / 5.0);
            NSRunLoop::currentRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes);
            t
        };
        if let Some(old) = s.timer.replace(Some(timer)) {
            old.invalidate();
        }
    }

    /// Nothing moves any more at once; what was made goes a moment later, for what was chosen is told only after this.
    pub fn end(&self, menu: &NSMenu) {
        let s = self.ivars();
        if let Some(t) = s.timer.take() {
            t.invalidate();
        }
        if let Some(k) = s.keys.take() {
            k.invalidate();
        }
        self.held(false);
        self.page(|| page::listen(false));
        let (turn, this, menu) = (s.turn.get(), objc2::rc::Weak::from(self), menu.retain());
        let block = RcBlock::new(move |_: std::ptr::NonNull<NSTimer>| {
            if let Some(m) = this.load().filter(|m| m.ivars().turn.get() == turn) {
                menu.removeAllItems();
                m.ivars().open.take();
                crate::window::give_back_in(1);
            }
        });
        // SAFETY: as above.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.3, false, &block) };
    }

    /// For checks: how often it has looked at what plays.
    pub fn looks(&self) -> u32 {
        self.ivars().looks.get()
    }

    /// For checks: nothing of an opened menu is left.
    pub fn at_rest(&self) -> bool {
        let s = self.ivars();
        s.open.borrow().is_none() && s.timer.borrow().is_none() && s.keys.borrow().is_none()
    }

    /// The entries as the page is now.
    pub fn entries(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        let (marks, rows, accent) = self.page(|| (bar::marks(), bar::rows(), bar::accent()));
        let (presets, preset, own) = self.page(|| (bar::presets(), bar::preset(), bar::own_preset()));
        let (effects, room) = self.page(|| (bar::effects(), bar::room()));
        menu.removeAllItems();
        menu.setAutoenablesItems(false);
        let add = |menu: &NSMenu, title: &str, action: Option<Sel>, key: &str| {
            let i = item(mtm, title, action, key);
            // SAFETY: this object has the actions, and lives as long as the app.
            unsafe { i.setTarget(Some(self)) };
            i.setEnabled(action.is_some());
            menu.addItem(&i);
            i
        };
        let line = |menu: &NSMenu| menu.addItem(&NSMenuItem::separatorItem(mtm));
        let part = |title: &str| {
            let m = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(title));
            m.setAutoenablesItems(false);
            let holder = item(mtm, title, None, "");
            holder.setSubmenu(Some(&m));
            menu.addItem(&holder);
            m
        };

        let status = add(menu, &short(&marks.status), None, "");
        let meter = Meter::new(mtm, accent);
        let holder = item(mtm, "Level", None, "");
        holder.setView(Some(&meter.view));
        holder.setEnabled(false);
        menu.addItem(&holder);
        let rows = rows.iter().enumerate().map(|(n, r)| {
            let row = SliderRow::new(r, n as isize, self);
            let holder = item(mtm, r.label, None, "");
            holder.setView(Some(&row.view));
            menu.addItem(&holder);
            (holder, row)
        }).collect();
        line(menu);
        let toggles = [("Live Input", sel!(toggleLive:)), ("DSP", sel!(toggleDsp:)), ("Limiter", sel!(toggleLimiter:)), ("Mute", sel!(toggleMute:))].map(|(t, a)| add(menu, t, Some(a), ""));
        keep_column(&toggles[0]);
        line(menu);

        let m = part("Presets");
        // One that is not in the library is named all the same.
        if !preset.is_empty() && !presets.iter().any(|p| p.now) {
            add(&m, &short(&preset), None, "").setState(mark(true));
            line(&m);
        }
        for p in &presets {
            let i = add(&m, &short(&p.name), Some(sel!(choosePreset:)), "");
            // SAFETY: a string, as `choosePreset:` expects.
            unsafe { i.setRepresentedObject(Some(&NSString::from_str(&p.id))) };
            i.setState(mark(p.now));
        }
        if presets.is_empty() {
            add(&m, "The library is empty", None, "");
        }
        line(&m);
        add(&m, &own, Some(sel!(choosePreset:)), "");

        let m = part("Room");
        match &room {
            Some(name) => add(&m, &short(name), None, "").setState(mark(true)),
            None => drop(add(&m, "No room loaded", None, "")),
        }
        line(&m);
        add(&m, "Choose a Room…", Some(sel!(showRooms:)), "");
        add(&m, "Load a BRIR File…", Some(sel!(askForRoom:)), "");
        add(&m, "Unload the Room", room.is_some().then_some(sel!(unloadRoom:)), "");

        let m = part("Effects");
        for e in &effects {
            let i = add(&m, &short(&e.name), Some(sel!(toggleEffect:)), "");
            i.setTag(e.index as isize);
            i.setState(match (e.on, e.counts) {
                (true, true) => NSControlStateValueOn,
                // On, but its section is off.
                (true, false) => NSControlStateValueMixed,
                _ => NSControlStateValueOff,
            });
            i.setIndentationLevel(e.inside as isize);
        }
        if effects.is_empty() {
            add(&m, "No effects", None, "");
        }
        line(&m);
        let some = !effects.is_empty();
        add(&m, "Turn All On", some.then_some(sel!(allEffects:)), "").setTag(1);
        add(&m, "Turn All Off", some.then_some(sel!(allEffects:)), "");

        line(menu);
        add(menu, "Open MyBRIR", Some(sel!(openWindow:)), "");
        add(menu, "Settings…", Some(sel!(openSettings:)), ",");
        menu.addItem(&item(mtm, "Quit MyBRIR", Some(sel!(terminate:)), "q"));
        self.ivars().open.replace(Some(Open { status, toggles, rows, meter, lit: None }));
        self.sync();
    }

    /// Without the item in the menu bar, for checks.
    pub fn new(window: &Retained<NSWindow>, view: &Retained<PageView>) -> Retained<Menus> {
        let this = Menus::alloc(window.mtm()).set_ivars(State {
            window: window.clone(), view: view.clone(), open: RefCell::default(), timer: RefCell::default(), keys: RefCell::default(),
            held: Cell::default(), pretended: Cell::default(), looked: Cell::default(), looks: Cell::default(), turn: Cell::default(),
        });
        // SAFETY: NSObject's initializer.
        unsafe { msg_send![super(this), init] }
    }

    /// Held as long as the app runs, with the item in the menu bar.
    pub fn install(window: &Retained<NSWindow>, view: &Retained<PageView>) -> (Retained<Menus>, Retained<NSStatusItem>) {
        let mtm = window.mtm();
        let app = NSApplication::sharedApplication(mtm);
        let this = Menus::new(window, view);
        app.setDelegate(Some(ProtocolObject::from_ref(&*this)));

        let bar = NSMenu::new(mtm);
        let part = |title: &str, items: &[Retained<NSMenuItem>]| {
            let menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(title));
            items.iter().for_each(|i| menu.addItem(i));
            let holder = NSMenuItem::new(mtm);
            holder.setSubmenu(Some(&menu));
            bar.addItem(&holder);
            menu
        };
        let others = item(mtm, "Hide Others", Some(sel!(hideOtherApplications:)), "h");
        others.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
        let settings = item(mtm, "Settings…", Some(sel!(openSettings:)), ",");
        // SAFETY: this object has the action, and lives as long as the app.
        unsafe { settings.setTarget(Some(&*this)) };
        part("MyBRIR", &[
            item(mtm, "About MyBRIR", Some(sel!(orderFrontStandardAboutPanel:)), ""),
            NSMenuItem::separatorItem(mtm),
            settings,
            NSMenuItem::separatorItem(mtm),
            item(mtm, "Hide MyBRIR", Some(sel!(hide:)), "h"),
            others,
            NSMenuItem::separatorItem(mtm),
            item(mtm, "Quit MyBRIR", Some(sel!(terminate:)), "q"),
        ]);
        // To whoever has the keyboard: the page (`PageView`), or a field in a dialog of macOS. macOS adds its table of characters and dictation.
        let redo = item(mtm, "Redo", Some(sel!(redo:)), "z");
        redo.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Shift);
        part("Edit", &[
            item(mtm, "Undo", Some(sel!(undo:)), "z"),
            redo,
            NSMenuItem::separatorItem(mtm),
            item(mtm, "Cut", Some(sel!(cut:)), "x"),
            item(mtm, "Copy", Some(sel!(copy:)), "c"),
            item(mtm, "Paste", Some(sel!(paste:)), "v"),
            item(mtm, "Select All", Some(sel!(selectAll:)), "a"),
        ]);
        let full = item(mtm, "Enter Full Screen", Some(sel!(toggleFullScreen:)), "f");
        full.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Control);
        let windows = part("Window", &[
            item(mtm, "Minimize", Some(sel!(performMiniaturize:)), "m"),
            item(mtm, "Close", Some(sel!(performClose:)), "w"),
            full,
        ]);
        app.setMainMenu(Some(&bar));
        app.setWindowsMenu(Some(&windows));

        let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        if let Some(b) = status.button(mtm) {
            let picture = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str("headphones"), Some(&NSString::from_str("MyBRIR")));
            match &picture {
                Some(p) => b.setImage(Some(p)),
                None => b.setTitle(&NSString::from_str("BRIR")),
            }
        }
        let menu = NSMenu::new(mtm);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*this)));
        status.setMenu(Some(&menu));
        (this, status)
    }
}
