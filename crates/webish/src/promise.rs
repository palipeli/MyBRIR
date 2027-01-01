//! Promises, tasks and timers on the main thread. `run_ready` is called by the window.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Context, Poll, Wake, Waker},
    time::{Duration, Instant},
};

use crate::value::{JsValue, Kind};

pub enum Now {
    Waiting(Vec<Waker>, Vec<Box<dyn FnOnce(&Result<JsValue, JsValue>)>>),
    Done(Result<JsValue, JsValue>),
}
pub type State = RefCell<Now>;

pub fn new() -> JsValue {
    JsValue::new(Kind::Promise(RefCell::new(Now::Waiting(Vec::new(), Vec::new()))))
}

/// Settles it; a promise for a value is waited for.
pub fn settle(p: &JsValue, r: Result<JsValue, JsValue>) {
    if let Ok(v) = &r {
        if matches!(v.kind(), Some(Kind::Promise(_))) {
            let p = p.clone();
            return on_done(v, move |r| settle(&p, r.clone()));
        }
    }
    let Some(Kind::Promise(s)) = p.kind() else { return };
    if matches!(*s.borrow(), Now::Done(_)) {
        return;
    }
    if let Now::Waiting(wakers, after) = s.replace(Now::Done(r.clone())) {
        wakers.into_iter().for_each(Waker::wake);
        for f in after {
            let r = r.clone();
            later(Duration::ZERO, move || f(&r));
        }
    }
}

/// Whether a promise has its result, or its failure.
pub fn is_settled(p: &JsValue) -> bool {
    !matches!(p.kind(), Some(Kind::Promise(s)) if matches!(&*s.borrow(), Now::Waiting(..)))
}

pub fn resolved(v: JsValue) -> JsValue {
    if matches!(v.kind(), Some(Kind::Promise(_))) {
        return v;
    }
    let p = new();
    settle(&p, Ok(v));
    p
}

fn on_done(p: &JsValue, f: impl FnOnce(&Result<JsValue, JsValue>) + 'static) {
    let Some(Kind::Promise(s)) = p.kind() else { return };
    let mut s = s.borrow_mut();
    match &mut *s {
        Now::Done(r) => {
            let r = r.clone();
            later(Duration::ZERO, move || f(&r));
        }
        Now::Waiting(_, after) => after.push(Box::new(f)),
    }
}

pub fn then(p: &JsValue, ok: JsValue, fail: JsValue) -> JsValue {
    let next = new();
    let out = next.clone();
    on_done(p, move |r| {
        let f = if r.is_ok() { ok } else { fail };
        let (Ok(v) | Err(v)) = r;
        settle(&out, if f.is_function() { f.apply(&JsValue::Undefined, std::slice::from_ref(v)) } else { r.clone() });
    });
    next
}

/// Waits for a promise; another value is there at once.
pub struct JsFuture(JsValue);

impl From<JsValue> for JsFuture {
    fn from(p: JsValue) -> JsFuture {
        JsFuture(p)
    }
}

impl From<crate::js::Promise> for JsFuture {
    fn from(p: crate::js::Promise) -> JsFuture {
        JsFuture(p.into())
    }
}

