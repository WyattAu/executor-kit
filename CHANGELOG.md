# CHANGELOG

All notable changes to executor-kit are documented here. Format follows
Keep a Changelog; the crate pair versions with SemVer.

## [0.2.0] - 2026-12-12

### Added
- exec-macros: `#[exec_core::main]` / `#[exec_core::test]` behind the
  `macros` feature.
- exec-core: lock-free task scheduling (intrusive queue + state
  protocol, loom-checked), timer wheel (`sleep`, cancel-safe `timeout`),
  bounded `spawn_blocking` pool, `ExecutorBuilder`, runtime `Metrics`,
  and the `wasm-clock` feature (timers on browser wasm via web-time).
- exec-driver: `Listener`/`Accept`, `File` positional IO (`read_at`,
  `write_at`), owned-buffer `ReadOwned`, mio fallback driver
  (`mio-fallback`), async TLS over connected sockets (`tls`).
- exec-tls: step-driven TLS layer over a `Duplex`; pure-Rust provider
  features (`wasm-provider`, `wasm-js`).
- exec-compat: tokio sidecar adapter.
- wasm: all workspace crates build for `wasm32-unknown-unknown` and
  `wasm32-wasip1`; exec-core and exec-tls are runtime-tested on Node and
  exec-core on wasmtime.

### Fixed
- Double close on `Connected` drop after `close()`; `WriteAll` double
  submission; TLS handshake resolving with unflushed records; TLS feed
  dropping unconsumed bytes.

## [Unreleased]

### Added (exec-core 0.1.0)
- Single-threaded executor: `spawn`, `yield_now`, `block_on` (main-future
  semantics), cloneable `Handle` for cross-thread spawn with condvar
  park wake.
- `Driver` seam trait (`poll_once`) and `IDLE_TICK` cadence.
- `Notify` single-slot wake primitive.

### Added (exec-driver 0.1.0)
- `UringDriver` io_uring backend over `uring-kit` 0.1.6: ring + registered
  buffer pool + completion slab keyed by token generation.
- `DriverHandle` op API: `connect` / `Connected::{write_all, read, close}`
  with partial-write restaging and EOF reporting.
- Kernel probe gate (`UringDriver::available`, ≥ 5.5) and loopback echo
  integration test.
