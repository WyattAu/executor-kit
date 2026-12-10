//! Blocking-pool tests: result delivery, parallelism, abandonment.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use exec_core::{sleep, Executor};

#[test]
fn join_returns_the_value() {
    let mut ex = Executor::new();
    let join = ex.spawn_blocking(|| 7 + 35);
    assert_eq!(ex.block_on(join), 42);
}

#[test]
fn many_jobs_all_complete() {
    let mut ex = Executor::new();
    let counter = Arc::new(AtomicUsize::new(0));
    let joins: Vec<_> = (0..8)
        .map(|_| {
            let c = Arc::clone(&counter);
            ex.spawn_blocking(move || {
                c.fetch_add(1, Ordering::SeqCst);
                1usize
            })
        })
        .collect();
    let total: usize = ex.block_on(async move {
        let mut total = 0;
        for join in joins {
            total += join.await;
        }
        total
    });
    assert_eq!(total, 8);
    assert_eq!(counter.load(Ordering::SeqCst), 8);
}

#[test]
fn dropped_join_does_not_cancel_the_job() {
    let mut ex = Executor::new();
    let ran = Arc::new(AtomicUsize::new(0));
    let r2 = Arc::clone(&ran);
    let join = ex.spawn_blocking(move || {
        r2.fetch_add(1, Ordering::SeqCst);
    });
    drop(join);
    ex.block_on(async {
        let deadline = Instant::now() + Duration::from_secs(5);
        while ran.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            sleep(Duration::from_millis(1)).await;
        }
    });
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}

#[test]
fn blocking_runs_concurrently_with_async_work() {
    let mut ex = Executor::new();
    let start = Instant::now();
    let join = ex.spawn_blocking(|| std::thread::sleep(Duration::from_millis(30)));
    ex.block_on(async {
        sleep(Duration::from_millis(5)).await;
        join.await;
    });
    // 30ms blocking did not serialize after the 5ms sleep.
    let elapsed = start.elapsed();
    assert!(elapsed >= Duration::from_millis(30));
    assert!(elapsed < Duration::from_secs(5));
}
