# Zenoh → WASI Capability Map (Milestone 1 supplement)

Supplement to `docs/wasm-portability-audit.md`. The audit enumerates Zenoh's wasm-hostile
runtime services in §3, but treats "wasm" as a single target family. This document teases
that apart: on `wasm32-wasip2` the host already supplies a large fraction of what Zenoh
needs through the WASI Preview 2 interfaces, so several of the audit's "blockers" are
only blockers for the browser target (`wasm32-unknown-unknown`).

Ground-truth citations were checked against:
- `github.com/WebAssembly/WASI/blob/main/docs/Proposals.md` (fetched during authoring; phase
  columns below reflect that snapshot).
- `github.com/WebAssembly/WASI/blob/main/README.md` (Preview 2 = 0.2 stable; Preview 3 = 0.3
  is the current preview, still replacing explicit `wasi:io/{streams,poll}` with the
  component-model native async `future`/`stream` types).
- `github.com/tokio-rs/tokio/blob/master/tokio/src/lib.rs` around lines 467–479.
- `github.com/WebAssembly/wasi-tls` (README confirms Phase 1).

Anything marked "unverified" below is a claim I could not corroborate against a primary
source in the available time window.

---

## 1. Framing

`wasm32-unknown-unknown` and `wasm32-wasip2` are almost different runtimes wearing the same
architectural hat. Both compile the same core wasm, but the *set of host capabilities they
can import* differs by an order of magnitude. `unknown-unknown` gives the guest nothing
beyond the raw ABI — every clock, every socket, every RNG call must be threaded through
some ad-hoc import defined by the host. `wasm32-wasip2` gives the guest a standardized,
capability-oriented import surface (WASI 0.2): clocks, randomness, streams, poll, filesystem,
TCP/UDP sockets, DNS, HTTP client/server, environment, stdio.

The Milestone 0 audit doesn't fully distinguish the two. It cites, correctly, that a
handful of Zenoh's dependencies are compile-errored by `wasm32-unknown-unknown`'s lack of
host capabilities — and then lumps `wasip2` into the same bucket even where `wasip2` would
solve the problem for free. The point of this document is to work through each Zenoh
service need and ask: does WASI already supply this? If yes, we should not be writing a
new WIT interface for it on the WASI target — we should be *importing WASI*. Our own WIT
surface exists to cover (a) what WASI doesn't reach and (b) browser targets that will never
see WASI at all.

The corollary: our WIT-level abstractions should default to WASI on `wasip2` and to
bespoke host-supplied implementations on `unknown-unknown`. That framing is more accurate
than "wasm needs everything reinvented", and it materially shrinks the browser-only work
by making it obvious what is browser-only.

---

## 2. Zenoh service needs, enumerated

Working through audit §3 buckets A–M and restating each in terms of the *capability* Zenoh
requires, not the specific crate it currently reaches for.

**A — Networking.** Connect-oriented byte transport (reliable, ordered), plus best-effort
datagram, plus local endpoint metadata (peer address, MSS/MTU hints), plus close. Currently
supplied by TCP/UDP/QUIC/WS/TLS through tokio + mio + socket2. Zenoh does not actually need
tokio-the-implementation; it needs an `AsyncRead + AsyncWrite` duplex whose lifecycle it
can drive.

