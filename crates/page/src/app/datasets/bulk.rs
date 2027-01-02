//! Many files from one server: a few at a time on threads of their own, straight to the disk. What is there is not fetched
//! again, a file that was cut off goes on where it ended, also after a restart of the app.

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use futures_util::Stream;
use webish::net::{Loader, Part, Parts, Request};

use super::sha1::Sha1;

/// What stays free on the disk.
const RESERVE: u64 = 1 << 30;

#[derive(Clone, Debug)]
pub struct Item {
    /// For messages.
    pub name: String,
    pub url: String,
    pub to: PathBuf,
    /// Not known before the first answer for listeners from SOFA files.
    pub size: Option<u64>,
    /// Git's sum of the content.
    pub sum: Option<String>,
}

/// How far a group is.
#[derive(Clone, Default, Debug)]
pub struct State {
    pub files: usize,
    pub all_files: usize,
    pub bytes: u64,
    /// As far as known.
    pub all_bytes: u64,
    /// Files whose size is not known yet.
    pub open: usize,
    /// Each with its file.
    pub failed: Vec<String>,
    pub waiting: Option<String>,
    /// Ended before all was tried: why.
    pub stopped: Option<String>,
    pub cancelled: bool,
    pub over: bool,
}

struct Job {
    state: State,
    stop: Arc<AtomicBool>,
    left: usize,
}

#[derive(Default)]
struct Inner {
    queue: VecDeque<(String, Item)>,
    jobs: BTreeMap<String, Job>,
    workers: usize,
}

struct Shared {
    loader: Loader,
    lanes: usize,
    /// The first pause after an error; it doubles.
    pause: Duration,
    inner: Mutex<Inner>,
    /// Nobody asks the server before.
    hold: Mutex<Option<Instant>>,
}

#[derive(Clone)]
pub struct Bulk(Arc<Shared>);

enum End {
    Cancelled,
    /// This file cannot be had; the others can.
    File(String),
    /// Nor can the others.
    All(String),
}

/// Tries without a single new byte.
const TRIES: u32 = 5;
/// Separate budget for explicit server rate-limit waits so they do not burn transient error retries.
const MAX_RATE_WAITS: u32 = 6;