impl Future for JsFuture {
    type Output = Result<JsValue, JsValue>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Self::Output> {
        let Some(Kind::Promise(s)) = self.0.kind() else { return Poll::Ready(Ok(self.0.clone())) };
        match &mut *s.borrow_mut() {
            Now::Done(r) => Poll::Ready(r.clone()),
            Now::Waiting(wakers, _) => {
                wakers.push(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

// ---------------- tasks ----------------

type Task = Pin<Box<dyn Future<Output = ()>>>;

/// Ready tasks, by number. Wakers may come from other threads.
#[derive(Default)]
struct Ready {
    list: Mutex<VecDeque<usize>>,
    /// Tells the window that there is something to do.
    ring: Mutex<Option<Box<dyn Fn() + Send>>>,
}

struct Ring(usize, Arc<Ready>);

impl Wake for Ring {
    fn wake(self: Arc<Self>) {
        self.1.list.lock().unwrap().push_back(self.0);
        // At the end of a thread its own things may be gone.
        if RUNNING.try_with(Cell::get).unwrap_or(false) {
            return;
        }
        if let Some(ring) = &*self.1.ring.lock().unwrap() {
            ring();
        }
    }
}

struct Timer {
    due: Instant,
    id: i32,
    every: Option<Duration>,
    run: Rc<RefCell<dyn FnMut()>>,
}

#[derive(Default)]
struct Loop {
    tasks: RefCell<Vec<Option<Task>>>,
    ready: Arc<Ready>,
    timers: RefCell<Vec<Timer>>,
    next: Cell<i32>,
}

thread_local!(static LOOP: Loop = Loop::default());

pub fn spawn_local(f: impl Future<Output = ()> + 'static) {
    LOOP.with(|l| {
        let mut tasks = l.tasks.borrow_mut();
        let i = tasks.iter().position(Option::is_none).unwrap_or(tasks.len());
        let task: Option<Task> = Some(Box::pin(f));
        if i == tasks.len() { tasks.push(task) } else { tasks[i] = task }
        drop(tasks);
        Arc::new(Ring(i, l.ready.clone())).wake();
    });
}

pub fn future_to_promise(f: impl Future<Output = Result<JsValue, JsValue>> + 'static) -> crate::js::Promise {
    let p = new();
    let out = p.clone();
    spawn_local(async move { settle(&out, f.await) });
    p.into()
}

/// `ring` is called, from any thread, when `run_ready` has something to do sooner than it said.
pub fn on_ready(ring: impl Fn() + Send + 'static) {
    LOOP.with(|l| *l.ready.ring.lock().unwrap() = Some(Box::new(ring)));
}

fn timer(wait: Duration, every: Option<Duration>, run: Rc<RefCell<dyn FnMut()>>) -> i32 {
    LOOP.with(|l| {
        let id = l.next.get() + 1;
        l.next.set(id);
        l.timers.borrow_mut().push(Timer { due: Instant::now() + wait, id, every, run });
        // While they run, `run_ready` says at its end when the next one is due.
        if !RUNNING.get() {
            if let Some(ring) = &*l.ready.ring.lock().unwrap() {
                ring();
            }
        }
        id
    })
}

pub fn later(wait: Duration, f: impl FnOnce() + 'static) -> i32 {
    let mut f = Some(f);
    timer(wait, None, Rc::new(RefCell::new(move || {
        if let Some(f) = f.take() {
            f();
        }
    })))
}

pub fn every(gap: Duration, f: impl FnMut() + 'static) -> i32 {
    timer(gap, Some(gap), Rc::new(RefCell::new(f)))
}

pub fn cancel(id: i32) {
    // Dropped after the borrow: it may own a timer itself.
    // At the very end of the app the list may be gone already.
    let gone = LOOP.try_with(|l| {
        let mut t = l.timers.borrow_mut();
        let (gone, stay) = std::mem::take(&mut *t).into_iter().partition(|t| t.id == id);
        *t = stay;
        gone
    }) as Result<Vec<Timer>, _>;
    drop(gone);
}

thread_local! {
    static DOINGS: Cell<u64> = const { Cell::new(0) };
    /// `run_ready` is at work on this thread. What gets ready here meanwhile is seen by it: ringing for it had every tick of the meters
    /// run all this a second time.
    static RUNNING: Cell<bool> = const { Cell::new(false) };
}

/// Counts what may have changed something: events with listeners but for the pointer's mere ways, tasks that went on, timers. So whoever
/// watches the page's state need not look at all of it when nothing was done.
pub fn doings() -> u64 {
    DOINGS.get()
}

pub(crate) fn done_something() {
    DOINGS.set(DOINGS.get() + 1);
}

/// Said by a timer that only shows things: it is none of the `doings`.
pub fn only_shows() {
    DOINGS.set(DOINGS.get().saturating_sub(1));
}

/// Runs what is due. Returns when the next timer is.
pub fn run_ready() -> Option<Instant> {
    struct End(bool);
    impl Drop for End {
        fn drop(&mut self) {
            RUNNING.set(self.0);
        }
    }
    let _end = End(RUNNING.replace(true));
    LOOP.with(|l| {
        for _ in 0..10_000 {
            let next = l.ready.list.lock().unwrap().pop_front();
            if let Some(i) = next {
                let task = l.tasks.borrow_mut().get_mut(i).and_then(Option::take);
                if let Some(mut task) = task {
                    done_something();
                    let waker = Waker::from(Arc::new(Ring(i, l.ready.clone())));
                    // The place stays taken while it runs, for it may start others.
                    l.tasks.borrow_mut()[i] = Some(Box::pin(std::future::pending()));
                    let done = task.as_mut().poll(&mut Context::from_waker(&waker)).is_ready();
                    l.tasks.borrow_mut()[i] = (!done).then_some(task);
                }
                continue;
            }
            let now = Instant::now();
            let due = {
                let mut timers = l.timers.borrow_mut();
                let first = timers.iter().enumerate().filter(|(_, t)| t.due <= now).min_by_key(|(_, t)| (t.due, t.id)).map(|(i, _)| i);
                first.map(|i| {
                    let run = timers[i].run.clone();
                    match timers[i].every {
                        Some(gap) => timers[i].due = now + gap.max(Duration::from_millis(1)),
                        None => {
                            timers.remove(i);
                        }
                    }
                    run
                })
            };
            match due {
                Some(run) => {
                    done_something();
                    (run.borrow_mut())()
                }
                None => break,
            }
        }
        if !l.ready.list.lock().unwrap().is_empty() {
            return Some(Instant::now());
        }
        l.timers.borrow().iter().map(|t| t.due).min()
    })
}