**B — Async runtime.** Ability to spawn cooperative tasks, sleep, run timers, wait on a
set of futures with `select!`. `spawn`-across-threads is a bonus; the correctness contract
is single-threaded cooperative scheduling plus timers. Tokio's `{sync, macros, io-util, rt,
time}` featureset satisfies this on both native and wasm, per tokio's own `compile_error!`
gate.

**C — Filesystem.** Locate and read config files, certificate files, keys. Zenoh in
client mode does not fundamentally need a filesystem — credentials and config can come in
as bytes.

**D — Dynamic library loading.** Load plugins (routing extensions, storage backends,
bridges). Semantically Zenoh needs "compose in additional code at deploy time"; on
component targets this is Component Model composition (`wac`, `wasmcm`), not `dlopen`.

**E — Threads.** Currently used by `zenoh-runtime` and batching paths. Semantically Zenoh
needs `spawn` (routed through the runtime abstraction) and, in a small number of places,
`spawn_blocking` to keep CPU-bound work off the executor.

**F — Synchronization.** Async-aware `Mutex` / `RwLock` / `Notify` for cross-task
coordination. Fast short-critical-section blocking primitives for local invariants that
never `.await`.

**G — Clocks / timers.** Monotonic "now" (for durations, timeouts, RTT estimation) and
sleeping until a monotonic deadline. Wall-clock time only for human-facing timestamps,
never for durations.

**H — Randomness.** Cryptographic-quality bytes for Zenoh IDs, protocol nonces, and
downstream `ahash` seeding. `Math.random()`-quality is explicitly not acceptable.

**I — Environment / process.** Ability to read a small number of documented environment
variables (e.g. `ZENOH_*` overrides) and to identify the local host somehow.

**J — Shared memory.** Zero-copy payload handoff between co-located processes. Only
meaningful when Zenoh runs alongside a peer on the same host; not a client-mode concern.

**K — Socket interface / discovery.** Enumerate local network interfaces, join multicast
groups, receive datagrams for scouting. Optional; client-mode Zenoh can operate purely
against a configured peer address.

**L — TLS.** Encrypt link traffic (`wss:`, `quic`, `tls`). On browsers TLS lives entirely
in the host (the browser terminates `wss:` for us). On WASI, TLS is either linked in
(`rustls`) or delegated to a `wasi-tls` capability if the host offers one.

**M — Miscellaneous unsupported deps.** None enumerated in the audit that don't already
appear under A–L.

---

## 3. WASI supply table

Rows follow §2 needs. "Preview 2 status" = "shipped in `wasi:*` 0.2, implementable against
current wasmtime". "Phase" refers to the WASI Subgroup phase from the Proposals list at the
time of writing.

| Zenoh need | WASI interface (or "none") | Maturity / Phase | Preview 2 in wasmtime today | Browser polyfill required? | Notes |
|---|---|---|---|---|---|
| A: reliable byte stream | `wasi:sockets/tcp` + `wasi:io/streams` | Phase 3, WASI 0.2 | Yes | Yes — no TCP in browser JS | `tcp-socket.start-connect` returns input/output-stream pair. |
| A: datagram | `wasi:sockets/udp` + `wasi:io/streams` | Phase 3, WASI 0.2 | Yes | Yes — WebTransport datagram or nothing | UDP surface is bind/connect/send-recv-datagram. |
| A: DNS | `wasi:sockets/ip-name-lookup` | Phase 3, WASI 0.2 | Yes | Yes — browser has no DNS API, must piggyback on `fetch`/`WebSocket` URL resolution | Blocking `resolve-addresses` returns a stream of IP records. |
| A: link metadata (local/remote addr) | `wasi:sockets/tcp` accessors | Phase 3, WASI 0.2 | Yes | Yes — browsers hide peer IP | `local-address`/`remote-address` on the socket resource. |
| A: WebSocket-as-link | none | — | — | Yes — browser API, must be exposed via WIT | No WASI WebSocket client proposal at time of writing (unverified). |
| A: WebTransport-as-link | none | — | — | Yes — browser API only | Same. |
| A: MessagePort as link | none | — | — | Yes — browser worker IPC only | Bespoke to browser target. |
| B: cooperative spawn / sleep / select | tokio `{sync, macros, io-util, rt, time}` (uses `wasi:clocks` under the hood on wasip2) | Stable in tokio for `target_family = "wasm"` | Yes — tokio's wasm executor is single-thread current-thread | Same tokio subset works on `unknown-unknown` given getrandom fix | Tokio's `compile_error!` at `tokio/src/lib.rs:479` is target-family-wide; no wasip1/wasip2 differentiation. |
| B: `spawn_blocking` | none directly; on wasip2 you can post to a `wasi:cli`-style parallelism proposal (Phase 1) | Not available in Preview 2 | No | Yes — main-thread bounce or Worker | Design decision: expose as fallible; wasm impls return `Unsupported`. |
| B: multi-thread executor | `wasi-threads` (Phase 1) / component-model threads (still being specified) | Nascent | No | Yes — Workers or SharedArrayBuffer | Not required on the critical path. |
| C: config file bytes | `wasi:filesystem/{preopens,types}` (Phase 3, WASI 0.2) | Yes | Yes | N/A — browser has no filesystem, host injects config bytes | Preferable to sidestep entirely: host passes config as bytes over WIT resource. |
| C: cert / key bytes | same as above, or WIT resource | Phase 3, WASI 0.2 | Yes | Yes — host supplies | See L. |
| D: dynamic plugin loading | none — Component Model composition replaces this | — | Wasmtime supports composition; `wac` tool | Same on browsers via `jco`/`@bytecodealliance/preview2-shim` | Not a runtime service; solved at build/deploy time. |
| E: task spawn | See B | — | — | — | Runtime abstraction subsumes. |
| E: distinct blocking thread | See B `spawn_blocking` | — | — | — | Runtime abstraction subsumes. |
| F: async Mutex / RwLock / Notify | tokio `sync` | Stable | Yes | Yes | Available on all wasm targets. |
| F: short-critical-section blocking mutex | `std::sync::Mutex` | Stable | Yes | Yes | Fine on wasm as long as never `.await` under it. |
| G: monotonic now | `wasi:clocks/monotonic-clock` | Phase 3, WASI 0.2 | Yes | Yes — `performance.now()` shim | `std::time::Instant` on wasip2 already routes through `wasi:clocks` transparently. |
| G: wall-clock now | `wasi:clocks/wall-clock` | Phase 3, WASI 0.2 | Yes | Yes — `Date.now()` shim | Not on the protocol critical path; only for logs. |
| G: sleep until deadline | tokio `time` (which uses `wasi:clocks` on wasip2) | Stable | Yes | Yes | Runtime abstraction subsumes. |
| H: cryptographic randomness | `wasi:random/random` | Phase 3, WASI 0.2 | Yes | Yes — `crypto.getRandomValues()` shim (via `getrandom` `wasm_js` feature) | wasip2's `getrandom` backend calls `wasi:random` automatically; no workspace patch needed on wasip2. |
| H: insecure fast RNG (seeds) | `wasi:random/insecure` + `insecure-seed` | Phase 3, WASI 0.2 | Yes | Yes — trivial JS shim | Rarely useful; Zenoh doesn't distinguish today. |
| I: environment vars | `wasi:cli/environment` | Phase 3, WASI 0.2 | Yes | Yes — host must expose | `get-environment` returns a `list<tuple<string,string>>`. |
| I: stdout / stderr for logs | `wasi:cli/stdio` | Phase 3, WASI 0.2 | Yes | Yes — `console.log` shim | Or use `wasi-logging` (Phase 1). |
| I: process exit | `wasi:cli/exit` | Phase 3, WASI 0.2 | Yes | Yes — no-op or throw | Zenoh doesn't need this on its critical path. |
| J: shared memory | none — no WASI shared-memory proposal known | — | No | Yes — `SharedArrayBuffer` under COOP/COEP | Off by default per handoff §75; punt to WIT resource later. |
| K: enumerate local interfaces | `wasi:sockets/instance-network` + `network` | Phase 3, WASI 0.2, but interface listing is limited by the host's capability grant | Partially | Yes — browsers report none | Multicast group membership is *not* exposed by `wasi:sockets` today (unverified). |
| K: multicast scouting | none — `wasi:sockets/udp` lacks multicast join in 0.2 (unverified) | Nascent | Partial UDP only | Yes — no browser multicast at all | Client-mode Zenoh does not need this. |
| L: TLS termination | `wasi-tls` (Phase 1) | Nascent | No — not in wasmtime | Yes — browsers terminate `wss:` themselves | For now: link `rustls` in on wasip2 the same as native, deferred cfg-gate. |
| M: HTTP client (Zenoh's REST plugin) | `wasi:http/outgoing-handler` | Phase 3, WASI 0.2 | Yes | Yes — `fetch()` shim | Not needed for the core protocol. |
| M: HTTP server (Zenoh's REST plugin) | `wasi:http/incoming-handler` | Phase 3, WASI 0.2 | Yes (component export) | Yes — Service Worker or bespoke | Not needed for the core protocol. |
| Speculative: key-value / persistence | `wasi:keyvalue` (Phase 2) | Nascent | Partial (wasmtime-wasi-keyvalue crate exists, unverified for feature-completeness) | Yes — IndexedDB shim | Relevant only for Zenoh storage backends. |
| Speculative: pub/sub bridging | `wasi:messaging` (Phase 2) | Nascent | No known wasmtime built-in | Yes — bespoke | Semantics don't align well with Zenoh's wire protocol; probably not a substitute for zenoh-transport. |
| Speculative: logging framework | `wasi:logging` (Phase 1) | Nascent | Some wasmtime crates expose it | Yes — trivial JS shim | Could back the `tracing` subscriber someday. |
| Speculative: ML inference | `wasi:nn` (Phase 2) | Nascent | Yes in wasmtime | N/A for Zenoh | Not on Zenoh's needs list. |
| Speculative: SQL | `wasi:sql`, `wasi:sql-embed` (Phase 1) | Nascent | No | N/A | Not on Zenoh's needs list. |

Where a row says "unverified" the claim is best-effort and should be double-checked against
the relevant proposal repo before code lands.

---

## 4. Recommendations

### 4a. Direct WASI use (no bespoke WIT wrapper)

For these, the wasip2 build of Zenoh should import the WASI interface directly from the
component's world. No abstraction, no fallback layer inside Zenoh; the target triple *is*
the switch.

- **Randomness (Bucket H).** On wasip2, `getrandom` already routes to `wasi:random/random`
  transparently. Zenoh does not need a `Random` trait for the wasip2 target — it needs one
  for `unknown-unknown` only.
- **Monotonic clock (Bucket G, mostly).** `std::time::Instant` on wasip2 is `wasi:clocks`
  under the hood; tokio's `time` subset uses it. Zenoh does not need a `Clock` trait for
  wasip2. It needs one for `unknown-unknown`.
- **Sleep / timer (Bucket G).** Same as above — tokio `time` covers this end-to-end on
  wasip2.
- **Environment reads (Bucket I).** `wasi:cli/environment` is directly usable via
  `std::env::var` on wasip2. Zenoh should still funnel env reads through config, but the
  underlying capability is free.
- **stdio for logs (Bucket I).** `wasi:cli/stdio` is `std::io::stdout` / `stderr` on
  wasip2. `tracing`'s default subscriber works.

### 4b. Wrap-with-WIT, defaulted to WASI

Zenoh should expose a small WIT interface for these, but ship a wasip2-default
implementation that delegates to WASI. Browser hosts implement the WIT interface with a
JS shim.

- **Link (Bucket A, TCP and UDP).** Zenoh defines `zenoh-link` (probably in `crates/zenoh-wasm-link`
  per the milestone-1 layout). On wasip2, the default constructor for `tcp://…` calls into
  `wasi:sockets/tcp`; on `unknown-unknown`, the host must supply an implementation of the
  `zenoh-link` interface. `mem://` (already stubbed) is target-independent and needs no
  WASI backing at all.
