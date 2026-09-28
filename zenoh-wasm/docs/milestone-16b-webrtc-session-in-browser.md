---
milestone: M16b-webrtc-session-in-browser
date: 2026-07-31
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m16b-webrtc-session-e2e.sh
examples:
prerequisite_milestones:
  - M8-webrtc-two-browser
  - M15-net-zruntime-distributed-pubsub
followup_milestones:
  - M17a-m16b-repro-investigation
  - M19-webrtc-scale
  - M20-webrtc-mesh
summary: |
  Router-in-browser session-level WebRTC — two independent Chromium
  browsers exchange Zenoh pub/sub samples over a direct RTCDataChannel
  with no native router or TCP. Reuses M15's transport-agnostic wake +
  yield chain (patch 0025 + `PortableLink::read`) and adds only two
  pieces: per-`DataChannel` wake injection in the WebRTC host-impl and
  pump + mutex shims in the M8 driver. Three consecutive runs deliver
  25/25 samples in ~5 s each.
---
# Milestone 16-b — router-in-browser (session-level WebRTC)

Status: **shipped**. Two independent Chromium browsers can now exchange
Zenoh pub/sub samples via a direct WebRTC RTCDataChannel — no native
router, no zenohd, no TCP. Peer A publishes 25 samples on
`demo/m16b/echo`; peer B subscribes on `demo/m16b/**` and observes
25/25 in ~5 seconds (three consecutive runs).

## Executive summary

