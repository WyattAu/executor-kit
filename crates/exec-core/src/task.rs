//! Task representation and shared scheduling state.
//!
//! The safe-v0.1 design: every task is an `Arc<Task>` holding its future
//! behind a `Mutex`. Wakers are the task `Arc` itself (via [`Wake`]) —
//! waking pushes the task back onto the ready queue and signals the idle
//! gate. The zero-alloc intrusive design (vane-style) is milestone M3
//! (see PLAN.md); this version is correct-first.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex};
use std::task::Wake;

/// Boxed task body. All futures are `Send` in v0.1 so a task can be
/// spawned from a remote thread through [`crate::Handle`].
pub(crate) type TaskFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Shared scheduling state: ready queues plus the idle gate used by
/// `block_on` to park the driving thread when no driver is installed.
pub(crate) struct Shared {
    local_ready: Mutex<VecDeque<Arc<Task>>>,
    remote_ready: Mutex<VecDeque<Arc<Task>>>,
    gate: Mutex<GateState>,
    cvar: Condvar,
}

#[derive(Default)]
struct GateState {
    /// Any task wake or remote spawn queued work.
    any_work: bool,
    /// The `block_on` future was woken and must be re-polled.
    main_woken: bool,
}

impl Shared {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            local_ready: Mutex::new(VecDeque::new()),
            remote_ready: Mutex::new(VecDeque::new()),
            gate: Mutex::new(GateState::default()),
            cvar: Condvar::new(),
        })
    }

    pub(crate) fn push_local(&self, task: Arc<Task>) {
        self.local_ready
            .lock()
            .expect("local ready queue mutex poisoned")
            .push_back(task);
        self.signal_work();
    }

    pub(crate) fn push_remote(&self, task: Arc<Task>) {
        self.remote_ready
            .lock()
            .expect("remote ready queue mutex poisoned")
            .push_back(task);
        self.signal_work();
    }

    fn signal_work(&self) {
        let mut gate = self.gate.lock().expect("idle gate mutex poisoned");
        gate.any_work = true;
        self.cvar.notify_all();
    }

    pub(crate) fn signal_main(&self) {
        let mut gate = self.gate.lock().expect("idle gate mutex poisoned");
        gate.main_woken = true;
        self.cvar.notify_all();
    }

    /// Pops one runnable task, local queue first.
    pub(crate) fn pop_work(&self) -> Option<Arc<Task>> {
        if let Some(task) = self
            .local_ready
            .lock()
            .expect("local ready queue mutex poisoned")
            .pop_front()
        {
            return Some(task);
        }
        self.remote_ready
            .lock()
            .expect("remote ready queue mutex poisoned")
            .pop_front()
    }

    /// Parks the driving thread until work is signaled. Both flags are
    /// consumed before returning (the caller re-polls main and drains
    /// queues regardless).
    pub(crate) fn park_until_work(&self) {
        let mut gate = self.gate.lock().expect("idle gate mutex poisoned");
        while !gate.any_work && !gate.main_woken {
            gate = self
                .cvar
                .wait(gate)
                .expect("idle gate mutex poisoned while parked");
        }
        gate.any_work = false;
        gate.main_woken = false;
    }
}

/// A scheduled task: boxed future plus its shared queue handle.
pub(crate) struct Task {
    pub(crate) fut: Mutex<Option<TaskFuture>>,
    pub(crate) shared: Arc<Shared>,
}

impl Task {
    pub(crate) fn new(fut: TaskFuture, shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self {
            fut: Mutex::new(Some(fut)),
            shared,
        })
    }
}

impl Wake for Task {
    fn wake(self: Arc<Self>) {
        let shared = Arc::clone(&self.shared);
        shared.push_local(self);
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
