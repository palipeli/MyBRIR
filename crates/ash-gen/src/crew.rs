//! Threads for parts of the same work, each with a core of its own.

use std::sync::Mutex;

use ash_core::session::Session;

/// The cores stay between calls, so their FFT tables are made once; the threads do not.
#[derive(Default)]
pub struct Crew(Vec<Session>);

impl Crew {
    /// `f` for every item, in any order; the results are in the items' order. Fast cores
    /// take more items than efficiency cores, as each takes the next when it is done.
    pub fn each<I, T, F>(&mut self, items: I, f: F) -> Vec<T>
    where
        I: ExactSizeIterator + Send,
        I::Item: Send,
        T: Send,
        F: Fn(&mut Session, I::Item) -> T + Sync,
    {
        self.each_with_qos(items, false, f)
    }

    /// Runs `f` across workers while reserving headroom cores for real-time audio and UI.
    /// When `background` is true, uses `QOS_CLASS_UTILITY` so work favors efficiency cores.
    pub fn each_with_qos<I, T, F>(&mut self, items: I, background: bool, f: F) -> Vec<T>
    where
        I: ExactSizeIterator + Send,
        I::Item: Send,
        T: Send,
        F: Fn(&mut Session, I::Item) -> T + Sync,
    {
        let count = items.len();
        let avail = std::thread::available_parallelism().map_or(4, |n| n.get());
        let reserve = if avail >= 8 { 2 } else if avail >= 4 { 1 } else { 0 };
        let threads = avail.saturating_sub(reserve).max(1).min(count);
        if self.0.len() < threads {
            let first = self.0.pop().unwrap_or_default();
            self.0.resize_with(threads - 1, || first.sharing());
            self.0.push(first);
        }
        let work = Mutex::new(items.enumerate());
        let next = || work.lock().unwrap().next();
        let mut done: Vec<Option<T>> = (0..count).map(|_| None).collect();
        std::thread::scope(|s| {
            let running: Vec<_> = self.0[..threads]
                .iter_mut()
                .map(|session| {
                    let (next, f) = (&next, &f);
                    s.spawn(move || {
                        // Reserve P-cores when running in the background; otherwise avoid lowest background QoS.
                        let qos = if background { libc::qos_class_t::QOS_CLASS_UTILITY } else { libc::qos_class_t::QOS_CLASS_USER_INITIATED };
                        unsafe { libc::pthread_set_qos_class_self_np(qos, 0) };
                        let mut made = Vec::new();
                        while let Some((i, item)) = next() {
                            made.push((i, f(session, item)));
                        }
                        // The tables stay, the scratch space of each thread goes.
                        session.reset_data();
                        made
                    })
                })
                .collect();
            for thread in running {
                match thread.join() {
                    Ok(made) => made.into_iter().for_each(|(i, t)| done[i] = Some(t)),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
        });
        done.into_iter().map(|t| t.expect("every item was taken")).collect()
    }

    /// A core for work of a single thread.
    pub fn one(&mut self) -> &mut Session {
        if self.0.is_empty() {
            self.0.push(Session::new());
        }
        &mut self.0[0]
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn results_keep_the_order_and_parts_are_written() {
        let mut out = vec![0; 1000];
        let made = super::Crew::default().each(out.chunks_mut(7).enumerate(), |_, (i, part)| {
            part.fill(i);
            i
        });
        assert!(made.iter().enumerate().all(|(i, &m)| i == m));
        assert!(out.iter().enumerate().all(|(i, &m)| i / 7 == m));
    }
}
