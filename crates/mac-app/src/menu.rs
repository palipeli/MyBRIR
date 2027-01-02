//! The menu bar: the app's own menu, and an item that is there while the window is closed: a small spectrum, the presets, and all effects of
//! the stack in a menu of their own, where they are switched without closing it (owner, 2027-01-01: no sliders, and nothing that needs the
//! window anyway). The entries are made when it is opened and go after it has closed: at rest it costs nothing. What is drawn in it
//! (`menu_views.rs`) moves only while it is open and something plays.

use std::{cell::{Cell, RefCell}, time::Instant};

use block2::RcBlock;
use objc2::{define_class, msg_send, AnyThread, rc::Retained, runtime::{ProtocolObject, Sel}, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::*;
use objc2_core_foundation::{CGSize, CFRetained, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver};
use objc2_foundation::*;
use objc2_quartz_core::CATransaction;
use page::menubar as bar;
use webish::dom;

use crate::{menu_views::{check_mark, Header, light, Meter, StackRow, What}, window::PageView};

/// Seconds between two looks at what plays, and while nothing does.
const FAST: f64 = 1.0 / 15.0;
const SLOW: f64 = 0.5;

/// What exists only while the menu is open.
struct Open {
    status: Retained<NSMenuItem>,
    header: Header,
    rows: Vec<(Retained<NSMenuItem>, StackRow)>,
    meter: Meter,
    /// The line under the pointer, or where the arrow keys are, and what shows that.
    lit: Option<usize>,
    light: Retained<NSBox>,
}

pub struct State {
    window: Retained<NSWindow>,
    view: Retained<PageView>,
    open: RefCell<Option<Open>>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    keys: RefCell<Option<CFRetained<CFRunLoopObserver>>>,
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

    /// Of the menu, and of the one with the effects in it: that one comes and goes while the other is open, and is filled with it.
    unsafe impl NSMenuDelegate for Menus {
        #[unsafe(method(menuNeedsUpdate:))]
        fn fill(&self, menu: &NSMenu) {
            if !within(menu) {
                self.entries(menu);
            }
        }
        #[unsafe(method(menuWillOpen:))]
        fn opens(&self, menu: &NSMenu) {
            if !within(menu) {
                self.begin();
            }
        }
        #[unsafe(method(menuDidClose:))]
        fn closed(&self, menu: &NSMenu) {
            if within(menu) { self.light(None) } else { self.end(menu) }
        }
        #[unsafe(method(menu:willHighlightItem:))]
        fn lights(&self, menu: &NSMenu, item: Option<&NSMenuItem>) {
            // "Effects" itself stays lit while the pointer is in its menu.
            if within(menu) || !item.is_some_and(|i| i.submenu().is_some_and(|m| self.has_stack(&m))) {
                self.light(item);
            }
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
        #[unsafe(method(choosePreset:))]
        fn choose_preset(&self, item: &NSMenuItem) {
            // SAFETY: `entries` gives strings only.
            let id = unsafe { item.representedObject() }.and_then(|o| o.downcast::<NSString>().ok()).map_or(String::new(), |s| s.to_string());
            self.act(|| bar::load_preset(&id));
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

/// It is the menu of an entry in another one.
fn within(menu: &NSMenu) -> bool {
    // SAFETY: only asked whether there is one.
    unsafe { menu.supermenu() }.is_some()
}

/// macOS gives the marks a column only if an entry of its own has one: its texts are to begin where the meters and those of the effects do.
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

    /// The line `at` of the stack was clicked. First what is heard and the marks, then the page, which takes longer. The menu stays open.
    pub fn switch(&self, at: usize) {
        let Some((what, on)) = self.ivars().open.borrow().as_ref().and_then(|o| o.rows.get(at)).map(|r| (r.1.what, r.1.state().0)) else { return };
        let (which, to) = match what {
            What::Effect(i) => (Some(i), !on),
            What::All(to) => (None, to),
        };
        self.page(|| bar::switch(which, to));
        self.sync();
        // On the screen now, not when all is done.
        CATransaction::flush();
        self.page(|| bar::switched(which));
        self.ivars().view.run();
    }

    /// The marks and the telemetry header follow the page.
    fn sync(&self) {
        let s = self.ivars();
        if s.open.borrow().is_none() {
            return;
        }
        let (telemetry, effects) = self.page(|| (bar::telemetry(), bar::effects()));
        let open = s.open.borrow();
        let Some(o) = &*open else { return };
        self.say(&o.status, &o.header, &telemetry);
        for (_, row) in &o.rows {
            if let What::Effect(i) = row.what {
                if let Some(e) = effects.iter().find(|e| e.index == i) {
                    row.set(e.on, e.counts);
                }
            }
        }
    }

    /// Updates the symmetric telemetry header; full capture status lives in its tooltip.
    fn say(&self, item: &NSMenuItem, header: &Header, t: &bar::Telemetry) {
        header.update(t);
        item.setToolTip((!t.detail.is_empty()).then(|| NSString::from_str(&t.detail)).as_deref());
    }

    fn has_stack(&self, menu: &NSMenu) -> bool {
        // SAFETY: only compared.
        self.ivars().open.borrow().as_ref().and_then(|o| o.rows.first()).and_then(|r| unsafe { r.0.menu() }).is_some_and(|m| std::ptr::eq(&*m, menu))
    }

    pub fn light(&self, item: Option<&NSMenuItem>) {
        let mut open = self.ivars().open.borrow_mut();
        let Some(o) = &mut *open else { return };
        let lit = o.rows.iter().position(|(i, _)| item.is_some_and(|x| std::ptr::eq(x, &**i)));
        if lit == o.lit {
            return;
        }
        if let Some(old) = o.lit.take() {
            o.rows[old].1.light(None);
        }
        match lit {
            Some(n) => o.rows[n].1.light(Some(&o.light)),
            None => o.light.removeFromSuperview(),
        }
        o.lit = lit;
    }

    /// Return, Enter and the space bar switch the line where the arrow keys are, as a click does.
    pub fn key(&self, code: u16) -> bool {
        let lit = self.ivars().open.borrow().as_ref().and_then(|o| o.lit);
        match lit.filter(|_| matches!(code, 36 | 49 | 76)) {
            Some(n) => {
                self.switch(n);
                true
            }
            None => false,
        }
    }

    /// A menu gives its keys to nobody: they are taken from the queue before it looks there.
    pub fn take_keys(&self) {
        let app = NSApplication::sharedApplication(self.mtm());
        // SAFETY: a constant of the framework.
        let next = |take: bool| app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::KeyDown, None, unsafe { NSEventTrackingRunLoopMode }, take);
        while next(false).is_some_and(|e| self.key(e.keyCode())) {
            next(true);
        }
    }

    /// The menu is on the screen: what moves begins.
    pub fn begin(&self) {
        let s = self.ivars();
        s.turn.set(s.turn.get().wrapping_add(1));
        self.page(|| {
            page::listen(true);
            bar::opens();
        });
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
        if rests || s.looks.get() % 15 == 0 {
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

    /// For checks: of each line whether it is on, whether its section is, too, and whether it is lit.
    pub fn lines(&self) -> Vec<(bool, bool, bool)> {
        self.ivars().open.borrow().iter().flat_map(|o| &o.rows).map(|r| r.1.state()).collect()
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
        let (telemetry, effects, accent) = self.page(|| (bar::telemetry(), bar::effects(), bar::accent()));
        let (presets, preset, own) = self.page(|| (bar::presets(), bar::preset(), bar::own_preset()));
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

        let header = Header::new(mtm);
        let first = add(menu, "Telemetry", None, "");
        first.setView(Some(&header.view));
        self.say(&first, &header, &telemetry);
        // Its view is what makes the menu as wide as it is.
        let meter = Meter::new(mtm, accent);
        let holder = item(mtm, "Level", None, "");
        holder.setView(Some(&meter.view));
        holder.setEnabled(false);
        menu.addItem(&holder);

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

        let m = part("Effects");
        m.setDelegate(Some(ProtocolObject::from_ref(self)));
        // The whole stack, as it is in the Effects menu of the page.
        let (mark, all) = (check_mark(), [("Turn All On", What::All(true)), ("Turn All Off", What::All(false))]);
        let all = all.iter().filter(|_| !effects.is_empty()).map(|a| (a.0.to_string(), a.1, false, false, (false, true)));
        let lines = effects.iter().map(|e| (short(&e.name), What::Effect(e.index), e.inside, e.section, (e.on, e.counts))).chain(all);
        let rows: Vec<_> = lines.enumerate().map(|(at, (name, what, inside, section, (on, counts)))| {
            if what == What::All(true) {
                line(&m);
            }
            let row = StackRow::new(mtm, &name, what, inside, section, at, self, mark.as_deref());
            row.begin(on, counts);
            let holder = item(mtm, &name, None, "");
            holder.setView(Some(&row.view));
            m.addItem(&holder);
            (holder, row)
        }).collect();
        if rows.is_empty() {
            add(&m, "No effects", None, "");
        }
        let wide = rows.iter().map(|r| r.1.wide()).fold(0.0, f64::max).ceil();
        rows.iter().for_each(|(_, r)| r.view.setFrameSize(CGSize { width: wide, height: r.view.frame().size.height }));

        line(menu);
        let open_item = add(menu, "Open MyBRIR", Some(sel!(openWindow:)), "");
        keep_column(&open_item);
        menu.addItem(&item(mtm, "Quit MyBRIR", Some(sel!(terminate:)), "q"));
        self.ivars().open.replace(Some(Open { status: first, header, rows, meter, lit: None, light: light(mtm) }));
        self.sync();
    }

    /// Without the item in the menu bar, for checks.
    pub fn new(window: &Retained<NSWindow>, view: &Retained<PageView>) -> Retained<Menus> {
        let this = Menus::alloc(window.mtm()).set_ivars(State {
            window: window.clone(), view: view.clone(), open: RefCell::default(), timer: RefCell::default(), keys: RefCell::default(),
            looked: Cell::default(), looks: Cell::default(), turn: Cell::default(),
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
