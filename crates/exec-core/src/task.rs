//! Task representation and lock-free scheduling.
//!
//! Zero-lock design (M3): each task owns an intrusive link and a 2-bit
//! scheduling state (`NOTIFIED` | `RUNNING`); the ready queue is a
//! Treiber stack with a single consumer (the executor thread) and any
//! number of producers (wakers, remote spawns). The future is polled only
//! while `RUNNING` is held, which is the sole unsafe access in the crate.
//!
//! The only module allowed to use `unsafe` in this crate: the future
//! cell requires an exclusive-access proof the borrow checker cannot see
//! (RUNNING). Every unsafe block carries a SAFETY justification.
#![allow(unsafe_code)]

//! Protocol (loom-checked under the `loom` feature):
//! - `schedule`: sets NOTIFIED; pushes iff neither NOTIFIED nor RUNNING
//!   was already set (a running or queued task will observe the bit).
//! - `begin_run`: claims RUNNING exclusively, then clears NOTIFIED (this
//!   run covers all wakes so far).
//! - `end_run`: releases RUNNING; if NOTIFIED was set meanwhile (a wake
//!   during the poll), consumes it and requests a reschedule.

use std::cell::UnsafeCell;
use std::future::Future;
use std::pin::Pin;
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::Wake;

use crate::local::LocalTask;

/// Boxed task body. All futures are `Send` in v0.1 so a task can be
/// spawned from a remote thread through [`crate::Handle`].
pub(crate) type TaskFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A wake is pending for this task.
pub const NOTIFIED: u8 = 1;
/// The task is being polled (exclusive future access).
pub const RUNNING: u8 = 2;

/// Records a wake. Returns true when the caller must push the task.
pub fn schedule(state: &AtomicU8) -> bool {
    state.fetch_or(NOTIFIED, Ordering::AcqRel) & (NOTIFIED | RUNNING) == 0
}

/// Claims the poll lock. Returns false when already running.
pub fn begin_run(state: &AtomicU8) -> bool {
    if state.fetch_or(RUNNING, Ordering::AcqRel) & RUNNING != 0 {
        return false;
    }
    // This run covers every wake recorded so far.
    let _ = state.fetch_and(!NOTIFIED, Ordering::AcqRel);
    true
}

/// Releases the poll lock. Returns true when a wake arrived during the
/// run and the task must be rescheduled.
pub fn end_run(state: &AtomicU8) -> bool {
    let prev = state.fetch_and(!RUNNING, Ordering::AcqRel);
    if prev & NOTIFIED == 0 {
        return false;
    }
    // Only the runner clears NOTIFIED, so the CAS can only race with a
    // wake that re-sets the same bit: a failed/raced CAS still means one
    // pending notification, one reschedule.
    state
        .compare_exchange(NOTIFIED, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
        || state.load(Ordering::Acquire) & NOTIFIED != 0
}

/// Intrusive MPSC ready queue: producers push, the executor thread pops.
pub(crate) struct ReadyQueue {
    head: AtomicPtr<Task>,
}

impl ReadyQueue {
    pub(crate) fn new() -> Self {
        Self {
            head: AtomicPtr::new(ptr::null_mut()),
        }
    }

    /// Pushes `task` (the queue takes ownership of the strong reference).
    pub(crate) fn push(&self, task: Arc<Task>) {
        let raw = Arc::into_raw(task).cast_mut();
        loop {
            let head = self.head.load(Ordering::Acquire);
            // SAFETY: `raw` is uniquely owned by this call (the only Arc
            // reference to the task) and stays alive: the queue owns it.
            unsafe {
                (*raw).next.store(head, Ordering::Relaxed);
            }
            match self
                .head
                .compare_exchange(head, raw, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return,
                Err(_) => continue,
            }
        }
    }

    /// Pops the next ready task. Single consumer by contract (ABA is
    /// impossible: only this thread removes nodes).
    pub(crate) fn pop(&self) -> Option<Arc<Task>> {
        loop {
            let head = self.head.load(Ordering::Acquire);
            if head.is_null() {
                return None;
            }
            // SAFETY: head is a live node owned by the queue until the
            // successful compare-exchange below takes it.
            let next = unsafe { (*head).next.load(Ordering::Relaxed) };
            match self
                .head
                .compare_exchange(head, next, Ordering::AcqRel, Ordering::Acquire)
            {
                // SAFETY: the queue's strong reference is transferred back.
                Ok(_) => return Some(unsafe { Arc::from_raw(head) }),
                Err(_) => continue,
            }
        }
    }
}

struct GateState {
    any_work: bool,
    main_woken: bool,
}

/// Snapshot of executor counters (cheap to read, monotonic).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Metrics {
    /// Tasks created (spawn or remote spawn).
    pub tasks_spawned: u64,
    /// Tasks whose future completed or were dropped ready.
    pub tasks_completed: u64,
    /// Future polls.
    pub polls: u64,
    /// Waker invocations (wake coalescing happens after this count).
    pub wakes: u64,
    /// Spawns through [`crate::Handle`] (other threads).
    pub remote_spawns: u64,
}

