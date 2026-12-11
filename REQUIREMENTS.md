# REQUIREMENTS , executor-kit

Acceptance criteria per milestone (PLAN.md is the status ledger). Each
requirement is testable; the test names it.

## M0: Skeleton (v0.1.0)

- R-M0-1 `spawn` + `yield_now` + `block_on`: spawned tasks with `N`
  self-yields complete during `block_on` →
  `exec-core::tests::spawned_task_runs_to_completion_during_block_on`.
- R-M0-2 `block_on` returns the main future's output after spawned work
  it waits on completes →
  `exec-core::tests::main_future_completes_after_spawns`.
- R-M0-3 Cross-thread `Handle::spawn` wakes a condvar-parked (driverless)
  executor; the remote task runs to completion →
  `exec-core::tests::remote_spawn_wakes_parked_executor`.
- R-M0-4 Loopback echo end to end on io_uring: connect -> write_all →
  read (payload round-trips byte-exact) -> close returns `Ok(())` →
  `exec-driver::tests::loopback_echo_over_uring`.
- R-M0-5 Kernel probe gate never panics on unsupported kernels →
  `exec-driver::tests::driver_reports_when_unavailable`.
- R-M0-6 Exactly one close SQE per connection lifecycle (drop path and
  `close()` path are mutually exclusive) , regression-guarded by R-M0-4
  (a double close makes the second CQE EBADF).

## M1: Lifecycle hardening

- R-M1-1 Dropping a pending op future cancels it (IORING_OP_ASYNC_CANCEL)
  with buffer retention until the kernel CQE; no pool-slot leak under
  drop-while-in-flight (loom/soak test).
- R-M1-2 `read` accepts buffers smaller than one pool chunk by looping
  chunked reads; no silent truncation.
- R-M1-3 Timer wheel: `sleep(dur)` cancel-safe; wheel reuse benchmarked
  against a binary-heap baseline.
- R-M1-4 Owned-local (non-Send) spawn on the owning thread (`LocalOwn`
  flavor, monoio precedent).

## M2: Ecosystem seams

- R-M2-1 exec-core compiles and passes its suite on
  `wasm32-unknown-unknown` (drivers excluded; CI wasm leg green).
- R-M2-2 tokio sidecar adapter: hyper/axum service runs on executor-kit
  with tokio-ecosystem deps intact (adapter crate, monoio Compatible
  precedent).
- R-M2-3 compio-driver backstop decision recorded (adopt/defer) behind
  the `Driver` seam, with a bench comparison against the uring backend.

## M3: Zero-alloc tasks

- R-M3-1 Intrusive run queue + raw wakers behind a lint-postured unsafe
  module; loom model-check green; behavior identical to M0 semantics
  (conformance tests unchanged).
- R-M3-2 spawn/throughput bench improves ≥2x over the M0 `Arc<Task>`
  numbers, or the simpler design is kept with rationale recorded.

## M4: Consumers + publish

- R-M4-1 vane worker model runs on executor-kit (vane repo PR).
- R-M4-2 crates.io publish gates green: cargo-deny, cargo-audit,
  semver-checks, SBOM artifact, attested release (OMNI-CORE 11h/11j).

## wasm lane (ADR-0004)

- R-WASM-1 Every workspace crate builds for `wasm32-unknown-unknown`
  and `wasm32-wasip1` (CI job `wasm-core`). Evidence: exec-core,
  exec-tls, exec-driver, exec-compat; exec-macros is a host proc macro.
- R-WASM-2 exec-driver's wasm build exposes WASI file IO (`WasiFile`)
  and no socket API (browser wasm has no fds; WASI preview1 has no
  connect/bind). Evidence: docs/wasm.md matrix.
- R-WASM-3 exec-tls builds for browser wasm with the pure-Rust provider
  (`wasm-provider` feature: rustls-pure TLS 1.3, getrandom wasm_js,
  pki-types web). Evidence: CI feature check; runtime unverified until a
  wasm runner exists (stated in docs/wasm.md).
