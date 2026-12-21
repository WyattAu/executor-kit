# wasm portability across the estate

**Verdict**: most of the estate is portable at the edges. Four dependency
classes need adaptation (provider, transport, clock, entropy), one is
impossible by nature (kernel IO), and two are not worth porting (C crypto
forks, runtime internals). "Porting" almost never means rewriting a
library: it means making its edges target-selectable.

Inventory verified 2026-12-12 by grepping every `Cargo.toml` under
`~/dev/src/github.com/WyattAu` (261 repos with a manifest, build dirs
excluded), counting repos per dependency class.

## Inventory

| Dependency | Repos | wasm class |
|---|---|---|
| tokio | 116 | threads/parking runtime |
| axum | 56 | socket-bound server (protocol itself portable) |
| rustls | 34 | crypto provider |
| getrandom | 30 | entropy |
| rusqlite | 30 | C-backed data lib |
| sqlx | 25 | socket-bound client (codec portable) |
| ring | 24 | crypto provider with asm |
| hyper | 15 | socket-bound server |
| io-uring | 8 | kernel IO |
| openssl | 4 | C crypto |
| mio | 4 | kernel IO (readiness) |

## Classes and what to do

| Class | Can we port it? | How |
|---|---|---|
| Kernel IO (io-uring, mio) | No: wasm has no fds | Adapt at the edge: WASI file IO, WASI p2 sockets when std exposes them (exec-driver already splits native/wasm) |
| Crypto provider (ring, openssl) | Not by porting the C | Swap the provider: exec-tls target-splits rustls (ring native, rustls-pure on wasm); ADR-0005 refuses an OpenSSL fork |
| Threads/parking (tokio, thread pools) | Not as-is | Executor lane: exec-core compiles and runs for wasm (yield-to-host idle, inline blocking); exec-compat hosts tokio natively only |
| Clock (`Instant`) | Yes, trivial | web-time (`rustls-pki-types/web`, already wired) or the WASI clock |
| Entropy (getrandom) | Yes, feature flag | `wasm_js` on browser wasm; WASI provides randomness |
| Socket-bound clients (sqlx, hyper, axum) | Partly | The codec/protocol crates are portable (sql-kit, http-kit); the transport must become fetch/WebSocket on browser wasm |
| C-backed data (rusqlite) | Yes, either way | Compile the C to wasm (clang wasm target) or use a pure-Rust equivalent (estate sqlite-btree is one) |
| Proc macros / build scripts | n/a | Host-only by nature: no port needed |

## The estate recipe (proven in executor-kit)

1. Target-split dependencies: `[target.'cfg(target_family = "wasm")'.dependencies]`
   for provider/clock/entropy features, non-wasm for the FFI substrate.
2. Keep the contract crate platform-neutral (exec-core's `Driver` trait,
   sql-kit's `Transport`, http-kit's protocol core).
3. Push FFI into the lowest crate (uring-kit) and cfg the consumer.
4. Prove it: build both targets in CI, and run tests where a runner exists
   (Node for browser wasm, wasmtime for WASI).

## What already works (this session)

- exec-core, exec-tls, exec-driver, exec-compat, exec-macros: build on
  both wasm targets; exec-core and exec-tls runtime-tested on Node,
  exec-core runtime-tested on wasmtime.
- http-kit, sql-kit, mcp-kit-core: build on both targets (protocol cores).
- uring-kit: Linux by declaration (the FFI substrate), readiness engine
  covers non-Linux hosts.

## Suggested order for the rest of the estate

1. Trivial wins: add the clock/entropy feature flags to any crate that
   fails only on `getrandom`/`Instant` (the majority of the 30+30 repos).
2. Protocol-first splits: for sqlx/hyper/axum users, separate the
   protocol code from the transport, then plug a wasm transport.
3. Executor lane: services that only need scheduling move to exec-core.
4. Leave alone: ring/openssl consumers (swap providers when a wasm build
   is actually needed), io-uring/mio code (no fds).

## Outside the estate (verified 2026-12-12)

Which widely-used libraries still lack wasm support, and whether porting
them is worth it.

