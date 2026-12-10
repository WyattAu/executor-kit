# Comparison, async runtimes adjacent to executor-kit

**Verdict**: the completion-based + thread-per-core + zero-alloc quadrant
is nearly empty as of 2026-12; the estate's substrate already lives there,
and every active competitor either boxes ops per request, carries fork
fragmentation, or is loop-only. Full-fidelity details per source below.

State of the world: facts verified 2026-12-10 against crates.io, project
repos, and dated maintainer statements; crates.io versions re-checked the
same day. Claims outside those sources carry `(unverified)` markers.

## Scope

Compared: the decisions that position a runtime for hot-path services:
IO model (readiness vs completion), scheduling, allocation, platform
coverage, interop gravity. Not compared: language ergonomics, HTTP/DAO
layers, benchmarks (no cross-project apples-to-apples numbers exist that
we verified; performance claims cite the source's own measurements).

## Table 1: Rust runtimes

| Runtime | IO model | Scheduling | IO backends | Per-op cost | File IO | Wasm | Tokio-ecosystem interop | Status (verified 2026-12) |
|---|---|---|---|---|---|---|---|---|
| tokio 1.54.x | readiness | work-stealing M:N + current-thread | epoll/kqueue/IOCP (mio) | resource-registration allocs, not per-op | blocking pool; io_uring **fs-only, unstable**, single mutex-guarded ring (issue #7684 proposes per-worker rings) | no | **is** the ecosystem | active; 1.54.1 (2026-10-21) |
| smol family | readiness | work-stealing (`async-executor`) | epoll/kqueue/IOCP; wasm timers via `wasm-bindgen-futures` | minimal | blocking pool | yes | via `async-compat` (unmaintained since 2026-05) | low momentum; kube-rs maintainer cites 2y-sparse history (2026-08) |
| async-std | readiness | M:N | epoll/kqueue/IOCP | n/a | blocking pool | yes | partial | **discontinued** (RUSTSEC-2025-0052, 2025-08) |
| glommio (canonical) | completion | thread-per-core, 3 rings/executor (main/latency/poll) | io_uring only, Linux ≥ 5.8 | pre-registered DMA buffers | io_uring-native | no | none | crates.io frozen at 0.9.0 (2024-03); DataDog repo abandoned 2025-04 |
| glommio fork (`glommio-ng`) | completion | thread-per-core | io_uring only | DMA buffers | io_uring-native | no | none | active: 0.12.0 (2026-11-24); fork types do not unify with canonical (documented stopgap) |
| monoio 0.2.4 | completion | thread-per-core + Compatible mode (sidecar tokio runtime) | io_uring Linux, mio fallback | slab-allocated ops (no box) | io_uring | no | Compatible mode only | coasting; far behind io_uring API coverage per Iggy eval (2026-02) |
| compio 0.19.2 | completion | thread-per-core | IOCP/io_uring/polling | one heap box per op (documented design choice) | io_uring/IOCP native | core only | none | active; 0.20.0-beta.2 (2026-12-01); driver disaggregated, third-party executors can reuse compio-driver |
| tokio-uring 0.5.0 | completion | thread-per-core | io_uring only | caller-owned buffers | io_uring | no | runs a tokio runtime inside | **stalled**: 0.5.0, no release since 2023 (crates.io, checked 2026-12-10) |
| **executor-kit** (this work) | completion | thread-per-core; one executor per core (vane worker model) | io_uring via uring-kit (registered buffers, packed tokens, loom-checked relay) | slab + pool slots; zero kernel-side heap traffic | roadmap (M1/M2) | core-only lane (M2) | adapter lane (M2, sidecar precedent) | draft v0.1; skeleton green (loopback echo, ADR-0001) |

## Table 2: cross-language frames of reference

| Project | Lang | IO model | Scheduling | IO backends | Notes (verified 2026) |
|---|---|---|---|---|---|
| Go runtime | Go | readiness (integrated netpoller) | preemptive M:N (G-M-P), async preemption since 1.14, growable stacks | epoll/kqueue/IOCP | scheduler is not swappable; third-party work only replaces the net layer; file IO rides blocking-fd helper threads |
| gnet v2.10.0 | Go | readiness, edge-triggered option | multi event-loop + goroutine pool (`ants`); handlers stay goroutines | epoll/kqueue only | io_uring and TLS still on the roadmap; active (v2.9.0 2026-06, v2.10.0 2026-07) |
| evio | Go | readiness | event loops | epoll/kqueue | predecessor of gnet; low activity (unverified this session) |
| Boost.Asio 1.38.2 / Boost 1.92 | C++ | **both**: proactor API over epoll reactor by default; io_uring backend optional | handler-scheduler per `io_context` (C++20 coroutines via `awaitable`) | epoll default; io_uring opt-in (`BOOST_ASIO_HAS_IO_URING`; full switch needs `BOOST_ASIO_DISABLE_EPOLL`); IOCP on Windows | io_uring scaling params (`ring_count`, `ring_size`, `submit_batch_size`, `iowait`) added 2026-07-06; min kernel 5.10; liburing dep; production users report 4+ years on the uring backend (asio #401) |
| Seastar (ScyllaDB) | C++ | completion-flavored reactor with speculative fast path (except new backend) | shared-nothing thread-per-core shards, futures (not coroutines) | linux-aio (ScyllaDB prod default), epoll, io_uring, **asymmetric_io_uring** (merged 2026-06-09) | asymmetric backend offloads I/O to dedicated worker cores (`IORING_SETUP_ATTACH_WQ`, NUMA/SMT-aware): +15% RPC throughput at 1 shard, reclaims app cores under compute-heavy mixes, **no gain** for pure I/O-bound loads (ScyllaDB bench, 2026-07-22) |
| libuv | C | readiness | loop + thread pool | epoll/kqueue/IOCP | Node.js substrate; callback model; file IO via pool |
| folly | C++ | readiness (`EventBase`) | futures + executors | epoll (+IOCP) | broad toolbox; details unverified this session |
| libxev | Zig | **proactor** (completion) | event loop only, no task scheduler (callbacks/completions) | io_uring (Linux ≥ 5.1), epoll (Android, io_uring seccomp-blocked), kqueue, IOCP (landing), WASI (regressed) | **zero runtime allocations** (caller-allocated completions); C API; powers Ghostty/zml; active (PRs 2026-11) |
| Netty | Java | readiness | event-loop-per-core over JVM threads | epoll/kqueue/IOCP | the C++-style lane on the JVM (unverified details this session) |
| JDK virtual threads (Loom) | Java | readiness (NIO underneath) | carrier threads + continuation parking, scheduler in-JDK | epoll/kqueue/IOCP via NIO | JDK 21+; same gravity lesson as Go: the scheduler had to land in the platform, not beside it |
| Erlang/BEAM | Erlang | ports/scheduler-integrated | preemptive per-core schedulers, process mailboxes | n/a | the actor paradigm executor-kit's sibling actor-kit transplants to Rust |

## Takeaways for executor-kit

The quadrant completion + thread-per-core + zero-alloc-per-op is thin:
compio boxes ops by documented decision, glommio carries fork-type
fragmentation, Seastar's zero-alloc story is C++ and its asymmetric
backend shifts I/O to worker cores, and libxev proves the design in Zig
but ships no task scheduler. uring-kit's registered-buffer pool +
loom-checked relay already implement the design compio declined, which
is the wedge ADR-0001 selects.

Interop gravity is structural, not accidental. hyper/axum hard-depend on
tokio; Go cannot swap its scheduler at all; Java needed Loom inside the
JDK. Everywhere, the "compatible with everything" claim resolves to an
adapter beside the incumbent, so executor-kit's M2 sidecar adapter is
the compatibility story, and API replication is explicitly out of scope.

Two teachable comparisons for the roadmap: Boost.Asio's 2026-07
`ring_count` work and tokio issue #7684 both attack the same bottleneck,
one shared ring under many threads, which executor-kit sidesteps by
construction (per-core engines own per-core rings; multi-core means N
executors, not shared rings). And Seastar's asymmetric-backend
measurements say I/O-offload cores pay off for compute-heavy mixes, not
I/O-bound ones, relevant when wiring vane (I/O-bound proxy): keep I/O
submission on application cores.

## Sources

- crates.io index queries, 2026-12-10: tokio-uring 0.5.0, monoio 0.2.4,
  glommio 0.9.0, glommio-ng 0.12.0, compio 0.20.0-beta.2, uring-kit 0.1.6
- RUSTSEC-2025-0052 (async-std discontinued, 2025-08-27)
- github.com/boostorg/asio commits d299f2b0/ff5a0a5f/85b1b241 (2026-07-06)
  and history.qbk (Asio 1.38.2 / Boost 1.92); chriskohlhoff/asio #401
  (production-uring report, 2026-02-28)
- scylladb/seastar PR #3297 (merged 2026-06-09), PR #3405 (NUMA/SMT),
  ScyllaDB blog "Offloading I/O to Dedicated Cores" (2026-07-22);
  seastar issue #3844 (ScyllaDB prod runs linux-aio, io_uring default-off)
- github.com/mitchellh/libxev README + PR tracker (2026-11); finds.dev
  review (2026-06)
- github.com/panjf2000/gnet v2.10.0 release (2026-07-03) + roadmap
- Apache Iggy "thread-per-core io_uring migration" (2026-02-27):
  monoio/glommio/compio evaluation; compio per-op box rationale
- glommio handover: DataDog/glommio#707 (2026-03..2026-06); fork releases
  0.11.0 (2026-10-24), 0.12.0 (2026-11-24); glommio-ng README
  (fork-unification caveat)
- tokio: 1.54.1 release (2026-10-21), io_uring fs issue #7266 /
  #7684 (per-worker rings), TokioConf 2026 talk
- kube-rs #1662 (2024-12..2026-08): smol momentum + compat-layer
  maintenance status
