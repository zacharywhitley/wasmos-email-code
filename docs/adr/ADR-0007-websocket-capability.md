# ADR 0007 — WebSocket as a wasmos:runtime capability

- **Status:** Accepted
- **Date:** 2026-07-26
- **Accepted:** 2026-08-23 — Layer-1 `wit/deps/wasmos-host/websocket.wit` + Layer-3 `wit/deps/wasmos-runtime/websocket.wit` landed. Wasmtime backend wired via `HostWebsocketConnection` + `"wasmos:host/websocket@0.1.0": async`; WAMR backend implemented via `tungstenite` in `crates/host-wamr/src/layer1.rs`.
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0003-http-as-runtime-capability.md` (the pattern this ADR mirrors),
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md` (three-layer sandwich this ADR lands under),
  `docs/adr/ADR-0005-browser-wasi-bridge.md` §Non-goals (sockets deliberately unsupported on browser lane),
  `wit/deps/wasmos-runtime/http.wit` (capability-layer sync-WIT precedent),
  `wit/deps/wasmos-host/http.wit` (Layer-1 primitive precedent)
- **Related docs (other repos):**
  `browser-wasi/docs/phase-4-scoping.md` §3.1 (the deferred question this ADR answers),
  `browser-wit/docs/wasi-coverage-audit.md` §3.2 (the `browser:websocket@0.1.0` proposal this ADR redirects)
- **Related memory:** `wasmos-portability-pillar` (Pillars 1 + 2)

## Context

Phase 4 scoping for `browser-wasi` surfaced a question the current
ADR stack does not answer: where does WebSocket live? The situation:

- **No upstream `wasi:websocket` interface exists.** `wasi:sockets/tcp`
  and `wasi:sockets/udp` cover raw sockets — which browsers and
  Cloudflare Workers cannot open at all — and `wasi:http` covers
  request/response but not the HTTP/1.1 Upgrade dance that turns a
  connection into a WebSocket.
- **`browser-wit/docs/wasi-coverage-audit.md` §3.2 proposes
  `browser:websocket@0.1.0`.** One resource, four methods: `open`,
  `send`, `receive`, `close`. Charter of `browser-wit` is "browser-side
  primitives the browser-wasi bridge translates into wasi:\* exports."
  Since there is no `wasi:websocket` target, that primitive would sit
  in browser-wit with nothing to translate into.
- **`browser-wasi/docs/phase-4-scoping.md` §3.1** flags this as a
  design question and recommends defer-to-ADR. This is that ADR.
- **WebSocket is genuinely useful.** Any browser guest that talks to
  a real-time backend (chat, presence, live dashboards, collaborative
  editing) needs it. So do server-shaped guests on Workers, Deno, and
  wasmtime — a WebSocket **client** is table-stakes for modern
  services, and the four non-browser backends all have first-class
  WebSocket support in their native runtimes.

The layer question is: **where does WebSocket live in the sandwich
stack?** Three options are on the table.

## Options

### Option A — `browser:websocket` in browser-wit (per-browser-lane only)

Add a new `browser:websocket@0.1.0` interface to browser-wit as
proposed in the audit doc. browser-wasi passes it through as a
non-WASI export (`browser:websocket` re-exported unchanged) since
there is no `wasi:websocket` to translate into.

- **Pros:** matches browser-wit's charter cleanly for the browser side.
  Trivial JS host impl (`new WebSocket(url)`). Zero design work — the
  audit doc already sketches the interface.
- **Cons:** violates **Pillar 1 (one API surface across all backends)**.
  Guests that import `browser:websocket` link only on browser hosts.
  The same guest running under wasmtime or WAMR has no analogous
  interface to import. Every non-browser deployment has to reimplement
  the guest's WebSocket call sites against a different import
  (`workers:websocket`? `native:websocket`?). This is the exact
  fragmentation ADR-0005 was written to prevent for WASI surfaces.

### Option B — `wasmos:runtime/websocket@0.1.0` (capability layer)

Mint a new capability at the `wasmos:runtime` layer, mirroring the
HTTP shape from ADR-0003. Semantics live in `adapter-wasm-cm.wasm`
(Layer 2, one impl). Native primitive `wasmos:host/websocket`
implemented per-host (Layer 1, thin).

