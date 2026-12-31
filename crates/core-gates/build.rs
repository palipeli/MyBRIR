//! Makes a table of the `extern "C"` functions of each core, called with numbers as
//! JavaScript has them. Addresses count from the start of the arena, as in WASM.

use std::fmt::Write;

/// The arms of a core's table, and the names in it.
fn arms(krate: &str, module: &str, source: &str, names: &mut Vec<String>) -> String {
    let mut out = String::new();
    for part in source.split("\npub ").skip(1) {
        let part = part.strip_prefix("unsafe ").unwrap_or(part);
        let Some(part) = part.strip_prefix("extern \"C\" fn ") else { continue };
        let (name, rest) = part.split_once('(').unwrap();
        let (args, rest) = rest.split_once(')').unwrap();
        let ret = rest.split_once('{').unwrap().0.trim().trim_start_matches("->").trim().to_string();
        let args: Vec<String> = args
            .split(',')
            .filter_map(|a| a.split_once(':'))
            .enumerate()
            .map(|(i, (_, ty))| match ty.trim() {
                "f64" => format!("a[{i}]"),
                "f32" => format!("a[{i}] as f32"),
                ty @ ("i32" | "u32") => format!("a[{i}] as i64 as {ty}"),
                ty => format!("address(a[{i}]) as {ty}"),
            })
            .collect();
        let call = format!("::{krate}::{module}{name}({})", args.join(", "));
        let body = match ret.as_str() {
            // The one count among the addresses.
            _ if name == "engine_finish_base" => format!("{call} as f64"),
            _ if name == "load_program" => "load_program(a[0] as u32)".into(),
            "" => format!("{{ {call}; 0.0 }}"),
            "i32" | "u32" | "f32" | "f64" => format!("{call} as f64"),
            _ => format!("offset({call} as usize)"),
        };
        names.push(name.to_string());
        writeln!(out, "        {name:?} => |a| unsafe {{ {body} }},").unwrap();
    }
    out
}

fn main() {
    let mut all = String::new();
    for (krate, files) in [
        ("briq", &["lib"][..]),
        ("ash_core", &["lib", "analyze_chain"]),
        ("app_core", &["lib", "assets", "corrections", "csv", "exporters", "graph", "live", "mushra", "parsers", "undo", "wedge"]),
    ] {
        let mut names = Vec::new();
        write!(all, "pub fn {krate}(name: &str) -> Option<Call> {{\n    Some(match name {{\n").unwrap();
        for file in files {
            let path = format!("../{}/src/{file}.rs", krate.replace('_', "-"));
            println!("cargo:rerun-if-changed={path}");
            let module = if *file == "lib" { String::new() } else { format!("{file}::") };
            all += &arms(krate, &module, &std::fs::read_to_string(path).unwrap(), &mut names);
        }
        writeln!(all, "        _ => return None,\n    }})\n}}\npub const {}: &str = {:?};", krate.to_uppercase(), names.join(" ")).unwrap();
    }
    std::fs::write(format!("{}/tables.rs", std::env::var("OUT_DIR").unwrap()), all).unwrap();
    // Node brings the napi functions.
    println!("cargo:rustc-link-arg-cdylib=-Wl,-undefined,dynamic_lookup");
}
