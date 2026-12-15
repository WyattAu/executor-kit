//! Loom model-check of the scheduling protocol in `src/task.rs`.
//!
//! This is a double (the uring-kit relay_model precedent): the transition
//! functions mirror `task::{schedule, begin_run, end_run}` exactly, and
//! loom explores every interleaving of one runner (the executor thread)
//! against one waker (another thread). Properties:
//! - mutual exclusion: the future is never "polled" concurrently;
//! - no lost wake: a pending notification always implies a queued run.
#![cfg(feature = "loom")]

use loom::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use loom::sync::Arc;
use loom::thread;

const NOTIFIED: u8 = 1;
const RUNNING: u8 = 2;

/// Mirror of `task::schedule`.
fn schedule(state: &AtomicU8) -> bool {
    state.fetch_or(NOTIFIED, Ordering::AcqRel) & (NOTIFIED | RUNNING) == 0
}

/// Mirror of `task::begin_run`.
fn begin_run(state: &AtomicU8) -> bool {
    if state.fetch_or(RUNNING, Ordering::AcqRel) & RUNNING != 0 {
        return false;
    }
    let _ = state.fetch_and(!NOTIFIED, Ordering::AcqRel);
    true
}

/// Mirror of `task::end_run`.
fn end_run(state: &AtomicU8) -> bool {
    let prev = state.fetch_and(!RUNNING, Ordering::AcqRel);
    if prev & NOTIFIED == 0 {
        return false;
    }
    state
        .compare_exchange(NOTIFIED, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
        || state.load(Ordering::Acquire) & NOTIFIED != 0
}

#[test]
fn no_concurrent_poll_and_no_lost_wake() {
    loom::model(|| {
        let state = Arc::new(AtomicU8::new(0));
        let polling = Arc::new(AtomicBool::new(false));
        let queued = Arc::new(AtomicUsize::new(1)); // task starts queued

        let s1 = Arc::clone(&state);
        let p1 = Arc::clone(&polling);
        let q1 = Arc::clone(&queued);
        let runner = thread::spawn(move || {
            if q1.load(Ordering::SeqCst) == 0 {
                return;
            }
            q1.fetch_sub(1, Ordering::SeqCst);
            assert!(begin_run(&s1), "a queued task must be runnable");
            assert!(!p1.swap(true, Ordering::SeqCst), "concurrent poll");
            // the poll itself
            p1.store(false, Ordering::SeqCst);
            if end_run(&s1) {
                q1.fetch_add(1, Ordering::SeqCst);
            }
        });

        let s2 = Arc::clone(&state);
        let q2 = Arc::clone(&queued);
        let waker = thread::spawn(move || {
            if schedule(&s2) {
                q2.fetch_add(1, Ordering::SeqCst);
            }
        });

        runner.join().expect("runner");
        waker.join().expect("waker");

        let pending = state.load(Ordering::SeqCst) & NOTIFIED != 0;
        assert!(
            !pending || queued.load(Ordering::SeqCst) > 0,
            "lost wake: notification pending with nothing queued"
        );
    });
}

/// ADR-0006's claim: a foreign waker running *during* a poll is safe. Two
/// wakers race the runner's poll section, which yields to widen the
/// window between `begin_run` and `end_run`.
#[test]
fn wakes_during_a_poll_are_not_lost() {
    loom::model(|| {
        let state = Arc::new(AtomicU8::new(0));
        let polling = Arc::new(AtomicBool::new(false));
        let queued = Arc::new(AtomicUsize::new(1)); // starts queued

        let s1 = Arc::clone(&state);
        let p1 = Arc::clone(&polling);
        let q1 = Arc::clone(&queued);
        let runner = thread::spawn(move || {
            if q1.load(Ordering::SeqCst) == 0 {
                return;
            }
            q1.fetch_sub(1, Ordering::SeqCst);
            assert!(begin_run(&s1), "a queued task must be runnable");
            assert!(!p1.swap(true, Ordering::SeqCst), "concurrent poll");
            thread::yield_now(); // widen the poll window
            p1.store(false, Ordering::SeqCst);
            if end_run(&s1) {
                q1.fetch_add(1, Ordering::SeqCst);
            }
        });

        let wakers: Vec<_> = (0..2)
            .map(|_| {
                let s = Arc::clone(&state);
                let q = Arc::clone(&queued);
                thread::spawn(move || {
                    if schedule(&s) {
                        q.fetch_add(1, Ordering::SeqCst);
                    }
                })
            })
            .collect();

        runner.join().expect("runner");
        for w in wakers {
            w.join().expect("waker");
        }

        let pending = state.load(Ordering::SeqCst) & NOTIFIED != 0;
        assert!(
            !pending || queued.load(Ordering::SeqCst) > 0,
            "lost wake: notification pending with nothing queued"
        );
    });
}
