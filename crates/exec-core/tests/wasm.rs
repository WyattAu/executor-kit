//! wasm runtime tests (Node via wasm-bindgen-test): the executor really
//! runs on wasm, not just compiles. Timers and threads are native-only by
//! design, so this file covers spawn/yield/block_on, the inline blocking
//! bridge, Notify and metrics.
#![cfg(target_family = "wasm")]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use exec_core::{sleep, timeout, yield_now, Elapsed, Executor, Notify};
use wasm_bindgen_test::wasm_bindgen_test;

#[wasm_bindgen_test]
fn executor_runs_spawned_tasks() {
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

#[wasm_bindgen_test]
fn block_on_returns_the_value() {
    let mut ex = Executor::new();
    assert_eq!(ex.block_on(async { 6 * 7 }), 42);
}

#[wasm_bindgen_test]
fn spawn_blocking_runs_inline_on_wasm() {
    let mut ex = Executor::new();
    let join = ex.spawn_blocking(|| "inline");
    assert_eq!(ex.block_on(join), "inline");
}

#[wasm_bindgen_test]
fn notify_wakes_a_task() {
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

#[wasm_bindgen_test]
fn metrics_count_on_wasm() {
    let mut ex = Executor::new();
    ex.spawn(async {
        yield_now().await;
    });
    ex.block_on(async {
        yield_now().await;
    });
    let m = ex.metrics();
    assert_eq!(m.tasks_spawned, 1);
    assert_eq!(m.tasks_completed, 1);
    assert!(m.polls >= 2);
}

#[cfg(feature = "wasm-clock")]
#[wasm_bindgen_test]
fn timers_run_on_wasm_with_the_web_clock() {
    let mut ex = Executor::new();
    // sleep completes
    let out = ex.block_on(timeout(
        Duration::from_secs(5),
        sleep(Duration::from_millis(1)),
    ));
    assert!(out.is_ok(), "sleep must complete before the timeout");
    // and a stalled future times out
    let out = ex.block_on(timeout(
        Duration::from_millis(5),
        std::future::pending::<()>(),
    ));
    assert_eq!(out, Err(Elapsed));
}

#[wasm_bindgen_test]
fn spawn_local_runs_non_send_futures_on_wasm() {
    let mut ex = Executor::new();
    let counter = Rc::new(Cell::new(0u32));
    let c2 = Rc::clone(&counter);
    ex.spawn_local(async move {
        c2.set(7);
        yield_now().await;
    });
    ex.block_on(async {
        yield_now().await;
    });
    assert_eq!(counter.get(), 7);
}