#[derive(Default)]
pub(crate) struct Counters {
    pub(crate) spawned: AtomicU64,
    pub(crate) completed: AtomicU64,
    pub(crate) polls: AtomicU64,
    pub(crate) wakes: AtomicU64,
    pub(crate) remote_spawns: AtomicU64,
}

impl Counters {
    pub(crate) fn snapshot(&self) -> Metrics {
        Metrics {
            tasks_spawned: self.spawned.load(Ordering::Relaxed),
            tasks_completed: self.completed.load(Ordering::Relaxed),
            polls: self.polls.load(Ordering::Relaxed),
            wakes: self.wakes.load(Ordering::Relaxed),
            remote_spawns: self.remote_spawns.load(Ordering::Relaxed),
        }
    }
}

/// Shared scheduling state: the ready queue plus the idle gate.
pub(crate) struct Shared {
    ready: ReadyQueue,
    /// Local (!Send) tasks, same Treiber discipline: any thread may push
    /// (a waker), only the owning executor pops.
    local_ready: AtomicPtr<LocalTask>,
    gate: Mutex<GateState>,
    cvar: Condvar,
    pub(crate) counters: Counters,
}

impl Shared {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            ready: ReadyQueue::new(),
            local_ready: AtomicPtr::new(ptr::null_mut()),
            gate: Mutex::new(GateState {
                any_work: false,
                main_woken: false,
            }),
            cvar: Condvar::new(),
            counters: Counters::default(),
        })
    }

    pub(crate) fn push(&self, task: Arc<Task>) {
        self.ready.push(task);
        self.signal_work();
    }

    pub(crate) fn signal_work(&self) {
        let mut gate = self.gate.lock().expect("idle gate mutex poisoned");
        gate.any_work = true;
        self.cvar.notify_all();
    }

    pub(crate) fn signal_main(&self) {
        let mut gate = self.gate.lock().expect("idle gate mutex poisoned");
        gate.main_woken = true;
        self.cvar.notify_all();
    }

    pub(crate) fn pop_work(&self) -> Option<Arc<Task>> {
        self.ready.pop()
    }

    /// Pushes a local task (any thread; the queue owns the reference).
    pub(crate) fn push_local(&self, task: Arc<LocalTask>) {
        let raw = Arc::into_raw(task).cast_mut();
        loop {
            let head = self.local_ready.load(Ordering::Acquire);
            // SAFETY: `raw` is uniquely owned by this call and stays alive
            // (the queue owns it until popped).
            unsafe {
                (*raw).next.store(head, Ordering::Relaxed);
            }
            match self
                .local_ready
                .compare_exchange(head, raw, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return,
                Err(_) => continue,
            }
        }
    }

    /// Pops a local task (owning executor thread only: single consumer).
    pub(crate) fn pop_local(&self) -> Option<Arc<LocalTask>> {
        loop {
            let head = self.local_ready.load(Ordering::Acquire);
            if head.is_null() {
                return None;
            }
            // SAFETY: head is a live node owned by the queue.
            let next = unsafe { (*head).next.load(Ordering::Relaxed) };
            match self
                .local_ready
                .compare_exchange(head, next, Ordering::AcqRel, Ordering::Acquire)
            {
                // SAFETY: the queue's strong reference transfers back.
                Ok(_) => return Some(unsafe { Arc::from_raw(head) }),
                Err(_) => continue,
            }
        }
    }

    /// wasm has no parking primitive: yielding to the host is the idle
    /// action (the caller re-checks the timer each round).
    #[cfg(target_family = "wasm")]
    pub(crate) fn park_until_work_timeout(&self, _dur: std::time::Duration) {
        std::thread::yield_now();
    }

    /// Parks the driving thread for at most `dur` (timer-capped idle).
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn park_until_work_timeout(&self, dur: std::time::Duration) {
        let mut gate = self.gate.lock().expect("idle gate mutex poisoned");
        if gate.any_work || gate.main_woken {
            // Work is already pending: waiting would only add latency.
            gate.any_work = false;
            gate.main_woken = false;
            return;
        }
        let (mut gate, _timed_out) = self
            .cvar
            .wait_timeout(gate, dur)
            .expect("idle gate mutex poisoned while parked");
        gate.any_work = false;
        gate.main_woken = false;
    }
}

