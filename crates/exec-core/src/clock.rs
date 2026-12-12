//! Clock selection: `std::time::Instant` everywhere it exists, web-time on
//! browser wasm when the `wasm-clock` feature is enabled.

#[cfg(all(target_family = "wasm", target_os = "unknown", feature = "wasm-clock"))]
pub(crate) use web_time::Instant;

#[cfg(not(all(target_family = "wasm", target_os = "unknown", feature = "wasm-clock")))]
pub(crate) use std::time::Instant;
