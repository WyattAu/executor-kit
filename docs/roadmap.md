# Roadmap: gap-driven sprints (executor-kit)

**Verdict**: 22 verified gaps separate the v0.1 skeleton from feature
parity in the completion-runtime lane; 8 sprints close them, ordered by
consumer demand: server basics first (vane and uring-http-kit are the
only consumers and both are servers), task-model optimization after the
API stabilizes, publish last per the estate release gates.

Gaps are grounded in `docs/comparison.md` (verified 2026-12-10) plus
code-level facts from building v0.1. Sprint length is 1 to 2 weeks.
PLAN.md remains the status ledger; this file is the plan.

## Gap inventory

| ID | Gap | Competitor reference | Sprint |
|---|---|---|---|
| GAP-NET-1 | no listener/accept API (server consumers blocked) | every runtime; uring-kit already exposes `Engine::accept` + `add_listener` | S1 |
| GAP-NET-2 | no cancellation of in-flight ops (drop orphans until CQE) | compio `cancel()`; tokio `Lifecycle::Cancelled` retention | S1 |
| GAP-NET-3 | no multishot accept/recv | compio `AcceptMulti`/`RecvMulti` (0.19); uring-kit multishot poll | S6 |
| GAP-NET-4 | no zero-copy send | compio `SendZc`/`SendMsgZc` (0.19) | S6 |
| GAP-NET-5 | no registered-fd direct slots | uring-kit `register_conn` / `Engine::direct_files` | S6 |
| GAP-TIME-1 | no timer wheel (no `sleep`, no `timeout`) | tokio, compio, glommio all ship one | S2 |
| GAP-TIME-2 | no defense against starving long tasks | glommio `need_preempt`; Go async preemption (1.14+) | S6 |
| GAP-FS-1 | no file IO | compio `read_at`/`write_at`; glommio DMA file APIs | S4 |
| GAP-TASK-1 | one heap `Arc<Task>` + mutex per task | monoio slab tasks; libxev caller-owned completions | S5 |
| GAP-TASK-2 | no `spawn_blocking` bridge to a thread pool | tokio, compio | S2 |
| GAP-TASK-3 | all futures must be `Send`; no owned-local tasks | monoio `LocalOwn` | S2 |
| GAP-TASK-4 | no supervision story for runaway tasks | actor-kit OTP trees; BEAM | S7 |
| GAP-DRV-1 | io_uring only: no IOCP/polling fallback drivers | compio (IOCP/io_uring/polling); asio; libxev | S3 |
| GAP-DRV-2 | no ring/SQPOLL/batch-submit configuration knobs | asio `ring_count`/`ring_size`/`submit_batch_size`/`iowait` (2026-07) | S4 |
| GAP-ECO-1 | no tokio-ecosystem adapter (hyper/axum unreachable) | monoio Compatible mode (sidecar precedent) | S4 |
| GAP-ECO-2 | no `#[main]`/`#[test]` macros, no builder API | monoio, compio, glommio all ship them | S4 |
| GAP-ECO-3 | no wasm lane for the executor core | smol family; compio core | S3 |
| GAP-QA-1 | no cross-executor conformance suite | estate `test-kit` executor probes (dogfood target) | S7 |
| GAP-QA-2 | no runtime metrics | tokio runtime metrics | S6 |
| GAP-OPS-1 | unpublished: no crates.io/deny/audit/SBOM gates | every competitor published | S8 |
| GAP-OPS-2 | no consumers running on the runtime yet | Ghostty runs libxev; ScyllaDB runs Seastar | S7 |
| GAP-OPS-3 | multi-core story is "N executors" without a steering guide | Seastar shard placement; actor-kit work-stealing | S7 |

## Sprints

### S1: Server basics (M1a)

**Status 2026-12-14**: **done** (bind/accept, 7488fc9)

- **Goal**: a server can be written on the driver end to end.
- **Gaps**: GAP-NET-1, GAP-NET-2.
- **Deliverables**: `DriverHandle::bind`/`accept` over `Engine::add_listener`
  + `Engine::accept` (single outstanding SQE, completion-driven re-arm,
  mirroring vane IO-01..IO-05); cancellation via `IORING_OP_ASYNC_CANCEL`
  with the tokio-style retention state machine (buffers live until the
  cancel CQE); fd-retirement audit of every Drop path.
