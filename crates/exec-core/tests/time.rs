//! Timer tests: sleep ordering, wake delivery, timeout semantics.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use exec_core::{sleep, timeout, Elapsed, Executor};

#[test]
fn sleep_zero_is_ready() {
    let mut ex = Executor::new();
    ex.block_on(sleep(Duration::ZERO));
}

#[test]
fn sleep_wakes_a_spawned_task() {
    let mut ex = Executor::new();
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = Arc::clone(&flag);
    ex.spawn(async move {
        sleep(Duration::from_millis(15)).await;
        f2.store(true, Ordering::SeqCst);
    });
    ex.block_on(async {
        while !flag.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(1)).await;
        }
    });
    assert!(flag.load(Ordering::SeqCst));
}

#[test]
fn sleep_deadlines_fire_in_order() {
    let mut ex = Executor::new();
    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    for (i, ms) in [15u64, 5, 10].into_iter().enumerate() {
        let order = Arc::clone(&order);
        ex.spawn(async move {
            sleep(Duration::from_millis(ms)).await;
            order.lock().expect("order poisoned").push((ms, i));
        });
    }
    let order2 = Arc::clone(&order);
    ex.block_on(async move {
        while order2.lock().expect("order poisoned").len() < 3 {
            sleep(Duration::from_millis(1)).await;
        }
    });
    let got = order.lock().expect("order poisoned");
    let ms: Vec<u64> = got.iter().map(|(ms, _)| *ms).collect();
    assert_eq!(ms, vec![5, 10, 15]);
}

#[test]
fn timeout_fires_when_future_stalls() {
    let mut ex = Executor::new();
    let start = Instant::now();
    let out = ex.block_on(timeout(
        Duration::from_millis(5),
        std::future::pending::<()>(),
    ));
    assert_eq!(out, Err(Elapsed));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn timeout_returns_fast_completion() {
    let mut ex = Executor::new();
    let out = ex.block_on(timeout(Duration::from_secs(60), async { 42 }));
    assert_eq!(out, Ok(42));
}

#[test]
fn timeout_is_cancel_safe_for_the_loser() {
    // The inner future is dropped on timeout; here it counts drops.
    struct DropCounter(Arc<AtomicBool>);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let dropped = Arc::new(AtomicBool::new(false));
    let d2 = Arc::clone(&dropped);
    let mut ex = Executor::new();
    let out = ex.block_on(timeout(Duration::from_millis(5), async move {
        let _guard = DropCounter(d2);
        std::future::pending::<()>().await;
    }));
    assert_eq!(out, Err(Elapsed));
    assert!(dropped.load(Ordering::SeqCst));
}

#[test]
fn sleep_outside_executor_resolves_after_deadline() {
    // No executor scope: the fallback self-wakes until the deadline.
    let mut fut = sleep(Duration::from_millis(1));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(std::pin::Pin::new(&mut fut).poll(&mut cx).is_pending());
    std::thread::sleep(Duration::from_millis(3));
    assert!(std::pin::Pin::new(&mut fut).poll(&mut cx).is_ready());
}

#[test]
fn timer_wheel_accessors() {
    use exec_core::Timer;
    let timer = Timer::new();
    assert_eq!(timer.pending(), 0);
    assert_eq!(timer.time_until_next(std::time::Instant::now()), None);
    let waker = std::task::Waker::noop();
    timer.register(
        std::time::Instant::now() + Duration::from_secs(1),
        waker.to_owned(),
    );
    assert_eq!(timer.pending(), 1);
    assert!(timer.time_until_next(std::time::Instant::now()).is_some());
    // Expiring with a far-future `now` wakes and empties.
    assert_eq!(
        timer.fire_expired(std::time::Instant::now() + Duration::from_secs(2)),
        1
    );
    assert_eq!(timer.pending(), 0);
}

#[test]
fn timeout_zero_elapses_immediately() {
    let mut ex = Executor::new();
    let out = ex.block_on(timeout(Duration::ZERO, std::future::pending::<()>()));
    assert_eq!(out, Err(Elapsed));
}
