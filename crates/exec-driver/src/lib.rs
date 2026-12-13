//! # exec-driver
//!
//! IO drivers for [`exec_core`], per platform:
//!
//! - **Native (Linux)**: the io_uring driver over the estate's
//!   [`uring-kit`] substrate (ring lifecycle, registered buffers,
//!   completion slab keyed by token). `tls` feature: async TLS over
//!   connected sockets (`exec-tls`).
//! - **wasm**: WASI file IO adapted to futures (`WasiFile`); no sockets.
//!   Browser wasm has no file descriptors, and WASI preview1 has no
//!   `connect`/`bind`, so protocols (http-kit, sql-kit, exec-tls) and the
//!   executor (exec-core) are the wasm story, not kernel IO.
//!
//! [`uring-kit`]: https://docs.rs/uring-kit

#![deny(unsafe_code)]
#![deny(missing_docs)]

pub mod file_engine;

#[cfg(not(target_family = "wasm"))]
mod native;
#[cfg(not(target_family = "wasm"))]
pub use native::*;

#[cfg(target_family = "wasm")]
mod wasm;
#[cfg(target_family = "wasm")]
pub use wasm::*;
