//! MyBRIR for macOS.
#[cfg(target_os = "macos")]
fn main() {
    use mac_core::service::Service;
    use mac_app::{logic::Page, page::{load, name, Size}, window::open};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    // The guard of the output is this program again (`mac_audio::guard`): no window, no page.
    if std::env::args().nth(1).as_deref() == Some(mac_audio::guard::ARGUMENT) {
        return mac_audio::guard::run();
    }
    let mtm = MainThreadMarker::new().expect("the main thread");
    let (ui, others) = mac_app::places::own().unwrap_or_else(|e| {
        mac_app::logic::tell(&e);
        std::process::exit(1);
    });
    let ui = ui.to_string_lossy().into_owned();
    let read = |n: &str| std::fs::read_to_string(format!("{ui}/{n}")).unwrap_or_else(|e| panic!("{n}: {e}"));
    // Read, used and gone: the app never leaves this function.
    let mut doc = {
        let html = read("index.html").replacen("</head>", &format!("<style>{}{}</style></head>", read("style.css"), read("app.css")), 1);
        let fonts: Vec<Vec<u8>> = ["regular", "bold"].iter().map(|n| std::fs::read(format!("{ui}/fonts/meslo-{n}.ttf")).expect("font")).collect();
        load(&html, ui.clone().into(), fonts, Size { width: 1440.0, height: 900.0, scale: 2.0, dark: true })
    };
    let root = doc.root_element().id;
    doc.mutate().set_attribute(root, name("data-picture"), "");
    let args: Vec<String> = std::env::args().collect();
    // `--check-real DIR`: live surround with the Mac's own devices (`check::real_surround`), the settings from `MYBRIR_KEEP`.
    let real = args.iter().position(|a| a == "--check-real").and_then(|i| args.get(i + 1)).cloned();
    let checked = args.iter().position(|a| a == "--check").and_then(|i| args.get(i + 1)).cloned();
    // Checks neither read nor change the user's settings.
    let keep = std::env::var_os("HOME").filter(|_| checked.is_none()).map(|h| std::path::Path::new(&h).join("Library/Application Support/MyBRIR"));
    let keep = std::env::var_os("MYBRIR_KEEP").filter(|_| real.is_some()).map(Into::into).or(keep);
    // Checks hear and play nothing: another app is simulated.
    let simulated = checked.is_some().then(|| mac_core::simulated::Simulated::default());
    let (system, surround, silent) = (simulated.clone(), simulated.clone(), simulated.is_some());
    // What live surround borrowed and could not give back, for it was killed with its guard, or the Mac went off.
    if let Some(path) = keep.as_ref().map(|k| k.join(::page::BORROWED)).filter(|p| mac_audio::borrow::left_over(p)) {
        if let Err(e) = mac_audio::borrow::give_back(&mut mac_audio::hal::Mac, &path) {
            eprintln!("The sound output was not put back: {e}");
        }
    }
    ::page::connect(Box::new(move |settings, scope, tell| match system.clone() {
        Some(s) => Service::with(move |_| s, settings, scope, tell),
        None => Service::start(settings, scope, tell),
    }), Box::new(move |deck, settings, scope, tell| {
        if silent { Service::with(move |_| mac_core::simulated::Tracks(deck), settings, scope, tell) } else { Service::tracks(deck, settings, scope, tell) }
    }), Box::new(move |link, path, settings, scope, tell| match surround.clone() {
        Some(s) => Service::with(move |_| mac_core::simulated::Surround { plays: s.plays, lively: s.lively, link, borrowed: s.borrowed }, settings, scope, tell),
        None => Service::surround(link, path, settings, scope, tell),
    }));
    let logic = Page::start(&mut doc, vec![ui.clone().into(), others], keep);
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let (window, view) = open(mtm, doc, Box::new(logic), "MyBRIR", ["light", "dark"].map(|t| format!("{ui}/media/bg-{t}.webp")), (1440.0, 900.0));
    Page::shown_in(&view);
    let _buttons = mac_app::system::keep_buttons(&window, &view);
    let _menus = checked.is_none().then(|| mac_app::menu::Menus::install(&window, &view));
    // `--check DIR`: behind the other windows, moves a pretended pointer, writes pictures, ends.
    if let Some(dir) = checked {
        window.orderBack(None);
        mac_app::check::run(&app, &view, &dir, &simulated.expect("made for checks"));
        ::page::end();
        return;
    }
    let _observers = mac_app::system::observe(&window, &view);
    if let Some(dir) = real {
        window.orderBack(None);
        mac_app::check::real_surround(&app, &view, &dir);
        ::page::end();
        return;
    }
    window.makeKeyAndOrderFront(None);
    app.run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}
