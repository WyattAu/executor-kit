//! Owned-local tasks: `!Send` futures polled only on the executor's
//! owning thread (ADR-0006).
//!
//! `Waker` is `Send + Sync` by contract even when the future is not, so
//! the waker is a hand-built [`RawWaker`] over an `Arc<LocalTask>`: the
//! vtable operations only touch atomic state, the Arc refcount and the
//! lock-free queue, which is why a foreign thread may wake the task. The
//! `!Send` future itself is touched only under the `RUNNING` bit, and
//! local tasks are popped only by the owning executor (the `Executor`
//! carries `PhantomData<Rc<()>>`).
//!
//! This is the second (and last) module allowed to use `unsafe` in this
//! crate; every block carries a SAFETY justification.
#![allow(unsafe_code)]

use std::cell::UnsafeCell;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

use crate::task::{begin_run, end_run, schedule, Shared};

/// Boxed local task body (no `Send` bound: that is the point).
pub(crate) type LocalFuture = Pin<Box<dyn Future<Output = ()>>>;

/// A task whose future may not cross threads.
pub(crate) struct LocalTask {
    fut: UnsafeCell<Option<LocalFuture>>,
    state: std::sync::atomic::AtomicU8,
    pub(crate) next: std::sync::atomic::AtomicPtr<LocalTask>,
    shared: Arc<Shared>,
}

const LOCAL_WAKER_VTABLE: RawWakerVTable =
    RawWakerVTable::new(local_clone, local_wake, local_wake_by_ref, local_drop);

pub(crate) fn local_waker(task: &Arc<LocalTask>) -> Waker {
    let data = Arc::into_raw(Arc::clone(task)).cast::<()>();
    // SAFETY: the vtable implements Arc semantics over this data pointer
    // and never touches the `!Send` future (only `schedule`, which is
    // atomics plus a queue push).
    unsafe { Waker::from_raw(RawWaker::new(data, &LOCAL_WAKER_VTABLE)) }
}

unsafe fn local_clone(data: *const ()) -> RawWaker {
    // SAFETY: data came from Arc::into_raw; take the reference, clone it,
    // give the original back (forget), and hand out the clone.
    let arc = unsafe { Arc::from_raw(data.cast::<LocalTask>()) };
    let cloned = Arc::clone(&arc);
    std::mem::forget(arc);
    RawWaker::new(Arc::into_raw(cloned).cast::<()>(), &LOCAL_WAKER_VTABLE)
}

unsafe fn local_wake(data: *const ()) {
    // SAFETY: data came from Arc::into_raw; wake consumes that reference.
    let arc = unsafe { Arc::from_raw(data.cast::<LocalTask>()) };
    arc.schedule();
}

unsafe fn local_wake_by_ref(data: *const ()) {
    // SAFETY: data came from Arc::into_raw; borrow it and forget it again.
    let arc = unsafe { Arc::from_raw(data.cast::<LocalTask>()) };
    arc.schedule();
    std::mem::forget(arc);
}

unsafe fn local_drop(data: *const ()) {
    // SAFETY: consumes the reference created by Arc::into_raw/clone.
    drop(unsafe { Arc::from_raw(data.cast::<LocalTask>()) });
}

impl LocalTask {
    // The Arc is deliberately over a !Send/!Sync value (ADR-0006): it is
    // shared with foreign threads only through the waker vtable, which
    // performs atomic operations and never touches the future.
    #[allow(clippy::arc_with_non_send_sync)]
    pub(crate) fn new(fut: LocalFuture, shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self {
            fut: UnsafeCell::new(Some(fut)),
            state: std::sync::atomic::AtomicU8::new(0),
            next: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
            shared,
        })
    }

    /// Queues the initial run (owner thread only).
    pub(crate) fn start(self: &Arc<Self>) {
        self.shared
            .counters
            .spawned
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = schedule(&self.state);
        self.shared.push_local(Arc::clone(self));
    }

    /// Wakes the task: may run on any thread (atomics + queue).
    fn schedule(self: &Arc<Self>) {
        self.shared
            .counters
            .wakes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if schedule(&self.state) {
            self.shared.push_local(Arc::clone(self));
        }
        self.shared.signal_work();
    }

    /// Claims the poll lock (owner thread only).
    pub(crate) fn begin(&self) -> bool {
        begin_run(&self.state)
    }

    /// Polls the future. Only legal between a successful
    /// [`LocalTask::begin`] and [`LocalTask::end`].
    pub(crate) fn poll(&self, cx: &mut Context<'_>) -> Poll<()> {
        // SAFETY: RUNNING is held by the owning thread (the only thread
        // that pops local tasks), so this is the sole accessor.
        let slot = unsafe { &mut *self.fut.get() };
        match slot.as_mut() {
            Some(fut) => {
                let out = fut.as_mut().poll(cx);
                if out.is_ready() {
                    *slot = None;
                }
                out
            }
            None => Poll::Ready(()),
        }
    }

    /// Releases the poll lock and reschedules when woken during the run.
    pub(crate) fn end(self: &Arc<Self>) {
        if end_run(&self.state) {
            self.shared.push_local(Arc::clone(self));
        }
    }
}