- **DNS (Bucket A).** Same story: WIT interface, default to `wasi:sockets/ip-name-lookup`
  on wasip2; host-provided on browsers (which will likely constant-fold to "not applicable"
  since browser links resolve at the URL layer).
- **Config source (Bucket C).** `zenoh-config` grows a `ConfigSource` trait. On wasip2 the
  default reads from `wasi:filesystem` via preopens; on browsers, host injects config bytes.
- **Local interface enumeration (Bucket K).** WIT interface `zenoh-net-info`. On wasip2,
  returns what `wasi:sockets/instance-network` allows (typically empty in a locked-down
  sandbox). On browsers, returns empty by contract.
- **TLS (Bucket L).** For now: don't wrap. Link `rustls` in unconditionally on native and
  on wasip2. Revisit once `wasi-tls` moves past Phase 1 and wasmtime ships an
  implementation. On browsers, TLS is entirely the host's problem (the browser terminates
  `wss:`).

### 4c. Bespoke WIT only (no WASI equivalent, ever)

These have no WASI analog now and are unlikely to grow one. They must be Zenoh-defined
WIT interfaces on the wasm target family, implemented by the host.

- **WebSocket-as-link.** Browser `WebSocket` API. No `wasi-websocket` proposal exists at
  time of writing (unverified — but the closest thing, `wasi:http`, is one-shot request/
  response, not full-duplex).
