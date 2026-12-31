//! The menu bar: the app's own menu, and an item that is there while the window is closed. Its entries
//! press the page's buttons, and their texts are made when it is opened: at rest it costs nothing.

use objc2::{define_class, msg_send, rc::Retained, runtime::ProtocolObject, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use webish::{dom, JsValue};

use crate::window::PageView;

pub struct State {
    window: Retained<NSWindow>,
    view: Retained<PageView>,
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
    }

    impl Menus {
        #[unsafe(method(openWindow:))]
        fn open_window(&self, _: Option<&NSMenuItem>) {
            self.show();
        }
        #[unsafe(method(toggleLive:))]
        fn toggle_live(&self, _: Option<&NSMenuItem>) {
            self.press("liveInputToggleBtn");
        }
        #[unsafe(method(toggleEffects:))]
        fn toggle_effects(&self, _: Option<&NSMenuItem>) {
            self.press("audioDspToggleBtn");
        }
    }
);

fn item(mtm: MainThreadMarker, title: &str, action: Option<objc2::runtime::Sel>, key: &str) -> Retained<NSMenuItem> {
    // SAFETY: the actions given exist, in `Menus` or in AppKit.
    unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), &NSString::from_str(title), action, &NSString::from_str(key)) }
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

    fn press(&self, id: &str) {
        self.page(|| {
            let _ = dom::document().call("getElementById", &[id.into()]).and_then(|e| e.call("click", &[]));
        });
        self.ivars().view.run();
    }

    pub fn entries(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        let (status, wants, on) = self.page(|| {
            let w = dom::window();
            let status = dom::document().call("getElementById", &["liveRoutingStatusText".into()]).map(|e| e.get("textContent").text()).unwrap_or_default();
            let is = |o: &str, k: &str| JsValue::is_truthy(&w.get(o).get(k));
            (status, is("liveRoutingState", "wantActive"), is("audioEngine", "dspActive"))
        });
        menu.removeAllItems();
        menu.setAutoenablesItems(false);
        let add = |title: &str, action: Option<objc2::runtime::Sel>| {
            let i = item(mtm, title, action, "");
            // SAFETY: this object has the actions, and lives as long as the app.
            unsafe { i.setTarget(Some(self)) };
            i.setEnabled(action.is_some());
            menu.addItem(&i);
            i
        };
        add(status.trim(), None);
        add(if wants { "Stop live input" } else { "Start live input" }, Some(sel!(toggleLive:)));
        add("Effects", Some(sel!(toggleEffects:))).setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add("Open MyBRIR", Some(sel!(openWindow:)));
        menu.addItem(&item(mtm, "Quit MyBRIR", Some(sel!(terminate:)), "q"));
    }

    /// Held as long as the app runs, with the item in the menu bar.
    pub fn install(window: &Retained<NSWindow>, view: &Retained<PageView>) -> (Retained<Menus>, Retained<NSStatusItem>) {
        let mtm = window.mtm();
        let app = NSApplication::sharedApplication(mtm);
        let this = Menus::alloc(mtm).set_ivars(State { window: window.clone(), view: view.clone() });
        // SAFETY: NSObject's initializer.
        let this: Retained<Menus> = unsafe { msg_send![super(this), init] };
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
        part("MyBRIR", &[
            item(mtm, "About MyBRIR", Some(sel!(orderFrontStandardAboutPanel:)), ""),
            NSMenuItem::separatorItem(mtm),
            item(mtm, "Hide MyBRIR", Some(sel!(hide:)), "h"),
            others,
            NSMenuItem::separatorItem(mtm),
            item(mtm, "Quit MyBRIR", Some(sel!(terminate:)), "q"),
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
