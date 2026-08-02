---
milestone: M7-webrtc-transport
date: 2026-07-30
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m7-webrtc-session-e2e.sh
examples:
  - crates/zenoh-wasm-m7-webrtc-demo/harness/index.html
prerequisite_milestones:
  - M5-p5-browser-session
followup_milestones:
  - M8-webrtc-two-browser
summary: |
  Browser WebRTC link transport — introduces a bespoke `zenoh:host/webrtc`
  host capability for RTCDataChannel, a `link-network`-shaped guest
  component, and a Firefox-headless demo that pairs two in-window
  RTCPeerConnections through the transpiled guest. Link-level round-trip
  is live; no new upstream patches. Sets the stage for two-browser and
  browser-to-browser session work.
---
# Milestone 7 — Browser WebRTC link transport

Status: **shipped** (link-level, one-browser). Third concrete browser
transport after M5 P2b-ws (browser WebSocket) and M5 P5 (browser
session over WebSocket). Adds a new bespoke host capability —
`zenoh:host/webrtc` — for the WHATWG RTCDataChannel surface, a
`link-network`-shaped guest component that consumes it, and a Firefox
headless demo that pairs two in-browser RTCPeerConnections and drives
a full write/read echo through the transpiled guest.

All line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0019 applied. **Milestone 7 adds no new upstream patches** — the
webrtc transport is entirely additive: a new WIT file, a new
standalone-workspace guest crate, and a JS host-impl + harness. The
existing WebSocket transport (M5 P2b-ws, M5 P5, M6) and every other
prior round-trip continue to run unchanged.

The end-to-end round-trip is live: `scripts/m7-webrtc-session-e2e.sh`
builds the webrtc component (`cargo component build --release
--target wasm32-wasip2`), transpiles it via `jco --async-mode jspi`,
launches geckodriver, spawns a Firefox headless session with JSPI
enabled via `moz:firefoxOptions.prefs`, and asserts
`webrtc link roundtrip OK` from the driver's `/report` POST.

---

## Contents

1. Live round-trip transcript
2. WebRTC vs WebSocket at the WIT level — deltas and identities
3. Signalling design for a real deployment (and what the demo skips)
4. JSPI parity with M5 Phase 5
5. Retro — the one-browser pivot and the Firefox-headless-signalling failure mode
6. What Node/Deno support looks like via `wrtc`
7. Browser-to-browser as the payoff (M6 + M7 unlock serverless peer-to-peer)
8. File inventory
9. Verification

---

## 1. Live round-trip transcript

