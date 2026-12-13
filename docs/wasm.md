# wasm compatibility matrix

**Verdict**: every crate in the runtime workspace builds for both
`wasm32-unknown-unknown` (browser) and `wasm32-wasip1` (WASI) as of
2026-12-11. "Builds" is not "usable": usability per crate is stated
below, and only the protocol crates are fully usable in a browser.

Verified with `cargo check --target {wasm32-unknown-unknown,
wasm32-wasip1}` on the current trees; native suites stay the runtime
proof.

| Crate | Repo | Browser wasm | WASI | Usable there? | Why |
|---|---|---|---|---|---|
| exec-core | executor-kit | builds (CI) + runtime-tested on Node | builds (CI) + runtime-tested on wasmtime | yes, executor-only | no IO; parking and threads are target-gated away (idle yields to the host); timers on browser wasm need the `wasm-clock` feature (web-time); the idle path then polls instead of parking. tests/wasm.rs runs 5 tests on Node (spawn/yield/block_on, inline blocking, Notify, metrics) |
| exec-driver | executor-kit | builds (CI) | builds (CI) + runtime-tested on wasmtime | file IO on WASI only | split: native io_uring module vs wasm module; browser wasm has no fds and WASI preview1 has no connect/bind, so the wasm lane is `WasiFile` (stable seek + read/write) and no sockets |
| exec-tls | executor-kit | builds (CI) + runtime-tested on Node | builds (CI) + runtime-tested on wasmtime | yes, with the pure-Rust provider | ring is native-only (`cfg(not(wasm))`); `install_wasm_provider` (`rustls-pure`) completes a real handshake + echo under both Node (feature `wasm-js` for JS entropy) and wasmtime (feature `wasm-provider`, WASI entropy) |
| exec-compat | executor-kit | builds (CI) | builds (CI) | no | tokio's runtime has no meaningful wasm behavior; the crate hosts tokio *on native* |
| exec-macros | executor-kit | n/a (proc macro) | n/a | yes, indirectly | runs on the host at compile time; output supports whatever `exec_core` supports |
| http-kit | http-kit | builds (CI) | builds | yes, fully | zero dependencies, no IO: parsing, responses and routing are plain data |
| sql-kit | sql-kit | builds (CI) | builds | partly | codec and SCRAM are fully usable; `Pool` needs threads (Condvar wait unsupported in the browser) |
| mcp-kit-core | mcp-kit-core | builds | builds | yes via `serve_with` | transport is caller-provided (`BufRead`/`Write`); `serve` (process stdio) is WASI-only in practice |

## What the crate authors did about it

- `exec-tls`: the rustls dependency is split by target. The base crate takes
  no provider feature; ring is enabled only for non-wasm targets; browser
  wasm gains `rustls-pki-types/web` (web-time) for `UnixTime::now`. The
  consumer chooses the wasm provider at runtime.
- `exec-core`: `park`/threads are compiled out on wasm (yield-to-host idle);
  the blocking pool runs work inline; the timer wheel stays native.
- `exec-driver`: the uring substrate is a non-wasm target dependency; the
  wasm build ships the WASI file lane instead (no sockets to fake).
- `http-kit`, `sql-kit`, `mcp-kit-core`: no changes were needed; they were
  already wasm-clean (zero or minimal dependencies).

## Remaining gaps and their fixes

1. exec-core timers: browser wasm via the `wasm-clock` feature (runtime-
   tested on Node, 6 tests); WASI has `Instant` natively but its idle path
   is conservative until a WASI timer test exists.
2. sql-kit pool on wasm: a single-threaded pool variant (`RefCell`) is the
   clean fix if a wasm consumer appears.
3. Every wasm row with a runtime is now runtime-tested: exec-core and
   exec-tls under Node (browser wasm) and under wasmtime (WASI), and
   exec-driver's portable file engine under wasmtime (with a preopened
   /tmp). CI installs a pinned wasmtime release.

## The platform gate: how it opens

The gate is network IO on wasm. Three independent openings, in order of
reach:

1. **wasm32-wasip2 (component model, wasi:sockets + wasi:http).** Rust
   ships the target; the missing piece is std exposing sockets there
   (tokio already supports wasip2 networking under `tokio_unstable`, and
   sqlx has wasip2 work in flight, per the 2026 research). When std
   exposes `TcpStream`, exec-driver gains a wasip2 module: a thin
   adapter like the WASI file lane, plugged into the existing `Driver`
   seam. Nothing in our architecture changes; the `Transport` traits in
   sql-kit and redis-kit already isolate the edge.
2. **wasi:http / browser fetch (HTTP without sockets).** HTTP clients do
   not need raw sockets: the browser fetch API and WASI p2's
   `wasi:http/outgoing-handler` both provide request/response. reqwest
   already switches to fetch on wasm; an estate `http-client` adapter
   (http-kit request types -> fetch / wasi:http) would cover the
   network-bound MCP kits without waiting for sockets.
3. **JS interop (browser WebSocket / WebTransport).** Already used:
   ws-kit's wasm transport and reqwest-wasm.

Concrete de-risking steps available now:
- add a `wasm32-wasip2` check leg (compile-only) to the wasm CI job;
- keep `Transport`/`Driver` as the only edges to change (they are);
- add the wasip2 driver module as a stub returning `Unsupported` until
  std sockets land, so the code path exists and is testable.

What never opens: thread-bound and process-bound workloads (spawn,
signals, fork); the executor's wasm lane already avoids them.
