# ADR-0001: Estate async runtime lane — build on uring-kit, not adopt compio

- **Status**: accepted (2026-12-10)
- **Area**: concurrency
- **Deciders**: Wyatt (estate owner), executor-kit scaffold session

## Context

The estate asked whether to build a general async runtime as an
alternative to tokio / glommio / async-std / smol / monoio, "compatible
with everything", optimized, benchmarked, modular, robust, wasm-capable.

Verified ecosystem state (Dec 2026):

| Runtime | Status |
|---|---|
| tokio | 1.54.x; io_uring absorbed for fs only (unstable, single mutex-guarded ring); network uring undecided |
| async-std | discontinued (RUSTSEC-2025-0052); "use smol" |
| glommio | abandoned by DataDog (last commit 2025-04); community fork `glommio/glommio` revived with original author's blessing; 0.12.0 (2026-11-24) |
| monoio | coast-maintained; rejected by Apache Iggy's 2026 evaluation |
| compio | active winner of that evaluation (IOCP/io_uring/polling; driver disaggregated; patches merged within hours); 0.19.2 stable |

The decisive gap: compio boxes every I/O op (one heap allocation per
request) and its authors declined a slab alternative to keep the
multi-driver executor simple (Apache Iggy migration post, Feb 2026). The
estate's `uring-kit` substrate already does the opposite: registered
buffer pools, packed token routing, loom-model-checked SPSC relay,
zero-alloc hot path.

## Options considered

1. **Full tokio-style runtime** — rejected: async-std's corpse shows the
   maintenance tail kills even 100M-download projects; hyper/axum
   hard-depend on tokio (kube-rs wontfix #1662); "compatible with
   everything" is an adapter problem, not an API-replication problem.
2. **Adopt compio as the runtime** — rejected as primary: forfeits the
   estate's zero-alloc substrate advantage in the exact niche the estate
   built it for; adds a foreign driver below uring-kit.
3. **Estate lane: executor core + uring driver over uring-kit** —
   **selected**: smallest build that earns the crate name; the estate is
   its own consumer set (vane, uring-http-kit, actor-kit lane, portable
   libs); compio-driver stays available as a backstop for IOCP/polling/fs
   via the driver seam.

## Decision

Build `executor-kit` (workspace: `exec-core` + `exec-driver`) per the
scoped lane:

- `exec-core`: platform-neutral executor (tasks, wakers, remote spawn,
  `block_on`, `Driver` trait). No IO, no unsafe — wasm-ready by
  construction.
- `exec-driver`: io_uring backend over uring-kit 0.1.6 with the
  completion-slab lifecycle (token generation = slab index).
- tokio interop via sidecar adapter when a consumer needs ecosystem
  crates (M2, monoio "Compatible" precedent) — never by re-implementing
  tokio APIs.
- Benchmarks (criterion) from day one; optimization milestones (zero-alloc
  intrusive tasks) gated on measured numbers, not vibes.

## Consequences

- The estate gains the missing layer between uring-kit and vane's worker
  model; vane/uring-http-kit migration is the consumer proof.
- Maintenance burden accepted for ONE runtime lane, bounded by the
  milestone gates in PLAN.md; the "full runtime" scope stays rejected
  until a second spawn-needing consumer exists.
- compio remains a dependency option behind the `Driver` seam (M2
  evaluation: IOCP/polling/fs backends), not a fork.
- wasm: executor core only (no io_uring on wasm); drivers feature-gated.

## References

- RUSTSEC-2025-0052 (async-std discontinued)
- glommio handover issue DataDog/glommio#707; fork releases 0.11/0.12
- Apache Iggy thread-per-core migration post (2026-02-27) — compio
  per-op allocation rationale
- TokioConf 2026: "Tokio's New io_uring-Based File I/O"
- Estate: `uring-kit` README (L1 substrate contract), PLAN.md (milestones)
