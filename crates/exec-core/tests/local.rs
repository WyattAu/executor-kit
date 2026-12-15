//! Owned-local tasks (ADR-0006): !Send futures run on the owner thread,
//! and a foreign thread can still wake them safely.

use std::cell::Cell;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use exec_core::{yield_now, Executor, Notify};

#[test]
fn spawn_local_runs_non_send_futures() {
    let mut ex = Executor::new();
    let counter = Rc::new(Cell::new(0u32));
    let c2 = Rc::clone(&counter);
    ex.spawn_local(async move {
        for _ in 0..3 {
            c2.set(c2.get() + 1);
            yield_now().await;
        }
    });
    ex.block_on(async {
        yield_now().await;
        yield_now().await;
    });
    assert_eq!(counter.get(), 3);
}

#[test]
fn foreign_thread_wake_wakes_local_task() {
    let mut ex = Executor::new();
    let notify = Notify::new();
    let done = Rc::new(Cell::new(false));
    let d2 = Rc::clone(&done);
    let n2 = notify.clone();
    ex.spawn_local(async move {
        n2.notified().await;
        d2.set(true);
    });
    let n3 = notify;
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(10));
        n3.notify(); // waker invoked from another thread
    });
    ex.block_on(async {
        while !done.get() {
            yield_now().await;
        }
    });
    assert!(done.get());
}

#[test]
fn local_tasks_count_in_metrics() {
    let mut ex = Executor::new();
    ex.spawn_local(async {});
    ex.block_on(async {
        yield_now().await; // let the executor drive spawned work
    });
    let m = ex.metrics();
    assert_eq!(m.tasks_spawned, 1);
    assert_eq!(m.tasks_completed, 1);
}