impl Bulk {
    pub fn new(loader: Loader, lanes: usize, pause: Duration) -> Bulk {
        Bulk(Arc::new(Shared { loader, lanes, pause, inner: Mutex::default(), hold: Mutex::default() }))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Fetches what is missing of these, as the group of this name.
    pub fn add(&self, group: &str, items: Vec<Item>) -> Result<(), String> {
        if self.running(group) {
            return Ok(());
        }
        let mut state = State { all_files: items.len(), ..State::default() };
        let mut wanted = Vec::new();
        for i in items {
            let there = i.to.metadata().ok().map(|m| m.len()).filter(|n| i.size.is_none_or(|s| s == *n));
            state.all_bytes += there.or(i.size).unwrap_or(0);
            match there {
                Some(n) => {
                    state.files += 1;
                    state.bytes += n;
                }
                None => {
                    state.open += i.size.is_none() as usize;
                    wanted.push(i);
                }
            }
        }
        if let Some(i) = wanted.first() {
            room_for(&i.to, wanted.iter().map(|i| i.size.unwrap_or(0).saturating_sub(length(&beside(&i.to, "part")))).sum())?;
        }
        state.over = wanted.is_empty();
        let left = wanted.len();
        let mut inner = self.lock();
        inner.jobs.insert(group.into(), Job { state, stop: Arc::default(), left });
        inner.queue.extend(wanted.into_iter().map(|i| (group.to_string(), i)));
        while inner.workers < self.0.lanes.min(inner.queue.len()) {
            inner.workers += 1;
            let all = self.clone();
            std::thread::spawn(move || all.work());
        }
        Ok(())
    }

    /// What is half there stays, for another time.
    pub fn cancel(&self, group: &str) {
        let mut inner = self.lock();
        end(&mut inner, group, |s| s.cancelled = true);
    }

    pub fn state(&self, group: &str) -> Option<State> {
        self.lock().jobs.get(group).map(|j| j.state.clone())
    }

    pub fn running(&self, group: &str) -> bool {
        self.lock().jobs.get(group).is_some_and(|j| !j.state.over)
    }

    pub fn groups(&self) -> Vec<String> {
        self.lock().jobs.keys().cloned().collect()
    }

    pub fn busy(&self) -> bool {
        self.lock().jobs.values().any(|j| !j.state.over)
    }

    /// A group that has ended is not spoken of any more.
    pub fn forget(&self, group: &str) {
        let mut inner = self.lock();
        if inner.jobs.get(group).is_some_and(|j| j.state.over) {
            inner.jobs.remove(group);
        }
    }

    fn work(&self) {
        loop {
            let (group, item, stop) = {
                let mut inner = self.lock();
                match inner.queue.pop_front() {
                    Some((g, i)) => {
                        let stop = inner.jobs.get(&g).map(|j| j.stop.clone()).unwrap_or_default();
                        (g, i, stop)
                    }
                    None => {
                        inner.workers -= 1;
                        return;
                    }
                }
            };
            let result = One { all: self, group: &group, item: &item, stop: &stop, counted: 0, total: item.size }.fetch();
            let mut inner = self.lock();
            // A group begun anew after a cancel has another flag.
            let ours = inner.jobs.get(&group).is_some_and(|j| Arc::ptr_eq(&j.stop, &stop));
            if !ours {
                continue;
            }
            if let Err(End::All(why)) = &result {
                let why = format!("{}: {why}", item.name);
                end(&mut inner, &group, |s| s.stopped = Some(why));
            }
            let Some(job) = inner.jobs.get_mut(&group) else { continue };
            job.left = job.left.saturating_sub(1);
            match result {
                Ok(()) => job.state.files += 1,
                Err(End::File(why)) => job.state.failed.push(format!("{}: {why}", item.name)),
                Err(_) => {}
            }
            if job.left == 0 {
                job.state.over = true;
                job.state.waiting = None;
            }
        }
    }
}

/// Nothing more of this group is begun, and what is on its way ends.
fn end(inner: &mut Inner, group: &str, say: impl FnOnce(&mut State)) {
    let before = inner.queue.len();
    inner.queue.retain(|(g, _)| g != group);
    let gone = before - inner.queue.len();
    if let Some(job) = inner.jobs.get_mut(group).filter(|j| !j.state.over && !j.stop.swap(true, Relaxed)) {
        job.left -= gone;
        say(&mut job.state);
        job.state.waiting = None;
        job.state.over = job.left == 0;
    }
}

/// One file on its way.
struct One<'a> {
    all: &'a Bulk,
    group: &'a str,
    item: &'a Item,
    stop: &'a Arc<AtomicBool>,
    /// Bytes of it in the group's sum, and its size.
    counted: u64,
    total: Option<u64>,
}

