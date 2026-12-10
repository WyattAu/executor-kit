//! Core executor tests: spawn ordering, yield interleaving, remote wake.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use exec_core::{yield_now, Executor, Handle, Notify};

#[test]
fn spawned_task_runs_to_completion_during_block_on() {
    let mut ex = Executor::new();
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = Arc::clone(&counter);
    ex.spawn(async move {
        for _ in 0..8 {
            c2.fetch_add(1, Ordering::SeqCst);
            yield_now().await;
        }
    });
    ex.block_on(async {
        while counter.load(Ordering::SeqCst) < 8 {
            yield_now().await;
        }
    });
    assert_eq!(counter.load(Ordering::SeqCst), 8);
}

#[test]
fn main_future_completes_after_spawns() {
    let mut ex = Executor::new();
    let counter = Arc::new(AtomicUsize::new(0));
    for _ in 0..4 {
        let c2 = Arc::clone(&counter);
        ex.spawn(async move {
            c2.fetch_add(1, Ordering::SeqCst);
        });
    }
    let out = ex.block_on(async {
        // Wait for all four spawns to land, then hand back a value.
        loop {
            if counter.load(Ordering::SeqCst) == 4 {
                break 41;
            }
            yield_now().await;
        }
    });
    assert_eq!(out, 41);
}

#[test]
fn remote_spawn_wakes_parked_executor() {
    let mut ex = Executor::new();
    let handle: Handle = ex.handle();

    let task_notify = Notify::new();
    let done_notify = Notify::new();
    let done = Arc::new(AtomicUsize::new(0));

    let n2 = task_notify.clone();
    let d2 = Arc::clone(&done);
    let dn = done_notify.clone();
    handle.spawn(async move {
        n2.notified().await;
        d2.store(1, Ordering::SeqCst);
        dn.notify();
    });

    let n3 = task_notify;
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        n3.notify();
    });

    // No driver: the executor parks on the condvar and must be woken by
    // the remote notify path.
    ex.block_on(async {
        done_notify.notified().await;
    });
    assert_eq!(done.load(Ordering::SeqCst), 1);
}
