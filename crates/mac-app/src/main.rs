//! MyBRIR for macOS.
#[cfg(target_os = "macos")]
fn main() {
    use mac_core::service::Service;
    use mac_app::{logic::Page, page::{load, name, Size}, window::open};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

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
        let fonts = mac_app::page::fonts(&format!("{ui}/fonts")).expect("font");
        load(&html, ui.clone().into(), fonts, Size { width: 1440.0, height: 900.0, scale: 2.0, dark: true })
    };
    let root = doc.root_element().id;
    doc.mutate().set_attribute(root, name("data-picture"), "");
    let args: Vec<String> = std::env::args().collect();
    let checked = args.iter().position(|a| a == "--check").and_then(|i| args.get(i + 1)).cloned();
    // Checks neither read nor change the user's settings.
    let keep = std::env::var_os("HOME").filter(|_| checked.is_none()).map(|h| std::path::Path::new(&h).join("Library/Application Support/MyBRIR"));
    // `MYBRIR_SAVED`: a check that opens with saved data, always a copy.
    if let Some(folder) = std::env::var_os("MYBRIR_SAVED").filter(|_| checked.is_some()) {
        webish::files::keep_in(folder.into());
    }
    // But for those of memory: what is saved counts there, in a new folder of its own. Without one, all that is downloaded stays in memory.
    if let Some(dir) = checked.as_ref().filter(|_| matches!(std::env::var("MYBRIR_PART").as_deref(), Ok("memory" | "usability" | "longuse"))) {
        let saved = std::path::Path::new(dir).join(format!("saved-{}", std::process::id()));
        std::fs::create_dir_all(&saved).expect("a folder for the check");
        webish::files::keep_in(saved);
    }
    // Checks hear and play nothing: another app is simulated.
    let simulated = checked.is_some().then(|| mac_core::simulated::Simulated::default());
    let (system, silent) = (simulated.clone(), simulated.is_some());
    ::page::connect(Box::new(move |settings, scope, tell| match system.clone() {
        Some(s) => Service::with(move |_| s, settings, scope, tell),
        None => Service::start(settings, scope, tell),
    }), Box::new(move |deck, settings, scope, tell| {
        if silent { Service::with(move |_| mac_core::simulated::Tracks(deck), settings, scope, tell) } else { Service::tracks(deck, settings, scope, tell) }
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
        if let Some((n, off)) = mac_app::window::PROOF.get() {
            println!("{} {n} frames compared with the same from nothing, {off} of them differ", if off == 0 { "ok  " } else { "FAIL" });
        }
        ::page::end();
        return;
    }
    let _observers = mac_app::system::observe(&window, &view);
    window.makeKeyAndOrderFront(None);
    app.run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}