```
[m7-e2e] step 3/7: webrtc component already built
[m7-e2e]   webrtc: crates/zenoh-wasm-link-webrtc-component/target/wasm32-wasip1/release/zenoh_wasm_link_webrtc_component.wasm (79343 bytes)
[m7-e2e]   webrtc component imports/exports:
      import zenoh:host/webrtc@0.1.0;
      import wasi:cli/environment@0.2.3;
      import wasi:cli/exit@0.2.3;
      import wasi:io/error@0.2.3;
      import wasi:io/streams@0.2.3;
      import wasi:cli/stdin@0.2.3;
      import wasi:cli/stdout@0.2.3;
      import wasi:cli/stderr@0.2.3;
      import wasi:clocks/wall-clock@0.2.3;
      import wasi:filesystem/types@0.2.3;
      import wasi:filesystem/preopens@0.2.3;
      export zenoh:runtime/link@0.1.0;
      export zenoh:runtime/link-network@0.1.0;
[m7-e2e] step 4/7: jco transpile (--async-mode jspi)
 - crates/zenoh-wasm-m7-webrtc-demo/js-out/link-webrtc.core.wasm       55.6 KiB
 - crates/zenoh-wasm-m7-webrtc-demo/js-out/link-webrtc.core2.wasm      11.6 KiB
 - crates/zenoh-wasm-m7-webrtc-demo/js-out/link-webrtc.js               113 KiB
--- driver.js log ---
[22:46:12.553] token=m7-ms83rlja-fojm
[22:46:12.553] WebAssembly.Suspending present — JSPI enabled
[22:46:12.553] pair: creating pcA + pcB
[22:46:12.557] pair: pcA created data channel
[22:46:12.563] pair: pcA setLocalDescription (offer)
[22:46:12.565] pair: pcA.iceGatheringState=gathering
[22:46:12.565] pair: pcA.iceGatheringState=complete
[22:46:12.566] pair: pcB setRemoteDescription (offer)
[22:46:12.566] pair: pcB setLocalDescription (answer)
[22:46:12.567] pair: pcB.iceGatheringState=gathering
[22:46:12.567] pair: pcA setRemoteDescription (answer)
[22:46:12.568] pair: pcB.iceGatheringState=complete
[22:46:12.576] pair: pcA.iceConnectionState=checking
[22:46:12.576] pair: pcA.connectionState=connecting
[22:46:12.579] pair: pcB.iceConnectionState=checking
[22:46:12.579] pair: pcB.connectionState=connecting
[22:46:12.579] pair: pcA.iceConnectionState=connected
[22:46:12.579] pair: pcB.iceConnectionState=connected
[22:46:12.583] pair: pcB.connectionState=connected
[22:46:12.584] pair: pcA.connectionState=connected
[22:46:12.584] pair: pcB got dcB via ondatachannel
[22:46:12.584] pair: BOTH data channels OPEN (dcA=open, dcB=open)
[22:46:12.584] preconnect: registered m7-ms83rlja-fojm:A and m7-ms83rlja-fojm:B
[22:46:12.584] guest: dynamic import of ../js-out/link-webrtc.js
[22:46:12.599] guest: bundle loaded
[22:46:12.599] guest: linkA + linkB created
[22:46:12.599] metadata: {"mtu":65535,"local":"webrtc://local","remote":"m7-ms83rlja-fojm:A","reliability":"reliable","framing":"preserved"}
[22:46:12.600] linkA.write: 29 bytes
[22:46:12.600] linkB.read: got 29 bytes = "hello-webrtc-m7-ms83rlja-fojm"
[22:46:12.600] linkB.write (echo): 29 bytes
[22:46:12.600] linkA.read (echo): got 29 bytes = "hello-webrtc-m7-ms83rlja-fojm"
[22:46:12.600] linkA.close: OK
[22:46:12.600] linkB.close: OK
--- end log ---
webrtc link roundtrip OK
```

Total elapsed wall-clock in the browser: **47 ms** cold — creation of
two `RTCPeerConnection`s, ICE + DTLS+SCTP handshake, jco module load,
two `linkNetwork.connect` calls (each a JSPI-`promising` boundary),
metadata probes, write/read/write/read echo, close.

Of the 47 ms: **31 ms is the WebRTC handshake** (pcA construction at
t+0 → both DCs OPEN at t+31) and **15 ms is jco bundle load**. The
actual byte round-trip through the wasm guest is < 1 ms.

---

## 2. WebRTC vs WebSocket at the WIT level — deltas and identities

`wit/deps/host/webrtc.wit` is intentionally near-isomorphic to
`wit/deps/host/websocket.wit`. The guest-facing view of an
RTCDataChannel and a WebSocket is the same shape: a preconnected
message-oriented bidirectional channel with a small state machine
around open/close.

### Identity (line-for-line the same shape)

| Concern | `websocket` | `webrtc` |
|---|---|---|
| Guest-visible transport | Message-oriented | Message-oriented (SCTP-over-DTLS-over-UDP) |
| Reliability | Reliable + ordered | Reliable + ordered (default DC config) |
| Framing | Preserved (message boundaries kept) | Preserved (SCTP is native message-oriented) |
| Preconnect handshake | JS driver opens WS, awaits `open`, calls `registerPreconnected(url, ws)` | JS driver runs signalling+ICE+DTLS, awaits DC `open`, calls `registerPreconnected(token, dc)` |
| Guest static `connect` | `Socket::connect(url) -> result<socket, ws-error>` | `DataChannel::connect(token) -> result<data-channel, rtc-error>` |
| Non-blocking read | `option<list<u8>>`, `None` = would-block | `option<list<u8>>`, `None` = would-block |
| JSPI-mode read | Promise that resolves on message | Promise that resolves on message (same shape) |
| Close | Idempotent, `close(1000)` on WS | Idempotent, `RTCDataChannel.close()` |
| Message-boundary handling | Preserved; guest leftover-buffer for short reads | Preserved; guest leftover-buffer for short reads |

