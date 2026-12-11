# ADR-0004: wasm lane, file IO on WASI, pure-Rust TLS provider, no socket driver

- **Status**: accepted (2026-12-11)
- **Area**: concurrency / platforms
- **Deciders**: estate owner, executor-kit session

## Context

The request was to make every crate wasm compatible, including
exec-driver. Facts verified by experiment:

- Browser wasm has no file descriptors at all; WASI preview1 has fds but
  std exposes no `connect`/`bind`. A readiness or uring "socket driver"
  on wasm would have nothing to drive.
- `ring` (rustls's native provider) has no `wasm32-unknown-unknown`
  support. A pure-Rust provider (`rustls-pure` 0.15, TLS 1.3) compiles
  together with rustls, `rustls-pki-types/web` and
  `getrandom/wasm_js` for that target (verified).
- WASI file calls are synchronous; `std::os::wasi::fs::FileExt` is still
  unstable, so positional IO on stable means `seek` + `read`/`write`.

## Decision

1. exec-driver splits by target: the native module keeps the io_uring
   driver; the wasm module ships `WasiFile` (open/create/read_at/
   write_at as first-poll futures) and no socket API. `uring-kit` is a
   non-wasm target dependency.
2. exec-tls stays provider-neutral. ring is enabled only off wasm;
   browser wasm gets `rustls-pki-types/web`; the optional
   `wasm-provider` feature installs `rustls-pure` (TLS 1.3) via
   `install_wasm_provider`.
3. We do not write a TLS implementation from estate pieces. rustls owns
   the record layer and handshake state machine; estate crypto kits
   contribute primitives only if a provider needs one.

## Consequences

- Every workspace crate builds for `wasm32-unknown-unknown` and
  `wasm32-wasip1`; CI checks both.
- wasm consumers get: executor (exec-core), protocols (http-kit,
  sql-kit, mcp-kit-core), TLS with a pure provider (exec-tls), file IO on
  WASI (exec-driver). Not: kernel sockets, tokio sidecar, timers on
  browser wasm.
- Runtime testing of the wasm lane needs a wasm runner in CI; until then
  wasm support is build-verified only, stated as such in docs/wasm.md.