/// A scheduled task: future (exclusively polled) plus its queue link and
/// scheduling state.
pub(crate) struct Task {
    fut: UnsafeCell<Option<TaskFuture>>,
    shared: Arc<Shared>,
    state: AtomicU8,
    next: AtomicPtr<Task>,
}

// SAFETY: Task is Send when its future is Send (v0.1 requires it) and all
// other fields are Send/Sync atomics or Arc<Shared>.
unsafe impl Send for Task {}
// SAFETY: all cross-thread access is atomic (state, next, wakers) or goes
// through Arc<Shared>'s own synchronization. The UnsafeCell future is
// touched only by the thread that won the RUNNING bit (AcqRel), so no two
// threads ever alias it; a waker clone on another thread only performs
// atomic state transitions.
unsafe impl Sync for Task {}

impl Task {
    pub(crate) fn new(fut: TaskFuture, shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self {
            fut: UnsafeCell::new(Some(fut)),
            shared,
            state: AtomicU8::new(0),
            next: AtomicPtr::new(ptr::null_mut()),
        })
    }

    /// Queues the initial run.
    pub(crate) fn start(self: &Arc<Self>) {
        self.shared.counters.spawned.fetch_add(1, Ordering::Relaxed);
        let _ = schedule(&self.state);
        self.shared.push(Arc::clone(self));
    }

    /// Claims the poll lock; caller must [`Task::poll`] then [`Task::end`].
    pub(crate) fn begin(&self) -> bool {
        begin_run(&self.state)
    }

    /// Polls the future. Only legal between a successful [`Task::begin`]
    /// and [`Task::end`].
    pub(crate) fn poll(&self, cx: &mut std::task::Context<'_>) -> std::task::Poll<()> {
        // SAFETY: RUNNING is held (AcqRel acquire by the only winner), so
        // this thread is the sole accessor of the future.
        let slot = unsafe { &mut *self.fut.get() };
        match slot.as_mut() {
            Some(fut) => {
                let out = fut.as_mut().poll(cx);
                if out.is_ready() {
                    *slot = None;
                }
                out
            }
            None => std::task::Poll::Ready(()),
        }
    }

    /// Releases the poll lock and reschedules when woken during the run.
    pub(crate) fn end(self: &Arc<Self>) {
        if end_run(&self.state) {
            self.shared.push(Arc::clone(self));
        }
    }
}

impl Wake for Task {
    fn wake(self: Arc<Self>) {
        self.shared.counters.wakes.fetch_add(1, Ordering::Relaxed);
        let must_push = schedule(&self.state);
        self.shared.signal_work();
        if must_push {
            self.shared.push(Arc::clone(&self));
        }
    }
}

/// Waker body for the `block_on` future: re-polling main is signaled
/// through the idle gate rather than a queue entry.
pub(crate) struct MainWake {
    pub(crate) shared: Arc<Shared>,
}

impl Wake for MainWake {
    fn wake(self: Arc<Self>) {
        self.shared.signal_main();
    }
}