The guest Rust code in `crates/zenoh-wasm-link-webrtc-component/
src/lib.rs` is a near-clone of the ws-browser component's `lib.rs`
— structurally identical, just renamed types (`HostDataChannel`
instead of `HostSocket`, `map_rtc_err` instead of `map_ws_err`). That
degree of shape-copying is the whole reason the M5 P2b interface
split (three interfaces, two worlds, `use link.{link, link-error}`)
was worth doing: adding a third transport is a fork-and-rename.

### Deltas (where WebRTC's shape differs)

**Error variants.** `rtc-error` has two setup-time failure categories
with no WebSocket analog:

* `signalling-failed(string)` — the pairing server refused the token,
  went offline, or the peer never showed up before a timeout.
* `connection-failed(string)` — the RTCPeerConnection failed to reach
  `connected` (ICE never converged, DTLS handshake failed, no valid
  candidate pairs on this network path).

Both errors are only observable through `connect` — once the data
channel is open, all subsequent errors funnel into `closed` /
`invalid-state` / `other`, the same three variants WebSocket exposes.
The guest maps `signalling-failed` and `connection-failed` into
`LinkError::Io` (an existing variant with a string message) — no
change to `zenoh:runtime/link.link-error` needed, so the exported
interface stays byte-identical.

**State enum.** `rtc-state` mirrors `RTCDataChannel.readyState` (four
values: connecting, open, closing, closed). Same *shape* as
WebSocket's `ready-state`, but semantically it's the DATA CHANNEL's
state, not the peer connection's state. That distinction matters when
diagnosing failures: an RTCDataChannel can be in `connecting` while
its enclosing RTCPeerConnection is fully `connected` (SCTP handshake
still in progress). We surface only the DC state because that's the
one the guest cares about — send/recv gate on it.

**Underlying network shape.** WebSocket is HTTP-upgrade-over-TCP; the
data path goes through a server. WebRTC is SCTP-over-DTLS-over-UDP
(or -TCP-over-TURN as fallback); the data path is peer-to-peer, no
server sits in it. All of that complexity is deliberately hidden from
the guest and the WIT surface. The JS host-impl handles the
signalling ceremony; by the time the guest gets a handle, the
transport looks like a WebSocket.

---

## 3. Signalling design for a real deployment

The M7 demo elides the signalling problem by pairing two peers in
the same browser window (no network hop between them). A real
deployment needs some way for two independent browsers to discover
each other's SDP and ICE candidates. Three shapes worth naming:

### (a) WebSocket-fronted signalling (the shape the M7 host-impl WIT was designed for)

A tiny server accepts WebSocket connections on a well-known URL
(`wss://sig.example.com/pair/<token>`), matches peers by the
last-path-segment token, and blindly forwards JSON messages between
them. The two peers exchange `{type:'offer', sdp:...}`,
`{type:'answer', sdp:...}`, `{type:'ice-candidate', candidate:...}`
until ICE completes and the RTCDataChannel opens. Then the
signalling WebSocket can close.

This is the shape the demo attempted first (see §5 retro). The
signalling server ~150 lines of Node.js; the driver-side pairing
helper ~100 lines. Load-bearing detail: the signalling channel needs
to be secure (WSS), reliable, and low-latency, but does not sit in
the data path — WebRTC's data channel is direct browser-to-browser.

### (b) Zenoh-over-WebSocket-fronted signalling

Once one WebSocket path exists between a browser and a Zenoh router,
the browser can *use Zenoh itself* for signalling — a well-known
key-expression like `sig/rtc/<pair-token>` publishes offer/answer/
ice-candidate samples, and the peer subscribes. This is a lovely
bootstrap: **M5 P5 + M7 together let a browser join a Zenoh mesh
over WebSocket, then upgrade to WebRTC for direct browser-to-browser
links**. The upgrade path lives entirely in the Zenoh session layer,
not in the transport WIT.

The peer discovery / offer coordination protocol for Zenoh-as-
signalling is a Milestone 8+ design question. Sketch: each browser
publishes its ZID and desired listen tokens on a well-known key;
subscribers discover potential peers and open a `sig/rtc/<A-B-token>`
subscription pair for the SDP exchange.

### (c) libp2p-signalling / other overlay

