//! # exec-core
//!
//! Completion-first executor core: a single-threaded task scheduler with
//! remote spawn, waker plumbing, and `block_on`. No IO, no unsafe — the
//! IO half lives in driver crates (`exec-driver` for io_uring over the
//! estate's `uring-kit` substrate).
//!
//! Design lane (ADR-0001): thread-per-core, completion-first. Tasks run
//! on the thread that owns the executor; cross-thread work enters
//! through [`Executor::handle`] and surfaces as remote spawn. The
//! safe-v0.1 task representation (`Arc<Task>` + mutex-guarded future) is
//! correct-first; the zero-alloc intrusive design is milestone M3.
//!
//! ```no_run
//! use exec_core::{Executor, yield_now};
//!
//! let mut ex = Executor::new();
//! ex.spawn(async { for _ in 0..8 { yield_now().await; } });
//! ex.block_on(async { for _ in 0..4 { yield_now().await; } });
//! ```

// unsafe is denied crate-wide; the audited scheduling module
// (src/task.rs) carries the single documented exception.
#![deny(unsafe_code)]
#![deny(missing_docs)]

pub use driver::Driver;
pub mod blocking;
mod clock;
pub mod driver;
mod local;
pub mod sync;
mod task;
pub mod time;

pub use blocking::{BlockingPool, Join};
#[cfg(feature = "macros")]
pub use exec_macros::{main, test};
pub use sync::Notify;
pub use task::Metrics;
pub use time::{sleep, timeout, Elapsed, Sleep, Timer};

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

#[cfg(any(not(target_family = "wasm"), feature = "wasm-clock"))]
use clock::Instant;

use task::{MainWake, Shared, Task, TaskFuture};

/// Idle cadence when a driver is installed: kernel completions surface
/// only through `poll_once`, so the driving thread ticks the driver at
/// this interval while the ready queues are empty. The driver's blocking
/// wait does the real sleeping; the tick bounds wake latency.
pub const IDLE_TICK: Duration = Duration::from_millis(10);

thread_local! {
    /// Waker of the task currently being polled on this thread, set by
    /// `drive` around each poll so `yield_now` can self-wake. `None`
    /// outside polls.
    static CURRENT_WAKER: std::cell::RefCell<Option<Waker>> =
        const { std::cell::RefCell::new(None) };
}

