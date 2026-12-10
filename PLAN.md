# PLAN — executor-kit milestone ledger

Append-only ledger; re-read after compaction or session restart.
Status: `todo` / `doing` / `done` / `blocked`.

| ID | Milestone | Status | Evidence / notes |
|---|---|---|---|
| M0 | Scaffold + core executor + uring loopback | **doing** | repo scaffolded; exec-core tests 3/3 green |
| M0.1 | close-path EBADF fix + echo green | **doing** | ROOT CAUSE FOUND: `Connected::close(self)` moved fields but dropped `self` at method end → `Drop` fired a SECOND fire-and-forget close; first close retired the fd, second CQE = EBADF. Fixed with `closing` flag; test rerun pending |
| M0.2 | fmt + clippy + commit + push + estate.yml registration | **doing** | pushed to github.com/WyattAu/executor-kit (19fe401, root 32b3ce2); estate.yml pushed c54ac7f; GitHub CI tier-a running; hosting01 verification offloaded (local box saturated by unrelated miri/dbc jobs) |
| M1 | Lifecycle hardening | todo | real cancellation (cancelled-op retention until CQE), chunked small-buffer reads, timer wheel, spawn-local (non-Send) futures |
| M2 | Ecosystem seams | todo | tokio sidecar compat adapter; wasm lane for exec-core (`wasm-bindgen-futures` target check in CI); compio-driver backstop evaluation behind `Driver` |
| M3 | Zero-alloc tasks | todo | intrusive run queues + raw wakers (unsafe module, uring-kit lint posture), loom model-check, bench-gated vs M0 numbers |
| M4 | Consumers | todo | migrate vane worker model + uring-http-kit onto the executor; crates.io publish gates (deny/audit/semver/SBOM) |

## Session log

- 2026-12-10 (session 1): scaffold complete; ADR-0001 accepted; core
  executor green (spawn/yield/block_on/remote-wake/condvar park).
- 2026-12-10 (session 1): close-EBADF root-caused via CQE dump
  (op=Close gen=0 Ok(0) + op=Close gen=1 Err(EBADF)): two close SQEs —
  `close(self)` copied fields but the `Connected` self dropped at method
  end, firing Drop's fire-and-forget close in parallel with the `Close`
  future. Fix: `closing` flag on `Connected`; Drop yields to the Close
  future. Regression covered by R-M0-4/R-M0-6.

## Resume block

Next action: confirm workspace tests green (background run), then M0.2:
cargo fmt + clippy -D warnings, commit, `gh repo create WyattAu/executor-kit
--source . --push`, push engineering-standards estate.yml, run
estate-audit if available.