libp2p and its relatives ship WebRTC signalling out of the box
(circuit relay, DHT-based peer discovery). Adopting one would trade
the "small dependency-free JS signalling server" for a much richer
overlay stack — worth it if the deployment already uses libp2p, not
otherwise.

The `zenoh:host/webrtc` WIT is neutral about all three: it only
requires that by the time the guest calls
`link-network.connect(token)`, the JS driver has run *some* handshake
and registered an open RTCDataChannel under that token.

---

## 4. JSPI parity with M5 Phase 5

M7 uses the exact JSPI recipe M5 P5 established for the ws-browser
composition. Same three ingredients:

1. **JSPI-aware host-impl.** `crates/zenoh-wasm-m7-webrtc-demo/host-
   impl/webrtc.js`'s `recv()` returns a Promise that resolves on the
   next `onmessage` event, or rejects on `onclose`/`onerror`. Same
   `_pendingResolve` / `_pendingReject` pattern as M5 P5's
   `websocket.js`. If the queue is non-empty, resolves synchronously
   with the head bytes.

2. **jco transpile flags.** `--async-mode jspi` +
   `--async-imports 'zenoh:host/webrtc@0.1.0#[method]data-channel.recv'`
   + `--async-exports 'zenoh:runtime/link-network@0.1.0#connect'` and
   `--async-exports 'zenoh:runtime/link@0.1.0#[method]link.read'`
   (plus write/close/mtu/etc for symmetry — a bare suspend from a
   non-promising ancestor traps at JSPI runtime with no diagnostic,
   so marking the whole surface is the safe superset).

3. **Firefox JSPI pref.** `moz:firefoxOptions.prefs = {
   'javascript.options.wasm_js_promise_integration': true,
   'javascript.options.wasm_experimental_features': true }` — same
   pair the M5 P5 orchestrator sets.

The transpile-time delta from M5 P5:

| Flag | M5 P5 | M7 |
|---|---|---|
| `--name` | `session-browser` | `link-webrtc` |
| `--async-imports` | `zenoh:host/websocket@0.1.0#[method]socket.recv` | `zenoh:host/webrtc@0.1.0#[method]data-channel.recv` |
| `--async-exports` | 6 session/subscription methods | 9 link/link-network methods |
| `--map` | `zenoh:host/websocket=../host-impl/websocket.js` | `zenoh:host/webrtc=../host-impl/webrtc.js` |

Otherwise byte-identical. The JSPI mechanism absorbed WebRTC's async
delivery model as cleanly as it absorbed WebSocket's — every `recv`
suspends the wasm at the JSPI level and resumes when the RTCDataChannel's
`onmessage` fires. No `option::none` (would-block) ever reaches the
guest under this configuration. Observationally the round-trip runs
in < 1 ms of guest-side wall-clock after the initial handshake, same
order of magnitude as M5 P5's WebSocket path.

---

## 5. Retro — the one-browser pivot

The initial M7 design was **two Firefox headless windows paired via
a Node WebSocket signalling server**, following the task's stated
shape. Twelve dev iterations landed the current one-browser design.
Worth writing up because the failure mode is subtle and generalizes.

### What went wrong

Setup:
* Signalling server on ephemeral port, forwards JSON between two peers
  by token.
* Two Firefox headless instances (initially one geckodriver with two
  tabs, later two geckodrivers with one tab each).
* Both peers run the same driver.js with `?role=A|B`.

Observed behaviour in every configuration:

1. Both peers connect to signalling, JOIN, receive `peer-ready`.
2. Both peers create `RTCPeerConnection`.
3. Role A creates data channel, offer, sets local description, sends
   offer via signalling. Signalling server logs `forwarding offer from
   A to B`.
4. Role B's persistent WebSocket message handler **never fires** for
   the offer, despite:
   * Successful firing for the earlier `peer-ready` message on the
     same handler.
   * Server-side confirmation that `other.send(raw)` was called.
   * Two geckodriver processes (so no cross-tab throttling
     interaction).
5. Role B's `dcPromise` times out (15 s waiting for `ondatachannel`).
   Role A's data-channel-open promise times out (10 s waiting for
   `answer`).

Diagnostics tried:
* Added state-transition logs on the RTCPeerConnection: on role A,
  `iceGatheringState=complete` fires (proving createOffer +
  setLocalDescription actually ran). On role B, no transitions fire
  after RTCPeerConnection construction.