- **Acceptance**: R-M1-1 (drop-under-load soak: zero pool-slot leaks);
  accept-loop echo server test entirely on the driver; cancellation test
  proves no use-after-free under loom for the state machine.
- **Risks**: cancel semantics differ per kernel (document the 5.6+
  floor); partial-write resume interacts with cancel (test both orders).

### S2: Time and task ergonomics (M1b)

**Status 2026-12-14**: **done** (timer wheel, blocking pool: b5035a5; wasm clock: c32fd09)

- **Goal**: services can sleep, time out, and bridge blocking code.
- **Gaps**: GAP-TIME-1, GAP-TASK-2, GAP-TASK-3.
- **Deliverables**: hierarchical timing wheel with io_uring `TIMEOUT`
  fast path and userspace fallback; `sleep`/`timeout(fut, dur)`
  (cancel-safe); `spawn_blocking` over a bounded std thread pool;
  owned-local task flavor (non-`Send` futures on the owning thread).
- **Acceptance**: R-M1-3 (timer bench vs binary-heap baseline);
  cancel-safety tests for `timeout`; owned-local spawn rejects `Send`
  requirements without breaking `Handle` semantics.
- **Risks**: timer wheel churn interacts with the driver idle tick;
  measure wake latency (p50/p99) before and after (units in bench log).

### S3: Portability lane (M2a)

**Status 2026-12-14**: **done** (wasm lane runtime-tested; mio fallback: aa934a6 in uring-kit; compio backstop: ADR-0003 deferred)

- **Goal**: the core is provably platform-neutral; drivers are pluggable.
- **Gaps**: GAP-ECO-3, GAP-DRV-1 (part 1).
- **Deliverables**: CI wasm leg (`wasm32-unknown-unknown`, exec-core
  green, drivers excluded); mio/epoll fallback driver ported from vane's
  `mio_engine` behind the existing `Driver` seam; driver selection at
  build time; compio-driver backstop evaluation spike (bench our uring
  backend vs compio-driver on the same op suite, adopt/defer decision
  recorded as an ADR).
- **Acceptance**: R-M2-1, R-M2-3; the seam admits a second driver
  without touching exec-core.
- **Risks**: mio fallback duplicates lifecycle logic (mitigate: shared
  slab abstraction extracted in S1).

### S4: Ecosystem and file IO (M2b)

**Status 2026-12-14**: **done** (builder/macros/metrics; file IO over uring-kit 0.2; tokio sidecar: 9ddefd2)

- **Goal**: hyper/axum reachable; files readable.
- **Gaps**: GAP-ECO-1, GAP-ECO-2, GAP-DRV-2, GAP-FS-1.
- **Deliverables**: `exec-compat` crate (sidecar tokio runtime for
  tokio-only crates + `AsyncRead`/`AsyncWrite` bridge adapters);
  `exec-macros` crate (`#[main]`, `#[test]`); builder API with
  asio-inspired knobs (ring entries, SQPOLL flag ladder, submit batch
  size, idle tick); file ops (`open/read/write/close` via io_uring,
  IOCP path rides the compio backstop if adopted).
- **Acceptance**: R-M2-2 (hyper example service runs end to end);
  config knobs each carry a bench that justifies the default.
- **Risks**: the sidecar adapter is the most interop-fraught piece in
  the plan; monoio's Compatible mode is the precedent to copy, including
  its limitations (no shared timers across runtimes).

### S5: Zero-alloc core (M3a)

**Status 2026-12-14**: **done** (lock-free core: d3e43c4; bench 1877x)

- **Goal**: task scheduling matches the substrate's zero-alloc posture.
- **Gaps**: GAP-TASK-1.
- **Deliverables**: intrusive run queues, raw wakers, per-core slab
  tasks (unsafe module under the uring-kit lint posture: documented
  `SAFETY` blocks, crate-level audit, `missing_docs` denied); loom
  model-check of the queue pair; conformance tests unchanged (same
  public semantics).