impl One<'_> {
    fn state(&self, f: impl FnOnce(&mut State)) {
        if let Some(j) = self.all.lock().jobs.get_mut(self.group).filter(|j| Arc::ptr_eq(&j.stop, self.stop)) {
            f(&mut j.state);
        }
    }

    fn count(&mut self, bytes: u64) {
        let before = std::mem::replace(&mut self.counted, bytes);
        self.state(|s| s.bytes = (s.bytes + bytes).saturating_sub(before));
    }

    fn pause(&self, time: Duration, why: String) -> Result<(), End> {
        self.state(|s| s.waiting = Some(why));
        let end = Instant::now() + time;
        while Instant::now() < end {
            if self.stop.load(Relaxed) {
                return Err(End::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(50).min(end.saturating_duration_since(Instant::now())));
        }
        self.state(|s| s.waiting = None);
        Ok(())
    }

    fn fetch(&mut self) -> Result<(), End> {
        let (part, tag) = (beside(&self.item.to, "part"), beside(&self.item.to, "tag"));
        if let Some(p) = part.parent() {
            std::fs::create_dir_all(p).map_err(|e| End::All(e.to_string()))?;
        }
        let (mut tries, mut rate_waits, mut anew) = (0u32, 0u32, false);
        loop {
            // Another file was told to wait.
            let held = *self.all.0.hold.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(until) = held.filter(|u| *u > Instant::now()) {
                self.pause(until - Instant::now(), "the server asked to wait".into())?;
            }
            let before = length(&part);
            let (why, wait) = match self.once(&part, &tag)? {
                None => match finished(&part, self.item) {
                    Ok(()) => {
                        std::fs::rename(&part, &self.item.to).map_err(|e| End::All(e.to_string()))?;
                        let _ = std::fs::remove_file(&tag);
                        return Ok(());
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&part);
                        let _ = std::fs::remove_file(&tag);
                        self.count(0);
                        if std::mem::replace(&mut anew, true) {
                            return Err(End::File(e));
                        }
                        (e, None)
                    }
                },
                Some(x) => x,
            };
            match wait {
                Some(time) => {
                    rate_waits += 1;
                    if rate_waits > MAX_RATE_WAITS {
                        return Err(End::All(format!("rate limited repeatedly: {why}")));
                    }
                    *self.all.0.hold.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + time);
                    self.pause(time, format!("the server asks to wait {} s", time.as_secs_f64().ceil()))?;
                }
                None => {
                    tries = if length(&part) > before { 1 } else { tries + 1 };
                    if tries >= TRIES {
                        return Err(End::All(why));
                    }
                    self.pause(self.all.0.pause * (1 << (tries - 1)), format!("trying again: {why}"))?;
                }
            }
        }
    }

    /// One request. Nothing: all bytes are there. Else why not, and how long the server asks to wait.
    #[allow(clippy::type_complexity)]
    fn once(&mut self, part: &Path, tag: &Path) -> Result<Option<(String, Option<Duration>)>, End> {
        let disk = |e: std::io::Error| End::All(e.to_string());
        let mut from = length(part);
        let known = std::fs::read_to_string(tag).ok();
        // Without a sum or a tag nobody knows whether the rest belongs to it.
        if self.item.size.is_some_and(|s| from > s) || (self.item.sum.is_none() && known.is_none()) {
            from = 0;
        }
        if from > 0 && self.total == Some(from) {
            self.count(from);
            return Ok(None);
        }
        let request = Request { url: self.item.url.clone(), from, tag: known.filter(|_| from > 0), accept: None, exact: true };
        let mut parts = (self.all.0.loader)(&request);
        let (status, length, new_tag, wait) = match self.next(&mut parts)? {
            Some(Part::Head { status, length, tag, wait }) => (status, length, tag, wait),
            Some(Part::Failed(e)) => return Ok(Some((e, None))),
            _ => return Ok(Some(("no answer".into(), None))),
        };
        match status {
            200 => from = 0,
            206 if from > 0 => {}
            // Asked for more than there is.
            416 => {
                let _ = std::fs::remove_file(part);
                let _ = std::fs::remove_file(tag);
                self.count(0);
                return Ok(Some(("the server has another file now".into(), None)));
            }
            403 | 429 | 503 if status == 429 || wait.is_some() => {
                let time = wait.map_or(self.all.0.pause * 15, Duration::from_secs).min(Duration::from_secs(900));
                return Ok(Some((format!("HTTP {status}"), Some(time))));
            }
            500.. | 408 => return Ok(Some((format!("HTTP {status}"), None))),
            _ => return Err(End::File(format!("HTTP {status}"))),
        }
        let total = length.map(|n| from + n);
        if let (Some(t), Some(s)) = (total, self.item.size) {
            if t != s {
                return Err(End::File(format!("the server's file has {t} bytes, the list says {s}")));
            }
        }
        if let (Some(t), None) = (total, self.total) {
            self.total = Some(t);
            self.state(|s| (s.all_bytes, s.open) = (s.all_bytes + t, s.open.saturating_sub(1)));
            room_for(part, t - from).map_err(End::All)?;
        }
        let mut file = File::options().create(true).append(from > 0).write(true).truncate(from == 0).open(part).map_err(disk)?;
        if from == 0 {
            match new_tag {
                Some(t) => std::fs::write(tag, t).map_err(disk)?,
                None => drop(std::fs::remove_file(tag)),
            }
        }
        self.count(from);
        loop {
            match self.next(&mut parts)? {
                Some(Part::Bytes(b)) => {
                    file.write_all(&b).map_err(disk)?;
                    from += b.len() as u64;
                    self.count(from);
                }
                Some(Part::Failed(e)) => return Ok(Some((e, None))),
                Some(Part::Head { .. }) => return Ok(Some(("a second answer to one request".into(), None))),
                None => break,
            }
        }
        file.sync_data().map_err(disk)?;
        Ok(match self.total.or(self.item.size) {
            Some(t) if from != t => Some((format!("it ended after {from} of {t} bytes"), None)),
            _ => None,
        })
    }

    /// The next part, or the end when nobody wants it any more.
    fn next(&self, parts: &mut Parts) -> Result<Option<Part>, End> {
        struct Up(std::thread::Thread);
        impl Wake for Up {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(Up(std::thread::current())));
        let mut parts = std::pin::pin!(parts);
        loop {
            if self.stop.load(Relaxed) {
                return Err(End::Cancelled);
            }
            match parts.as_mut().poll_next(&mut Context::from_waker(&waker)) {
                Poll::Ready(p) => return Ok(p),
                Poll::Pending => std::thread::park_timeout(Duration::from_millis(200)),
            }
        }
    }
}

