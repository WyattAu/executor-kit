# executor-kit

The WyattAu estate async runtime lane: a **completion-first, thread-per-core
executor** over the estate's [`uring-kit`] io_uring substrate. Linux-first
by declaration; the core is platform-neutral by construction (no IO, no
unsafe) so a wasm lane rides the same scheduler.

Position (ADR-0001): this is **not** a tokio replacement. tokio stays the
estate's general runtime; executor-kit is the io_uring-native lane for
hot-path services (vane, uring-http-kit) and the substrate for the
completion-first stack. tokio-ecosystem interop is an adapter concern
(milestone M2).

## Crates

| Crate | What | Unsafe |
|---|---|---|
| `exec-core` | task scheduler, wakers, remote spawn, `block_on`, driver seam | forbidden |
| `exec-driver` | io_uring backend over `uring-kit` (`DriverHandle`: connect/read/write/close) | forbidden (FFI lives in uring-kit) |

## Quick start

```rust
use std::sync::{Arc, Mutex};
use exec_core::Executor;
use exec_driver::{DriverHandle, UringDriver};

let driver = Arc::new(Mutex::new(UringDriver::new(64).expect("ring")));
let handle = DriverHandle::new(driver.clone());
let mut ex = Executor::with_driver(handle.driver());

ex.block_on(async {
    let conn = handle
        .connect("127.0.0.1:8080".parse().expect("addr"))
        .expect("submit")
        .await
        .expect("connect");
    conn.write_all(b"ping").await.expect("write");
    conn.close().await.expect("close");
});
```

Probe the kernel first: `UringDriver::available()` (io_uring present, ≥ 5.5).

## Status

**v0.1.0 published** on crates.io (exec-core, exec-driver, exec-tls,
exec-compat, exec-macros) with tag `v0.1.0` and a verified release lane.
PLAN.md tracks milestones; the current state:

- **Works**: spawn/yield/block_on, remote spawn + condvar park, io_uring
  loopback echo end to end (connect → write → read → close), probe gating.
- **v0.1 contract gaps** (M1): no cancellation of in-flight ops (dropping
  a pending future orphans it; its CQE frees the slab entry), `read`
  requires a buffer of at least `uring_kit::DEFAULT_BUF_SIZE`, no timer
  wheel, no tokio-compat adapter.

## Docs

- `ARCHITECTURE.md`: why this exists and how the layers split
- `docs/adr/0001-estate-runtime-lane.md`: the build-vs-adopt decision
- `docs/comparison.md`: verified competitor matrix (Rust + Go + C++ frames)
- `docs/roadmap.md`: gap-driven sprint plan (22 gaps, 8 sprints)
- `docs/vane-migration.md`: consumer migration plan (staged, gated)
- `docs/wasm.md`: wasm compatibility matrix (verified per crate)
- `docs/wasm-estate.md`: estate-wide wasm portability inventory and recipe
- `docs/modularization.md`: the engine-core / exec-ops split proposal
- `PLAN.md`: milestone ledger (resumable)
- `REQUIREMENTS.md`: acceptance criteria per milestone

[`uring-kit`]: https://crates.io/crates/uring-kit
