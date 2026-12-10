//! The driver seam: how the executor drives kernel/backend work while idle.

use std::io;
use std::time::Duration;

/// Backend work driver, owned by the executor and polled when the ready
/// queues run dry.
///
/// Contract: one call drives one round of backend work; every completion
/// the backend surfaces MUST wake the future that registered a waker for
/// it (futures re-poll through the executor's normal loop afterwards).
/// Errors are unrecoverable event-loop failures (`Engine::poll`
/// contract in uring-kit) — the caller tears down.
pub trait Driver: Send {
    /// Drive pending backend work once, waiting up to `timeout`
    /// (`None` waits indefinitely).
    ///
    /// # Errors
    /// Unrecoverable backend failure; the executor should be torn down.
    fn poll_once(&mut self, timeout: Option<Duration>) -> io::Result<()>;
}
