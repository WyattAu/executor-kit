# ADR-0006: owned-local tasks (spawn_local) for wasm-native async

- **Status**: proposed (2026-12-15)
- **Area**: concurrency
- **Deciders**: estate owner, executor-kit session

## Context

The estate wasm sweep found one recurring structural blocker that no
manifest gate can fix: browser fetch futures (`reqwest`-wasm,
`fetch-kit`) are `!Send` because they close over `Rc<RefCell<..>>` JS
objects. `exec-core` tasks require `Send` futures, so such code can
run in `block_on` but not be spawned as a task.

`Waker` is `Send + Sync` by contract, so an `Rc`-based waker is
impossible without unsafe raw-waker construction. This is the same wall
tokio solved with `LocalSet`.

## Decision (proposed)

Add `spawn_local` to exec-core: tasks whose *future* is `!Send`, polled
only on the executor's owning thread, woken safely from any thread.

### Design

- `LocalTask` mirrors the existing `Task`: `UnsafeCell<Option<LocalFuture>>`,
  a 2-bit state (`NOTIFIED`/`RUNNING`), an intrusive `next` link, and
  `Arc<Shared>`.
- `LocalFuture = Pin<Box<dyn Future<Output = ()>>>` (no `Send` bound).
- The ready queue stays the lock-free MPSC already in use: foreign
  threads may push a local task when waking it; only the owning thread
  pops and runs.
- The executor that owns local tasks carries `PhantomData<Rc<()>>`, so it
  can never be moved to another thread: the !Send future stays on its
  origin thread.
- `spawn_local` is a method on that executor (not on `Handle`): only the
  owning thread can create and queue local work.
- Run protocol is unchanged (`begin_run`/`end_run`, loom-checked).

### Safety argument (to be audited at implementation)

`unsafe impl Send for LocalTask` and `unsafe impl Sync for LocalTask`:
the future is touched only by the thread that wins `RUNNING`, and local
tasks are only popped by the owning executor (guaranteed by the
`PhantomData<Rc<()>>` marker); other threads only perform atomic state
transitions and queue pushes. The loom model gets a third thread
(foreign waker) and the invariant "never two polls, never a lost wake".

## Alternatives

1. Make fetch-kit non-Send-free by restructuring (blocking style or
   channels). Rejected: it fights the platform API and every consumer.
2. Require wasm-bindgen-futures' local executor alongside exec-core.
   Rejected: two executors in one thread with unclear wake ownership.
3. Keep `block_on`-only for wasm-native futures. Rejected: it rules out
   the whole ecosystem class (concurrent requests in a browser service).

## Consequences

- exec-core grows one audited unsafe type (the existing posture: one
  module, SAFETY per block, loom before merge).
- `fetch-kit`, `alloy-provider`-style wasm clients and `reqwest`-wasm
  users become spawnable on wasm.
- Native users are unaffected (the API is additive; the local executor
  variant is opt-in).

## Implementation plan

1. Loom model for the three-thread protocol (owner + foreign waker +
   owner re-poll).
2. `LocalTask` + `spawn_local` + `PhantomData<Rc<()>>` executor variant.
3. wasm-bindgen-test on Node for a `!Send` future roundtrip.
4. Then re-run the fetch-kit wasm check as the consumer proof.