- **Pros:** satisfies Pillar 1 — one WIT contract, one guest-visible
  import, uniform observable behavior on all 5 backends. Reuses the
  ADR-0004 three-layer discipline that HTTP and timers already ride
  on: capability logic in wasm, native code only at the edge.
- **Cons:** invents a wasmos-specific interface without an upstream
  WASI shape to align on. If/when a `wasi:websocket` proposal
  eventually lands, we have to migrate.

### Option C — mint a `wasi:websocket`-shaped interface, house it at the capability layer

Same layer placement as Option B, but shape the WIT after a
speculative `wasi:websocket@0.2.0` — headers, subprotocols, extension
negotiation surfaced explicitly — so a future upstream migration is
mechanical.

- **Pros:** hedges against upstream drift.
- **Cons:** designing against a WIT that does not yet have a working
  group is speculation. The upstream shape when it lands will
  incorporate feedback we cannot anticipate (WASI Preview-3 stream
  semantics, the pending trailers-as-futures pattern from
  `wasi:http@0.3`). Better to ship the smallest capability that meets
  Pillar 1 today and migrate cleanly later.

## Decision

**Adopt Option B. Land WebSocket as `wasmos:runtime/websocket@0.1.0`
at the capability layer, backed by a Layer-1 `wasmos:host/websocket`
primitive and a Layer-2 impl in `adapter-wasm-cm`.**

This is a straight application of the ADR-0003 + ADR-0004 pattern:
one uniform capability WIT (Layer 3, guest-facing), one wasm impl of
that capability's semantics (Layer 2, `adapter-wasm-cm.wasm`), and a
thin per-host native primitive (Layer 1) that every backend
implements against its native WebSocket surface.

### The Layer-3 WIT (capability, guest-facing)

```wit
package wasmos:runtime@0.3.0;

/// WebSocket client capability. OPTIONAL — hosts that lack a real
/// WebSocket surface advertise `unsupported` via
/// info.supports("websocket"), and callers receive
/// `error-category::unsupported` when they try to open.
///
/// Per ADR-0003 + ADR-0004 pattern: sync-shaped WIT at the capability
/// layer, guest-side async wrap in `wasi-p3-async` (or a WebSocket-
/// shaped sibling). Frame semantics are preserved — WebSocket is
/// message-oriented, not byte-oriented, so send/receive operate on
/// whole frames tagged text/binary.
interface websocket {
    use types.{error};

    variant frame {
        text(string),
        binary(list<u8>),
    }
    record open-options {
        subprotocols:  list<string>,
        headers:       list<tuple<string, list<u8>>>,
        timeout-ns:    u64,
    }
    resource connection {
        /// Send one frame. Blocks until the frame is queued on the
        /// underlying transport.
        send: func(f: frame) -> result<_, error>;

        /// Receive the next frame, blocking. Returns `ok(none)` on
        /// clean close; `err` on transport failure. Callers wanting
        /// non-blocking semantics use the guest-side async wrap.
        receive: func() -> result<option<frame>, error>;

        /// Initiate close with the given RFC 6455 status code.
        close: func(code: u16, reason: string) -> result<_, error>;
    }

    /// Open a WebSocket connection. URL must be `ws:` or `wss:`.
    open: func(url: string, opts: open-options) -> result<connection, error>;
}
```

Buffered per-frame delivery for MVP; stream-per-connection is a v2
follow-up (see `wasmos:runtime/http-streaming` for the mechanical
precedent).

### The Layer-1 WIT (native primitive, per-host)

```wit
package wasmos:host@0.2.0;

interface websocket {
    // Same shape as the Layer-3 capability minus WASI-shaped policy.
    // Every host implements this; adapter-wasm-cm imports it and
    // fulfils the Layer-3 capability against it.
}
```

### The five backends

| Backend    | Native surface used | Est LOC |
|---         |---                  |---      |
| wasmtime   | `tokio-tungstenite` (blocking wrapper via tokio worker) | ~60 Rust |
| WAMR       | `libwebsockets` (already a common embedded dep) | ~80 C |
| Endive     | `java.net.http.HttpClient.newWebSocketBuilder()` | ~50 Java |
| Browser    | `new WebSocket()` + SAB/Atomics.wait for sync crossing | ~40 JS |
| CF Workers | native `WebSocket` (native async, JSPI-shim like HTTP) | ~30 JS |

