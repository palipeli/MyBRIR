//! Which apps have used sound, and how long it takes to ask. It only reads: no device is opened, no permission asked for.

fn main() {
    let own = [std::process::id() as i32];
    let mut owners = mac_core::apps::Owners::default();
    for round in 0..3 {
        let begun = std::time::Instant::now();
        let apps = owners.list(&own);
        println!("{} apps in {:.2} ms", apps.len(), begun.elapsed().as_secs_f64() * 1e3);
        if round == 0 {
            for a in apps {
                println!("  {} {} ({})", if a.plays { "*" } else { " " }, a.name, a.id);
            }
        }
    }
    let begun = std::time::Instant::now();
    let outputs = mac_audio::hal::outputs().unwrap_or_default();
    println!("{} outputs in {:.2} ms", outputs.len(), begun.elapsed().as_secs_f64() * 1e3);
    for o in outputs {
        println!("    {} ({}, {} Hz)", o.name, o.uid, o.rate);
    }
}
