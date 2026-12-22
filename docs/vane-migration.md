# Vane migration: adopting executor-kit

**Verdict**: migrate vane in three stages, smallest first; do NOT move the
session loop until the zero-alloc task model and an h2 lane exist. Stage 1
(auxiliary tasks) is safe today; stage 3 (per-connection futures) is gated
on benchmarks, not ambition.

## Current vane inventory (verified 2026-12-11)

| Piece | Where | Size / facts |
|---|---|---|
| Worker loop | `vane-kernel/src/worker.rs` | ~2,100 lines: pinned thread-per-core, generational session slab, buffer pool, splice relay, mio/uring dual engine, its own metrics registry |
| Engine | `vane-kernel/src/engine{,.rs}/uring.rs`, `mio_engine` | the code uring-kit was extracted from |
| TLS | `vane-tls/src/lib.rs` | 653 lines: rustls policy (ALPN h2/http1, ticketer, PQ feature), shm ticket keys |
| HTTP/2 | `vane-kernel/src/h2/` | in-tree h2 |
| Substrate dependency | vane workspace | **does not depend on uring-kit** (own engine copy) |

Estate-first note: two TLS lanes now exist. Consolidation rule for the
migration: `vane-tls` keeps policy/config (it is the production one),
`exec-tls` keeps the step-driven executor adapter; the adapter takes a
`rustls::ClientConfig`/`ServerConfig` built by whoever owns policy.

## Stage 1: auxiliary tasks (investigated 2026-12-12: little to migrate)

Keep the session loop; adopt `exec-core` only where real auxiliary work
exists. Investigation of vane-kernel found **no blocking work in the
worker paths** (it is purpose-built non-blocking: no `thread::spawn`, no
blocking fs; every hit for "blocking" is a nonblocking-socket comment).
So stage 1 is a no-op today, by evidence rather than by choice.

Adopt exec-core at these points when they appear:
- certificate reload / key parsing (blocking fs + crypto) in vane-tls
- DNS resolution before upstream connects
- deadline handling, if it grows beyond the worker's own timer bookkeeping

Gate: vane's existing tests and bench unchanged; any executor thread
costs one core unless multiplexed onto the worker's idle time.

## Stage 2: engine unification (DONE 2026-12-22)

Vane PR #3 merged: vane's engines are the substrate adapter over
uring-kit 0.2.7 (persistent-accept fix included), its buffer pool is the
re-exported estate pool, and its token layout matches the contract. Vane
is the first production consumer of the estate runtime stack. The one red
check was pre-existing doc debt (the branch changes no Markdown).



Replace vane's engine copy with `uring_kit::{UringEngine, MioEngine}`
(feature `mio` for the readiness fallback). This is the dogfood step:
vane stops carrying a fork of the code that was extracted from it.

Gaps to close first:
- uring-kit must expose what vane's engine uses beyond the current trait.
  Audited 2026-12-13: vane's trait = uring-kit's plus `watch`/`unwatch`
  (epoll interest), now added to uring-kit with no-op defaults and a
  MioEngine implementation (1877767). No other method is missing.
- perf gate: vane's own bench must not regress (io_uring path parity).
- scheduling: vane's checkout was on another session's branch during the
  audit; the swap itself needs a quiet window.
- **token vocabulary (blocking decision, found 2026-12-13):** vane's
  `Token` is `op:8 | gen:16 | slot:24 | aux:16` with a rich `Op` enum
  (DownstreamRead, UpstreamWrite, BodySpliceCancel, ...); uring-kit's is
  `op:8 | gen:24 | slot:20 | aux:12` with six generic ops. They are not
  interchangeable: uring-kit caps at ~1M in-flight slots, vane's slab
  assumes 24-bit slots (~16M), and vane's worker matches on its own Op
  variants. Options for the owner to pick:
  (a) vane adopts uring-kit's layout (a 20-bit session cap and an Op
  remap in the worker),
  (b) uring-kit widens slots back to 24 bits (breaking for its own
  consumers),
  (c) uring-kit becomes generic over the token type (most flexible,
  most churn).
  The trait-level swap is otherwise ready (watch/unwatch landed).
