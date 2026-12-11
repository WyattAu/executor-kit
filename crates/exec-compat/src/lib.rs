//! # exec-compat
//!
//! Tokio interoperability for the estate executor: **host** tokio-based
//! services beside `exec-core` instead of re-implementing tokio's APIs.
//!
//! Interop gravity is structural (docs/comparison.md): hyper/axum and
//! most of the tokio ecosystem hard-depend on tokio's reactor, and the
//! smol-side compatibility layers went unmaintained. The honest bridge is
//! a sidecar: a current-thread tokio runtime driven inside one of our
//! tasks, owning its own IO and timers.
//!
//! Limits, by design:
//! - No shared IO or timers: tokio sockets live in tokio's world, our
//!   io_uring sockets in ours. Move data between them through channels.
//! - The sidecar blocks the calling executor thread while it runs. Spawn
//!   it as a task when other work must interleave.
//!
//! ```
//! use exec_core::Executor;
//! use exec_compat::tokio_block_on;
//!
//! let mut ex = Executor::new();
//! let v = ex.block_on(async { tokio_block_on(async { 6 * 7 }) });
//! assert_eq!(v, 42);
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::future::Future;

/// Runs `fut` on a fresh current-thread tokio runtime (IO + time enabled)
/// and returns its output. Blocks the calling thread until completion.
///
/// # Panics
/// Only if tokio fails to build its runtime (OS resource exhaustion).
pub fn tokio_block_on<F: Future>(fut: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio current-thread runtime builds");
    rt.block_on(fut)
}

/// Runs `fut` on an existing tokio runtime handle (e.g. a shared
/// multi-thread runtime owned by a larger service).
///
/// # Panics
/// Only if called from within a tokio runtime context (`block_on`
/// cannot nest).
pub fn tokio_block_on_handle<F: Future>(handle: &tokio::runtime::Handle, fut: F) -> F::Output {
    handle.block_on(fut)
}
