//! The time of day.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Milliseconds since 1970.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| (d.as_secs_f64() * 1e3).floor())
}

/// Milliseconds since the start of the app.
pub fn since_start() -> f64 {
    thread_local!(static BEGUN: Instant = Instant::now());
    BEGUN.with(|b| b.elapsed().as_secs_f64() * 1e3)
}

/// `2026-12-31T08:00:00.000Z`
pub fn iso(ms: f64) -> String {
    let days = (ms / 864e5).floor();
    let rest = ms - days * 864e5;
    // Civil date from days, after Howard Hinnant.
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + (m <= 2) as i64;
    let (h, min, s) = ((rest / 36e5) as u32, (rest / 6e4) as u32 % 60, (rest / 1e3) as u32 % 60);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{:03}Z", rest as u32 % 1000)
}
