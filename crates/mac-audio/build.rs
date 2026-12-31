//! The guard loads only what it calls: every framework more is memory of a process that only waits.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bin=mybrir-guard=-Wl,-dead_strip_dylibs");
    }
}