- **stage-2 spike (2026-12-13):** executed in a scratch worktree off
  vane main (vane's active branch untouched). Vane's buffer pool now
  re-exports uring-kit's, its token layout is aligned, and its two engine
  copies are deleted in favor of a thin adapter over
  `uring_kit::{UringEngine, MioEngine}`. Results: vane-kernel compiles,
  its 97 unit tests pass, and the end-to-end echo test on the uring
  engine passes. The mio fallback fails 6 echo tests: vane's worker
  relies on edge-triggered, per-direction interest (watch/unwatch per
  read/write token), which the level-triggered single-token MioEngine
  does not reproduce. Next: add per-direction interest tracking to
  MioEngine, then triage the remaining failures. The spike diff is kept
  as `docs/spikes/vane-stage2-spike.patch`.
- **stage-2 spike, fifth round (2026-12-21): vane's echo suite is 8/8.**
  Root cause of the half-close failure: the mio fallback armed accept as a
  one-shot retry on an epoll event; when no event arrived, the queued
  connection was never accepted. Fix in MioEngine: a persistent accept
  is retried every poll round (it is non-blocking by nature) and drains
  the whole backlog per retry. Verified by vane's full echo suite in the
  pinned worktree (8 passed, 30.5s).
- **stage-2 spike, fourth round (2026-12-18):** with a pinned substrate
  (uring-kit origin/main + `estate-engine-core = 0.1.2`), the vane echo
  suite is 7/8 and `client_half_close_is_handled` is deterministic. Traces:
  after the first accept, mio is polled continuously but epoll reports
  zero events even when a second client connects; the listener stays
  registered (no unwatch/remove on it) and a uring-kit-level repro of two
  sequential accepts passes, so the engine's re-arm is sound and the
  remaining suspicion is the worker's post-half-close flow (fd 6 is
  removed but never closed in the trace). Next: strace the test binary
  (epoll_ctl/epoll_wait/accept4/connect) from a fresh build, and decide
  whether the worker leaks the half-closed session on the readiness path.
  Scratch setup lives under `~/dev/scratch/pins/` (durable, uncommitted).
- **stage-2 spike, third round (2026-12-17):** re-running the spike now
  resolves its uring-kit path dependency against whatever branch the
  shared uring-kit checkout is on (today: another session's
  `ci/ff4-pin-actions`), so the build sees drifting trait code. The
  spike must pin uring-kit to a worktree of a specific commit before
  further debugging; vane's own checkout stays untouched throughout.
- **stage-2 spike, second round (2026-12-13):** two MioEngine gaps found
  by the vane echo suite were fixed in uring-kit: inline-completed ops now
  still deliver their CQE (`0ff98f9`), and unix connect plus the userspace
  splice relay are implemented (`aa934a6`). The vane echo suite is now
  7/8: only `client_half_close_is_handled` (mio path) still fails,
  deterministically. Next: trace the half-close session reap on the
  readiness backend.

## Stage 3: per-connection futures (gated, not yet)

Run sessions as futures on `exec-core` + `exec-driver` (accept is ready,
TLS adapter ready after M2e).

Blocking gaps (each is a prerequisite, not a detail):

| Gap | Why it blocks | Where tracked |
|---|---|---|
| zero-alloc tasks | vane's session model is allocation-free by design; exec-core allocates one `Arc` per task (M3 kept the simple design after the bench gate passed on other grounds) | executor-kit PLAN M3 |
| h2 on exec-core | vane ships h2 in-tree; executor-kit has no h2 lane (http-kit is HTTP/1.1 only) | http-kit PLAN H4 |
| file IO in exec-driver | needs the next uring-kit release | executor-kit PLAN + branch feat/file-io |
| TLS adapter over Connected | done at exec-tls level (M2e); vane-tls policy needs a thin config bridge | executor-kit PLAN M2e |

Gate to start stage 3: stage 2 merged, zero-alloc tasks at bench parity,
h2 lane design accepted. Until then the worker loop stays: it is the
production artifact, and a half-migrated data plane is the worst outcome.

## What NOT to do

- Do not delete `worker.rs` incrementally: it is the only h2 + TLS + splice
  integration that works in production.
- Do not run a second executor per worker without measuring core budget.
- Do not fork uring-kit inside vane again; contribute the missing ops
  upstream.