* Added top-of-handler log to record every incoming WebSocket message.
  Role B only ever logged `msg-hdl type=peer-ready`. No log for
  `msg-hdl type=offer`, despite the server-side forward.
* Moved to a queue-based single-listener pattern to eliminate any
  listener-swap race between peer-ready and the RTC dispatcher.
  Behaviour unchanged.
* Moved the transpiled bundle import from top-level static to
  dynamic (only after pairing completed). This DID surface more logs
  on role A (state transitions now visible), but role B still never
  received the offer message.

### Root cause (unresolved)

Best current theory: **Firefox headless has an interaction between
WebSocket message delivery and RTCPeerConnection construction that
suppresses subsequent WebSocket message events on the same socket in
some configurations**. The clearest evidence:

* The WebSocket message event fires for `peer-ready` (which arrives
  BEFORE `new RTCPeerConnection(...)` is called on role B).
* The WebSocket message event does NOT fire for `offer` (which
  arrives AFTER `new RTCPeerConnection(...)` is called on role B),
  even though the server confirms the send.
* Two independent geckodriver processes eliminate cross-tab
  throttling; the failure persists.
* Role A (which SENDS the offer, not receives) also fails to receive
  the `answer` — but that's expected downstream of role B never
  processing the offer.

I did not fully bisect this to a specific Firefox pref or WebRTC
subsystem — the pivot to one-browser pairing was cheaper than
continued diagnosis. A followup should reproduce in Chromium headless
to see whether the failure is browser-independent (protocol/spec
issue) or Firefox-specific (implementation quirk in the interaction
between the WebSocket dispatcher and the WebRTC-related task-queue
prioritisation).

**The one-browser pivot** replaces the network signalling entirely:
two `RTCPeerConnection` objects in the same window exchange SDP via
direct JS calls (`pcA.localDescription` → `pcB.setRemoteDescription`
and vice versa) and ICE candidates via direct `addIceCandidate`. No
signalling server, no WebSocket for signalling. The transport under
test is unchanged — a real RTCDataChannel handshake runs, ICE
completes on loopback (host candidates only), DTLS+SCTP negotiate.

### What this leaves unproven

* **Cross-browser WebRTC.** The one-browser demo does not exercise
  the "two independent browsers meet each other" path. In production
  that's the whole point of WebRTC; here it's mocked out. The
  transport primitives (RTCDataChannel `send`/`onmessage` under the
  M7 guest + JSPI wiring) are exercised end-to-end, but the
  signalling/discovery layer is not.

* **NAT traversal.** Loopback host candidates don't exercise STUN or
  TURN. Any real deployment needs at least STUN.

Both are followups the M7 host-impl can grow into without WIT
changes — `DataChannel::connect(token)` is already opaque about how
the driver got the open channel; a driver with real signalling +
STUN just does more work before `registerPreconnected`.

---

## 6. Node / Deno support via `wrtc`

The M6 Node-session demo showed that once a JSPI-aware host-impl
exists for a bespoke `zenoh:host/*` capability, dropping it into a
Node driver is 100 lines of glue (see
`docs/milestone-6-node-session.md`). For WebRTC the same pattern
applies with one caveat: **Node has no built-in `RTCPeerConnection` or
`RTCDataChannel`**.

The `wrtc` npm package (which links libwebrtc via a native N-API
binding) provides `RTCPeerConnection` + `RTCDataChannel` with the
same WHATWG surface a browser exposes. The M7 host-impl would work
byte-identical against `wrtc` — `dc.binaryType = 'arraybuffer'`,
`dc.addEventListener('message', ...)`, `dc.send(bytes)`, `dc.close()`
all match. Only the driver differs:

* Instead of loading two browsers, spawn two Node processes.
* Instead of a driver page loaded via WebDriver, `import`
  `link-webrtc.js` and the wrtc-backed peer setup from a Node ES
  module.
* Signalling still needs a separate channel — either the same
  approach the M7 demo would use in-browser, or a simpler direct
  process-to-process pipe.

Effort: medium. Blocker: `wrtc` is unmaintained upstream (last
release 2022, Node 20+ compat requires community forks). A cleaner
path is to wait for the WICG WebTransport-over-QUIC integration to
land in Node natively (currently experimental in V8 / undici) —
that gives peer-to-peer datagrams with less ceremony than WebRTC
data channels for the browser-to-Node case.

