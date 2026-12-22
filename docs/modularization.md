# Modularization: what repeats and what to split

**Verdict**: two real splits are worth doing, both driven by the IO-lane
rules (engineering-standards `docs/io-lanes.md`): the **engine contract**
and the **op futures**. Everything else that looks repetitive is
configuration (rustflags, test-runner pins), which belongs in the
standards doc and CI, not in a crate.

## What actually repeats (evidence, 2026-12-13)

| Pattern | Where it repeats | Verdict |
|---|---|---|
| Engine contract (trait, Token, BufferPool, Poll/Cqe) locked inside uring-kit, a Linux FFI crate | uring-kit owns it; exec-driver must route around uring-kit on wasm (its wasm module exists only for that) | **split** |
| Op futures (Connect, ReadOwned, WriteAll, Close, Accept, FileRead/FileWrite) written against the contract | exec-driver's native module; the wasm lane cannot reuse them | **split** |
| getrandom wasm backend (`wasm_js` + `--cfg getrandom_backend`) | retry-backoff, ws-kit, future crates | config: document once (done), no crate can set rustflags |
| wasm test harness pin (`wasm-bindgen-test = 0.3.80`, runner env, CLI version) | exec-core, exec-tls, ws-kit, http-kit | config: belongs to the rust-kit wasm leg |
| loom target-gating | exec-core, ds-kit, pipe-kit | one-line manifest rule; no crate |
| Completion slab (waker/result/slot per op) | exec-driver once | already single |

## Proposed structure

```
engine-core (neutral, no IO, no unsafe needed beyond nothing)
  Engine trait, Poll, Cqe, Token, BufferPool, IoVec
      ^                    ^
      |                    |
  uring-kit            exec-ops
  UringEngine          op futures generic over Engine
  MioEngine                  ^
      ^                      |
  exec-driver  native = uring-kit + exec-ops
               wasm   = WasiEngine (std::fs) + exec-ops
```

The win is not tidiness: it is that the wasm file engine becomes a real
`Engine` (`WasiEngine` over `std::fs` seek+read), so it is **natively
testable on Linux** and the File futures have one implementation for
three engines (uring, mio, WASI).

## Progress

- Step 1: done (`estate-engine-core` 0.1.0 on crates.io).
- Step 2: done (uring-kit consumes it, 0.2.x now 0.2.7; executor-kit on
  0.2). Two production consumers run on the substrate: vane (PR #3) and
  uring-http-kit (13/13 tests).
- Step 3: first slice done: `exec-ops` holds the `OpContext` contract and
  the `FileRead`/`FileWrite` futures; `UringDriver` and the portable
  `FileEngine` both implement `OpContext`, and the same futures run over
  both, natively and on WASI.
- Step 3b (socket ops): **deferred by decision**. The socket futures
  already run over every engine through `UringDriver` (`Box<dyn Engine>`:
  io_uring and mio alike), and no second consumer exists for them
  outside exec-driver. Moving them now would be churn without the
  one-implementation-many-consumers payoff; the split happens when a
  second socket engine context appears.
- Step 4: `WasiEngine` is realized as the portable `FileEngine` (table
  handles over std::fs) plus the shared futures; it is natively testable
  and WASI-tested on wasmtime.

## Migration steps

1. New repo `engine-core` (L0 leaf): move `Engine`, `Poll`, `Cqe`,
   `Token`, `BufferPool` from uring-kit. Replace `libc::iovec` with an
   estate `IoVec` type (RawFd is std and exists on wasm).
2. uring-kit 0.2: depends on `engine-core`, keeps `UringEngine` +
   `MioEngine` (its FFI posture is unchanged).
3. executor-kit: extract `exec-ops` from exec-driver's native futures
   (they only touch `Engine` + the slab); exec-driver keeps the adapters.
4. exec-driver wasm: implement `WasiEngine` over `std::fs`; delete the
   one-off `WasiFile` futures in favor of exec-ops.
5. Re-run the vane stage-2 spike: its KitAdapter becomes unnecessary.

Progress (2026-12-13): step 1 done: `engine-core` exists (package
`estate-engine-core`, lib `engine_core`, on crates.io 0.1.0) with the
contract, `IoVec` as the neutral vector (repr(C),
size-asserted against libc::iovec) and a descriptor type that also
compiles on browser wasm. Step 2 is done: uring-kit 0.2.0 is published consuming
`estate-engine-core`, and executor-kit builds against it (28 test
binaries green).

Risk: step 1 is a breaking change to uring-kit's public API (0.2.0), and
three repos move at once. Do it in one coordinated batch with the
existing tests as the net (uring-kit 43+8, executor-kit 27 suites, vane
echo suite).

## What NOT to modularize

- The executor itself (exec-core is already small and split by concern).
- A `wasm-support` crate: rustflags and runner pins cannot be delivered
  by a library; the standards doc plus CI is the correct home.
- The protocol crates into more layers: http-kit, sql-kit and redis-kit
  are already codec/connection/pool triads.