- **WebTransport-as-link.** Browser WebTransport / QUIC. No WASI proposal.
- **MessagePort transport.** Browser cross-worker IPC. Purely a browser concern.
- **Scouting discovery.** Neither WASI nor browsers expose an equivalent of Zenoh's
  UDP-multicast peer-discovery pattern. On WASI-only hosts, an admin-scoped WIT interface
  can supply peer hints; on browsers, scouting is by convention over WebSocket to a known
  URL.
- **Shared-memory buffer handoff.** No WASI proposal; browsers require `SharedArrayBuffer`
  under COOP/COEP; native is POSIX shm. Bespoke WIT resource type.
- **Component composition surface (Bucket D).** Not runtime — pushed to `wac`/`wasmcm` at
  build time. Nothing to wrap.

---

## 5. Implications for the audit's §5 sequence

Reading §5 steps 3–7 in light of WASI-as-supply-channel for the wasip2 target:

- **Step 3 (feature-gate `zenoh-shm` out on wasm).** Unchanged on wasip2. WASI has no shared
  memory. Still a straight feature-gate on the wasm target family.
- **Step 4 (link abstraction).** On wasip2 this step gains a concrete non-browser
  implementation *for free* — `wasi:sockets/tcp` and `wasi:sockets/udp` can back the
  default link constructors. On `unknown-unknown` the burden is unchanged: bespoke WIT
  interface implemented by a browser host.