Total native code across all hosts: ~260 LOC. Consistent with the
ADR-0003 HTTP budget (~165 LOC) — WebSocket carries a bit more
weight because of frame-typing and close-code handling.

Layer 2 (`adapter-wasm-cm`) grows a `WebsocketGuest` impl (~180 LOC
Rust-in-wasm) that: opens the connection via
`wasmos:host/websocket/open`, marshals frames, tracks the resource
handle, maps errors to `wasmos:runtime` taxonomy.

## Rejected alternatives

- **`wasi:sockets/tcp`-shaped**. Rejected because WebSocket is not
  raw TCP — it carries frame boundaries, text-vs-binary tagging, and
  close codes that a raw-byte stream discards. Shoving WebSocket
  under `wasi:sockets/tcp` would force the bridge to lie about the
  transport shape and would strand text/binary distinction. It also
  keeps the interface under a namespace whose Pillar-1 story is
  already broken (browsers + Workers cannot honour raw TCP semantics).
  ADR-0003 §Route A rejection applies verbatim.
- **`browser:websocket` in browser-wit only (Option A)**. Rejected
  because it fragments the guest-visible import surface. Guests
  targeting the browser lane would import `browser:websocket`,
  guests targeting native hosts would import a wasmos-specific
  interface, guests targeting Workers would import a third — three
  different imports for identical semantic behavior. Pillar 1 says
  we ship one API. Also: `browser-wit`'s charter is "primitives the
  browser-wasi bridge translates into `wasi:*` exports" — a primitive
  with no WASI translation target does not fit the charter.
- **Defer indefinitely, wait for upstream `wasi:websocket`**.
  Rejected because no such proposal exists and none is close. Every
  guest that needs real-time backend communication in the meantime
  either (a) forks portability by importing a host-specific
  interface, or (b) tunnels WebSocket-shaped traffic through HTTP
  long-polling — measurably worse in latency and ergonomics for a
  ubiquitous browser-and-server capability. ADR-0003 declined to
  block HTTP on TLS-in-wasm for the same reason: shipping a
  capability whose upstream shape is unclear is preferable to
  leaving five backends without the capability at all. If upstream
  standardises later, the migration is a WIT rename + a version bump;
  the Layer-1 and Layer-2 code stays.
- **Jco-transpile-only path (browser-wasi re-exports
  `browser:websocket` verbatim to the guest)**. Rejected for the
  same fragmentation reason as Option A: the guest still ends up
  importing a browser-specific interface. Also strands non-browser
  hosts entirely, whose native WebSocket libraries would go unused.

## Consequences

Positive:

- **Pillar 1 satisfied.** One WIT contract; uniform observable
  behavior across all 5 backends.
- **Pillar 2 satisfied.** Capability semantics (resource lifetime,
  frame framing, close handshake, error taxonomy) live in
  `adapter-wasm-cm.wasm`; native code is edge-only per host (~30-80
  LOC each).
- **Reuses proven pattern.** No new architectural machinery — same
  three-layer sandwich HTTP and timers already ride on.
- **Ships without upstream blockers.** Every host has a native
  WebSocket library today. Wasmtime needs `tokio-tungstenite` as a
  new dep; the other four hosts have WebSocket in their standard
  runtimes.
- **Sync-crossing solved once.** The browser and Workers JSPI /
  SAB+Atomics.wait plumbing established for HTTP and timers under
  ADR-0004 §Rollout steps 5-6 handles the sync-shaped WebSocket
  primitive with no new arch work.
- **Migration path if upstream lands `wasi:websocket`.** Layer-3 WIT
  renames from `wasmos:runtime/websocket` to `wasi:websocket`;
  Layer-1 + Layer-2 impls are untouched. Same migration shape ADR-0003
  builds in for HTTP.

Negative / open:

