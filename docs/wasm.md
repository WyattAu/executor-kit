# wasm compatibility matrix

**Verdict**: wasm support is a *property of the executor core and the
protocol crates*, not of the runtime lane. `exec-core`, `http-kit`,
`sql-kit` and `mcp-kit-core` compile for `wasm32-unknown-unknown` today;
`exec-driver` is excluded by declaration; `exec-tls` does not build for
browser wasm (crypto-provider dependency); `exec-compat` compiles but is
not meaningful there.

Verified 2026-12-11 with `cargo check --target wasm32-unknown-unknown`
against the current trees (WASI not verified: target not installed).

| Crate | Repo | wasm32-unknown-unknown | Usable there? | Why |
|---|---|---|---|---|
| exec-core | executor-kit | builds (CI job `wasm-core`) | yes, executor-only | no IO; parking and threads are target-gated away (idle yields to the host); timers unsupported (`Instant` does not exist on that target) |
| exec-driver | executor-kit | does not build (10 errors) | no, by declaration | io_uring is Linux-only; the crate is Linux by design |
| exec-tls | executor-kit | does not build | no, today | rustls pulls `getrandom`/ring, which need the `js` feature (or a wasm-capable provider) on this target |
| exec-compat | executor-kit | builds | no | tokio's runtime has no meaningful wasm behavior (no threads, no reactor); the crate exists to host tokio *on native* |
| exec-macros | executor-kit | n/a (proc macro) | yes, indirectly | runs on the host at compile time; its output supports whatever `exec_core` supports |
| http-kit | http-kit | builds | yes, fully | zero dependencies, no IO: parsing, responses and routing are plain data |
| sql-kit | sql-kit | builds | partly | codec and SCRAM are fully usable; `Pool` needs threads (Condvar wait unsupported in the browser) |
| mcp-kit-core | mcp-kit-core | builds | yes via `serve_with` | the transport is caller-provided (`BufRead`/`Write`); `serve` (process stdio) is WASI-only in practice |

## Reaching WASI (wasm32-wasip1)

WASI has a clock and stdio but no threads by default. That makes it the
natural wasm target for `exec-core` (its wasm idle path already yields
instead of parking), for `sql-kit`'s codec and for `mcp-kit-core`'s
`serve_with`. Not yet verified here (target not installed); the first
WASI run should be a CI leg, not a claim.

## Gaps and their fixes

1. exec-core timers on wasm: `Instant` only exists on WASI, so a
   `cfg(target_os = "wasi")` timer path is possible; browser wasm needs a
   host clock (`js_sys::Date`), which we deliberately do not depend on.
2. exec-tls on browser wasm: needs a wasm-capable rustls provider (or the
   `js` getrandom feature for wasip1-style targets). Not planned until a
   consumer exists; browsers terminate TLS in the platform anyway.
3. sql-kit pool on wasm: a single-threaded pool variant (`RefCell`
   based) is the clean fix if a wasm consumer appears.
