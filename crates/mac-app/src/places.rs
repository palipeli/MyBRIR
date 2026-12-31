//! Where the app's own files are.

use std::path::PathBuf;

/// The project's folder, if this program lies in it: for checks, and to try things out.
pub fn project() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().find(|p| p.join("crates/mac-app/ui/index.html").is_file()).map(Into::into)
}

/// The page's folder, and the one with the other files: in the app, or else in the project.
pub fn own() -> Result<(PathBuf, PathBuf), String> {
    if let Some(ui) = std::env::var_os("MYBRIR_UI") {
        return Ok((ui.into(), project().unwrap_or_default()));
    }
    // `MyBRIR.app/Contents/MacOS/mybrir`
    let bundled = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.parent()?.join("Resources"))).filter(|r| r.join("ui/index.html").is_file());
    match bundled.or_else(project) {
        Some(p) if p.join("ui/index.html").is_file() => Ok((p.join("ui"), p)),
        Some(p) => Ok((p.join("crates/mac-app/ui"), p)),
        None => Err("The app's own files are missing. Please install MyBRIR again.".into()),
    }
}

/// A file that comes with the app, by its name.
pub fn file(name: &str) -> Option<PathBuf> {
    let (_, others) = own().ok()?;
    let path = others.join(name);
    path.is_file().then_some(path)
}
