//! Single-slot wake notification: the minimal coordination primitive the
//! core ships so tests and drivers do not each hand-roll one.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

struct NotifyInner {
    waker: Option<Waker>,
    notified: bool,
}

/// One-shot notification: `notify()` records the signal and wakes the
/// registered waker (if any); `notified()` resolves once signaled.
/// Waker registration and flag consumption share one mutex, so there is
/// no lost-wake window. Cloneable: each clone shares the slot, so a
/// clone still has single-slot semantics — use one `Notify` per waiter.
#[derive(Clone)]
pub struct Notify {
    inner: Arc<Mutex<NotifyInner>>,
}

impl Notify {
    /// Creates a cleared notification.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(NotifyInner {
                waker: None,
                notified: false,
            })),
        }
    }

    /// Signals the notification, waking any registered waker.
    pub fn notify(&self) {
        let mut guard = self.inner.lock().expect("notify mutex poisoned");
        guard.notified = true;
        if let Some(waker) = guard.waker.take() {
            waker.wake();
        }
    }

    /// The future that resolves when `notify` has been called.
    #[must_use]
    pub fn notified(&self) -> Notified {
        Notified {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl Default for Notify {
    fn default() -> Self {
        Self::new()
    }
}

/// Future returned by [`Notify::notified`].
pub struct Notified {
    inner: Arc<Mutex<NotifyInner>>,
}

impl Future for Notified {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut guard = self.inner.lock().expect("notify mutex poisoned");
        if guard.notified {
            guard.notified = false;
            return Poll::Ready(());
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}