Session-level pub/sub between two browsers over WebRTC was documented
as blocked in M9 / patch 0021 (see
`docs/milestone-9-patch-0021-peer-mode-wasm.md` §6 "What's still
open"). Patch 0021 got both browsers to `session opened` — the
Init/Open FSM converged over the RTCDataChannel — but sample
propagation stalled because the wasm ZRuntime pool's TX/RX loops
never got polled. Same H4/H8 class of blocker that stalled
cross-session pub/sub on WebSocket until M15.

**M15 already did the transport-agnostic work.** Patch 0025 lands
`tokio::task::yield_now().await` inside upstream's `read_loop` and
`write_loop`, cfg-gated to `target_family = "wasm"`. The
`PortableLink::read` adapter in `crates/zenoh-wasm-link-external/`
absorbs `LinkError::Other("would-block")` via a `yield_now` retry
loop, cfg-gated the same way. Both apply verbatim to the WebRTC
link component's guest — the `webrtc-component`'s `GuestLink::read`
already maps `Ok(None)` from `data-channel.recv()` to
`LinkError::Other("would-block")` (identical shape to the ws-browser
component).

**What M16-b adds is exactly two things**:

1. **Wake injection at `crates/zenoh-wasm-m7-webrtc-demo/host-impl/
   webrtc.js`** — a per-`DataChannel` `setInterval` that fires every
   `WAKE_INTERVAL_MS` (default 800 ms) and, if a `recv` Promise is
   pending, resolves it with `undefined`. jco marshals `undefined`
   as WIT `None`; the webrtc-component's guest maps that to
   `would-block`; the M15 `PortableLink::read` retries with
   `yield_now`; the wasm scheduler gets a poll cycle. Byte-for-byte
   the same pattern M15 shipped for WebSocket, but pointed at
   `RTCDataChannel.onmessage` instead of `WebSocket.onmessage`.
2. **Pump + mutex wiring in the M8 driver** — the M8 harness talks
   to the raw jco-transpiled `session-webrtc.wasm` (it does NOT use
   the npm-package `Session` wrapper), so it needed its own copy of
   `Session.startPump()` and its own `WasmMutex`. Both are
   ~50-line shims that mirror the npm-package originals with the
   same semantics: pump ticks every 500 ms using `session.pump(1)`,
   pump uses `mutex.tryRun` (skip on contention), user WIT calls
   (`put`, `subscribe`, `nextSample`, `close`) use
   `mutex.runExclusive` (serialize).

The M9 driver's `assert=roundtripn` mode ties these together into a
25-sample round-trip. The `M16B_RESULT observed=N expected=M dt=Xms`
log line is parsed by `harness/orchestrator.mjs` and re-emitted as
`webrtc session roundtrip OK (two browsers, N/M samples received in
Xms)` — a distinct sentinel from M8's link-level line and M9's
session-open line.

**Definitive result** (three consecutive runs, `M16B_COUNT=25`,
`M16B_MIN=25`):

| Run | Observed | Duration |
|-----|----------|---------:|
| 1   | 25/25    | 5037 ms  |
| 2   | 25/25    | 5017 ms  |
| 3   | 25/25    | 5016 ms  |

The 5-second wall-clock is dominated by the publisher's inter-put
sleep — 25 puts × 50 ms between them = 1250 ms of intentional
pacing, plus ~2500 ms of post-publish settle time and ~1500 ms of
pre-publish settle time. Under a tighter schedule this could
compress well below 3 seconds; 5 s is chosen for parity with M11.

## The empirical chain

M8 → M9 (patch 0021) → M15 → M16-b (this milestone).

* **M8-webrtc-two-browser** shipped link-level two-browser WebRTC.
  Session-level failed because upstream Zenoh's wasm `start_peer`
  bailed.
* **M9 patch 0021** made wasm peer-mode work — both browsers reach
  `session opened` end-to-end via `start_peer`, with A initiator +
  B responder wiring through the per-session external registry.
  But sample propagation stalled at the H4/H8 barrier.
* **M15 net-zruntime-distributed-pubsub** fixed the H8 class for
  cross-session over WebSocket: patch 0025 upstream + wake injection
  at `host-impl/websocket.js` + `PortableLink` would-block absorption
  + pump `PARK_MS` tuning. Landed as 25/25 samples end-to-end.
* **M16-b (this milestone)** extends the M15 wake pattern to the
  WebRTC host-impl and lands the raw-bundle pump + mutex in the M8
  driver. Same 25/25 result, this time between two browsers with no
  router in the middle.

## The wake-injection extension

WebRTC's `data-channel.recv()` returns `option<list<u8>>` — identical
to `zenoh:host/websocket.recv`. Under JSPI, the guest's call is
wrapped in `WebAssembly.Suspending`; the wasm task stack suspends
until the JS-side Promise resolves. During that suspension:

* `RTCDataChannel.onmessage` fires normally and the JS-side push
  path continues to work.
* But tokio's current-thread scheduler cannot poll its timer wheel
  — the wasm stack is frozen and no scheduler code runs.
* Timer-wheel entries (KeepAlive, session-level heartbeats, TX/RX
  loop task wakeups) never fire, so the router lease expires at
  t≈10 s.

The wake tick every 800 ms resolves any pending `recv` Promise with
`undefined`. The WIT-lift on the guest side turns `undefined` into
`Ok(None)`; `webrtc-component::GuestLink::read` maps that to
`Err(LinkError::Other("would-block"))`; `PortableLink::read` catches
that magic string, calls `tokio::task::yield_now().await` to give
the scheduler a poll window, and retries. Real data arriving in the
mean time gets seen via a subsequent `onmessage`-triggered
`_pendingResolve`; the retry then sees `Ok(bytes)` and returns.

The webrtc host-impl file `crates/zenoh-wasm-m7-webrtc-demo/host-impl/
webrtc.js` grew by ~55 lines (the wake preamble + per-DataChannel
`setInterval` + three tear-down sites in `_onClose` / `_onError` /
`close`). M8's host-impl is a symlink to M7's, so the change lands
in one physical file.

**Bundle impact**: none. The wake injection lives entirely in the
JS host-impl. The `webrtc-component.wasm` binary is unchanged — its
`GuestLink::read` already handled the `None` branch (a M7-era
compatibility hedge that was previously unreachable under JSPI).
Composing `session-webrtc.wasm = wac plug session-component +
link-webrtc-component` yields the same byte count.

## Pump + mutex in the raw bundle

The npm-package's `Session` wrapper (`crates/zenoh-wasm-npm-package/
src/session.ts`) provides two pieces of infrastructure the M8 raw
driver lacked:

1. `Session.startPump()` — a `setInterval` that calls
   `raw.pump(PARK_MS=1)` every 500 ms, wrapped in
   `wasmMutex.tryRunExclusive`.
2. `wasmMutex.runExclusive` — a Promise-chain mutex that all user
   WIT calls (`put`, `subscribe`, `close`, ...) go through.

Both are load-bearing for M15+: without pump, the wasm ZRuntime
pool's spawned TX/RX loops never re-enter their `Runtime::block_on`
cycles between user WIT calls; without the mutex, a pump tick that
lands mid-`put` re-enters the wasm state machine and traps.

The M8 driver reaches the composed `session-webrtc.wasm` directly
via a jco-transpiled ES module — it does not go through the npm
package. So M16-b adds ~90 lines to `crates/zenoh-wasm-m8-webrtc-
two-browser-demo/harness/driver.js` that implement the same two
pieces, byte-for-byte equivalent:

* `class WasmMutex` — a minimal Promise-chain mutex with
  `runExclusive` and `tryRun`.
* `startPumpLoop(sess, mutex)` — `setInterval(..., 500)` that
  invokes `mutex.tryRun(() => sess.pump(1))`.

The five WIT call sites in `runSessionLevel` (`session.open`,
`sess.put`, `sess.subscribe`, `sub.nextSample`, `sub.close`,
`sess.close`) are wrapped in `mutex.runExclusive(...)`. The pump is
started immediately after `session.open` returns and stopped in a
`finally` before `sess.close`.

**Empirical validation of the re-entry trap**: the first M16-b run
(pump enabled, no mutex) traps at A's first `put` with
`RuntimeError: unreachable` at wasm frame 6456. That's a wasm-level
`unreachable` opcode — the classic panic-in-wasm shape, likely from
`tokio::time::sleep` being called on a runtime built without
`.enable_time()` (patch 0018) after the guest state machine got into
an unexpected sub-task order. Adding the mutex eliminates the trap
and delivers 25/25 samples on the very next run.

The `M9_ASSERT=sessionopen` legacy path is unchanged — it now runs
under the same pump + mutex, but since it does no put/subscribe the
mutex is only ever held by pump ticks. The M9 landing (`webrtc
session roundtrip OK (two browsers)`) still fires byte-identical.

## Peer-mode semantics — patch 0021 already there

The session-config shape is unchanged from M9:

```javascript
// Peer A (initiator, connect only):
{ mode: "peer", connect: { timeout_ms: 0, endpoints: ["ext/<token>:A"] },
  scouting: { multicast: { enabled: false } } }

// Peer B (responder, connect + listen):
{ mode: "peer", connect: { timeout_ms: 0, endpoints: ["ext/<token>:B"] },
  listen: { endpoints: ["ext/<token>:B"] },
  scouting: { multicast: { enabled: false } } }
```

Patch 0021 rewired wasm `start_peer` so B's `listen` entry drains
the pre-registered external link into `accept_link`, giving Zenoh's
Init/Open FSM a responder for A's InitSyn. That's still what makes
the session come up. M16-b is strictly about samples propagating
AFTER the session is up.

## Live round-trip transcript

Abbreviated from a fresh run of `bash scripts/m16b-webrtc-session-e2e.sh`:

```
[21:46:44.006] [A] session opened
[21:46:44.006] [A] pump: started (park=1ms, interval=500ms)
[21:46:45.514] [A] m16b: publishing 25 samples on demo/m16b/echo
[21:46:45.607] [A] m16b: put #1/25
[21:46:45.869] [A] m16b: put #5/25
[21:46:46.501] [A] m16b: put #10/25
...
[21:46:47.902] [A] m16b: put #25/25
[21:46:47.955] [A] m16b: publish loop done in 2441ms
[21:46:50.457] [A] pump: stopped
[21:46:50.457] [A] session closed

[21:46:44.023] [B] session opened
[21:46:44.023] [B] pump: started (park=1ms, interval=500ms)
[21:46:44.025] [B] m16b: subscribed demo/m16b/**, waiting for up to 25 samples
[21:46:46.054] [B] m16b: got #1/25 key=demo/m16b/echo payload=hello-m16b-...-A#0
[21:46:46.054] [B] m16b: got #5/25 key=demo/m16b/echo payload=hello-m16b-...-A#4
[21:46:47.210] [B] m16b: got #10/25 key=demo/m16b/echo payload=hello-m16b-...-A#9
[21:46:47.534] [B] m16b: got #15/25 key=demo/m16b/echo payload=hello-m16b-...-A#14
[21:46:49.042] [B] m16b: got #20/25 key=demo/m16b/echo payload=hello-m16b-...-A#19
[21:46:49.042] [B] m16b: got #25/25 key=demo/m16b/echo payload=hello-m16b-...-A#24
[21:46:49.042] [B] m16b: observed 25/25 in 5017ms
[21:46:49.042] [B] M16B_RESULT observed=25 expected=25 dt=5017ms

session roundtrip OK (two browsers)
webrtc session roundtrip OK (two browsers, 25/25 samples received in 5017ms)
```

Two INDEPENDENT Chromium processes (disjoint user data dirs, disjoint
CDP endpoints), no shared browsing context. The signalling server is
a separate Node process used only for SDP exchange + ICE candidate
relay; once the RTCDataChannel opens, all traffic goes strictly
between the two browsers over the DataChannel.

## Router-in-browser semantics: symmetric peers, no router

Neither browser is a "router" in the Zenoh sense of the word. Both
open sessions in **`mode: "peer"`**. Zenoh's peer mode is symmetric —
both sides own their own routing table, both sides can publish and
subscribe, both sides forward declarations to their peer(s).

The only asymmetry is the config-time distinction between the
FSM initiator (`connect` only) and the FSM responder (`connect` +
`listen`). That's a *handshake* asymmetry — once the transport is
up (`session opened`), both browsers run identical code paths for
routing, sample dispatch, and KeepAlive tracking. Neither can be
promoted or demoted to "router mode" without changing the config
literal.

**What this means for the product story**: browser-to-browser Zenoh
sessions with NO native router in the middle. Two Chrome tabs on
the same machine can gossip Zenoh sample streams over a WebRTC
DataChannel with zero server dependencies (past the initial SDP
handshake). Two Chrome tabs on different machines behind consumer
NATs would need a STUN/TURN relay for the initial ICE candidate
exchange — but STUN is a stateless refractor, and TURN, while
stateful, is a transport-layer relay that never sees the Zenoh
protocol payload. The wasm-side Zenoh runtime treats a
STUN/TURN-mediated DataChannel identically to a loopback DataChannel.

Session-level `put(...)` on A reaches `subscribe(...)` on B via B's
subscription being declared into B's routing table, then propagated
to A's routing table via B's TX loop (draining declarations across
the DataChannel) plus A's RX loop (installing the declaration into
A's routing table). A's put then routes locally — A's routing table
says "this key expr has a subscription on the remote peer" — and
the sample bytes go out A's TX loop, arrive at B's RX loop, and
land in B's per-subscription queue for `sub.nextSample()` to drain.

Nothing in this loop involves a router-mode Zenoh process. The
routing tables are per-peer, the propagation is peer-to-peer, and
sample dispatch is peer-to-peer. This is Zenoh peer mode operating
exactly the way it operates on native — the M16-b delta is only in
making the wasm-side scheduler actually run.

## Files touched

New:

* `docs/milestone-16b-webrtc-session-in-browser.md` (this document).
* `scripts/m16b-webrtc-session-e2e.sh` (110 lines) — turnkey
  reproducer that runs the M8 orchestrator with
  `M9_ASSERT=roundtripn` and prints the sample-count success line.

Modified:

* `crates/zenoh-wasm-m7-webrtc-demo/host-impl/webrtc.js` (~55 lines
  added, from 293 → 392 lines) — wake injection preamble, per-
  DataChannel `setInterval`, tear-down sites in `_onClose` /
  `_onError` / `close`. M8's `host-impl/webrtc.js` is a symlink to
  M7's; the change lands once and both crates pick it up.
* `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/driver.js`
  (~200 lines added, from 473 → 670 lines) — `WasmMutex`,
  `startPumpLoop`, M16-b sample constants, `assertMode ===
  'roundtripn'` publisher/subscriber loop, mutex-wrapping of all
  session-level WIT calls.
* `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/orchestrator.mjs`
  (~30 lines added) — `M16B_COUNT` / `M16B_MIN` env vars, `?count=`
  query-string pass-through, `M16B_RESULT` grep + rebroadcast on the
  session-level success path.
* `scripts/m8-webrtc-two-browser-e2e.sh` (2 lines added) — one for
  the jco `--async-exports session.pump` line (needed so the raw
  bundle's `sess.pump(1)` is `Suspending`), one for the
  `M9_ASSERT=roundtripn` EXPECT-string branch.

Unchanged:

* `crates/zenoh-wasm-link-webrtc-component/src/lib.rs` — the
  `GuestLink::read` `None`-to-`would-block` branch was already
  written by M7; the M15 `PortableLink::read` (workspace-side)
  already absorbs it.
* `wit/deps/host/webrtc.wit` — the existing
  `recv() -> result<option<list<u8>>, rtc-error>` accommodates the
  wake sentinel via `None` exactly as the WebSocket WIT does.
* No new upstream patches. Patches 0001-0023 + 0025 apply cleanly.
* `crates/zenoh-wasm-link-external/src/adapter.rs` unchanged — its
  M15 would-block absorption is transport-agnostic.

## Prior-round-trip regression outcomes

Spot-checked after M16-b landed:

| Test                                               | Outcome |
|----------------------------------------------------|---------|
| `scripts/m5p4-session-e2e.sh` (native session)     | `session roundtrip OK` + `get/queryable roundtrip OK` + `close-async roundtrip OK` |
| `scripts/m5p5-browser-session-e2e.sh` (Firefox)    | `session roundtrip OK` |
| `scripts/m7-webrtc-session-e2e.sh` (one Firefox)   | `webrtc link roundtrip OK` |
| `scripts/m7-npm-package-e2e.sh` (node + browser)   | `session roundtrip OK (node + browser)` |
| `scripts/m8-webrtc-two-browser-e2e.sh` (link-level) | `webrtc link roundtrip OK (two browsers)` |
| `scripts/m9-webrtc-session-e2e.sh` (`sessionopen`) | `webrtc session roundtrip OK (two browsers)` |
| `scripts/m11-cross-session-e2e.sh` (WS x2)         | `cross-session roundtrip OK: 20/25 samples received` |
| `scripts/m16b-webrtc-session-e2e.sh` (**new**)     | `webrtc session roundtrip OK (two browsers, 25/25 samples received in 5016ms)` |

Zero regressions. `cargo check --workspace` clean.

## Bundle size delta

The wake-injection change is in the JS host-impl. No wasm-crate rebuild
required. The M16-b transpile does add `session.pump` to the
`--async-exports` list — that changes the jco-generated `.js` glue
but does not change the underlying `.core3.wasm` (the pump WIT export
was already in the composed wasm; jco just now wraps it in
`WebAssembly.Suspending` for the guest). Post-jco wasm sizes:

| File                          |      Bytes |
|-------------------------------|-----------:|
| `session-webrtc.core.wasm`    |     56,888 |
| `session-webrtc.core2.wasm`   |     11,877 |
| `session-webrtc.core3.wasm`   |  2,417,242 |
| `session-webrtc.core4.wasm`   |     16,018 |
| **total**                     |  2,502,025 |

The M9 baseline was identical (patch 0021 alone doesn't move wasm
size; M9 doc §7 shows +8979 bytes on `session.core3.wasm` vs. M8,
mostly from patch 0021's added Rust code paths). M16-b adds nothing
to the wasm side.

## Follow-ups

* **STUN/TURN for cross-machine.** The M16-b harness runs on
  loopback host candidates only. Cross-machine peers behind consumer
  NATs need STUN for candidate discovery; symmetric-NAT / firewall-
  punched paths need TURN. The signalling server relays candidates
  transparently; the change is one line in `harness/driver.js`
  (`iceServers: [{urls: 'stun:stun.l.google.com:19302'}]`).
* **N-browser mesh.** Two-browser is the simplest peer-mode topology.
  Full mesh (each of N browsers has N-1 direct DataChannels) needs
  the signalling protocol extended to N-way pair-formation and an
  ICE-candidate multicast shape. Zenoh peer mode already handles
  the routing-table propagation for arbitrary peer counts; the
  scaling limit will be signalling + WebRTC DataChannel setup.
* **Leader election patterns.** With browser-to-browser Zenoh
  sessions, a natural next capability is leader election between
  browser peers — one wasm session declares itself the leader,
  others subscribe to a `demo/leader/**` keyspace. Zenoh has
  Liveliness tokens that would map cleanly to this; wiring them
  through the wasm session would be a modest patch.
* **Browser tabs as Zenoh microservices.** Once N-browser mesh is
  cheap, individual browser tabs (or Web Workers) can each be a
  Zenoh peer offering a distinct queryable. A tab that renders a
  chart could `subscribe` to the data-stream tab's `demo/temp/**`;
  the data-stream tab could `subscribe` to the config tab's
  `demo/config/**`. Zero server infrastructure, all in one browser.
* **Auto-adopt the pump-mutex shim into npm package.** The M8 driver
  re-implements 90 lines of what `Session` already does. If the npm
  package grew a `Session.openWithRawBundle(rawBundle, config)`
  entry point, the M8 driver could just import
  `@tegmentum/zenoh-wasm` and get all the M15/M16-b lifecycle for
  free. Nice-to-have, not blocking.
* **N-sample throughput demo.** M16-b caps at 25 samples with 50 ms
  inter-put spacing (~500 msg/s). A follow-up should stress the
  DataChannel: 1000 samples with no pacing, measure per-hop
  latency, plot the sample-arrival CDF. Should surface any
  head-of-line-blocking regressions in the wasm pump loop.

## Related documents

* `docs/milestone-15-net-zruntime-distributed-pubsub.md` — the wake +
  yield_now design that M16-b extends to WebRTC.
* `docs/milestone-15-verify-h8.md` — isolated H8 reproducer.
* `docs/milestone-8-webrtc-two-browser.md` — link-level two-browser
  WebRTC.
* `docs/milestone-9-patch-0021-peer-mode-wasm.md` — the peer-mode
  wasm patch that got both browsers to `session opened`.
* `patches/0021-zenoh-orchestrator-peer-mode-wasm.patch` — the
  patch M16-b builds on.
* `patches/0025-zenoh-read-loop-yield.patch` — the transport-agnostic
  yield that M16-b relies on but does not modify.