/// Single-threaded executor. Tasks spawn locally; the [`Handle`] spawns
/// from other threads. `block_on` runs the driving loop: poll main,
/// drain ready tasks, drive the installed [`Driver`] (or park) when idle.
pub struct Executor {
    /// Local (!Send) tasks are polled only on this thread, so the
    /// executor must never move across threads (ADR-0006).
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    shared: Arc<Shared>,
    driver: Option<Arc<Mutex<dyn Driver>>>,
    timer: Timer,
    blocking: BlockingPool,
    idle_tick: Duration,
}

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor {
    /// Creates an executor with no driver (pure core; park when idle).
    #[must_use]
    pub fn new() -> Self {
        Self {
            _not_send: std::marker::PhantomData,
            shared: Shared::new(),
            driver: None,
            timer: Timer::new(),
            blocking: BlockingPool::default(),
            idle_tick: IDLE_TICK,
        }
    }

    /// Creates an executor whose idle loop drives `driver`.
    #[must_use]
    pub fn with_driver(driver: Arc<Mutex<dyn Driver>>) -> Self {
        Self {
            _not_send: std::marker::PhantomData,
            shared: Shared::new(),
            driver: Some(driver),
            timer: Timer::new(),
            blocking: BlockingPool::default(),
            idle_tick: IDLE_TICK,
        }
    }

    /// The configured idle tick.
    #[must_use]
    pub fn idle_tick(&self) -> Duration {
        self.idle_tick
    }

    /// Current executor counter snapshot.
    #[must_use]
    pub fn metrics(&self) -> Metrics {
        self.shared.counters.snapshot()
    }

    /// A cloneable handle for spawning tasks from other threads.
    #[must_use]
    pub fn handle(&self) -> Handle {
        Handle {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Runs `f` on the bounded blocking pool and returns an awaitable
    /// result (the future is dropped only to abandon the value; the job
    /// always finishes).
    pub fn spawn_blocking<F, T>(&self, f: F) -> Join<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        self.blocking.spawn(f)
    }

    /// Queues a task on the ready queue.
    pub fn spawn(&self, fut: impl Future<Output = ()> + Send + 'static) {
        let fut: TaskFuture = Box::pin(fut);
        Task::new(fut, Arc::clone(&self.shared)).start();
    }

    /// Queues a task whose future is `!Send` (browser fetch futures and
    /// similar). It is polled only on this thread; the executor's
    /// `!Send` marker makes that a type guarantee (ADR-0006).
    pub fn spawn_local(&self, fut: impl Future<Output = ()> + 'static) {
        let fut: local::LocalFuture = Box::pin(fut);
        local::LocalTask::new(fut, Arc::clone(&self.shared)).start();
    }

    /// Runs `fut` to completion, driving spawned tasks and the installed
    /// driver meanwhile. Returns when *main* is done (tokio `block_on`
    /// semantics): tasks still pending at that point are dropped with
    /// the executor.
    pub fn block_on<F: Future>(&mut self, fut: F) -> F::Output {
        let mut main = Box::pin(fut);
        let main_waker = Waker::from(Arc::new(MainWake {
            shared: Arc::clone(&self.shared),
        }));

        loop {
            // Re-poll main: on entry and after any wake signaled through
            // the gate. `CURRENT_WAKER` is set so main may `yield_now`.
            let out = time::with_timer(self.timer.clone(), || {
                CURRENT_WAKER.with(|slot| *slot.borrow_mut() = Some(main_waker.clone()));
                let mut cx = Context::from_waker(&main_waker);
                let out = main.as_mut().poll(&mut cx);
                CURRENT_WAKER.with(|slot| *slot.borrow_mut() = None);
                out
            });
            if let Poll::Ready(out) = out {
                return out;
            }

            self.drive();
            self.idle();
            self.drive();
            // Loop re-polls main; if nothing signaled, the next round is
            // a cheap gate/tick pass.
        }
    }

    /// Drains the ready queue: polls each runnable task once (to
    /// `Pending` or completion). Tasks woken mid-drain are rescheduled by
    /// the task state machine and picked up by the next round.
    fn drive(&self) {
        loop {
            let Some(task) = self.shared.pop_work() else {
                break;
            };
            if !task.begin() {
                continue; // already running elsewhere; its runner reschedules
            }
            let waker = Waker::from(Arc::clone(&task));
            time::with_timer(self.timer.clone(), || {
                CURRENT_WAKER.with(|slot| *slot.borrow_mut() = Some(waker.clone()));
                let mut cx = Context::from_waker(&waker);
                let out = task.poll(&mut cx);
                CURRENT_WAKER.with(|slot| *slot.borrow_mut() = None);
                self.shared
                    .counters
                    .polls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if out.is_ready() {
                    self.shared
                        .counters
                        .completed
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            });
            task.end();
        }
        loop {
            let Some(task) = self.shared.pop_local() else {
                return;
            };
            if !task.begin() {
                continue;
            }
            let waker = local::local_waker(&task);
            time::with_timer(self.timer.clone(), || {
                CURRENT_WAKER.with(|slot| *slot.borrow_mut() = Some(waker.clone()));
                let mut cx = Context::from_waker(&waker);
                let out = task.poll(&mut cx);
                CURRENT_WAKER.with(|slot| *slot.borrow_mut() = None);
                self.shared
                    .counters
                    .polls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if out.is_ready() {
                    self.shared
                        .counters
                        .completed
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            });
            task.end();
        }
    }

    /// One idle pass: fire expired timers, then wait (driver tick or
    /// condvar park) capped at the next deadline, then fire again. Timer
    /// wakers wake tasks through the normal ready queue.
    #[cfg(any(not(target_family = "wasm"), feature = "wasm-clock"))]
    fn idle(&mut self) {
        let now = Instant::now();
        self.timer.fire_expired(now);
        let until_next = self.timer.time_until_next(now).unwrap_or(self.idle_tick);
        let wait = until_next.min(self.idle_tick);
        match &self.driver {
            Some(driver) => {
                let mut driver = driver.lock().expect("driver mutex poisoned");
                driver
                    .poll_once(Some(wait))
                    .expect("driver event-loop failure is unrecoverable (Driver contract)");
            }
            None => self.shared.park_until_work_timeout(wait),
        }
        self.timer.fire_expired(Instant::now());
    }

    /// wasm without a clock: no timers, no parking. Drive non-blocking
    /// backend work once, then yield to the host.
    #[cfg(all(target_family = "wasm", not(feature = "wasm-clock")))]
    fn idle(&mut self) {
        if let Some(driver) = &self.driver {
            driver
                .lock()
                .expect("driver mutex poisoned")
                .poll_once(Some(Duration::ZERO))
                .expect("driver event-loop failure is unrecoverable (Driver contract)");
        }
        std::thread::yield_now();
    }
}

/// Cloneable handle for spawning tasks from other threads; wakes the
/// executor's idle gate so a parked driving thread picks the work up.
#[derive(Clone)]
pub struct Handle {
    shared: Arc<Shared>,
}

impl Handle {
    /// Queues a task from any thread. (All task futures are `Send` in
    /// v0.1, which is what makes this sound.)
    pub fn spawn(&self, fut: impl Future<Output = ()> + Send + 'static) {
        self.shared
            .counters
            .remote_spawns
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let fut: TaskFuture = Box::pin(fut);
        Task::new(fut, Arc::clone(&self.shared)).start();
    }
}

/// Yields once: re-queues the current task for its next poll.
///
/// # Panics
/// Never panics; outside an executor poll (no current waker) the yield
/// is a no-op that resolves on the next poll.
pub fn yield_now() -> YieldNow {
    YieldNow { yielded: false }
}

/// Future returned by [`yield_now`].
pub struct YieldNow {
    yielded: bool,
}

impl Future for YieldNow {
    type Output = ();

    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if this.yielded {
            return Poll::Ready(());
        }
        this.yielded = true;
        let current = CURRENT_WAKER.with(|slot| slot.borrow().clone());
        if let Some(waker) = current {
            waker.wake_by_ref();
        }
        Poll::Pending
    }
}

/// Configures an [`Executor`] before construction.
#[derive(Clone)]
pub struct ExecutorBuilder {
    driver: Option<Arc<Mutex<dyn Driver>>>,
    idle_tick: Duration,
}

impl Default for ExecutorBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ExecutorBuilder {
    /// An executor with no driver and the default idle tick.
    #[must_use]
    pub fn new() -> Self {
        Self {
            driver: None,
            idle_tick: IDLE_TICK,
        }
    }

    /// Installs the IO/event driver polled while the executor idles.
    #[must_use]
    pub fn driver(mut self, driver: Arc<Mutex<dyn Driver>>) -> Self {
        self.driver = Some(driver);
        self
    }

    /// Maximum time the executor sleeps in one idle pass (also the
    /// driver wait cap). Smaller = lower wake latency, more wakeups.
    #[must_use]
    pub fn idle_tick(mut self, tick: Duration) -> Self {
        self.idle_tick = tick;
        self
    }

    /// Builds the executor.
    #[must_use]
    pub fn build(self) -> Executor {
        let mut ex = match self.driver {
            Some(driver) => Executor::with_driver(driver),
            None => Executor::new(),
        };
        ex.idle_tick = self.idle_tick;
        ex
    }
}
