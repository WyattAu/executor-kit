# PLAN — executor-kit milestone ledger

Append-only ledger; re-read after compaction or session restart.
Status: `todo` / `doing` / `done` / `blocked`.

| ID | Milestone | Status | Evidence / notes |
|---|---|---|---|
| M0 | Scaffold + core executor + uring loopback | done | CI run 48526604993 success (all jobs): 31 tests, clippy/fmt/deny/semver/coverage green |
| M0.1 | close-path EBADF fix + echo green | done | `Connected::close(self)` dropped `self` at method end → Drop fired a SECOND close; fixed with `closing` flag; echo test green |
| M0.2 | fmt + clippy + commit + push + estate.yml registration | done | github.com/WyattAu/executor-kit live; estate.yml c54ac7f; CI green on 7789208 |
| M1a | Server basics: bind/accept | done | DriverHandle::bind + Listener/Accept over Engine::add_listener/accept; listener entry persists across orphaned CQEs (bug caught by test); 24 driver tests |
| M1b | Cancellation (IORING_OP_ASYNC_CANCEL) | blocked | uring-kit Engine has no cancel method; needs an upstream uring-kit addition first |
| M1f | File IO | done | `DriverHandle::open/create`, `File` with positional `read_at`/`write_at`/`close` (FileRead/FileWrite over the completion slab); uring-kit 0.1.9 read_at/write_at; kernel test (write at offset 128, read back 300 bytes) |
| M1c | Timer wheel + sleep/timeout | done | deadline-ordered wheel in exec-core; idle wait capped at next deadline (driver tick or condvar timeout); 6 tests (ordering, wake, cancel-safe timeout) |
| M1d | spawn_blocking (bounded pool) | done | exec-core blocking pool (lazy workers, cap 4, shutdown on executor drop); 4 tests |
| M1e | Owned-local (non-Send) tasks | blocked | std `Wake` requires Send+Sync for `Arc<W>`; a !Send waker needs raw-waker construction (M3, unsafe) |
| M2a | wasm lane (exec-core) | done | target-gated idle/park/blocking (no parking or threads on wasm; timers unsupported on wasm32-unknown-unknown, documented); `cargo check --target wasm32-unknown-unknown` clean; CI job added |
| M2b | mio/epoll fallback driver | done | MioEngine in uring-kit (published 0.1.9); exec-driver feature `mio-fallback` + `DriverHandle::new_mio`; kernel-tested: connect/write/read/close and accept/serving a std client (tests/mio_echo.rs) |
| M2c | compio-driver backstop | done | ADR-0003: defer with explicit triggers (Windows consumer, fs-IO need, polling platform); no bench run (OpCode surface is unsafe-internal; decision is platform-driven) |
| M2d | TLS layer | done | exec-tls: step-driven rustls layer over a non-blocking Duplex (executor-agnostic); CA+EE fixtures; in-memory handshake, echo, close_notify EOF tests |
| M2e | Async adapter: exec-tls over Connected | done | ReadOwned (owned-buffer read), DuplexOps bridge (in-flight ops per future), TlsHandshake/TlsConnected/TlsWrite/TlsRead/TlsClose; loopback TLS echo over io_uring green. Debugged: WriteAll double-submit (missing in-flight flag + double take_result), handshake resolving with unflushed records, feed discarding unconsumed TLS bytes |
| M2g | builder/config API | done | ExecutorBuilder (idle tick, driver) + UringConfig (ring/pool/SQPOLL ladder via probe); tests for both |
| M2i | runtime metrics | done | exec-core Metrics (spawned/completed/polls/wakes/remote_spawns) on the shared counters; driver gauges inflight_ops + pool_free_slots; tests for both |
| M2h | attribute macros | done | exec-macros proc-macro crate: #[exec_core::main]/#[exec_core::test] behind the `macros` feature; both tested |
| M2f | tokio sidecar compat adapter | done | exec-compat: current-thread tokio runtime hosted inside our executor (blocking by design, no shared IO/timers), handle reuse; tokio net service runs as a sidecar task while our timer keeps working; 3 tests |
| M3 | Lock-free task scheduling | done | intrusive Treiber ready queue (single consumer), 2-bit state protocol confined to task.rs (unsafe denied crate-wide, one audited module), loom model-check green; bench 10.35s -> 5.51ms (1877x; dominant factor was the idle-gate early-return fix, queue is structural); raw-waker/slab variants NOT pursued (gate already passed, marginal gain) |
| M4a | Publish | done | v0.1.0 released 2026-12-11 and v0.2.0 on 2026-12-12 (five crates on crates.io). A future v0.3.0 carries the engine-core/exec-ops integration (uring-kit 0.2) |
| M4b | Consumers | doing | docs/vane-migration.md: 3-stage plan (aux tasks now; engine unification via uring-kit; per-conn futures gated on zero-alloc tasks + h2) |

## Session log

- 2026-12-10 (session 1): scaffold complete; ADR-0001 accepted; core
  executor green (spawn/yield/block_on/remote-wake/condvar park).
- 2026-12-10 (session 1): close-EBADF root-caused via CQE dump
  (op=Close gen=0 Ok(0) + op=Close gen=1 Err(EBADF)): two close SQEs —
  `close(self)` copied fields but the `Connected` self dropped at method
  end, firing Drop's fire-and-forget close in parallel with the `Close`
  future. Fix: `closing` flag on `Connected`; Drop yields to the Close
  future. Regression covered by R-M0-4/R-M0-6.

## Push block (2026-12-11) - RESOLVED

The keyring briefly resolved to the wrong GitHub account; switching
restored access. All work is pushed:

- uring-kit: `844cb40` (MioEngine), `1d5d736` (read_at/write_at)
- executor-kit: `feat/file-io` branch (File handle; merge after the
  next uring-kit release carries the positional ops)

## Resume block

M0 complete (CI green 2026-12-10). Next: S1 of docs/roadmap.md (server
basics: bind/accept over uring-kit's Engine::add_listener + accept,
cancellation via IORING_OP_ASYNC_CANCEL with buffer retention).