- **Step 5 (excise `home`/`dirs` from client-mode paths).** Softens on wasip2 —
  `wasi:filesystem/preopens` gives the guest a valid, capability-scoped filesystem view,
  so `home::home_dir()` failing there is not automatically fatal; but the audit's advice
  (client mode should require no filesystem) remains correct because it makes
  `unknown-unknown` viable too.
- **Step 6 (introduce `Clock` / `Random` traits, default to `wasi:*`).** Substantially
  simplifies on wasip2: no trait needed there — `std::time::Instant` and `getrandom` are
  WASI-backed already. The trait exists for `unknown-unknown` only. Consider making
  `Clock` and `Random` present only under `#[cfg(all(target_family = "wasm",
  not(target_os = "wasi")))]`.
- **Step 7 (top-level `zenoh` clean on both targets, `--features client,link-memory`).**
  Wasip2 gets there sooner: once §5.4 lands with `wasi:sockets`-backed link, Zenoh could
  in principle be usable on wasip2 without any additional host wiring beyond what wasmtime
  already provides for the standard WASI Preview 2 world. `unknown-unknown` still needs
  the browser host to supply every non-mem link.

The overall shape: **wasip2 becomes a much shorter path to green than the audit currently
implies**, because most of the work being planned for wasip2 is actually browser-only work.

---

## 6. Implications for the Milestone 1 postscript (§8)

### 6.1 On M1a's cfg-split (`patches/0001-zenoh-runtime-wasm-featureset.patch`)

The patch uses `cfg(target_family = "wasm")` uniformly, matching tokio's own
`compile_error!` at `tokio/src/lib.rs:479` — which is also target-family-wide and does
**not** differentiate `wasm32-wasip1`, `wasm32-wasip2`, `wasm32-unknown-unknown`. So the
current patch is not accidentally over-restricting `wasip2` at the *tokio* layer; tokio
itself won't let you enable `net` / `fs` / `rt-multi-thread` on any wasm target regardless
of `target_os`.

However — and this is what the audit doesn't yet call out — Zenoh's runtime crate could
still gain a *third* branch under `#[cfg(all(target_family = "wasm", target_os = "wasi"))]`
that opts additional wasip2-only behavior in. Examples the M1a split does not currently
cover:

- A `Runtime::spawn_blocking` on wasip2 could route to a synchronous execution path since
  wasip2 blocking calls (e.g. `wasi:filesystem` reads) do not deadlock the async runtime
  the way blocking browser main-thread calls do.
- Wasip2 has `wasi:sockets` — future revisions of the runtime crate that expose an
  `io_bind` capability could enable it on wasip2 while stubbing it on `unknown-unknown`.

Neither of these is required for M1a to be correct — the current two-branch split is fine
— but the design should acknowledge that `target_os = "wasi"` is a valid third axis for
future refinement.