- **Frame-buffered MVP.** Send and receive operate on whole frames.
  Adequate for typical chat / control-plane usage; a streaming
  variant (`stream<u8>` per direction with explicit
  frame-boundary markers, mirroring `http-streaming.wit`) is a v2
  follow-up. Not blocking this ADR.
- **`tokio-tungstenite` is a new native dep for wasmtime.** Bounded
  and well-maintained, but adds a dependency the wasmtime backend
  did not previously carry. Alternative (`async-tungstenite`) is
  equivalent; choice is a Rollout-step-2 detail.
- **Close-handshake semantics vary per backend.** Browsers surface
  `code` + `reason` on `onclose`; wasmtime-side `tokio-tungstenite`
  models the close frame explicitly; JVM's `HttpClient` WebSocket
  routes close through a callback. Capability contract requires
  "close returns after the local send is queued; peer-acknowledged
  close is best-effort observable via a subsequent `receive`
  returning `ok(none)`".
- **Workers hibernation.** CF Workers offers hibernating WebSocket
  connections that outlive the request. Not modelled in v1; a
  follow-up `wasmos:runtime/websocket-hibernation` capability can
  slot in beside the base one (same pattern as
  `http-streaming` beside `http`). Not blocking.
- **Browser lane composition.** `browser-wasi` continues to export
  only `wasi:*`. WebSocket reaches browser guests via
  `adapter-wasm-cm` (Layer 2) importing `wasmos:host/websocket` from
  `wasmos-host-js` (Layer 1). Same shape ADR-0005 §Composition
  already establishes for HTTP and timers — WebSocket is not a
  browser-wasi concern.

## Rollout

Per-backend, one PR each. Order mirrors ADR-0003 §Rollout:

1. **Add Layer 1 + Layer 3 WITs.** `wit/deps/wasmos-host/websocket.wit`
   + `wit/deps/wasmos-runtime/websocket.wit`. Both sync-shaped.
   Update `wasmos-runtime` worlds where appropriate.
2. **Wasmtime backend.** `tokio-tungstenite` blocking wrapper wired
   into `caps::websocket`; nested-store linker updated. Extends the
   pattern set by the wasmtime HTTP impl.
3. **Layer 2 in `adapter-wasm-cm`.** `WebsocketGuest` impl importing
   `wasmos:host/websocket`. Pillar-2 payoff commit.
4. **Browser backend.** `new WebSocket()` + SAB/Atomics.wait shim
   in `wasmos-host-js`. Extends the pattern set by
   `wasmos-host-js`'s HTTP + timers impls.
5. **Workers backend.** native `WebSocket` + JSPI shim. Subrequest
   accounting deferred to the capability-grant policy follow-up.
6. **Endive backend.** `java.net.http.HttpClient.newWebSocketBuilder()`
   wired into `JvmWasmosHost` alongside HTTP.
7. **WAMR backend.** `libwebsockets`. Lowest priority; edge/embedded
   deployments are less WebSocket-heavy than the other four.

Steps 1 + 2 + 3 are the minimum viable landing. Steps 4-7 are
per-backend pushes, each independently useful.

## Non-goals

- **Server-side WebSocket (accepting incoming upgrades).** Same
  posture as `wasi:http/incoming-handler` per browser-wasi Phase 4
  §3.2: server-side belongs on platform bridges that have a listen
  surface (`workers-wasi`, `deno-wasi`). Browsers and wasmtime-CLI
  don't listen; a future ADR handles server-side WebSocket when
  the workers-wasi lane matures.
- **WebTransport.** Different protocol, different capability. If
  a Pillar-1 story emerges for WebTransport, mint
  `wasmos:runtime/webtransport` alongside; do not overload this
  interface.
- **Sub-protocol negotiation policy.** The Layer-3 WIT surfaces
  `subprotocols` in `open-options`; policy about which subprotocols
  a guest may negotiate lives in the capability-grant schema
  (same follow-up as HTTP hostname allow-lists).
- **`browser:websocket` in browser-wit.** Explicitly not added.
  browser-wit's charter is browser primitives the browser-wasi
  bridge translates into `wasi:*` exports. WebSocket has no `wasi:*`
  target, so the primitive belongs in `wasmos:host/*` — where every
  backend implements it — not in `browser:*` where only browsers do.