| Library | Complaint status | Port verdict |
|---|---|---|
| rusqlite | Solved upstream: wasm32-unknown-unknown support since 0.38 (Dec 2025) via sqlite-wasm-rs; follow-ups in 2026 (opt-out feature, wasm-bindgen host functions, SQLCipher on wasm: issues 1828/1979/2002) | No port needed. The remaining friction is feature plumbing, not absence |
| sqlx | Long-standing: SQLite-for-wasm PR closed as unviable (blocking SQLite vs async API, no threads, #3994/#2985); wasip2/wasip3 support in flight (#4056); open request #4426: "connect over a caller-provided socket and a wasm-safe Instant" for hosts like Cloudflare Workers | Worth it at the transport edge. The estate already has the codec (sql-kit) and the Instant workaround (web-time) this issue asks for |
| tokio (browser wasm) | Declared out of scope upstream (#6178 closed); WASI p1/p2 supported, wasip3 in progress; emscripten merged 2026 with JSPI (#8281); community requests for browser fs/threads/timer (#7550) | Not by us: tokio needs maintainers per platform, and the estate executor (exec-core) already covers browser wasm |
| reqwest | Solved: automatic fetch-based client on wasm32 (browser owns TLS, cookies, connection pool) | No port. This is the model: swap the transport, keep the API |
| ring | Still no wasm32-unknown-unknown support (hit this session: SecureRandom unsatisfied) | No: use rustls-pure / RustCrypto providers (ADR-0005) |
| openssl | No wasm target upstream | No: provider swap, never a fork (ADR-0005) |
| mio / io-uring | No wasm (kernel polling) | No: WASI p2 sockets or JS interop at the edge |
| rayon / thread pools | No wasm (no threads) | No: executor lane (exec-core) or inline work |
| chrono (Local::now) | Solved by a wasmbind feature | Trivial flag |
| std Instant on browser wasm | Missing by design | Solved by web-time |

Pattern: the projects that "solved" wasm did it by swapping an edge
(transport, provider, clock, entropy), never by rewriting. The estate's
portable cores (sql-kit, http-kit, exec-tls) are positioned exactly at
those edges, so the highest-leverage outside contribution is a wasm
transport for sqlx-style clients (open issue #4426) built on sql-kit.

## Named crates (requested 2026-12-12)

Fifteen crates: three estate-owned, twelve external. Tags: [verified]
means checked this session (build, search result, or dated issue);
[expected] means reasoned from the dependency graph or architecture but
not built here. Estate crates were made wasm-compatible where possible.

### Estate-owned

| Crate | wasm status | Change |
|---|---|---|
| healthkit | [verified] core builds for wasm32-unknown-unknown with `--no-default-features` | tokio `signal` (needs mio) is a non-wasm target dependency. The default `axum` feature is native-only by nature |
| ws-kit | [verified] builds with `--no-default-features` | none needed; the `axum` default (and `redis`) are native-only |
| blobkit | [verified] builds for wasm32-unknown-unknown | tokio trimmed to the wasm-supported set; `fs`/`rt-multi-thread` are non-wasm target deps; the `local` store is cfg'd off wasm (memory store is the wasm backend) |

### External

| Crate | wasm status | Alternative / verdict |
|---|---|---|
| axum | [expected] no wasm server: hyper + tokio net | Browser clients use reqwest's wasm client; protocols use http-kit. A server needs a real host |
| redis | [expected] socket client, no browser wasm | HTTP-based KV or a JS client via wasm-bindgen; WASI p2 sockets are the forward path |
| deadpool-redis | [expected] same as redis | Same |
| aws-config | [verified] the SDK has wasm support with a configurable time source and HTTP connector; `aws-smithy-wasm` ships a WASI p2 connector (aws-sdk-rust #59, smithy-rs #2087) | Use it on wasm with a custom connector + time source; the default HTTPS client does not build there |
| svix | [expected] HTTP webhook client over reqwest | May follow reqwest's fetch client on wasm (unverified) |
| web-push | [expected] crypto + HTTP | Medium effort: pure-Rust provider + fetch, or a JS library via wasm-bindgen |
| tonic | [verified] server not wasm; clients via `tonic-web-wasm-client` 0.9.2 (gRPC-web over fetch) | Compile tonic with default features off and plug the wasm client |
| tokio-tungstenite | [expected] tokio net, no browser wasm | web-sys `WebSocket` or ws-kit's wasm build |
| alloy-provider | [verified] alloy has a wasm CI job; the `ws` feature currently breaks wasm via tokio/time in pubsub (#4023, fix #4027 open); wasip1 support merged (#3289) | Use HTTP transport; wait for #4027 before `ws` |
| tokio-rustls | [expected] generic over IO traits, so it builds on wasm with a rustls provider | The same target split exec-tls uses (ring native, pure provider on wasm) |
| hyper-util | [verified] `client-legacy` builds on wasm/fuchsia since 0.1.22 (2026-12-09) with a custom connector; `TokioIo` usable on wasm (#218) | Use a custom connector; no `HttpConnector` on wasm |
| tokio-stream | [expected] compiles on wasm (tokio sync/time only) | Use with `default-features = false` where wrappers need net |

### What is actually port-worthy

The pattern holds: none of these needs a rewrite. The work is at the
edges, and the estate already ships the pieces: a protocol core
(http-kit, sql-kit, mcp-kit-core), a TLS layer with a target-split
provider (exec-tls), an executor that runs on wasm (exec-core) and a
readiness/wasm driver split (exec-driver). The external crates that did
"add wasm" (reqwest, hyper-util, alloy, rusqlite) all did it the same
way: target-split dependencies and swap the transport or provider.

## Which estate crates should be ported next (2026-12-13)

Rule of thumb: port what is *pure logic* (it costs nothing and runs in
browsers, WASI and native), adapt what is *IO at the edges*, and skip
what is *a server or a thread-bound workload*. `[verified]` means checked
this session; the rest is `[expected]` from the crate's declared role and
its dependency class.

### Tier 1: port now (pure logic, wasm value)

| Crate | Why | Status |
|---|---|---|
| sqlite-btree | pure-Rust no_std SQLite reader: browser/WASI SQLite reads | [verified] builds after gating madvise (`uring-http-kit@c4b1165`) |
| test-kit | executor probes and poll assertions for wasm tests (dev-dep) | [verified] builds, no change needed |
| pipe-kit | runtime-portable async pipeline kit (its own contract) | [verified] builds: loom dev-dep target-gated, ds-ring/ds-mpmc on 0.2.1 (ds-kit released for this) |
| eventbus | async pub/sub, runtime-agnostic | [verified] fixed: target-gated uuid `js` and non-wasm `rt-multi-thread` |
| breaker, retry-backoff | pure async control-flow libraries | [verified] breaker builds as-is; retry-backoff fixed (getrandom wasm_js + cfg) |
| i18n-kit | browser i18n is a primary use case | [blocked] its Cargo.toml has unresolved merge-conflict markers on a detached HEAD: someone's in-progress work, not touched |
| media-kit | image pipeline in the browser | [verified] builds as-is |
| ds-kit | pure data structures | [verified] fixed: loom target-gated in ds-ring |
| percentile-kit, validkit, alloc-kit, slab-pool | pure data/algorithm crates | [verified] build as-is |
| hash-fast | hashing helper | no repo under that name in the estate (it is a dependency name, not a repo) |

For each: `cargo check --target wasm32-unknown-unknown` plus a
`wasm32-wasip1` check, then add the wasm leg to its CI. No code changes
are expected in this tier: the fix, when needed, is a cfg on a Unix-only
syscall (the sqlite-btree case).

### Tier 2: adapt at the edges (already partly done)

| Crate | wasm shape |
|---|---|
| blobkit | [verified] memory store on wasm; local store native-only |
| healthkit | [verified] core builds; axum feature native-only |
| ws-kit | [verified] builds; browser WebSocket transport added |
| mcp-kit-core | [verified] builds; transport is caller-provided |
| sqlx-core-wasm / sqlx-macros-core-wasm | already wasm forks: keep as the sqlx edge, do not fork further |

### Tier 3: do not port

Servers and thread-bound workloads: vane, uring-http-kit's server, the
pgrust server, anything that owns a tokio reactor with net/fs/signal.
Their wasm story is the *client* side (protocol cores) or nothing.

### WASI first: MCP servers (2026-12-13)

MCP servers are stdio+fs programs, which is exactly WASI p1's shape:

| Crate | WASI status |
|---|---|
| mcp-kit-core | [verified] builds; `serve_with` is transport-agnostic |
| time-kit | [verified] builds for both wasm targets unchanged |
| filesystem-kit | [verified] builds for wasm32-wasip1; CI wasm leg added |
| memory-kit | [verified] browser wasm builds on rusqlite 0.44 (sqlite-wasm-rs); runtime still needs its wasm-bindgen host functions at link time. WASI remains blocked: libsqlite3-sys has no wasip1 C build here |
| github-kit and other network kits | [expected] socket-bound: WASI p2 |

### Suggested order

1. test-kit (improves every other wasm test).
2. pipe-kit and eventbus (the portable libraries our services build on).
3. media-kit (user-facing browser value).
4. The pure-algorithm remainder as a batch.

## IO lane assignment: wasm, io_uring, or both (2026-12-12)

The lane is decided by three questions, in order:

1. Does it need threads, processes, signals, hardware or a privileged
   kernel interface? Then it is **native-only** (neither lane).
2. Is its core a kernel-IO loop (server, event loop, ring)? Then it is
   **io_uring** on Linux; wasm only if the platform provides an
   equivalent (it does not for sockets today).
3. Is the IO behind a trait (`Engine`, `Transport`, `Driver`)? Then it is
   **both**: one crate, one adapter per platform.
4. Otherwise (pure logic, stdio, clock, fs) it belongs to **wasm/WASI**
   and stays natively usable for free.

Verified io_uring ledger: 12 estate repos already depend on io-uring
(aether-core, blobkit, continuwuity, executor-kit, os-core, pgrust,
pgrust-fork, tokio-wasm, twelve-dollar-server-challenge, uring-http-kit,
uring-kit, vane).

| Lane | Crates (examples) | Why |
|---|---|---|
| io_uring | vane worker, uring-http-kit server, pgrust/pgrust-fork, blobkit local store, aether-core, os-core, continuwuity, twelve-dollar-server | Linux server IO: the ring is the point |
| wasm/WASI | exec-core, http-kit, sql-kit, redis-kit, mcp-kit-core, ws-kit protocol, sqlite-btree, ds-kit, alloc-kit, slab-pool, percentile-kit, validkit, media-kit, i18n-kit, filesystem-kit, time-kit, test-kit | pure logic, stdio, clock, fs: no kernel IO to lose |
| both | executor-kit (exec-core both, exec-driver uring + WASI file), uring-kit (UringEngine + MioEngine), blobkit (memory wasm, local uring), memory-kit (sqlite wasm, native), healthkit (core both, axum native), ws-kit (protocol both, transports per platform), sql-kit/redis-kit (codec both, transport per platform) | IO sits behind a trait: adapt the edge |
| native-only | clawdius, aileron, hw-kit, process/signal-bound services | threads, processes, hardware |

Rule: a crate moves to "both" only by pushing its IO behind a trait
(the estate pattern), never by cfg-ing a kernel loop into a stub.

## Full-estate classification (2026-12-14)

Manifest scan of all 267 estate repos (root plus `crates/*` and
`packages/*` manifests, build dirs excluded). This is a triage, not a
verdict: it reads declared dependencies (including dev-dependencies), so
a crate can sit in a heavier bucket than its verified status.

| Lane | Repos | Meaning |
|---|---|---|
| portable (wasm/WASI) | 154 | no ring, server framework, crypto, sqlite or tokio in the manifests |
| native-edge (adapt per crate) | 75 | axum/hyper/rustls/ring/openssl/rusqlite somewhere: the transport or provider edge is the work |
| native runtime (executor lane) | 32 | tokio-only dependencies: scheduling is the only native need |
| io_uring | 6 | the ring itself (aether-core, blobkit, tokio-wasm, uring-http-kit, uring-kit, vane); workspace members add more |

Per-crate verified verdicts above stay authoritative. The scan's value is
scale: the majority of the estate is already in the portable lane by
construction, and the 75 native-edge repos are a finite queue of edge
swaps, not rewrites.

## Sweep log (2026-12-14/15)

Verified wasm-clean with no changes: clock, idempotency-kit, cas-kit,
envstack, amm-core, auditlog, api-types, algo-kit, a11y-kit,
percentile-kit, validkit, alloc-kit, slab-pool, test-kit, breaker,
a2l-parse, ap-kit, atomic-write-kit, model-router, bar-store-kit,
bench-kit, analytics-kit.

Fixed:
- ledger-kit: uuid wasm randomness target-gated.
- app-error: error-codes 1.0.0 (axum -> mio) updated to 1.1.1.

Classified native-only after investigation:
- ai-memory: CLI/MCP tooling suite, tokio `full`, process/fs-bound crates.

Fixed (target-gated dependency):
- cachekit, actor-kit: uuid randomness (`js`) on browser wasm.
- oauth-toolkit: getrandom 0.3 `wasm_js` (cfg is machine-local there).

Stopped per the stopping rule:
- otel-stack: getrandom fixed, but `opentelemetry-http` 0.32's
  `send_bytes` future is `!Send` on wasm. That is an upstream design
  issue, not a one-liner, so the sweep stops here.
- fidan: skipped (checkout on another session's active branch, one
  wasm error untouched).

## Preventive tooling (2026-12-21)

- `scripts/wasm-dep-lint.py` (executor-kit): scans every estate manifest
  for the wasm-hostile dependency classes and reports them without
  building anything. Current estate: 47 repos flagged, 0 HIGH, 139 MED,
  30 LOW (uuid/getrandom/tokio/ring without wasm-aware sections).
- Fresh-resolution test (before publishing a crate that depends on an
  estate crate) found a REAL break on its first run: exec-driver 0.3.0 +
  uring-kit 0.2.6 could not build because estate-engine-core 0.1.4 made
  the UDP methods required while exec-driver's FileEngine does not
  implement them. Fixed by publishing estate-engine-core 0.1.5
  (Unsupported defaults); a fresh consumer now builds clean.