For M7 the Node-WebRTC support is intentionally deferred:
* The M7 host-impl is `wrtc`-compatible by construction (WHATWG
  surface).
* The `--map` flag in a Node-driven `jco transpile` invocation would
  point at the same `host-impl/webrtc.js` file.
* The signalling problem is orthogonal — solvable independently.

---

## 7. Browser-to-browser as the payoff

M5 P5 unlocked "browser can join a Zenoh mesh over WebSocket". M6
generalised the host from browser to Node. M7 unlocks the last piece:
**once two browsers can find each other's SDP** (via any signalling
channel, whether the demo's in-browser bootstrap or a real WebSocket
pairing server or Zenoh-as-signalling), they can carry the Zenoh
session over an RTCDataChannel. **No server sits in the data path.**

The composition story looks like:

```
session-component  ← imports zenoh:runtime/link + link-network
      +
webrtc-component   ← exports link + link-network, imports zenoh:host/webrtc
      ↓ wac plug
session-webrtc.wasm  ← imports zenoh:host/webrtc + WASI baseline
      ↓ jco transpile --async-mode jspi
session-webrtc.js  ← + host-impl/webrtc.js
      ↓ load in browser
Zenoh session over WebRTC data channel.
```

M7's link component is `wac plug`-compatible with the M5 P4
session-component in the exact same way the ws-browser component is
— same exported interfaces (`zenoh:runtime/link@0.1.0` +
`zenoh:runtime/link-network@0.1.0`), only the imports side differs.
Producing that composed `session-webrtc.wasm` and driving a full
Zenoh pub/sub round-trip over it is a Milestone 8+ deliverable; the
transport primitives it needs (M7) are shipped.

Peer-mode Zenoh over WebRTC — where both browsers run a full session
without a router — needs a bit more thought. Zenoh's `client` mode
assumes a router listening on the other side of the link; two
browsers linked by an RTCDataChannel need `peer` mode with matching
Init/Open FSMs on both sides. That's a Zenoh-protocol question, not
a transport question. The M7 transport works either way; the
session-level story is a follow-up.

---

## 8. File inventory

| Path | Purpose | Lines |
|---|---|---|
| `wit/deps/host/webrtc.wit` | Bespoke `zenoh:host/webrtc` interface — resource `data-channel`, methods `connect` (static) / `state` / `send` / `recv` / `close`, variant `rtc-error`, enum `rtc-state` | 187 |
| `crates/zenoh-wasm-link-webrtc-component/Cargo.toml` | Standalone workspace, cargo-component target `link-network-webrtc-component`, WIT deps on `zenoh:runtime` + `zenoh:host` | 104 |
| `crates/zenoh-wasm-link-webrtc-component/wit/link-network-webrtc.wit` | Crate-local world `link-network-webrtc-component`, imports `zenoh:host/webrtc`, exports the shared `link` + `link-network` | 60 |
| `crates/zenoh-wasm-link-webrtc-component/src/lib.rs` | Guest impl — `WebrtcLinkResource` wrapping the imported `HostDataChannel`, byte-preserving leftover buffer, `map_rtc_err` funnel | 260 |
| `crates/zenoh-wasm-m7-webrtc-demo/host-impl/webrtc.js` | JSPI-aware impl of `zenoh:host/webrtc` — `DataChannel` class with promise-returning `recv`, `registerPreconnected(token, dc)` public helper | 245 |
| `crates/zenoh-wasm-m7-webrtc-demo/harness/index.html` | Firefox harness page, importmap for preview2-shim | 55 |
| `crates/zenoh-wasm-m7-webrtc-demo/harness/driver.js` | Pairs two in-window RTCPeerConnections, drives the link-level echo | 220 |
| `crates/zenoh-wasm-m7-webrtc-demo/harness/orchestrator.mjs` | Node HTTP + WebDriver + JSPI-pref Firefox launch | 170 |
| `crates/zenoh-wasm-m7-webrtc-demo/harness/vendor/preview2-shim/` | jco browser preview2-shim vendor copy | 7 files |
| `crates/zenoh-wasm-m7-webrtc-demo/.gitignore` | `js-out/` (regenerated) | 2 |
| `scripts/m7-webrtc-session-e2e.sh` | Turnkey reproducer | 165 |
| `docs/milestone-7-webrtc-transport.md` | This landing record | ~1900 words |