fn length(p: &Path) -> u64 {
    p.metadata().map_or(0, |m| m.len())
}

/// `x.npy` and `x.npy.part`.
pub fn beside(p: &Path, what: &str) -> PathBuf {
    let mut name = p.as_os_str().to_owned();
    name.push(".");
    name.push(what);
    name.into()
}

/// Whether it is what was asked for.
fn finished(part: &Path, item: &Item) -> Result<(), String> {
    match &item.sum {
        Some(sum) if git_sum(part).map_err(|e| e.to_string())? != *sum => Err("its content is not what the list says".into()),
        Some(_) => Ok(()),
        // A page with an apology is no listener.
        None => {
            let mut start = [0; 8];
            File::open(part).and_then(|mut f| f.read_exact(&mut start)).map_err(|e| e.to_string())?;
            if start == *b"\x89HDF\r\n\x1a\n" { Ok(()) } else { Err("it is not a SOFA file".into()) }
        }
    }
}

/// Room on the disk of `at` for so many bytes more.
fn room_for(at: &Path, bytes: u64) -> Result<(), String> {
    let there = at.ancestors().find(|p| p.exists()).unwrap_or(Path::new("/"));
    let path = std::ffi::CString::new(there.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: a path that ends in a zero, and room for the answer.
    let free = unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut s) != 0 {
            return Err(format!("free space not known: {}", std::io::Error::last_os_error()));
        }
        s.f_bavail as u64 * s.f_frsize
    };
    if free < bytes.saturating_add(RESERVE) {
        return Err(format!("not enough room on the disk: {} needed, {} free, of which 1 GB stays free", super::size(bytes), super::size(free)));
    }
    Ok(())
}

