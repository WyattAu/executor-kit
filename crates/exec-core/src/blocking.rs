//! Blocking bridge: run closures on a bounded std thread pool and await
//! their results. The pool spawns workers lazily (up to [`MAX_WORKERS`])
//! and shuts them down when its executor is dropped.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll};

use crate::sync::{Notified, Notify};

/// Maximum concurrent blocking workers per executor (v0.1; tuned later
/// against real workloads).
pub const MAX_WORKERS: usize = 4;

type Job = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct PoolInner {
    queue: Mutex<Queue>,
    cvar: Condvar,
}

#[derive(Default)]
#[cfg_attr(target_family = "wasm", allow(dead_code))] // pool is native-only
struct Queue {
    jobs: VecDeque<Job>,
    workers: usize,
    shutdown: bool,
}

impl PoolInner {
    #[cfg(not(target_family = "wasm"))]
    fn submit(self: &Arc<Self>, job: Job) {
        let mut q = self.queue.lock().expect("blocking queue mutex poisoned");
        q.jobs.push_back(job);
        if q.workers < MAX_WORKERS && q.jobs.len() > q.workers {
            q.workers += 1;
            let pool = Arc::clone(self);
            std::thread::Builder::new()
                .name("exec-blocking".into())
                .spawn(move || worker_loop(&pool))
                .expect("spawning a blocking worker thread failed");
        }
        drop(q);
        self.cvar.notify_one();
    }
}

#[cfg(not(target_family = "wasm"))]
fn worker_loop(pool: &Arc<PoolInner>) {
    loop {
        let job = {
            let mut q = pool.queue.lock().expect("blocking queue mutex poisoned");
            loop {
                if let Some(job) = q.jobs.pop_front() {
                    break job;
                }
                if q.shutdown {
                    q.workers -= 1;
                    return;
                }
                q = pool
                    .cvar
                    .wait(q)
                    .expect("blocking queue mutex poisoned while parked");
            }
        };
        job();
    }
}

/// Bounded blocking pool handle (owned by exactly one executor; workers
/// hold their own `Arc` to the inner state, so shutdown is signaled from
/// this handle's `Drop` without waiting for them).
#[derive(Default)]
pub struct BlockingPool {
    inner: Arc<PoolInner>,
}

impl Drop for BlockingPool {
    fn drop(&mut self) {
        let mut q = self
            .inner
            .queue
            .lock()
            .expect("blocking queue mutex poisoned");
        q.shutdown = true;
        drop(q);
        self.inner.cvar.notify_all();
    }
}

impl BlockingPool {
    /// Queues `f` on the pool, returning an awaitable result.
    pub fn spawn<F, T>(&self, f: F) -> Join<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let state: Arc<Mutex<JoinState<T>>> = Arc::new(Mutex::new(JoinState {
            value: None,
            done: false,
        }));
        let notify = Notify::new();
        #[cfg(not(target_family = "wasm"))]
        {
            let s2 = Arc::clone(&state);
            let n2 = notify.clone();
            self.inner.submit(Box::new(move || {
                let value = f();
                let mut s = s2.lock().expect("join state mutex poisoned");
                s.value = Some(value);
                s.done = true;
                drop(s);
                n2.notify();
            }));
        }
        // wasm has no threads: blocking work runs inline on the executor
        // thread (documented degradation; the value is still awaitable).
        #[cfg(target_family = "wasm")]
        {
            let value = f();
            let mut s = state.lock().expect("join state mutex poisoned");
            s.value = Some(value);
            s.done = true;
        }
        Join {
            state,
            notified: notify.notified(),
        }
    }
}

struct JoinState<T> {
    value: Option<T>,
    done: bool,
}

/// Future for a blocking job's result. Dropping it abandons the result;
/// the job itself always runs to completion.
pub struct Join<T> {
    state: Arc<Mutex<JoinState<T>>>,
    notified: Notified,
}

impl<T> std::fmt::Debug for Join<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Join")
    }
}

impl<T> Future for Join<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let this = self.get_mut();
        loop {
            {
                let mut s = this.state.lock().expect("join state mutex poisoned");
                if let Some(value) = s.value.take() {
                    return Poll::Ready(value);
                }
                // Done but value already taken cannot happen (single consumer).
                let _done = s.done;
            }
            match Pin::new(&mut this.notified).poll(cx) {
                Poll::Ready(()) => continue, // re-check the value
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}