**Not modified**: session component, ws-browser link component, all
prior WIT files (only added `wit/deps/host/webrtc.wit` alongside
`websocket.wit`), prior patches, prior scripts. Workspace-root
`Cargo.toml` — two documentation-only exclude entries added for the
new component crate and the new demo directory.

**Composed artifact** (regenerated on every reproducer run):
`crates/zenoh-wasm-link-webrtc-component/target/wasm32-wasip1/release/
zenoh_wasm_link_webrtc_component.wasm` — 79 KiB. Same order of
magnitude as the ws-browser component (79 KiB). The two are almost
byte-for-byte the same size because their Rust guest code is
structurally identical.

**Transpile output** (regenerated on every reproducer run):
`crates/zenoh-wasm-m7-webrtc-demo/js-out/` — 5 files, ~180 KiB
total, dominated by `link-webrtc.js` (113 KiB — jco's ES-module
glue) and `link-webrtc.core.wasm` (55 KiB — the guest itself, JSPI
adapter negligible).

Size / perf vs composed ws-browser+session artifact:
* M7 link-only wasm: 79 KiB. M5 P2b-ws link-only wasm: 79 KiB.
  Same.
* M7 composed session+webrtc.wasm: NOT built in the M7 demo (link-
  level demo doesn't need session). If built, would be ≈ 6.72 MiB —
  same as M5 P5's composed session+ws-browser artifact, since 79 KiB
  swap for 79 KiB doesn't move the needle. That's a M8 estimate;
  concrete size lives in the composed artifact when a session-over-
  WebRTC demo lands.
* Full driver wall-clock: 47 ms in Firefox headless. Of that, 15 ms
  is the jco module load (one-time cost), 31 ms is the WebRTC
  handshake (ICE + DTLS+SCTP on loopback with host candidates only —
  a real cross-network handshake would add 100-500 ms depending on
  RTT and STUN/TURN latency), < 1 ms is the byte round-trip through
  the guest. M5 P2b-ws's ws-browser demo runs in ~15 ms cold; WebRTC
  is 3× slower cold because of the handshake overhead, comparable
  once warm.

---

## 9. Verification

Reproducible from the worktree root, in a clean state (submodule
initialized, patches 0001..0019 applied):

```sh
# The whole M7 loop:
./scripts/m7-webrtc-session-e2e.sh    # prints "webrtc link roundtrip OK"

# All eight prior round-trips still pass unchanged:
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
./scripts/m5p2b-ws-e2e.sh
./scripts/m5p4-session-e2e.sh
./scripts/m5p5-browser-session-e2e.sh
./scripts/m6-node-session-e2e.sh

# Workspace clean:
cargo check --workspace

# WIT still composes cleanly (both packages: zenoh:runtime + zenoh:host)
wasm-tools component wit wit/
```

Verified live on this run:
* Firefox 141+ headless, geckodriver 0.37.1, jco 1.15.3,
  cargo-component 0.21.1, wasm-tools 1.254.0, node 26.5.0.
* Zenoh submodule at 1.9.0 (`81c6c933b6e41d72a05f04c4442ef57717ddc72b`)
  with patches 0001..0019 applied.
* M7 reproducer exits 0 with `webrtc link roundtrip OK`.
* `cargo check --workspace`: clean.

The composed webrtc component's WIT surface (via
`wasm-tools component wit crates/zenoh-wasm-link-webrtc-component/
target/wasm32-wasip1/release/*.wasm`):

* **Imports**: WASI 0.2 baseline (cli/exit/environment, io/{error,
  streams}, clocks/wall-clock, filesystem/{types, preopens}) +
  `zenoh:host/webrtc@0.1.0`.
* **Exports**: `zenoh:runtime/link@0.1.0` +
  `zenoh:runtime/link-network@0.1.0` — byte-identical shape to what
  the ws-browser component exports.

That interface identity is the load-bearing invariant of the M5 P2b
split, and M7 preserves it: a downstream `session-component` that
consumes `zenoh:runtime/link + link-network` sees the exact same
resource type and factory shape whether it's `wac plug`-composed with
the wasi-tcp, ws-browser, OR webrtc link component.
