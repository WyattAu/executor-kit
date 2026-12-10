# CHANGELOG

All notable changes to executor-kit are documented here. Format follows
Keep a Changelog; the crate pair versions with SemVer.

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
