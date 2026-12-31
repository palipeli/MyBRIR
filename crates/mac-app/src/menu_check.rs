//! `MYBRIR_PART=menubar`: the menu of the menu bar's item, built but never opened over what the user does. Each
//! entry and slider is driven through its own action; page and simulated sound have to follow.

use std::sync::atomic::Ordering::Relaxed;

use mac_core::simulated::Simulated;
use objc2::{rc::Retained, MainThreadOnly, Message};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::*;

use crate::{check::{id, page, shot_of, usage, wait, window_server}, menu::Menus, menu_views::{Slider, TEXT, WIDTH}, window::PageView};

fn slider(item: &NSMenuItem) -> Option<Retained<Slider>> {
    item.view()?.subviews().iter().find_map(|v| v.downcast::<Slider>().ok())
}

fn find(menu: &NSMenu, title: &str) -> Option<Retained<NSMenuItem>> {
    menu.itemWithTitle(&NSString::from_str(title))
}

/// The entries in a window behind all others: rows as they are, texts as labels where macOS has them.
fn sheet(menu: &NSMenu, dark: bool) -> Retained<NSWindow> {
    let mtm = menu.mtm();
    let height = |i: &NSMenuItem| i.view().map_or(if i.isSeparatorItem() { 11.0 } else { 24.0 }, |v| v.frame().size.height);
    let all = menu.itemArray();
    let whole: f64 = all.iter().map(|i| height(&i)).sum::<f64>() + 10.0;
    let rect = |x: f64, y: f64, w: f64, h: f64| CGRect { origin: CGPoint { x, y }, size: CGSize { width: w, height: h } };
    // SAFETY: NSWindow's initializer; this one is kept by us, not by itself.
    let w = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect(200.0, 200.0, WIDTH, whole), NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false);
        w.setReleasedWhenClosed(false);
        w
    };
    // SAFETY: constants of the framework.
    w.setAppearance(NSAppearance::appearanceNamed(unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } }).as_deref());
    let Some(content) = w.contentView() else { return w };
    let mut y = whole - 5.0;
    for i in all.iter() {
        y -= height(&i);
        if let Some(v) = i.view() {
            // The entry keeps its view at the origin.
            let place = NSView::initWithFrame(mtm.alloc(), rect(0.0, y, WIDTH, height(&i)));
            place.addSubview(&v);
            content.addSubview(&place);
        } else if i.isSeparatorItem() {
            let b = NSBox::initWithFrame(mtm.alloc(), rect(TEXT - 10.0, y + 5.0, WIDTH - 28.0, 1.0));
            b.setBoxType(NSBoxType::Separator);
            content.addSubview(&b);
        } else {
            for (x, text) in [(TEXT - 2.0, i.title().to_string()), (7.0, if i.state() == NSControlStateValueOn { "✓".into() } else { String::new() }), (WIDTH - 24.0, if i.hasSubmenu() { "›".into() } else { String::new() })] {
                let l = NSTextField::labelWithString(&NSString::from_str(&text), mtm);
                l.setFont(Some(&NSFont::menuFontOfSize(0.0)));
                if !i.isEnabled() {
                    l.setTextColor(Some(&NSColor::disabledControlTextColor()));
                }
                l.setFrame(rect(x, y + 4.0, WIDTH - x, 16.0));
                content.addSubview(&l);
            }
        }
    }
    w.orderBack(None);
    w
}

