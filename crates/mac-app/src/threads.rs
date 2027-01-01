//! What each thread of this process costs, for measuring: `MYBRIR_THREADS=1`.

use std::collections::BTreeMap;

extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut u8, size: i32) -> i32;
    fn proc_pid_rusage(pid: i32, flavor: i32, info: *mut u64) -> i32;
}
const LIST: i32 = 6;
const INFO: i32 = 5;

/// `proc_threadinfo`.
#[repr(C)]
struct Info {
    user: u64,
    system: u64,
    rest: [i32; 8],
    name: [u8; 64],
}

pub struct Threads {
    /// Milliseconds of each so far, by its handle. Unlike `proc_pid_rusage` these come as nanoseconds.
    used: BTreeMap<u64, (String, f64)>,
    /// Interrupt wakeups, cycles, instructions. The last hardly depend on the clock and on what else runs: compare by them.
    all: [f64; 3],
    begun: std::time::Instant,
}

impl Threads {
    pub fn now() -> Threads {
        let pid = std::process::id() as i32;
        let (mut ids, mut u) = ([0u64; 128], [0u64; 64]);
        // SAFETY: the sizes are those of what is given.
        let n = unsafe { proc_pidinfo(pid, LIST, 0, ids.as_mut_ptr().cast(), 1024) }.max(0) as usize / 8;
        unsafe { proc_pid_rusage(pid, 4, u.as_mut_ptr()) };
        let used = ids[..n].iter().filter_map(|&id| {
            let mut i = Info { user: 0, system: 0, rest: [0; 8], name: [0; 64] };
            // SAFETY: as above.
            let got = unsafe { proc_pidinfo(pid, INFO, id, (&raw mut i).cast(), size_of::<Info>() as i32) };
            let name = String::from_utf8_lossy(&i.name).trim_end_matches('\0').to_string();
            (got > 0).then_some((id, (name, (i.user + i.system) as f64 / 1e6)))
        }).collect();
        // After the 16 bytes of the UUID: user, system, idle wakeups, interrupt wakeups.
        Threads { used, all: [5, 32, 31].map(|i| u[i] as f64), begun: std::time::Instant::now() }
    }

    /// Since `before`: percent of a core for each, dearest first.
    pub fn since(&self, before: &Threads) -> String {
        let s = (self.begun - before.begun).as_secs_f64();
        let mut all: Vec<(f64, &str)> = self.used.iter().map(|(id, (name, ms))| ((ms - before.used.get(id).map_or(0.0, |b| b.1)) / s / 10.0, name.as_str())).collect();
        all.sort_by(|a, b| b.0.total_cmp(&a.0));
        let each: Vec<String> = all.iter().filter(|a| a.0 > 0.004).map(|(p, n)| format!("{} {p:.2}%", if n.is_empty() { "-" } else { n })).collect();
        let [wakeups, cycles, instructions] = std::array::from_fn(|i| (self.all[i] - before.all[i]) / s);
        format!("{}; {wakeups:.0} wakeups/s, {:.1} M cycles/s, {:.1} M instructions/s", each.join(", "), cycles / 1e6, instructions / 1e6)
    }
}
