# ARCHITECTURE — executor-kit

## Why

The estate runs hot-path services (vane edge proxy, uring-http-kit) on
completion-driven io_uring engines, and a std-based actor runtime
(actor-kit), while its portable libraries (pipe-kit, breaker, eventbus)
stay runtime-agnostic. What was missing is the **executor layer**: the
task/waker/scheduler half that turns the uring-kit substrate (ring,
registered buffers, token dispatch) into a runtime a service can
`block_on`.

In 2026 the io_uring-runtime field is thin: async-std is discontinued
(RUSTSEC-2025-0052), glommio was abandoned by DataDog and only revived as
a community fork, monoio coasts, and compio — the active contender —
allocates one heap box per I/O op by documented design decision. The
estate substrate already avoids exactly that cost (registered buffer
pools, packed token routing, loom-checked SPSC relay). ADR-0001 records
the decision to build the missing layer on our substrate instead of
adopting compio wholesale.

## Layering

```
┌──────────────────────────────────────────────────────────┐
│ consumers: vane worker model, uring-http-kit, new services│
├──────────────────────────────────────────────────────────┤
│ exec-core: task scheduler, wakers, remote spawn,         │
│   block_on, Driver seam (trait Driver: poll_once)        │
│   no IO · no unsafe · platform-neutral (wasm-ready)      │
├──────────────────────────────────────────────────────────┤
│ exec-driver: DriverHandle op API (connect/read/write/    │
│   close) → completion slab keyed by uring-kit token      │
├──────────────────────────────────────────────────────────┤
│ uring-kit (L1 substrate): ring lifecycle, registered     │
│   buffers, SQE construction, CQE dispatch, splice        │
├──────────────────────────────────────────────────────────┤
│ Linux kernel io_uring                                    │
└──────────────────────────────────────────────────────────┘
```

Dependency direction is strictly downward. `exec-core` defines the
`Driver` seam; drivers implement it. The executor's idle loop ticks the
driver (`IDLE_TICK`); kernel completions wake futures through the same
ready-queue path as task wakes — one wake discipline everywhere.

## The completion slab

Every in-flight op occupies a slab entry indexed by the uring-kit
token's generation field (24 bits → ~16M outstanding ops). The entry
holds:

- the reserved registered-buffer slot (kernel owns the buffer until CQE),
- the future's waker,
- the completion result.

Transitions: submit → in-flight → (CQE: result stored, waker woken) →
future picks up result → entry freed, slot released. A future dropped
while in-flight orphans its entry: no waker, so the CQE path frees it —
**release happens only when the kernel has let go of the buffer**, never
at drop time (that is the one invariant vane taught us the hard way;
see uring-kit's write-resume contract).

## Deliberate v0.1 trade-offs

- `Arc<Task>` + mutex-guarded future: one allocation per task, correct
  first. The zero-alloc intrusive design (vane-style, unsafe + loom) is
  M3 and gated on benches.
- All futures `Send`: enables cross-thread `Handle::spawn` with one task
  type. Owned-local futures (monoio `LocalOwn` style) are M2.
- Idle = ticked `poll_once` (10 ms): kernel blocking does the real
  sleeping; the tick bounds wake latency without a separate eventfd.
- wasm lane: exec-core compiles for `wasm32-unknown-unknown` (CI-checked);
  parking and threads are target-gated away (yield-to-host idle), and
  timers are unsupported there (`Instant` does not exist on that target).
  The io_uring driver is Linux-only by declaration and excluded.
