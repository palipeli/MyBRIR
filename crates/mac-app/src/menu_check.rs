//! `MYBRIR_PART=menubar`: the menu of the menu bar's item and the one with the effects in it, built but never opened over what the user does. Each line of the stack is clicked
//! with events of the mouse; page and simulated sound have to follow, and the menu has to stay.

use std::{sync::atomic::Ordering::Relaxed, time::Instant};

use mac_core::simulated::Simulated;
use objc2::{rc::Retained, MainThreadOnly, Message};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::*;

use crate::{check::{id, page, shot_of, usage, wait, window_server}, menu::Menus, menu_views::{Line, TEXT}, window::PageView};

/// A line of the stack.
fn line_of(menu: &NSMenu, title: &str) -> Option<Retained<Line>> {
    find(menu, title)?.view()?.downcast::<Line>().ok()
}

fn find(menu: &NSMenu, title: &str) -> Option<Retained<NSMenuItem>> {
    menu.itemWithTitle(&NSString::from_str(title))
}

/// The entries in a window behind all others: rows as they are, texts as labels where macOS has them.
fn sheet(menu: &NSMenu, dark: bool) -> Retained<NSWindow> {
    let mtm = menu.mtm();
    let height = |i: &NSMenuItem| i.view().map_or(if i.isSeparatorItem() { 11.0 } else { 22.0 }, |v| v.frame().size.height);
    let (all, wide) = (menu.itemArray(), menu.size().width);
    let whole: f64 = all.iter().map(|i| height(&i)).sum::<f64>() + 10.0;
    let rect = |x: f64, y: f64, w: f64, h: f64| CGRect { origin: CGPoint { x, y }, size: CGSize { width: w, height: h } };
    // SAFETY: NSWindow's initializer; this one is kept by us, not by itself.
    let w = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect(200.0, 200.0, wide, whole), NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false);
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
            let place = NSView::initWithFrame(mtm.alloc(), rect(0.0, y, wide, height(&i)));
            place.addSubview(&v);
            v.setFrameSize(CGSize { width: wide, height: height(&i) });
            content.addSubview(&place);
        } else if i.isSeparatorItem() {
            let b = NSBox::initWithFrame(mtm.alloc(), rect(TEXT - 10.0, y + 5.0, wide - 28.0, 1.0));
            b.setBoxType(NSBoxType::Separator);
            content.addSubview(&b);
        } else {
            for (x, text) in [(TEXT - 2.0, i.title().to_string()), (7.0, if i.state() == NSControlStateValueOn { "✓".into() } else { String::new() }), (wide - 24.0, if i.hasSubmenu() { "›".into() } else { String::new() })] {
                let l = NSTextField::labelWithString(&NSString::from_str(&text), mtm);
                l.setFont(Some(&NSFont::menuFontOfSize(0.0)));
                if !i.isEnabled() {
                    l.setTextColor(Some(&NSColor::disabledControlTextColor()));
                }
                l.setFrame(rect(x, y + 3.0, wide - x, 16.0));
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
    let fx = || part("Effects");
    // What macOS tells us when the pointer or an arrow key goes to an entry.
    let point = |m: &NSMenu, title: &str| match fx().delegate() {
        Some(d) => d.menu_willHighlightItem(m, find(m, title).as_deref()),
        None => println!("FAIL nobody hears of the effects' menu"),
    };
    let on = |m: &NSMenu, title: &str| find(m, title).is_some_and(|i| i.state() == NSControlStateValueOn);
    let text = |name: &str| page(view, || id(name).get("textContent").text().split_whitespace().collect::<Vec<_>>().join(" "));
    let level = || page(view, || {
        let mut x = [[0f32; 512]; 2];
        ::page::levels(false, &mut x[0]);
        ::page::levels(true, &mut x[1]);
        x.map(|x| x.iter().fold(0f32, |m, x| m.max(x.abs())))
    });
    let near = |a: f32, b: f32| (a - b).abs() < 0.01 * b.max(0.01);
    let marked = |title: &str| line_of(&fx(), title).and_then(|l| l.accessibilityValue()).and_then(|v| v.downcast::<NSNumber>().ok()).is_some_and(|n| n.boolValue());
    let mouse = |kind: NSEventType| NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind, CGPoint::default(), NSEventModifierFlags::empty(), NSProcessInfo::processInfo().systemUptime(), 0, None, 0, 1, 1.0);
    let click = |title: &str| {
        let (Some(l), Some(down), Some(up)) = (line_of(&fx(), title), mouse(NSEventType::LeftMouseDown), mouse(NSEventType::LeftMouseUp)) else { return println!("FAIL no line {title}") };
        l.mouseDown(&down);
        l.mouseUp(&up);
        wait(app, 0.3);
    };
    let button = |name: &str| {
        page(view, || id(name).call("click", &[])).ok();
        view.run();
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
    let begun = Instant::now();
    menus.entries(&menu);
    println!("built in {:.1} ms", begun.elapsed().as_secs_f64() * 1e3);
    menus.begin();
    let titles: Vec<String> = menu.itemArray().iter().map(|i| i.title().to_string()).collect();
    println!("{}", titles.join(" | "));
    check([&menu, &fx(), &part("Presets")].iter().flat_map(|m| m.itemArray().to_vec()).all(|i| i.isSeparatorItem() || i.hasSubmenu() || i.action().is_some() || i.view().is_some() || !i.isEnabled()), "each entry does something or says something".into());

    check(titles[1..] == ["Level", "Presets", "Effects", "", "Open MyBRIR", "Quit MyBRIR"], "the first line, levels, presets, effects, open and quit, nothing else".into());
    let inner: Vec<String> = fx().itemArray().iter().map(|i| i.title().to_string()).collect();
    check(inner.len() > 3 && inner.ends_with(&["".into(), "Turn All On".into(), "Turn All Off".into()]), format!("the effects are in their own: {}", inner.join(" | ")));
    let narrow = |m: &NSMenu| (m.size().width - 236.0).abs() <= 4.0;
    check(narrow(&menu), format!("{:.1} points wide, the effects {:.1}", menu.size().width, fx().size().width));
    // A long status string stays whole in the telemetry header's tooltip without widening the menu.
    let say = |t: &str| page(view, || id("liveRoutingStatusText").set("textContent", t));
    let before = text("liveRoutingStatusText");
    for (long, made) in [("Capturing all apps · to USB-C to 3.5 mm Headphone Jack Adapter", true), ("WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW", false), ("Capturing all apps · to a device with quite a long name", false)] {
        say(long);
        if made { menus.entries(&menu) } else { point(&fx(), "Turn All On"); menus.key(36); }
        let first = menu.itemArray().objectAtIndex(0);
        check(narrow(&menu) && first.toolTip().is_some_and(|t| t.to_string() == long), format!("{:.1} points with tooltip \"{long}\"", menu.size().width));
    }
    say(&before);

    // ---- a stack with sections
    if text("audioLimiterBtn") == "Limiter on" {
        button("audioLimiterBtn");
    }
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
    load(r#"{"name":"t","pipeline":[{"name":"Volume","enabled":true,"parameters":{"vl":-6}},{"name":"Section","enabled":true,"parameters":{"cm":"Main corrections"}},{"name":"IR Reverb","enabled":true,"parameters":{"dw":-10,"dl":0,"de":true}},{"name":"Section","enabled":true,"parameters":{"cm":"Channel corrections"}},{"name":"15Band PEQ","enabled":true,"channel":"R","parameters":{"mg":0}},{"name":"Stereo Balance","enabled":true,"parameters":{"bl":0.5}}]}"#);
    other.plays.store(true, Relaxed);
    button("liveInputToggleBtn");
    shut();
    open();
    wait(app, 2.8);
    let stack = || fx().itemArray().iter().filter(|i| i.view().is_some_and(|v| v.downcast::<Line>().is_ok())).map(|i| i.title().to_string()).collect::<Vec<_>>();
    check(stack() == ["Volume", "Main corrections", "IR Reverb", "Channel corrections", "Parametric EQ, right", "Balance", "Turn All On", "Turn All Off"], format!("the whole stack, in its order: {:?}", stack()));
    let wide = fx().itemArray().iter().filter_map(|i| i.view()?.downcast::<Line>().ok()).map(|v| v.frame().size.width).collect::<Vec<_>>();
    check(wide.iter().all(|w| *w == wide[0]) && fx().size().width < 236.0, format!("the effects' menu is as wide as its names: {:.1}, its lines {:.1}", fx().size().width, wide[0]));
    // No name is cut off: macOS would show the whole of one that is when the pointer rests on it.
    let names = fx().itemArray().iter().filter_map(|i| i.view()).flat_map(|v| v.subviews().to_vec()).filter_map(|v| v.downcast::<NSTextField>().ok()).collect::<Vec<_>>();
    let cut: Vec<_> = names.iter().filter(|n| n.cell().is_some_and(|c| c.expansionFrameWithFrame_inView(n.bounds(), n).size.width > 0.0))
        .map(|n| (n.stringValue().to_string(), n.frame().size.width, n.intrinsicContentSize().width, n.cell().map(|c| (c.cellSize().width, c.expansionFrameWithFrame_inView(n.bounds(), n).size.width)))).collect();
    check(names.len() == 8 && cut.is_empty(), format!("all {} names are whole: {cut:?}", names.len()));
    let first = menu.itemArray().objectAtIndex(0);
    let header_texts = first.view().map(|v| {
        v.subviews().iter().filter_map(|s| s.downcast::<NSTextField>().ok()).map(|l| l.stringValue().to_string()).collect::<Vec<_>>()
    }).unwrap_or_default();
    check(first.toolTip().is_some_and(|t| t.to_string() == text("liveRoutingStatusText")) && text("liveRoutingStatusText").starts_with("Capturing all apps") && header_texts.len() == 2 && (header_texts[0].starts_with("DSP") || header_texts[0] == "Listen" || header_texts[0] == "Idle"), format!("telemetry header shows {header_texts:?} with full capture tooltip"));
    check(on(&part("Presets"), "Menu test"), "the loaded preset is marked".into());
    let enabled = |i: u32| page(view, || webish::dom::window().get("state").get("preset").get("pipeline").get(&i.to_string()).get("enabled").is_truthy());
    let undo = || {
        page(view, || id("undoBtn").call("click", &[])).ok();
        view.run();
        wait(app, 0.8);
    };
    let sheets = [false, true].map(|dark| {
        menus.end(&menu);
        wait(app, 0.4);
        other.lively.store(true, Relaxed);
        open();
        let (w, inner) = (sheet(&menu, dark), sheet(&fx(), dark));
        point(&fx(), if dark { "IR Reverb" } else { "Balance" });
        wait(app, 1.5);
        shot_of(&w, &format!("{dir}/menubar-{}.png", if dark { "dark" } else { "light" }));
        shot_of(&inner, &format!("{dir}/menubar-effects-{}.png", if dark { "dark" } else { "light" }));
        if !dark {
            w.close();
            inner.close();
        }
        [w, inner]
    });
    other.lively.store(false, Relaxed);
    wait(app, 0.5);

    // ---- a click: the mark, the sound, the page
    let loud = level();
    let same = || [&menu, &fx()].iter().flat_map(|m| m.itemArray().to_vec()).map(|i| Retained::as_ptr(&i)).collect::<Vec<_>>();
    let (entries, turns) = (same(), menus.looks());
    let (Some(l), Some(down), Some(up)) = (line_of(&fx(), "Volume"), mouse(NSEventType::LeftMouseDown), mouse(NSEventType::LeftMouseUp)) else { return check(false, "no line for the volume".into()) };
    // Looked at from another thread: what goes to the device.
    let out = other.out.clone();
    let heard = |was: f32| {
        let (out, begun) = (out.clone(), Instant::now());
        std::thread::spawn(move || {
            while begun.elapsed().as_secs_f64() < 2.0 {
                let now = f32::from_bits(out.load(Relaxed) as u32);
                if (now / was - 1.0).abs() > 0.05 {
                    return begun.elapsed().as_secs_f64() * 1e3;
                }
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            f64::NAN
        })
    };
    let (mut done, mut until_heard) = (Vec::new(), Vec::new());
    for _ in 0..8 {
        let listener = heard(f32::from_bits(other.out.load(Relaxed) as u32));
        let begun = Instant::now();
        l.mouseDown(&down);
        done.push(begun.elapsed().as_secs_f64() * 1e3);
        l.mouseUp(&up);
        until_heard.push(listener.join().unwrap_or(f64::NAN));
        wait(app, 0.5);
    }
    let most = |x: &[f64]| x.iter().fold(0f64, |m, x| if x.is_nan() { f64::INFINITY } else { m.max(*x) });
    check(enabled(0) && marked("Volume") && near(level()[0], loud[0]), format!("eight clicks are eight changes: {loud:?} and {:?}", level()));
    check(most(&until_heard) < 60.0, format!("heard after {:.0?} ms: a block and the crossfade are in it", until_heard));
    check(most(&done) < 50.0, format!("the page has it after {done:.1?} ms"));
    click("Volume");
    check(!enabled(0) && !marked("Volume") && near(level()[0], loud[0] / 0.501), format!("an effect off: {:?} -> {:?}", loud, level()));
    check(same() == entries && menus.lines().len() == 8 && !menus.at_rest() && menus.looks() > turns, "both menus are still there, with the same entries, and the meter goes on".into());
    undo();
    check(enabled(0) && near(level()[0], loud[0]), format!("one step to undo: {:?}", level()));
    shut();
    open();
    // Pressed on the menu bar, let go on the line.
    if let Some(l) = line_of(&fx(), "Volume") {
        l.mouseUp(&up);
        wait(app, 0.3);
        check(!enabled(0) && !marked("Volume"), "let go on a line: switched once".into());
        l.accessibilityPerformPress();
        wait(app, 0.3);
        check(enabled(0) && marked("Volume"), "and by VoiceOver".into());
    }

    // ---- a section: what is in it keeps its marks, and is not heard
    click("Channel corrections");
    let (now, lines) = (level(), menus.lines());
    check(!enabled(3) && enabled(5) && near(now[0], now[1]), format!("a section off: {loud:?} -> {now:?}"));
    check(lines[4].0 && !lines[4].1 && lines[5].0 && !lines[5].1 && lines[2].1, format!("its effects are marked, and pale: {lines:?}"));
    click("Channel corrections");
    check(near(level()[0], loud[0]) && near(level()[1], loud[1]) && menus.lines()[5] == (true, true, false), format!("and on again: {:?}", level()));
    click("Turn All Off");
    check(near(level()[0], 0.25) && near(level()[1], 0.25) && !marked("Balance") && !marked("Volume"), format!("all off: {:?}", level()));
    click("Turn All On");
    check(near(level()[0], loud[0]) && marked("Balance"), format!("all on: {:?}", level()));

    // ---- keys
    let key = |code: u16| {
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(NSEventType::KeyDown, CGPoint::default(), NSEventModifierFlags::empty(), 0.0, 0, None, ns_string!(""), ns_string!(""), false, code);
        if let Some(e) = e {
            app.postEvent_atStart(&e, false);
        }
    };
    point(&fx(), "Balance");
    check(menus.lines()[5].2 && menus.lines().iter().filter(|l| l.2).count() == 1, "the line under the pointer is lit, and no other".into());
    key(36);
    menus.take_keys();
    check(!enabled(5) && !marked("Balance"), "Return switches it".into());
    key(49);
    menus.take_keys();
    check(enabled(5) && marked("Balance"), "the space bar, too".into());
    // Up and down are the menu's own, and so is Return on its own entries.
    let left = |code: u16| {
        key(code);
        menus.take_keys();
        // SAFETY: a constant of the framework.
        app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::KeyDown, None, unsafe { NSEventTrackingRunLoopMode }, true).is_some_and(|e| e.keyCode() == code)
    };
    check(left(125) && enabled(5), "the arrows stay the menu's".into());
    point(&menu, "Presets");
    check(left(36) && enabled(5) && !menus.lines().iter().any(|l| l.2), "so does Return elsewhere".into());
    // An open menu runs the loop in a mode of its own: there, too, the meter moves, keys arrive and the page works.
    point(&fx(), "Balance");
    let looks = menus.looks();
    key(49);
    let begun = Instant::now();
    while begun.elapsed().as_secs_f64() < 2.0 {
        // SAFETY: a constant of the framework.
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSEventTrackingRunLoopMode }, &NSDate::dateWithTimeIntervalSinceNow(0.1));
    }
    check(!enabled(5), "a key in an open menu's own mode".into());
    check((22..=34).contains(&(menus.looks() - looks)), format!("{} looks at the sound in 2 s of it", menus.looks() - looks));
    click("Balance");
    // The effects' menu comes and goes while the other one is open.
    if let Some(d) = fx().delegate() {
        let (was, turns) = (same(), menus.looks());
        d.menuNeedsUpdate(&fx());
        d.menuWillOpen(&fx());
        point(&fx(), "Balance");
        point(&menu, "Effects");
        check(menus.lines()[5].2, "a line stays lit while its menu is open".into());
        wait(app, 1.0);
        check(same() == was && !menus.at_rest() && menus.looks() - turns >= 10, format!("its menu opens: the same entries, {} looks at the sound in 1 s", menus.looks() - turns));
        let turns = menus.looks();
        d.menuDidClose(&fx());
        check(!menus.lines().iter().any(|l| l.2), "it closes: no line is lit, so that Return is the menu's again".into());
        wait(app, 1.0);
        check(same() == was && !menus.at_rest() && menus.looks() - turns >= 10, format!("and the other one goes on: {} looks", menus.looks() - turns));
    }
    // Changed on the page while the menu is open.
    page(view, || ::page::menubar::switch(Some(5), false));
    wait(app, 1.3);
    check(!marked("Balance"), "the marks follow what is changed elsewhere".into());
    page(view, || ::page::menubar::switch(Some(5), true));
    wait(app, 1.3);
    check(marked("Balance"), "and back".into());
    sheets[1].iter().for_each(|w| w.close());

    // ---- a long stack
    shut();
    let many: Vec<String> = (0..40).map(|i| format!(r#"{{"name":"{}","enabled":true,"parameters":{{"cm":"Part {i} with a name that is rather long"}}}}"#, if i % 8 == 0 { "Section" } else { "Volume" })).collect();
    load(&format!(r#"{{"name":"t","pipeline":[{}]}}"#, many.join(",")));
    let begun = Instant::now();
    open();
    let took = begun.elapsed().as_secs_f64() * 1e3;
    let size = fx().size();
    check(stack().len() == 42 && narrow(&menu) && took < 60.0, format!("40 effects in {took:.0} ms, {:.0} x {:.0} points", size.width, size.height));
    undo();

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
        let (from, server, threads) = (usage(), window_server(), crate::threads::Threads::now());
        println!("({what})");
        wait(app, 10.0);
        let to = usage();
        println!("  {}", crate::threads::Threads::now().since(&threads));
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
    for title in stack().iter().filter(|t| !t.starts_with("Turn")).take(3) {
        click(title);
        click(title);
    }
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
