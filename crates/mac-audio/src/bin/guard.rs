//! `mybrir-guard`: see `mac_audio::guard`.
#[cfg(target_os = "macos")]
fn main() {
    mac_audio::guard::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}
