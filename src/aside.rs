//! Disk queries from the UI thread, with a deadline.
//!
//! A `stat` takes microseconds unless the path is on a downed or sleeping network drive:
//! then it may not return for minutes, taking the window with it. Here another thread runs it;
//! if it does not arrive in time we proceed without an answer, and while that thread has not
//! returned no further queries are sent to it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;

pub struct Aside {
    name: &'static str,
    /// The worker thread, spawned on the first query and waiting for subsequent ones.
    jobs: Mutex<Option<Sender<Job>>>,
    busy: AtomicBool,
}

impl Aside {
    pub const fn new(name: &'static str) -> Aside {
        Aside { name, jobs: Mutex::new(None), busy: AtomicBool::new(false) }
    }

    /// Returns what `work` yields, or `None` if it takes longer than `wait` (or a previous query is still running).
    pub fn ask<T: Send + 'static>(
        &'static self,
        wait: Duration,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        if self.busy.swap(true, Ordering::AcqRel) {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        let job: Job = Box::new(move || {
            let answer = work();
            self.busy.store(false, Ordering::Release);
            let _ = tx.send(answer);
        });
        if !self.send(job) {
            self.busy.store(false, Ordering::Release);
            return None;
        }
        rx.recv_timeout(wait).ok()
    }

    fn send(&self, job: Job) -> bool {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if jobs.is_none() {
            let (tx, rx) = mpsc::channel::<Job>();
            let thread = std::thread::Builder::new().name(self.name.into()).stack_size(256 * 1024);
            if thread.spawn(move || rx.into_iter().for_each(|job| job())).is_ok() {
                *jobs = Some(tx);
            }
        }
        jobs.as_ref().is_some_and(|tx| tx.send(job).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_stuck_question_never_blocks_the_caller() {
        static DISK: Aside = Aside::new("aside-test");
        let long = Duration::from_secs(10);
        assert_eq!(DISK.ask(long, || 1), Some(1));
        assert_eq!(DISK.ask(long, || 2), Some(2));
        // An unresponsive disk.
        let (free, stuck) = mpsc::channel::<()>();
        let start = Instant::now();
        assert_eq!(DISK.ask(Duration::from_millis(20), move || stuck.recv().is_ok()), None);
        // Subsequent queries are neither queued nor waited on.
        for _ in 0..100 {
            assert_eq!(DISK.ask(long, || 3), None);
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        // Once it returns, it works again.
        free.send(()).unwrap();
        while DISK.busy.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(DISK.ask(long, || 4), Some(4));
    }
}
