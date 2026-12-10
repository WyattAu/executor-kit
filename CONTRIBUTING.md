# Contributing to executor-kit

The single contract is `AGENTS.md` (repo) under the estate contract
(`WyattAu/engineering-standards`). Quick orientation:

1. **Validation ladder** (local, before any push):
   `cargo fmt --check` → `cargo clippy --workspace --all-targets -- -D warnings`
   → `cargo test --workspace` → `cargo bench -- --test` (smoke).
2. **Lints are the contract**: Tier A (concurrency primitive). `unsafe`
   is forbidden in both crates; `expect` allowed only with a documented
   invariant at the site; no `unwrap`/`panic`/`indexing_slicing` anywhere
   (tests included).
3. **Buffer lifecycle invariant**: registered-buffer slots are released
   only after the op's CQE is consumed. If your change releases earlier,
   you corrupt the pool under in-flight ops.
4. **Docs**: user-facing changes update README + CHANGELOG; behavior
   contracts land in REQUIREMENTS.md with a test; decisions get an ADR
   (`docs/adr/`, Nygard format).
5. **CI mirrors scripts**: the rust-kit workflow (tier a) is the only
   gate; nothing CI-only. Tests are named after the requirement they
   guard (R-M0-1 … see REQUIREMENTS.md).

PRs: small, one concern, history stays linear via the merge queue
(trunk discipline, OMNI-CORE 11g).
