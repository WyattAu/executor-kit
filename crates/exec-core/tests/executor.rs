//! Core executor tests: spawn ordering, yield interleaving, remote wake.

// Failure arms of `match` on a poll outcome are clearest as
// `assert!(false, msg)`; the lint targets production code.
#![allow(clippy::assertions_on_constants)]

use std::future::Future;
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

#[test]
fn notify_before_wait_is_immediately_ready() {
    let notify = Notify::new();
    notify.notify();
    let mut fut = notify.notified();
    let out = std::pin::Pin::new(&mut fut)
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
    assert!(matches!(out, std::task::Poll::Ready(())));
}

#[test]
fn notify_wakes_registered_waker() {
    let notify = Notify::new();
    let mut fut = notify.notified();
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(std::pin::Pin::new(&mut fut).poll(&mut cx).is_pending());
    notify.notify(); // wakes the registered (noop) waker
    assert!(std::pin::Pin::new(&mut fut).poll(&mut cx).is_ready());
}

#[test]
fn yield_now_outside_executor_resolves_on_second_poll() {
    let mut fut = yield_now();
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(std::pin::Pin::new(&mut fut).poll(&mut cx).is_pending());
    assert!(std::pin::Pin::new(&mut fut).poll(&mut cx).is_ready());
}

#[test]
fn default_executor_runs_main() {
    let mut ex = Executor::default();
    assert_eq!(ex.block_on(async { 7 }), 7);
}

#[test]
fn builder_configures_idle_tick() {
    use exec_core::ExecutorBuilder;
    let mut ex = ExecutorBuilder::new()
        .idle_tick(Duration::from_millis(1))
        .build();
    let out = ex.block_on(async {
        yield_now().await;
        5
    });
    assert_eq!(out, 5);
    assert_eq!(ex.idle_tick(), Duration::from_millis(1));
}

#[test]
fn metrics_track_task_lifecycle() {
    let mut ex = Executor::new();
    for _ in 0..3 {
        ex.spawn(async {
            yield_now().await;
        });
    }
    ex.block_on(async {
        yield_now().await;
    });
    let m = ex.metrics();
    assert_eq!(m.tasks_spawned, 3);
    assert_eq!(m.tasks_completed, 3);
    assert!(m.polls >= 6, "3 tasks x 2 polls at least: {m:?}");
    assert!(m.wakes >= 3, "{m:?}");
    assert_eq!(m.remote_spawns, 0);
}

#[test]
fn builder_installs_driver_and_ticks_it() {
    use exec_core::{Driver, ExecutorBuilder};
    use std::sync::Mutex;

    struct Counting {
        calls: Arc<AtomicUsize>,
    }
    impl Driver for Counting {
        fn poll_once(&mut self, _timeout: Option<Duration>) -> std::io::Result<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let driver: std::sync::Arc<Mutex<dyn Driver>> = std::sync::Arc::new(Mutex::new(Counting {
        calls: Arc::clone(&calls),
    }));
    let mut ex = ExecutorBuilder::default()
        .driver(driver)
        .idle_tick(Duration::from_millis(1))
        .build();
    ex.block_on(async { yield_now().await });
    assert!(calls.load(Ordering::SeqCst) > 0, "driver was not polled");
}

#[test]
fn formatting_impls() {
    let mut ex = Executor::new();
    let join = ex.spawn_blocking(|| 1);
    assert_eq!(format!("{join:?}"), "Join");
    let sleep = exec_core::sleep(Duration::from_millis(1));
    assert!(format!("{sleep:?}").contains("deadline"));
    let mut fut = Box::pin(exec_core::timeout(
        Duration::ZERO,
        std::future::pending::<()>(),
    ));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(Err(e)) => {
            assert_eq!(e.to_string(), "deadline elapsed");
            assert_eq!(format!("{e:?}"), "Elapsed");
        }
        _ => assert!(false, "zero timeout must elapse"),
    }
    let _ = ex.block_on(join);
    let _ = Notify::default();
}