/// Git's name for a file's content: SHA-1 of a header and all of it.
pub fn git_sum(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let (mut sha, mut piece) = (Sha1::new(), vec![0u8; 1 << 16]);
    sha.update(format!("blob {}\0", file.metadata()?.len()).as_bytes());
    loop {
        match file.read(&mut piece)? {
            0 => return Ok(sha.hex()),
            n => sha.update(&piece[..n]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_channel::mpsc::unbounded;
    use std::sync::atomic::AtomicUsize;

    fn folder(name: &str) -> PathBuf {
        let f = std::env::temp_dir().join(format!("mybrir-bulk-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&f);
        std::fs::create_dir_all(&f).unwrap();
        f
    }

    fn content(n: usize) -> Vec<u8> {
        (0..200_000 + n).map(|i| (i * 31 + n >> 3) as u8).collect()
    }

    fn items(to: &Path, n: usize) -> Vec<Item> {
        let probe = to.join("probe");
        (0..n).map(|i| {
            std::fs::write(&probe, content(i)).unwrap();
            let sum = git_sum(&probe).unwrap();
            Item { name: format!("file {i}"), url: format!("sim:{i}"), to: to.join(format!("set/{i}")), size: Some(content(i).len() as u64), sum: Some(sum) }
        }).collect()
    }

    fn head(status: u16, n: usize) -> Part {
        Part::Head { status, length: Some(n as u64), tag: Some("t".into()), wait: None }
    }

    /// Answers as a good server does, in pieces.
    fn whole(r: &Request, stop_after: usize) -> Parts {
        let (tx, rx) = unbounded();
        let all = content(r.url[4..].parse().unwrap());
        let rest = &all[r.from as usize..];
        tx.unbounded_send(head(if r.from > 0 { 206 } else { 200 }, rest.len())).unwrap();
        for c in rest[..rest.len().min(stop_after)].chunks(5000) {
            tx.unbounded_send(Part::Bytes(c.into())).unwrap();
        }
        if stop_after < rest.len() {
            tx.unbounded_send(Part::Failed("cut off".into())).unwrap();
        }
        rx
    }

    fn done(b: &Bulk) -> State {
        let end = Instant::now() + Duration::from_secs(20);
        while b.busy() {
            assert!(Instant::now() < end, "no end: {:?}", b.state("g"));
            std::thread::sleep(Duration::from_millis(2));
        }
        b.state("g").unwrap()
    }

    const SOON: Duration = Duration::from_millis(5);

    #[test]
    fn sums_are_gits() {
        let f = folder("sum");
        std::fs::write(f.join("a"), "hello\n").unwrap();
        assert_eq!(git_sum(&f.join("a")).unwrap(), "ce013625030ba8dba906f756967f9e9ca394464a");
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn a_few_at_a_time_and_only_what_is_missing() {
        static NOW: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let f = folder("few");
        let list = items(&f, 12);
        std::fs::create_dir_all(f.join("set")).unwrap();
        std::fs::write(f.join("set/3"), content(3)).unwrap();
        let b = Bulk::new(Arc::new(|r: &Request| {
            ASKED.fetch_add(1, Relaxed);
            MOST.fetch_max(NOW.fetch_add(1, Relaxed) + 1, Relaxed);
            let r = r.clone();
            let (tx, rx) = unbounded();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                let mut p = whole(&r, usize::MAX);
                NOW.fetch_sub(1, Relaxed);
                while let Ok(x) = p.try_recv() {
                    let _ = tx.unbounded_send(x);
                }
            });
            rx
        }), 4, SOON);
        b.add("g", list.clone()).unwrap();
        let s = done(&b);
        assert_eq!((s.files, s.all_files, s.bytes, s.failed.len()), (12, 12, s.all_bytes, 0), "{s:?}");
        assert_eq!((ASKED.load(Relaxed), MOST.load(Relaxed)), (11, 4));
        assert!((0..12).all(|i| std::fs::read(f.join(format!("set/{i}"))).unwrap() == content(i)));
        // Nothing beside them, and nothing to do the second time.
        assert_eq!(std::fs::read_dir(f.join("set")).unwrap().count(), 12);
        b.add("g", list).unwrap();
        assert!(b.state("g").unwrap().over && ASKED.load(Relaxed) == 11);
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn what_was_cut_off_goes_on_where_it_ended() {
        let f = folder("cut");
        let from = Arc::new(Mutex::new(Vec::new()));
        let seen = from.clone();
        let b = Bulk::new(Arc::new(move |r: &Request| {
            seen.lock().unwrap().push((r.from, r.tag.clone()));
            whole(r, 90_000)
        }), 1, SOON);
        b.add("g", items(&f, 1)).unwrap();
        let s = done(&b);
        assert_eq!((s.files, s.bytes), (1, 200_000), "{s:?}");
        assert_eq!(*from.lock().unwrap(), [(0, None), (90_000, Some("t".into())), (180_000, Some("t".into()))]);
        assert!(std::fs::read(f.join("set/0")).unwrap() == content(0));
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn cancel_keeps_the_part_and_a_later_run_uses_it() {
        let f = folder("cancel");
        // A server that never gets to the end.
        let b = Bulk::new(Arc::new(|r: &Request| {
            let (tx, rx) = unbounded();
            tx.unbounded_send(head(200, 200_000)).unwrap();
            tx.unbounded_send(Part::Bytes(content(0)[..50_000].into())).unwrap();
            assert_eq!(r.from, 0);
            std::mem::forget(tx);
            rx
        }), 1, SOON);
        let list = items(&f, 3);
        b.add("g", list[..1].to_vec()).unwrap();
        while b.state("g").unwrap().bytes < 50_000 {
            std::thread::sleep(SOON);
        }
        b.cancel("g");
        let s = done(&b);
        assert!(s.cancelled && s.files == 0 && f.join("set/0.part").metadata().unwrap().len() == 50_000 && !f.join("set/0").exists());
        // As after a restart: another `Bulk`.
        let b = Bulk::new(Arc::new(|r: &Request| {
            assert!(r.url != "sim:0" || r.from == 50_000);
            whole(r, usize::MAX)
        }), 2, SOON);
        b.add("g", list).unwrap();
        assert_eq!(done(&b).files, 3);
        assert!(std::fs::read(f.join("set/0")).unwrap() == content(0));
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn errors_name_their_file_and_a_busy_server_is_given_time() {
        static TIMES: AtomicUsize = AtomicUsize::new(0);
        let f = folder("errors");
        let b = Bulk::new(Arc::new(|r: &Request| {
            let (tx, rx) = unbounded();
            match r.url.as_str() {
                "sim:0" => tx.unbounded_send(head(404, 0)).unwrap(),
                "sim:1" if TIMES.fetch_add(1, Relaxed) == 0 => tx.unbounded_send(Part::Head { status: 429, length: None, tag: None, wait: Some(1) }).unwrap(),
                // Never what the list says.
                "sim:2" => {
                    let n = content(2).len();
                    tx.unbounded_send(head(200, n)).unwrap();
                    tx.unbounded_send(Part::Bytes(vec![7; n])).unwrap();
                }
                "sim:3" => tx.unbounded_send(head(200, 5)).unwrap(),
                _ => return whole(r, usize::MAX),
            }
            rx
        }), 1, SOON);
        let start = Instant::now();
        b.add("g", items(&f, 5)).unwrap();
        let s = done(&b);
        assert!(start.elapsed() >= Duration::from_secs(1));
        assert_eq!((s.files, s.failed.len(), s.stopped.is_none()), (2, 3, true), "{s:?}");
        assert!(s.failed[0] == "file 0: HTTP 404" && s.failed[1].starts_with("file 2: its content") && s.failed[2].contains("the list says 200003"), "{s:?}");
        assert!(!f.join("set/2").exists() && !f.join("set/2.part").exists());
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn without_a_network_it_stops_and_says_so() {
        let f = folder("off");
        let b = Bulk::new(Arc::new(|_: &Request| {
            let (tx, rx) = unbounded();
            tx.unbounded_send(Part::Failed("offline".into())).unwrap();
            rx
        }), 2, SOON);
        b.add("g", items(&f, 40)).unwrap();
        let s = done(&b);
        assert!(s.files == 0 && s.stopped.as_deref().is_some_and(|w| w.starts_with("file ") && w.ends_with(": offline")), "{s:?}");
        let mut big = items(&f, 1);
        big[0].size = Some(1 << 60);
        assert!(b.add("h", big).unwrap_err().contains("not enough room"));
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn a_listener_has_to_be_a_sofa_file() {
        let f = folder("sofa");
        let b = Bulk::new(Arc::new(|r: &Request| {
            let (tx, rx) = unbounded();
            let mut all = content(0);
            if r.url == "sim:good" {
                all[..8].copy_from_slice(b"\x89HDF\r\n\x1a\n");
            }
            tx.unbounded_send(head(200, all.len())).unwrap();
            tx.unbounded_send(Part::Bytes(all)).unwrap();
            rx
        }), 2, SOON);
        let item = |n: &str| Item { name: n.into(), url: format!("sim:{n}"), to: f.join(n), size: None, sum: None };
        b.add("g", vec![item("good"), item("bad")]).unwrap();
        assert!(b.state("g").unwrap().all_files == 2);
        let s = done(&b);
        assert_eq!((s.files, s.open, s.all_bytes, s.failed.as_slice()), (1, 0, 400_000, &["bad: it is not a SOFA file".to_string()][..]));
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn rate_limits_do_not_burn_retry_budget() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let f = folder("ratelimit");
        let b = Bulk::new(Arc::new(|r: &Request| {
            let n = CALLS.fetch_add(1, Relaxed);
            if n < 6 {
                let (tx, rx) = unbounded();
                tx.unbounded_send(Part::Head { status: 429, length: None, tag: None, wait: Some(0) }).unwrap();
                return rx;
            }
            whole(r, usize::MAX)
        }), 1, SOON);
        b.add("g", items(&f, 1)).unwrap();
        let s = done(&b);
        assert_eq!((s.files, s.failed.len(), s.stopped.is_none()), (1, 0, true), "{s:?}");
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn http_416_clears_part_and_tag_and_recovers() {
        static FIRST: AtomicUsize = AtomicUsize::new(0);
        let f = folder("r416");
        let list = items(&f, 1);
        std::fs::create_dir_all(list[0].to.parent().unwrap()).unwrap();
        std::fs::write(beside(&list[0].to, "part"), vec![0u8; 100]).unwrap();
        std::fs::write(beside(&list[0].to, "tag"), "\"old\"").unwrap();
        let b = Bulk::new(Arc::new(|r: &Request| {
            if FIRST.fetch_add(1, Relaxed) == 0 {
                let (tx, rx) = unbounded();
                tx.unbounded_send(Part::Head { status: 416, length: None, tag: None, wait: None }).unwrap();
                return rx;
            }
            assert_eq!(r.from, 0, "must restart from 0 after 416 cleared .part/.tag");
            assert!(r.tag.is_none(), "must drop stale .tag after 416");
            whole(r, usize::MAX)
        }), 1, SOON);
        b.add("g", list.clone()).unwrap();
        let s = done(&b);
        assert_eq!((s.files, s.failed.len(), s.stopped.is_none()), (1, 0, true), "{s:?}");
        assert!(!beside(&list[0].to, "part").exists() && !beside(&list[0].to, "tag").exists());
        std::fs::remove_dir_all(f).unwrap();
    }
}