### 6.2 On M1c-mech's tokio cfg-splits (patches 0002–0006, in flight in parallel)

The same observation applies. If M1c-mech is producing mechanical `cfg(not(target_family
= "wasm"))` splits across the workspace to strip `tokio::fs`, `tokio::net`, and
`tokio::runtime::Handle::block_on` usage from wasm builds, some of those splits may be
over-restricting the wasip2 branch. Specifically, anywhere the split disables:

- calls that only need `tokio::sync`, `tokio::io`, `tokio::time`, `tokio::rt` — those work
  on both wasm targets and should not be gated.
- calls that reach `std::env`, `std::time::Instant`, `getrandom` — those work on wasip2
  because WASI supplies them, but not on `unknown-unknown`. The `not(target_family =
  "wasm")` gate is *stricter than necessary* for those and should either be
  `not(all(target_family = "wasm", not(target_os = "wasi")))` or moved behind a trait
  boundary.

M1c-mech should be encouraged to distinguish "genuinely tokio-net-dependent" from "just
happens to be next to tokio-net code" when placing gates, and to prefer the narrower gate
when uncertain. The link crates in particular are where over-restriction bites: excluding
the whole crate on wasm loses the wasip2 host's ability to bring its own
`wasi:sockets`-backed link.

### 6.3 On M1c-arch's zenoh-util restructuring (docs/milestone-1c-zenoh-util-restructuring.md, in flight)

Two hints for M1c-arch to consider once their draft lands:

- The `home`/`dirs` excision affects `unknown-unknown` far more than wasip2. On wasip2 the
  `dirs` crate could plausibly be patched (or forked) to route through `wasi:filesystem`
  preopens; on `unknown-unknown` no filesystem exists at all. The restructuring should
  either delete filesystem access from the wasm branch entirely, or keep a two-tier
  `no-filesystem` (browser) vs `wasi-filesystem` (wasip2) split.
- Anything wrapping `std::env::var` should not be gated out on wasip2 — WASI provides
  `wasi:cli/environment` and `std::env::var` Just Works there.

---

## 7. Open questions

Things this document asserts but could not fully verify against a primary source. The
author of §5 (and the M1c agents) should sanity-check these before relying on them.

1. **`wasi:sockets/udp` multicast group membership.** I'm not certain WASI Preview 2 UDP
   exposes multicast join today. If it does not, Zenoh's UDP scouting is unavailable on
   wasip2 even with a full WASI grant.
2. **`wasi-tls` implementation status in wasmtime.** The proposal is Phase 1 per the WASI
   Proposals README. I don't know whether wasmtime has a preview implementation behind an
   unstable flag; I've assumed not.
3. **wasip2 tokio internals.** I asserted that tokio's `time` and (implicitly) monotonic
   clock use `wasi:clocks` on wasip2. This is my recall from Rust std's WASI support layer
   — worth confirming that `std::time::Instant::now()` in the `wasm32-wasip2` toolchain
   truly imports `wasi:clocks/monotonic-clock`.
4. **`ahash`'s `runtime-rng` on wasip2.** I claimed `getrandom` works transparently on
   wasip2 without workspace patches; the audit's §8.2 correction says the same about the
   0.2 and 0.3 crates. But I did not personally rerun `cargo check` against wasip2 for
   `zenoh-keyexpr` to confirm.
5. **Component-model native-async status vs. WASI 0.3.** WASI 0.3 replaces `wasi:io/{
   streams, poll}` with component-model native `future`/`stream`. wasmtime's support for
   this is still moving. Anything we design against WASI 0.2 should be aware that the
   `wasi:io/streams` polling surface is a Preview-2-era pattern and may be replaced.
6. **`wasi-messaging` semantics.** Whether it can plausibly back any part of Zenoh's
   pub/sub layer, or whether the mismatch is fundamental. I lean fundamental — Zenoh's
   wire protocol is not a substrate `wasi:messaging` was designed to embed — but this is
   an assertion, not a demonstration.
7. **`wasi-threads` vs component-model threads.** I referenced `wasi-threads` (Phase 1,
   Preview-1-era) but the more relevant work for Zenoh is the component-model threads
   proposal that's part of the component model itself. That's a separate proposal I did
   not verify the status of.
