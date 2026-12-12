//! Timers: a deadline-ordered wake wheel plus `sleep`/`timeout`.
//!
//! The wheel is a `BTreeMap<Instant, Vec<Waker>>` owned by the executor.
//! The executor's idle pass fires expired deadlines and caps its own wait
//! at the next one, so timers work with or without an IO driver installed.
//! Wakers are woken outside the lock (a waker may re-register).

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use crate::clock::Instant;

#[derive(Default)]
struct Wheel {
    entries: BTreeMap<Instant, Vec<Waker>>,
}

/// Shared timer wheel handle (cloneable; the executor owns one).
#[derive(Clone, Default)]
pub struct Timer {
    wheel: Arc<Mutex<Wheel>>,
}

impl Timer {
    /// Creates an empty wheel.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `waker` to be woken at `deadline`.
    pub fn register(&self, deadline: Instant, waker: Waker) {
        let mut wheel = self.wheel.lock().expect("timer wheel mutex poisoned");
        wheel.entries.entry(deadline).or_default().push(waker);
    }

    /// Wakes every waker whose deadline has passed. Returns how many.
    pub fn fire_expired(&self, now: Instant) -> usize {
        let expired: Vec<Waker> = {
            let mut wheel = self.wheel.lock().expect("timer wheel mutex poisoned");
            let mut expired = Vec::new();
            while let Some((&deadline, _)) = wheel.entries.first_key_value() {
                if deadline > now {
                    break;
                }
                if let Some(wakers) = wheel.entries.remove(&deadline) {
                    expired.extend(wakers);
                }
            }
            expired
        };
        let count = expired.len();
        for waker in expired {
            waker.wake();
        }
        count
    }

    /// Time until the earliest deadline, if any.
    #[must_use]
    pub fn time_until_next(&self, now: Instant) -> Option<Duration> {
        let wheel = self.wheel.lock().expect("timer wheel mutex poisoned");
        wheel
            .entries
            .first_key_value()
            .map(|(&deadline, _)| deadline.saturating_duration_since(now))
    }

    /// Number of pending deadlines (diagnostics/tests).
    #[must_use]
    pub fn pending(&self) -> usize {
        let wheel = self.wheel.lock().expect("timer wheel mutex poisoned");
        wheel.entries.values().map(Vec::len).sum()
    }
}

thread_local! {
    /// Wheel of the executor currently polling on this thread; `sleep`
    /// binds to it on first poll.
    static CURRENT_TIMER: std::cell::RefCell<Option<Timer>> =
        const { std::cell::RefCell::new(None) };
}

/// Installs `timer` for the duration of `f` (executor poll scopes).
pub(crate) fn with_timer<R>(timer: Timer, f: impl FnOnce() -> R) -> R {
    CURRENT_TIMER.with(|slot| {
        let prev = slot.borrow_mut().replace(timer);
        let out = f();
        CURRENT_TIMER.with(|slot| {
            *slot.borrow_mut() = prev;
        });
        out
    })
}

fn current_timer() -> Option<Timer> {
    CURRENT_TIMER.with(|slot| slot.borrow().clone())
}

/// Resolves after `dur`.
///
/// Must be polled inside an [`Executor::block_on`](crate::Executor::block_on)
/// scope (that is where the wheel lives); with no wheel the sleep resolves
/// on the first poll after the deadline by comparing wall time.
#[must_use]
pub fn sleep(dur: Duration) -> Sleep {
    Sleep {
        deadline: Instant::now() + dur,
        timer: None,
    }
}

/// Future returned by [`sleep`].
pub struct Sleep {
    deadline: Instant,
    timer: Option<Timer>,
}

impl std::fmt::Debug for Sleep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sleep")
            .field("deadline", &self.deadline)
            .finish()
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let now = Instant::now();
        if now >= this.deadline {
            return Poll::Ready(());
        }
        let timer = match &this.timer {
            Some(t) => t.clone(),
            None => match current_timer() {
                Some(t) => {
                    this.timer = Some(t.clone());
                    t
                }
                None => {
                    // Outside an executor: fall back to wall-clock
                    // polling (the caller drives re-polls).
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
            },
        };
        timer.register(this.deadline, cx.waker().clone());
        Poll::Pending
    }
}

/// Error returned by [`timeout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed;

impl std::fmt::Display for Elapsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("deadline elapsed")
    }
}

impl std::error::Error for Elapsed {}

/// Runs `fut` with a deadline: first completion wins, cancel-safe for
/// the loser (the sleep is dropped, the future is returned by value on
/// timeout).
///
/// # Errors
/// [`Elapsed`] when `dur` passes before `fut` completes.
pub async fn timeout<F: Future>(dur: Duration, fut: F) -> Result<F::Output, Elapsed> {
    let mut fut = std::pin::pin!(fut);
    let mut sleep = sleep(dur);
    std::future::poll_fn(move |cx| {
        if let Poll::Ready(out) = fut.as_mut().poll(cx) {
            return Poll::Ready(Ok(out));
        }
        if Pin::new(&mut sleep).poll(cx).is_ready() {
            return Poll::Ready(Err(Elapsed));
        }
        Poll::Pending
    })
    .await
}
