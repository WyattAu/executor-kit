# ADR-0003: compio-driver backstop — defer, with explicit triggers

- **Status**: accepted (2026-12-11)
- **Area**: concurrency
- **Deciders**: estate owner, executor-kit session

## Context

compio (0.19.2 stable, 0.20.0-beta.2) is the active completion-runtime
contender in 2026 (docs/comparison.md). Its driver is deliberately
disaggregated from its executor and documents that third-party executors
can reuse `compio-driver` (Proactor) directly. The estate's driver seam
(`exec_core::Driver`) could host it as a backstop for platform drivers
we do not implement ourselves: Windows IOCP, libc polling, and
io_uring-backed file IO.

What the estate already covers today (2026-12-11):

| Platform driver | Estate coverage | Evidence |
|---|---|---|
| Linux io_uring (sockets) | uring-kit `UringEngine` | executor-kit loopback echo, TLS echo, 100 KB echo |
| Linux/BSD/macOS readiness | uring-kit `MioEngine` (feature `mio`) | uring-kit tests/mio_engine.rs (844cb40) |
| Windows IOCP | none | no estate consumer: the fleet is Linux (Arch/CachyOS/WSL) |
| io_uring file IO | none | exec-driver has no fs ops yet (roadmap M1 file IO) |
| wasm | exec-core only (no IO lane) | executor-kit wasm CI job |

## Options

1. **Adopt compio-driver now as a second driver** behind `Driver`.
   Cost: a large dependency tree, its Proactor lifecycle inside our
   single-threaded loop, and its OpCode-based op surface threaded
   through our futures. Benefit today: IOCP (unused) and fs IO (not yet
   implemented). Verdict: premature.
2. **Fork or vendor compio-driver** for the fs/IOCP pieces. Rejected:
   forks rot (glommio's 2026 history is the cautionary case), and there
   is no consumer.
3. **Defer** with triggers; implement what consumers need in uring-kit
   (already the FFI substrate). Selected.

## Decision

Defer adopting compio-driver. Triggers that reopen this decision:

- a Windows production consumer appears (IOCP becomes real);
- file IO lands on the roadmap and a benchmark shows compio-driver's
  uring fs path beats a direct uring-kit file engine by a meaningful
  margin (then adopt it behind `Driver`, not as a fork);
- a platform we ship to lacks both io_uring and usable readiness
  (polling driver needed).

A benchmark matrix was NOT run for this ADR: compio-driver's op surface
is unsafe-internal (ops are built through its own opcode types), so a
head-to-head would measure harness overhead more than drivers, and the
decision is driven by platform coverage, not throughput. Throughput
comparisons vs compio-as-a-runtime remain in docs/comparison.md's
verified-sources scope.

## Consequences

- No new dependencies; the estate keeps one driver stack (uring-kit).
- IOCP remains unsupported until a Windows consumer exists; that is
  honest by declaration rather than half-implemented.
- The comparison doc's compio row stays a reference, not a dependency.

## References

- compio driver docs (Proactor, PushEntry, OpCode) read 2026-12-10.
- docs/comparison.md (verified ecosystem state 2026-12-10).
- Apache Iggy thread-per-core migration post (2026-02-27).
- uring-kit 844cb40 (MioEngine), executor-kit TLS echo (b931075).
