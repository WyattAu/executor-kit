# Releasing executor-kit

The release lane is tag-triggered (`.github/workflows/release.yml`) and
mirrors `scripts/publish.sh` (scripts are canonical; CI is a mirror).

## Preconditions (all must be green on main)

1. `cargo deny check` and `cargo audit` clean.
2. `cargo test --workspace --all-features` green.
3. Workspace version bumped (`[workspace.package]` is per-crate versions;
   bump every crate in `scripts/publish.sh`'s CRATES list).

## Procedure

1. Tag: `git tag v0.1.0 && git push origin v0.1.0`.
2. The workflow: harden-runner (egress audit) → checkout → tag/version
   consistency check → deny + audit → CycloneDX SBOM → provenance
   attestation → `scripts/publish.sh --execute` when the
   `CARGO_REGISTRY_TOKEN` secret is armed (publishers stay unarmed by
   default: the step skips, never fails).
3. `scripts/publish.sh` without `--execute` is a dry-run; it needs the
   dependency crates to already exist on crates.io (workspace path deps
   carry versions), so it is meaningful from the second release onward.

## First-publish caveat

`exec-driver` depends on `uring-kit` from crates.io; `feat/file-io` and the
`mio` hookup merge only after the next uring-kit release. Publish order is
dependency order: exec-macros, exec-core, exec-tls, exec-driver,
exec-compat (30 s index-propagation sleep between publishes).