pub fn menubar(app: &NSApplication, view: &PageView, dir: &str, other: &Simulated, check: &dyn Fn(bool, String)) {
    let Some(window) = view.window() else { return };
    let mtm = window.mtm();
    let menus = Menus::new(&window, &view.retain());
    let menu = NSMenu::new(mtm);
    let open = || {
        menus.entries(&menu);
        menus.begin();
    };
    let shut = || {
        menus.end(&menu);
        wait(app, 0.5);
    };
    let press = |m: &NSMenu, title: &str| {
        let n = m.indexOfItemWithTitle(&NSString::from_str(title));
        if n < 0 { println!("FAIL no entry {title}") } else { m.performActionForItemAtIndex(n) }
        wait(app, 0.3);
    };
    let part = |title: &str| find(&menu, title).and_then(|i| i.submenu()).unwrap_or_else(|| NSMenu::new(mtm));
    let on = |m: &NSMenu, title: &str| find(m, title).is_some_and(|i| i.state() == NSControlStateValueOn);
    let text = |name: &str| page(view, || id(name).get("textContent").text().split_whitespace().collect::<Vec<_>>().join(" "));
    let level = || page(view, || {
        let mut x = [[0f32; 512]; 2];
        ::page::levels(false, &mut x[0]);
        ::page::levels(true, &mut x[1]);
        x.map(|x| x.iter().fold(0f32, |m, x| m.max(x.abs())))
    });
    let near = |a: f32, b: f32| (a - b).abs() < 0.01 * b.max(0.01);
    let read = |title: &str| find(&menu, title).and_then(|i| slider(&i)).and_then(|s| s.accessibilityValueDescription()).map_or(String::new(), |t| t.to_string());
    // As a key or VoiceOver does it.
    let slide = |title: &str, to: f64| {
        let Some(s) = find(&menu, title).and_then(|i| slider(&i)) else { return println!("FAIL no slider {title}") };
        s.setDoubleValue(to);
        // SAFETY: the slider's own action and target.
        unsafe { s.sendAction_to(s.action(), s.target().as_deref()) };
        wait(app, 0.3);
    };

    // Where macOS puts the texts of its own entries: the width without the text and the right side.
    let bare = |state: bool, blank: bool| {
        let m = NSMenu::new(mtm);
        // SAFETY: no action.
        let i = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), ns_string!("MMMMMMMMMMMMMMMMMMMM"), None, ns_string!("")) };
        i.setState(state as isize);
        if blank {
            crate::menu::keep_column(&i);
        }
        m.addItem(&i);
        let l = NSTextField::labelWithString(ns_string!("MMMMMMMMMMMMMMMMMMMM"), mtm);
        l.setFont(Some(&NSFont::menuFontOfSize(0.0)));
        m.size().width - (l.intrinsicContentSize().width - 4.0)
    };
    let widths = [bare(false, false), bare(true, false), bare(false, true)];
    check(widths[1] == widths[2] && widths[1] > widths[0], format!("texts keep their place with and without marks: {widths:.1?}"));

    page(view, || ::page::listen(true));
    let begun = std::time::Instant::now();
    menus.entries(&menu);
    println!("built in {:.1} ms", begun.elapsed().as_secs_f64() * 1e3);
    menus.begin();
    let titles: Vec<String> = menu.itemArray().iter().map(|i| i.title().to_string()).collect();
    println!("{}", titles.join(" | "));
    check(menu.itemArray().iter().all(|i| i.isSeparatorItem() || i.hasSubmenu() || i.action().is_some() || i.view().is_some() || !i.isEnabled()), "each entry does something or says something".into());

    // ---- sound
    press(&menu, "DSP");
    check(text("audioDspToggleLabel") == "DSP bypassed" && !on(&menu, "DSP"), "DSP off".into());
    if text("audioLimiterBtn") == "Limiter on" {
        press(&menu, "Limiter");
    }
    check(text("audioLimiterBtn") == "Limiter off" && !on(&menu, "Limiter"), "Limiter off".into());
    other.plays.store(true, Relaxed);
    press(&menu, "Live Input");
    wait(app, 2.8);
    check(on(&menu, "Live Input") && near(level()[0], 0.25), format!("live input runs: {:?}, {}", level(), menu.itemArray().objectAtIndex(0).title()));
    check(menu.itemArray().objectAtIndex(0).title().to_string() == text("liveRoutingStatusText"), "the first line follows the page by itself".into());
    slide("Volume", -20.0);
    check(near(level()[0], 0.025) && text("liveOutVolLabel") == "-20.0 dB" && read("Volume").ends_with("20.0 dB"), format!("volume -20: {:?}, page {}, menu {}", level(), text("liveOutVolLabel"), read("Volume")));
    press(&menu, "Mute");
    check(level()[0] == 0.0 && on(&menu, "Mute") && read("Volume") == "Muted" && text("liveMuteBtn") == "Unmute", format!("muted: {:?}", level()));
    slide("Volume", 0.0);
    check(near(level()[0], 0.25) && !on(&menu, "Mute"), format!("the volume unmutes, as on the page: {:?}", level()));
    slide("Headroom", 6.0);
    check(near(level()[0], 0.25 * 0.501), format!("headroom 6 dB: {:?}, menu {}, page {}", level(), read("Headroom"), page(view, || id("settingsHeadroom").get("value").text())));
    slide("Headroom", 0.0);

    // ---- a preset with room and balance
    let load = |json: &str| {
        let json = json.to_string();
        page(view, || {
            let w = webish::dom::window();
            let parsed = w.get("JSON").call("parse", &[json.as_str().into()]).unwrap_or_default();
            let _ = w.call("loadEffeTunePresetObject", &[parsed, "Menu test.effetune_preset".into()]);
        });
        view.run();
        wait(app, 1.4);
    };
    press(&menu, "DSP");
    load(r#"{"name":"t","pipeline":[{"name":"Volume","enabled":true,"parameters":{"vl":-6}},{"name":"Section","enabled":true,"parameters":{"cm":"Main corrections"}},{"name":"IR Reverb","enabled":true,"parameters":{"dw":-10,"dl":0,"de":true}},{"name":"Section","enabled":true,"parameters":{"cm":"Channel corrections"}},{"name":"15Band PEQ","enabled":true,"channel":"R","parameters":{"mg":0}},{"name":"Stereo Balance","enabled":true,"parameters":{"bl":0}}]}"#);
    shut();
    open();
    let param = |i: u32, key: &str| page(view, || webish::dom::window().get("state").get("preset").get("pipeline").get(&i.to_string()).get("parameters").get(key).number());
    check(read("Balance") == "Center" && read("Reverb wet").ends_with("10.0 dB") && read("Reverb dry").ends_with("0.0 dB"), format!("balance and room are there: {}, {}, {}", read("Balance"), read("Reverb wet"), read("Reverb dry")));
    check(on(&part("Presets"), "Menu test"), "the loaded preset is marked".into());
    let steps = || page(view, || id("undoBtn").get("title").text());
    let undo = || {
        page(view, || id("undoBtn").call("click", &[])).ok();
        view.run();
        wait(app, 0.8);
    };
    let before = level();
    slide("Balance", 50.0);
    let after = level();
    check(param(5, "bl") == 0.5 && read("Balance") == "R 50 %" && after[0] < 0.8 * before[0], format!("balance to the right: {before:?} -> {after:?}, {}", read("Balance")));
    slide("Reverb wet", -20.0);
    slide("Reverb dry", -6.0);
    check(param(2, "dw") == -20.0 && param(2, "dl") == -6.0, format!("wet {} and dry {}", param(2, "dw"), param(2, "dl")));

    // ---- effects
    let list = part("Effects");
    println!("effects: {}", list.itemArray().iter().map(|i| format!("{}{}{}", "  ".repeat(i.indentationLevel() as usize), if i.state() == 1 { "✓" } else { "" }, i.title())).collect::<Vec<_>>().join(" | "));
    let loud = level()[0];
    // The page takes the same kind of change within a moment together.
    wait(app, 2.0);
    press(&list, "Volume");
    check(near(level()[0], loud / 0.501), format!("an effect off: {loud} -> {:?}", level()));
    undo();
    check(near(level()[0], loud), format!("and undone: {:?}, next: {}", level(), steps()));
    press(&part("Effects"), "Turn All Off");
    check(near(level()[0], 0.25), format!("all effects off: {:?}", level()));
    press(&part("Effects"), "Turn All On");

    // ---- a drag is one step, however long it takes
    shut();
    open();
    let sheets = [false, true].map(|dark| {
        menus.end(&menu);
        wait(app, 0.4);
        other.lively.store(true, Relaxed);
        open();
        let w = sheet(&menu, dark);
        if dark {
            menus.light(find(&menu, "Headroom").as_deref());
        }
        wait(app, 1.5);
        shot_of(&w, &format!("{dir}/menubar-{}.png", if dark { "dark" } else { "light" }));
        if !dark {
            w.close();
        }
        w
    });
    let was = param(5, "bl");
    if let Some((s, n)) = find(&menu, "Balance").and_then(|i| slider(&i)).map(|s| (s.clone(), s.tag() as usize)) {
        // AppKit follows a pressed button only if there is one: here a click.
        let f = s.convertRect_toView(s.bounds(), None);
        let at = CGPoint { x: f.origin.x + 0.2 * f.size.width, y: f.origin.y + f.size.height / 2.0 };
        if let Some(e) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(NSEventType::LeftMouseDown, at, NSEventModifierFlags::empty(), NSProcessInfo::processInfo().systemUptime(), sheets[1].windowNumber(), None, 0, 1, 1.0) {
            s.mouseDown(&e);
        }
        wait(app, 0.3);
        check((-0.8..-0.5).contains(&param(5, "bl")), format!("a click in the slider: {}", param(5, "bl")));
        undo();
        check(param(5, "bl") == was, format!("undone: {}", param(5, "bl")));
        wait(app, 2.0);
        // Longer than what the page takes together by itself.
        menus.pretend(true);
        for x in [-10.0, -20.0, -30.0, -40.0, -50.0] {
            menus.slide(n, x);
            wait(app, 0.9);
        }
        menus.pretend(false);
        wait(app, 0.6);
        check(param(5, "bl") == -0.5, format!("dragged for 4.5 s: {was} -> {}", param(5, "bl")));
        undo();
        check(param(5, "bl") == was, format!("one undo takes all of the drag back: {}", param(5, "bl")));
    }

    // ---- keys
    shut();
    open();
    menus.light(find(&menu, "Volume").as_deref());
    let key = |code: u16| {
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(NSEventType::KeyDown, CGPoint::default(), NSEventModifierFlags::empty(), 0.0, 0, None, ns_string!(""), ns_string!(""), false, code);
        if let Some(e) = e {
            app.postEvent_atStart(&e, false);
        }
    };
    let volume = || page(view, || webish::dom::window().get("liveRoutingState").get("outputGainDb").number());
    let begun = volume();
    for _ in 0..3 {
        key(123);
        menus.take_keys();
    }
    check(volume() == begun - 3.0, format!("three left arrows: {begun} -> {}", volume()));
    // Down is the menu's own.
    key(125);
    menus.take_keys();
    // SAFETY: a constant of the framework.
    let left = app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::KeyDown, None, unsafe { NSEventTrackingRunLoopMode }, true);
    check(left.is_some_and(|e| e.keyCode() == 125) && volume() == begun - 3.0, "the other keys stay the menu's".into());
    slide("Volume", 0.0);
    // An open menu runs the loop in a mode of its own: there, too, the meter moves, keys arrive and the page works.
    menus.light(find(&menu, "Volume").as_deref());
    let looks = menus.looks();
    key(123);
    let begun = std::time::Instant::now();
    while begun.elapsed().as_secs_f64() < 2.0 {
        // SAFETY: a constant of the framework.
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSEventTrackingRunLoopMode }, &NSDate::dateWithTimeIntervalSinceNow(0.1));
    }
    check(volume() == -1.0 && text("liveOutVolLabel") == "-1.0 dB", format!("an arrow in an open menu's own mode: {}", volume()));
    check((30..=44).contains(&(menus.looks() - looks)), format!("{} looks at the sound in 2 s of it", menus.looks() - looks));
    slide("Volume", 0.0);

    // ---- presets
    page(view, || id("libSaveBtn").call("click", &[])).ok();
    view.run();
    wait(app, 0.8);
    shut();
    open();
    let m = part("Presets");
    println!("presets: {}", m.itemArray().iter().map(|i| format!("{}{}", if i.state() == 1 { "✓" } else { "" }, i.title())).collect::<Vec<_>>().join(" | "));
    let named = || page(view, || webish::dom::window().get("state").get("presetFileName").text());
    let own = m.itemArray().lastObject().map_or(String::new(), |i| i.title().to_string());
    press(&m, &own);
    wait(app, 1.0);
    let first = named();
    check(first != "Menu test.effetune_preset", format!("the app's own preset: {first}"));
    if let Some(i) = m.itemArray().iter().find(|i| i.representedObject().is_some()) {
        press(&m, &i.title().to_string());
        wait(app, 1.0);
        check(named() != first, format!("one of the library: {}", named()));
        shut();
        open();
        check(part("Presets").itemArray().iter().any(|x| x.representedObject().is_some() && x.state() == 1), "and it is marked".into());
    } else {
        check(false, "nothing of the library in the menu".into());
    }

    // ---- what it costs, and that a closed window stays undrawn
    shut();
    window.close();
    crate::system::seen(view, false, false);
    wait(app, 3.0);
    let cost = |what: &str| {
        view.state().spent.take();
        let (from, server) = (usage(), window_server());
        println!("({what})");
        wait(app, 10.0);
        let to = usage();
        let (ours, server) = (10.0 * (to.0 - from.0), 10.0 * (window_server() - server));
        println!("{what}: {ours:.2}% CPU, window server {server:.1}%, {:.1} MB, {} frames", to.1, view.state().spent.take().0);
        ours
    };
    page(view, || ::page::listen(false));
    check(menus.at_rest() && menu.numberOfItems() == 0, "closed: no timer, no entries, nothing held".into());
    let without = cost("live sound, window closed, menu closed");
    open();
    let w = sheet(&menu, true);
    let with = cost("the same, menu open, meter running");
    check(with - without < 2.5, format!("the meter costs {:.2}%", with - without));
    slide("Volume", -3.0);
    press(&menu, "DSP");
    press(&menu, "DSP");
    slide("Volume", 0.0);
    wait(app, 0.5);
    check(view.state().spent.take().0 == 0, "changes from the menu draw nothing in a closed window".into());
    other.plays.store(false, Relaxed);
    // The output is given back some seconds after the last sound.
    let begun = std::time::Instant::now();
    while page(view, ::page::menubar::playing).is_some() && begun.elapsed().as_secs() < 40 {
        wait(app, 0.5);
    }
    wait(app, 2.0);
    println!("resting after {:.0} s", begun.elapsed().as_secs_f64());
    cost("menu open, nothing plays");
    w.close();
    shut();
    wait(app, 1.5);
    let before = usage().1;
    let mut longest = 0f64;
    for _ in 0..12 {
        let begun = std::time::Instant::now();
        // As in the app's own loop, what was made for the event goes after it.
        objc2::rc::autoreleasepool(|_| open());
        longest = longest.max(begun.elapsed().as_secs_f64() * 1e3);
        objc2::rc::autoreleasepool(|_| shut());
    }
    wait(app, 2.0);
    let after = usage().1;
    check(after - before < 3.0 && longest < 50.0, format!("opened 12 times: {before:.1} -> {after:.1} MB, at most {longest:.0} ms"));
    check(menus.at_rest() && menu.numberOfItems() == 0, "closed again: nothing held".into());
}
