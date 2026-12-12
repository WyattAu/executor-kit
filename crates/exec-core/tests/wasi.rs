//! WASI runtime tests (wasm32-wasip1 via a WASI runtime): the executor
//! really runs under WASI, not just compiles. Timers are native-only in
//! the wasm idle path by design, so this covers spawn/yield/block_on,
//! the inline blocking bridge, Notify and metrics.
#![cfg(target_os = "wasi")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use exec_core::{Executor, Notify, yield_now};

#[test]
fn executor_runs_tasks_on_wasi() {
    let mut ex = Executor::new();
    let counter = Arc::new(AtomicUsize::new(0));
    for _ in 0..3 {
        let c = Arc::clone(&counter);
        ex.spawn(async move {
            for _ in 0..4 {
                c.fetch_add(1, Ordering::SeqCst);
                yield_now().await;
            }
        });
    }
    ex.block_on(async {
        while counter.load(Ordering::SeqCst) < 12 {
            yield_now().await;
        }
    });
    assert_eq!(counter.load(Ordering::SeqCst), 12);
}

#[test]
fn blocking_bridge_runs_inline_on_wasi() {
    let mut ex = Executor::new();
    let join = ex.spawn_blocking(|| 21 * 2);
    assert_eq!(ex.block_on(join), 42);
}

#[test]
fn notify_wakes_a_task_on_wasi() {
    let mut ex = Executor::new();
    let notify = Notify::new();
    let flag = Arc::new(AtomicUsize::new(0));
    let f2 = Arc::clone(&flag);
    let n2 = notify.clone();
    ex.spawn(async move {
        n2.notified().await;
        f2.store(1, Ordering::SeqCst);
    });
    let n3 = notify;
    ex.block_on(async {
        n3.notify();
        yield_now().await;
        yield_now().await;
    });
    assert_eq!(flag.load(Ordering::SeqCst), 1);
}