- **Acceptance**: R-M3-1, R-M3-2 (>= 2x spawn/throughput over the
  `Arc<Task>` bench numbers, else keep the simple design with rationale).
- **Risks**: raw-waker soundness (loom suite mandatory before merge);
  this sprint intentionally follows API stabilization (S1..S4) because
  it churns internals, not APIs.

### S6: Advanced io_uring surface and observability (M3b)

**Status 2026-12-14**: **partial** (metrics done; multishot/zc/direct-fd slices wait on a consumer)

- **Goal**: the driver matches what uring-kit's substrate can do.
- **Gaps**: GAP-NET-3, GAP-NET-4, GAP-NET-5, GAP-TIME-2, GAP-QA-2.
- **Deliverables**: multishot accept/recv; zero-copy send; registered-fd
  slots (`register_conn`, direct-descriptor mode); starvation watchdog
  (long-task budget with actor-kit-style escalation hook; full
  preemption stays a documented non-goal); runtime metrics counters
  (tasks spawned/polled, ops in flight, ring depth, pool pressure).
- **Acceptance**: each op ships a bench vs its non-multishot path;
  metrics feed the estate bench pipeline (estate.data envelope).
- **Risks**: kernel feature gates (probe-gated, degrade per uring-kit's
  probe posture); multishot CQE accounting is the classic leak source
  (soak test).

### S7: Consumers and conformance (M4a)

**Status 2026-12-14**: **partial** (migration plan + 7/8 vane echo spike; conformance suite and vane merge pending)

- **Goal**: the estate runs on it; the suite proves equivalence.
- **Gaps**: GAP-OPS-2, GAP-OPS-3, GAP-QA-1, GAP-TASK-4.
- **Deliverables**: vane worker model migration PR; uring-http-kit on
  the driver; conformance suite wiring estate `test-kit` executor
  probes (dogfooded); multi-core steering guide (shard-by-key like
  Seastar, actor-kit pool for cross-core fan-out); supervision bridge
  sketch with actor-kit.
- **Acceptance**: R-M4-1 (vane PR merged); conformance suite green on
  executor-kit AND tokio AND smol (same test bodies); the guide carries
  measured numbers, not vibes.
- **Risks**: vane migration may surface driver API friction (budget a
  fix-forward week inside the sprint).

### S8: Publish (M4b)

**Status 2026-12-14**: **done** (v0.1.0 and v0.2.0 published; release lane verified)

- **Goal**: the estate's crates.io lane opens.
- **Gaps**: GAP-OPS-1.
- **Deliverables**: cargo-deny/cargo-audit/semver-checks green; CycloneDX
  SBOM artifact; attested release (OMNI-CORE 11h/11j); docs site (docs
  tier k); estate-audit clean; 0.1.0 tag with CHANGELOG.
- **Acceptance**: R-M4-2; release workflow runs harden-runner, no build
  caches (11j).
- **Risks**: none technical; the gate is discipline.

## Explicitly not planned

- **tokio API replication**: interop gravity is structural (comparison.md,
  Takeaways); the adapter is the compatibility story, everywhere from Go
  (scheduler not swappable) to Java (Loom landed inside the JDK).
- **Preemptive scheduling**: the completion model is cooperative; the
  watchdog (S6) plus supervision (S7) bound the blast radius instead.
- **Asymmetric I/O-offload cores**: Seastar's own measurements (2026-07)
  show gains for compute-heavy mixes, not I/O-bound services like vane;
  revisit only if a compute-heavy consumer appears.
- **XDP/kernel-bypass networking**: gnet keeps it on a roadmap without an
  implementation; the estate's lane is io_uring, and splice passthrough
  (uring-kit) already covers the L4 passthrough case.

## Sequencing rationale

Server features (S1) precede everything because both consumers are
servers and uring-kit already provides the substrate calls. Optimization
(S5) follows API stabilization (S1..S4) so the raw-waker rework happens
once. Publish (S8) is last by estate doctrine: status is earned by
consumers (S7), not by registration.
