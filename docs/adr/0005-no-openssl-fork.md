# ADR-0005: no OpenSSL fork for wasm; rustls (or platform TLS) there

- **Status**: accepted (2026-12-12)
- **Area**: platforms / crypto
- **Deciders**: estate owner, executor-kit session

## Context

The question: fork an OpenSSL library to allow wasm. Facts that frame it:

- OpenSSL is a C library with per-platform assembly, its own build
  system, entropy sourcing (`/dev/urandom`, getrandom), thread-local
  state and filesystem assumptions. wasm32-unknown-unknown has none of
  those natively (no threads, no clock, no fds, no OS entropy without a
  JS shim).
- Upstream OpenSSL does not target wasm. Ports exist historically via
  Emscripten (wasm32-unknown-emscripten) and community WASI efforts,
  but there is no maintained first-class target.
- The estate's wasm TLS lane already works without it: exec-tls over
  rustls with the pure-Rust `rustls-pure` provider builds for
  wasm32-unknown-unknown (ADR-0004, verified in CI).
- OpenSSL stays where a dependency forces it, on native targets
  (open-source projects such as openssl-sys consumers).

## Options

1. **Fork OpenSSL for wasm.** Rejected. A fork means owning a
   security-critical C codebase forever: assembly ports, provider
   plumbing, entropy shims, upstream merges for every CVE. The estate
   would become the maintainer of a TLS stack, which is exactly what
   ADR-0004 refuses in the pure-Rust direction too.
2. **Keep OpenSSL native-only; rustls on wasm.** Selected. It is
   already implemented and verified: target-split provider in exec-tls
   (ring native, rustls-pure wasm, pki-types web clock).
3. **Platform TLS on wasm.** For browsers, TLS is the platform's job
   (fetch/WebSocket); for WASI, TLS proposals (`wasi:tls`) are the
   forward path. Used where the platform provides TLS instead of
   bundling crypto.

## Decision

Do not fork OpenSSL for wasm. The wasm TLS lane is rustls with a
pure-Rust provider (option 2), and platform TLS where the platform owns
it (option 3). Crates that hard-depend on openssl-sys are native-only and
must gate themselves out of wasm builds (as exec-driver's uring module
does); wasm consumers get rustls-based equivalents.

## Consequences

- No new C codebase to maintain; wasm builds stay dependency-light.
- OpenSSL-specific APIs are unavailable on wasm; that is a documented
  platform limit, not technical debt.
- If a real consumer needs an OpenSSL-only feature on wasm, the first
  step is an RFC-level request with a rustls equivalent, not a fork.

## References

- ADR-0004 (wasm lane: file IO on WASI, pure-Rust TLS provider).
- rustls 0.23 target configuration, rustls-pki-types `web` feature.
- OpenSSL's own build/architecture requirements (upstream docs).
