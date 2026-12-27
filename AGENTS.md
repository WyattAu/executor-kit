# AGENTS.md — executor-kit

<!-- gen-agents-md v1 managed: begin (regenerate with scripts/gen-agents-md.py) -->
Generated 2026-12-10 from engineering-standards/estate.yml.

**What this is**: estate async runtime lane (completion-first executor).

| Registry | |
|---|---|
| area | conc |
| status | draft |
| crates.io | unpublished (M4 gate) |
| site | — |
| docs tier | k |

**Canon**: validation ladder and invariants live in engineering-standards/
AGENTS.md; fleet rules in ~/.config/opencode/instructions/; key pattern
in the estate-keys skill. Dogfood before writing: `gh search code --owner WyattAu`.
<!-- gen-agents-md v1 managed: end -->

<!-- hand-authored: preserved on regeneration -->
## Hard rules

- `exec-core` forbids `unsafe` outright; `exec-driver` stays pure safe
  code over uring-kit's `Engine` trait. The FFI boundary lives ONLY in
  uring-kit — do not push unsafe upward.
- Registered-buffer slots are released only after the op's CQE is
  consumed (kernel owns the buffer in flight). Freeing a slot at
  future-drop time corrupts the pool — this is the invariant vane's
  write-resume contract exists for.
- Dependency direction is downward only: exec-core must never depend on
  exec-driver or uring-kit.

## Known traps

- `Arc<Mutex<Concrete>>` does NOT coerce through `Arc::clone` into
  `Arc<Mutex<dyn Driver>>` — bind the concrete Arc first, then coerce at
  a typed binding (see `DriverHandle::driver`).
- `Arc<Self>`-receiver methods (`self: &Arc<Self>`) resolve `Self`
  through the deref chain: called on `Arc<Mutex<UringDriver>>` sugar,
  `Self` silently becomes `Mutex<UringDriver>`. Use the `DriverHandle`
  newtype for op entry points instead.
- Cargo lints apply to test targets too: no `unwrap` in tests, use
  `expect` with a documented reason.
- `Notify` is single-slot per clone: one `Notify` per waiter, or a later
  registration clobbers the earlier waker.
<!-- end hand-authored -->

## Where the truth lives

| Concern | File |
|---|---|
| Behavior requirements | `REQUIREMENTS.md` |
| Architecture map | `ARCHITECTURE.md` |
| Roadmap and current plan | `PLAN.md` |
| Architecture decision records | `docs/adr/` |
| WASM lane contract | `docs/wasm-estate.md` |
| Crate manifest | `Cargo.toml` |
| Workspace crates | `crates/` |
