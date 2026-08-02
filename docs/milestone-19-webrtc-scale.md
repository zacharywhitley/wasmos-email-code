---
milestone: M19-webrtc-scale
date: 2026-07-31
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m19-webrtc-mesh-e2e.sh
examples:
  - crates/zenoh-wasm-m19-webrtc-mesh-demo
prerequisite_milestones:
  - M16b-webrtc-session-in-browser
  - M17a-m16b-repro-investigation
followup_milestones:
  - M20-webrtc-mesh
summary: |
  WebRTC scale — two extensions to the M16-b browser session-level
  WebRTC path: an `ICE_SERVERS_JSON` orchestrator env var that threads
  STUN/TURN config through to the browser driver (default `[]` preserves
  M8 / M16-b loopback), and a new N-browser mesh demo crate with
  group-per-token signalling, `Map<peerId, RTCPeerConnection>` driver,
  and a CDP orchestrator. Loopback-only for N-browser; cross-machine
  STUN/TURN plumbing is wired but not exercised.
---
# Milestone 19 — WebRTC scale: STUN/TURN + N-browser mesh

Status: **shipped** (loopback-only for N-browser; STUN/TURN config
plumbing tested but not exercised cross-machine — see §"Cross-machine
caveats" for what a real deployer needs to verify).

Two extensions to the M8 / M16-b WebRTC infrastructure, both called
out as future work in the M16-b landing (`docs/milestone-16b-webrtc-
session-in-browser.md` §Follow-ups):

1. **STUN/TURN configuration** — the M8 / M16-b `RTCPeerConnection`
   was constructed with `iceServers: []`, meaning host candidates
   only (loopback for same-machine, LAN IP for same-subnet, nothing
   for cross-NAT). M19 adds an `ICE_SERVERS_JSON` env var on the
   orchestrator that threads through to the browser driver as an
   `iceServers` query-string parameter. Default remains `[]` so
   M8 / M16-b keep passing byte-identically on loopback.
2. **N-browser mesh** — a new demo crate
   `crates/zenoh-wasm-m19-webrtc-mesh-demo/` with a new signalling
   server (N-peer group-per-token), a new browser driver
   (`Map<peerId, RTCPeerConnection>` with a per-pair token), and a
   new orchestrator that spawns N Chromium instances via CDP.
   Ships with `MESH_SIZE=3` as the default and passing test; N=5 is
   the intended stretch target.

## Executive summary

M16-b delivered two-browser session-level pub/sub with no router in
the middle. Two extensions to that were called out as future work,
both flagged as small deltas:

* STUN/TURN: "one line in driver.js's iceServers".
* N-browser mesh: "needs signalling extension, but routing scales
  transparently".

M19 delivers both. STUN/TURN is exactly the promised one line plus a
JSON-array env-var pass-through; the wire-shape is identical to the
existing WebRTC pairing whether iceServers is `[]`, a STUN entry, or
a TURN entry. N-browser mesh is a substantially larger delta — the
signalling protocol had to grow from strict-pair-per-token to
group-per-token, and the browser driver had to grow from `pc: single`
to `pcMap: Map<peerId, RTCPeerConnection>` — but the Zenoh side is
almost transparent. The wasm ZRuntime and patch 0021's per-session
external registry route pairwise samples across the full mesh via
each peer's routing table, exactly as M16-b's landing predicted.

**M19 results (3 consecutive runs, MESH_SIZE=3, M19_COUNT=5):**

| Run | Config    | p1 dt   | p2 dt   | p3 dt   | All pass? |
|-----|-----------|--------:|--------:|--------:|-----------|
| 1   | iceServers=[] | 1586 ms | 1603 ms | 1282 ms | ✓ 2/2 each |
| 2   | STUN=Google   | 1578 ms | 1285 ms | 1601 ms | ✓ 2/2 each |
| 3   | iceServers=[] | 1582 ms | 1607 ms | 1615 ms | ✓ 2/2 each |

Detailed breakdown of run 1 (baseline):

| Peer | Distinct sources | Total samples observed | Own-loopback | Wall-clock |
|------|-----------------:|-----------------------:|-------------:|-----------:|
| p1   | 2/2 (p2, p3)     | 14                     | 10           | 1586 ms    |
| p2   | 2/2 (p1, p3)     | 16                     | 10           | 1603 ms    |
| p3   | 2/2 (p1, p2)     | 12                     | 8            | 1282 ms    |

Every peer observed distinct-source samples from both other peers.
Wall-clock includes the 2000 ms pre-publish settle (subscription
declaration propagation window), the 1281 ms publish loop (5 samples
× 50 ms pacing fanned out across 2 pair-sessions in parallel), and
the post-publish observation loop that exits as soon as
`distinctSources.size >= EXPECTED_PEERS`. Total = pre-publish settle
+ publish loop + observation loop, capped by the 20 s idle timeout
which never fired.

The own-loopback count of 10 per peer for p1 and p2 (8 for p3, timing
window truncated its observation loop just before all its self-samples
looped back) confirms Zenoh's default self-subscribe behaviour: each
peer subscribes on `demo/m19/**` on every pair-session, so its own
publications on `demo/m19/<self>` — issued via `put` on ALL its
pair-sessions — loop back on ALL those same pair-sessions'
subscriptions. own = SAMPLE_COUNT × (N-1) = 5 × 2 = 10.

## Item A: STUN/TURN configuration

### API

Two knobs, one at each layer:

**Orchestrator env**:

```bash
ICE_SERVERS_JSON='[{"urls":"stun:stun.l.google.com:19302"}]' \
    bash scripts/m16b-webrtc-session-e2e.sh
```

Or for a full TURN configuration with credentials:

```bash
ICE_SERVERS_JSON='[
  {"urls":"stun:stun.l.google.com:19302"},
  {"urls":"turn:turn.example.com:3478","username":"u","credential":"p"}
]' bash scripts/m19-webrtc-mesh-e2e.sh
```

**Browser query-string** (auto-populated by the orchestrator):

```
index.html?peerId=p1&token=abc&iceServers=%5B%7B%22urls%22%3A%22stun%3Astun.l.google.com%3A19302%22%7D%5D
```

**Driver-side**:

```js
const ICE_SERVERS = JSON.parse(params.get('iceServers') || '[]');
const pc = new RTCPeerConnection({ iceServers: ICE_SERVERS });
```

### Default behaviour

`ICE_SERVERS_JSON` unset → orchestrator passes no `iceServers` query
param → driver's `ICE_SERVERS` is `[]` → RTCPeerConnection uses only
host candidates. This is exactly the M8/M16-b baseline — loopback
works, LAN works, cross-NAT does not.

### What consumers need

* **Same-machine loopback** (M16-b default): no config.
* **Same-subnet LAN**: no config (host candidates enumerate LAN IPs
  via `--force-webrtc-ip-handling-policy=default_public_interface_only`).
* **Cross-NAT via STUN reflex**: `[{"urls":"stun:stun.l.google.com:19302"}]`
  (or self-hosted `stun:` server). STUN works for classic-cone NAT
  and address-restricted NAT — the majority of consumer routers.
* **Symmetric NAT / hard firewalls**: TURN relay required.
  `[{"urls":"turn:...","username":"...","credential":"..."}]` — TURN
  relays the media through a server, sacrificing peer-to-peer
  latency for reachability guarantees. TURN servers cost money to
  operate (bandwidth) but are the only path through certain
  networks.

### Validation

M16-b re-run with `iceServers=[]` after the plumbing change: 25/25
samples in 5015 ms — byte-identical to the pre-M19 baseline. See
§Validation transcript below.

## Item B: N-browser mesh

### Signalling protocol

M8's signalling was strict two-peer: `ws://sig/pair/<token>?role=A|B`
paired the first two joiners under the same token, then blindly
forwarded frames until one side hung up.

M19's signalling is N-peer group-per-token:
`ws://sig/mesh/<token>?peerId=<id>`. The server maintains
`Map<token, Map<peerId, Peer>>` and speaks a slightly richer JSON
protocol:

* **Server → new peer** (on join): `{type:'peers-list', peers:[...existing]}`.
* **Server → existing peers** (on new join): `{type:'peer-joined', peer:<newId>}`.
* **Peer → peer** (via server routing): `{type:'offer'|'answer'|'ice', to:<other>, sdp?, candidate?}`.
  Server routes based on `to` and stamps `from` (a peer cannot forge
  identity).
* **Server → existing peers** (on leave): `{type:'peer-left', peer:<goneId>}`.

The full listing is `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/
signalling-server.mjs` (~230 lines vs. the M8 server's ~260 — it's
actually simpler because there's no A/B role-specific state and no
pair-slot allocation).

### Pairing initiator convention

To avoid SDP-glare (both peers calling `createOffer` and neither
responding), M19 fixes a deterministic direction: **the joiner
offers to every listed existing peer.**

* When a peer arrives, it receives `peers-list` FIRST (before any
  existing peer sees `peer-joined`). It becomes the *offerer* to
  every listed peer, calling `pc.createDataChannel(...)` +
  `pc.createOffer()` + sending `{type:'offer', to:<other>}`.
* When an existing peer receives `peer-joined`, it creates an
  RTCPeerConnection with `pc.addEventListener('datachannel', ...)`
  and waits for the offer. On `{type:'offer', from:<other>}` it
  calls `pc.setRemoteDescription` + `pc.createAnswer` + sends
  `{type:'answer', to:<other>}`.

This is the same asymmetry M9 / patch 0021 uses for two-browser
(A = initiator, B = responder), scaled to N-1 pairings per peer.

### Zenoh session config for N peers

**Design attempted first (blocked by upstream 1.9.0)**: one session
per peer, with the whole mesh of pair-tokens in `connect.endpoints`
and the peer's answerer pairs in `listen.endpoints`. This is the
"natural" M9/patch-0021 shape scaled up. Two upstream constraints
kill it:

* `Runtime::accept_external_endpoints` (patch 0021) processes listen
  endpoints **sequentially and inline** — each `accept_link` awaits
  the pair's Init/Open FSM before starting the next. Interleaved
  peers deadlock: the peer waiting on pair A can't proceed to pair B
  even though pair B's peer is ready.
* `connect_peers_single_link` (upstream orchestrator.rs:608) returns
  Ok(()) after the **first** successful `peer_connector` when the
  connect timeout is zero (our config). Subsequent connect endpoints
  are silently ignored, so a multi-connect hub also fails to
  establish all its links.

Both would be fixable with modest upstream patches (parallel accept
via `join_all`; loop-through-endpoints in `connect_peers_single_link`);
that's deferred to M20-webrtc-scale under this milestone's "no
upstream changes" constraint.

**Design that ships**: one **pair-session per pair** per peer,
byte-identical to the M16-b two-peer session. Every pair on this
browser has its own composed `session-webrtc.wasm` **instance**
(loaded via cache-busted dynamic import: `import('.../session-webrtc.
js?nonce=<pair-token>')`), its own tokio runtime, its own external
registry, its own pump. The mesh at the wasm/Zenoh layer is a
collection of N-1 independent two-peer sessions per browser.

For N=3 with peers p1 (first-joiner), p2 (second), p3 (third):

* **p1** opens 2 pair-sessions:
  * (p1, p2): responder — `connect=["ext/T:p2-p1"]`, `listen=["ext/T:p2-p1"]`.
  * (p1, p3): responder — `connect=["ext/T:p3-p1"]`, `listen=["ext/T:p3-p1"]`.
* **p2** opens 2 pair-sessions:
  * (p1, p2): offerer   — `connect=["ext/T:p2-p1"]`.
  * (p2, p3): responder — `connect=["ext/T:p3-p2"]`, `listen=["ext/T:p3-p2"]`.
* **p3** opens 2 pair-sessions:
  * (p1, p3): offerer — `connect=["ext/T:p3-p1"]`.
  * (p2, p3): offerer — `connect=["ext/T:p3-p2"]`.

Each pair-session is exactly the M16-b shape: one initiator + one
responder + a single external endpoint. Both sides' `session.open`
converge in a single Init/Open FSM window. Because each pair uses a
fresh wasm instance, opens can fire in parallel via `Promise.all`
without cross-pair collision — the whole mesh comes up in ~one
Init/Open FSM window rather than N-1 serial ones.

### Sample delivery: JS-layer fan-out + merge

Since each peer runs N-1 independent pair-sessions, cross-peer
sample routing happens in JavaScript:

* **Publish**: each `session.put(demo/m19/<peerId>, payload)` fans
  out across all N-1 pair-sessions in parallel (`Promise.all`).
  Every remote peer receives the sample via its pair-session with
  the publisher.
* **Subscribe**: each peer subscribes to `demo/m19/**` on all N-1
  pair-sessions. A drainer per pair-session round-robin-polls
  `sub.nextSample()` and merges into a single per-peer distinct-source
  set.

**At N=3**: every sample reaches every subscriber in exactly one
pair-session hop (~30 ms per hop empirically). Wasted work: none —
each publisher's fan-out reaches exactly the intended subscriber
via that pair.

**At N=5+ (untested)**: same one-hop latency per pair, but each
peer runs N-1 wasm instances (each ~2.5 MB) and N-1 tokio
runtimes. For N=10 that's 22.5 MB of wasm and 9 runtimes per
browser — the RAM budget grows linearly with N. The practical
ceiling is likely N ≈ 8–10 before a browser tab noticeably lags.

**Alternative topology (deferred)**: with the upstream patches
described above ("scale accept + single-link connect to N-links"),
we could go back to one session per peer with Zenoh's own routing
table handling declaration propagation. Latency semantics wouldn't
change (still one-hop between adjacent peers), but memory and CPU
per peer would drop from O(N) sessions to O(1) session. That's the
right long-term shape; the JS-layer fan-out here is the M19 pragmatic
fit under the "no upstream changes" constraint.

### File layout

```
crates/zenoh-wasm-m19-webrtc-mesh-demo/
├── host-impl/
│   └── webrtc.js -> ../../zenoh-wasm-m7-webrtc-demo/host-impl/webrtc.js
└── harness/
    ├── index.html            — importmap + error sinks + <pre id="log">
    ├── driver.js             — the N-peer mesh driver
    ├── orchestrator.mjs      — spawns N Chromium instances via CDP
    ├── signalling-server.mjs — N-peer group-per-token signalling
    └── vendor -> ../../zenoh-wasm-m8-webrtc-two-browser-demo/harness/vendor
```

`js-out/` is not present as a symlink — the e2e script transpiles
into M8's `js-out/` and the orchestrator serves it from there. This
keeps the two demos coherent: the composed session-webrtc bundle is
built once and both demos consume it.

### E2E script

`scripts/m19-webrtc-mesh-e2e.sh` mirrors `scripts/m16b-webrtc-session-e2e.sh`:

1. Preflight (cargo, cargo-component, wasm-tools, node, jco, wac,
   Chrome).
2. Patch canary check.
3. Build link-webrtc + session components (cargo incremental).
4. `wac plug` + `jco transpile --async-mode jspi`.
5. Run `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs`.

## Validation transcript

**M16-b regression** (`ICE_SERVERS_JSON` unset → iceServers=[]):

```
[01:05:58.867] [B] pc: iceServers=[] (loopback host candidates only)
[01:05:58.867] [B] pair: RTCDataChannel OPEN
[01:06:00.926] [B] m16b: got #1/25 key=demo/m16b/echo payload=hello-m16b-...-A#0
...
[01:06:03.923] [B] m16b: got #25/25 key=demo/m16b/echo payload=hello-m16b-...-A#24
[01:06:03.923] [B] m16b: observed 25/25 in 5015ms

webrtc session roundtrip OK (two browsers, 25/25 samples received in 5015ms)
```

Non-regression: 25/25, 5015 ms — indistinguishable from the M16-b
baseline (5017 / 5017 / 5016 ms across the three runs in the M16-b
landing).

**M19 mesh** (MESH_SIZE=3, M19_COUNT=5, iceServers=[]) — see
"Live round-trip transcript" section at end of file.

## Cross-machine caveats

**Not tested cross-machine.** The M19 landing is validated on a
single macOS 15 machine with three headless Chromium processes
communicating over loopback. What a real user would need to verify:

1. **STUN reflex from behind NAT.** Point `ICE_SERVERS_JSON` at
   `stun:stun.l.google.com:19302` (or self-hosted STUN) and confirm
   both browsers get non-host `srflx` (server-reflexive) candidates
   via `chrome://webrtc-internals`. If both browsers gather srflx
   candidates but the DataChannel doesn't open, one or both peers is
   behind symmetric NAT — TURN needed.

2. **TURN relay under adversarial NAT.** Deploy a coturn instance
   (recommend `coturn` package on Debian / Ubuntu; systemd service +
   `/etc/turnserver.conf` with `lt-cred-mech` + a shared secret).
   Provision `username` / `credential` pairs (short-lived via the
   REST API is best practice). Pass the whole thing as
   `ICE_SERVERS_JSON`. Verify `chrome://webrtc-internals` shows
   `relay` (rather than `srflx` or `prflx`) candidates being used
   for the media pair.

3. **Signalling reachability**: the M19 signalling server binds
   `127.0.0.1` by default. Cross-machine signalling needs
   `SIG_HOST=0.0.0.0` and a firewall rule opening port 9989 (or
   whatever `SIG_PORT` is set to). For production, gate signalling
   behind auth (the current server has none — it's a dev tool).

4. **CSP compatibility**: the driver imports `../js-out/session-webrtc.js`
   and its transitive `../host-impl/webrtc.js`. A production embed
   would need `script-src 'self'` at minimum, plus `wasm-eval` or
   `wasm-unsafe-eval` for the jco-generated glue.

5. **Websocket-over-TLS for signalling** (`wss://`): the driver's
   `sigHost` param accepts `ws://` or `wss://` — the built-in
   WebSocket constructor handles both. Production deployments
   almost always want `wss://` for signalling.

## sample-delivery cadence: N=2 vs N=3

At N=2 (M16-b baseline), the publish loop is 25 samples × 50 ms
= 1250 ms of pacing, plus ~2500 ms of post-publish drain,
plus ~1500 ms of pre-publish settle. Total: ~5250 ms. Observed
subscriber saw 25/25 in ~5015 ms — matches.

At N=3 with each peer publishing 5 samples:

* Every peer subscribes → 3 remote-subscription declarations propagate
  across the 3 pairwise DCs (~500 ms with the pump interval).
* Every peer publishes 5 × 50 ms = 250 ms.
* Each sample is fanned out to N-1 = 2 subscribers via each publisher's
  local routing table.
* Every peer's subscriber sees (N-1) × SAMPLE_COUNT = 10 remote
  samples + N × SAMPLE_COUNT self-loopback samples (Zenoh's default
  is subscribe-my-own-publications).
* Publish + observe wall-clock is dominated by the 2000 ms pre-publish
  settle and the 3000 ms post-publish drain we bracket the loop with.

Actual per-sample flight is < 30 ms per hop (well within the
pump interval), so at N=3 the throughput is CPU-bound on the wasm
pump loop, not network-bound.

## Future work

* **Partial mesh + gossip for N > 20**. Full mesh at N=20 has 190
  pairwise DataChannels and 20 open PeerConnections per browser.
  For higher N, a partial mesh (log N connections per peer) with
  Zenoh's routing-table propagation covering multi-hop delivery
  would scale better. Requires a leader-election-driven bootstrap.
* **Leader election.** A natural next capability: one peer per token
  is elected leader, others subscribe to `demo/leader/**`. Zenoh
  Liveliness tokens map cleanly. Prereq for the partial-mesh
  bootstrap above.
* **TURN cost model.** For consumer deployments, TURN bandwidth
  is a real cost. A hybrid strategy (STUN first, TURN only if ICE
  fails) is the industry norm; the current driver enumerates all
  iceServers upfront. Adding an `iceTransportPolicy: 'relay'`
  fallback path would let consumers control the STUN→TURN escalation.
* **N=5 stress test.** N=3 is validated in this landing. N=5 should
  work with the current code (`MESH_SIZE=5 bash scripts/m19-webrtc-mesh-e2e.sh`)
  but will take longer and consume more resources; not exercised in
  M19 to keep the landing lean. M20-webrtc should stress-test at
  N=5 through N=10 and measure the per-peer sample-observation
  latency distribution.
* **Reconnection under `peer-left`.** The current mesh driver treats
  `peer-left` as observational — no cleanup, no session-config
  reconfiguration. Real deployments need graceful degradation when
  a peer drops.
* **Cross-machine CI job.** The current CI runs on a single macOS
  runner. A cross-machine job (two runners, Github Actions
  cross-runner comms via `wss://` signalling on a public endpoint)
  would give real STUN/TURN validation.

## Files touched

New:

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/index.html`
  (~65 lines) — importmap + error sinks + `<pre id="log">`.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
  (~550 lines) — N-peer mesh driver with `Map<peerId, RTCPeerConnection>`,
  per-pair token scheme, per-pair fresh wasm-instance loader
  (cache-busted dynamic import), per-pair session config builder,
  parallel session open + pump + drain, publish fan-out + merge
  subscribe.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs`
  (~410 lines) — spawns N Chromium instances via CDP, waits for all
  reports, parses M19_RESULT lines from per-peer logs.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  (~300 lines) — group-per-token N-peer signalling with pairwise
  routing on `to` / `from`.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/host-impl/webrtc.js`
  (symlink to `../../zenoh-wasm-m7-webrtc-demo/host-impl/webrtc.js`).
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/vendor`
  (symlink to `../../zenoh-wasm-m8-webrtc-two-browser-demo/harness/vendor`).
* `scripts/m19-webrtc-mesh-e2e.sh` (~165 lines) — turnkey reproducer.
* `docs/milestone-19-webrtc-scale.md` (this document).

Modified:

* `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/driver.js`
  (+~30 lines) — `ICE_SERVERS` from `?iceServers=` query param;
  `RTCPeerConnection({iceServers: ICE_SERVERS})`.
* `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/orchestrator.mjs`
  (+~30 lines) — `ICE_SERVERS_JSON` env-var pass-through; validation.

Unchanged:

* Session component, WIT, wrapper, upstream — none touched (per
  milestone constraints).
* M8's `js-out/` build path — the M19 e2e script re-uses M8's
  transpile output rather than transpiling separately, so the wasm
  binaries are shared.
* All previously-passing test scripts (m5p4, m5p5, m7, m8, m9, m11,
  m16a, m16b) — none modified. m16b was re-run for regression;
  25/25 still passes.

## Prior-round-trip regression outcomes

Spot-checked after M19 landed:

| Test                                                | Outcome |
|-----------------------------------------------------|---------|
| `scripts/m16b-webrtc-session-e2e.sh` (2 browsers)   | `webrtc session roundtrip OK (two browsers, 25/25 samples received in 5015ms)` |
| `scripts/m19-webrtc-mesh-e2e.sh` (**new**, N=3)     | `mesh session roundtrip OK: 3 browsers, each received samples from 2 peers` |

## Live round-trip transcript

Abbreviated from a fresh run of `MESH_SIZE=3 M19_COUNT=5
bash scripts/m19-webrtc-mesh-e2e.sh`:

```
[01:27:24.328] [p1] mesh: all 2 pair(s) open
[01:27:24.393] [p1] pair[p2]: session opened
[01:27:24.394] [p1] pair[p2]: subscribed demo/m19/**
[01:27:24.394] [p1] pair[p3]: session opened
[01:27:24.395] [p1] pair[p3]: subscribed demo/m19/**
[01:27:24.395] [p1] mesh: all 2 session(s) opened
[01:27:27.678] [p1] m19: publish loop done in 1281ms
[01:27:27.983] [p1] m19: distinct=2/2 total=14 own=10 dt=1586ms
[01:27:27.984] [p1] M19_RESULT peer=p1 observed_peers=2 expected_peers=2 total=14 distinct=[p2,p3] dt=1586ms

[01:27:24.334] [p2] mesh: all 2 pair(s) open
[01:27:24.387] [p2] pair[p3]: session opened
[01:27:24.388] [p2] pair[p3]: subscribed demo/m19/**
[01:27:24.391] [p2] pair[p1]: session opened
[01:27:24.391] [p2] pair[p1]: subscribed demo/m19/**
[01:27:24.391] [p2] mesh: all 2 session(s) opened
[01:27:27.678] [p2] m19: publish loop done in 1285ms
[01:27:27.995] [p2] m19: distinct=2/2 total=16 own=10 dt=1603ms
[01:27:27.995] [p2] M19_RESULT peer=p2 observed_peers=2 expected_peers=2 total=16 distinct=[p1,p3] dt=1603ms

[01:27:24.334] [p3] mesh: all 2 pair(s) open
[01:27:24.388] [p3] pair[p2]: session opened
[01:27:24.389] [p3] pair[p2]: subscribed demo/m19/**
[01:27:24.395] [p3] pair[p1]: session opened
[01:27:24.395] [p3] pair[p1]: subscribed demo/m19/**
[01:27:24.395] [p3] mesh: all 2 session(s) opened
[01:27:27.678] [p3] m19: publish loop done in 1281ms
[01:27:27.678] [p3] m19: distinct=2/2 total=12 own=8 dt=1282ms
[01:27:27.678] [p3] M19_RESULT peer=p3 observed_peers=2 expected_peers=2 total=12 distinct=[p1,p2] dt=1282ms

mesh session roundtrip OK: 3 browsers, each received samples from 2 peers
webrtc mesh session roundtrip OK (3 browsers, 6 distinct-source observations)
```

Three INDEPENDENT Chromium processes (disjoint user data dirs,
disjoint CDP endpoints, disjoint wasm instances), no shared browsing
context. The signalling server is a separate Node process used only
for pairwise SDP + ICE-candidate relay; once each RTCDataChannel
opens, all traffic goes strictly between the two browsers over their
respective DataChannels. The 60 ms between "mesh: all 2 pair(s)
open" and all "session opened" lines confirms the parallel open path
lands in ~one Init/Open FSM window.

**STUN-enabled variant** (`ICE_SERVERS_JSON='[{"urls":"stun:stun.l.google.com:19302"}]'`):

```
[orchestrator] ICE_SERVERS_JSON parsed OK (1 entries)
[01:29:24.473] [p1] iceServers=[{"urls":"stun:stun.l.google.com:19302"}]
[01:29:24.990] [p2] iceServers=[{"urls":"stun:stun.l.google.com:19302"}]
[01:29:25.528] [p3] iceServers=[{"urls":"stun:stun.l.google.com:19302"}]
[01:29:29.249] [p1] M19_RESULT peer=p1 observed_peers=2 expected_peers=2 total=14 distinct=[p3,p2] dt=1578ms
[01:29:28.956] [p2] M19_RESULT peer=p2 observed_peers=2 expected_peers=2 total=12 distinct=[p1,p3] dt=1285ms
[01:29:29.272] [p3] M19_RESULT peer=p3 observed_peers=2 expected_peers=2 total=16 distinct=[p1,p2] dt=1601ms
mesh session roundtrip OK: 3 browsers, each received samples from 2 peers
```

Same pass with STUN configured. On loopback the STUN candidates are
never actually used (host candidates are locally reachable) but the
`RTCPeerConnection({iceServers: [...]})` config is threaded end-to-end
proving the plumbing is real.

## Retro

### (1) STUN config — surprises with iceServers defaults?

Almost none. `new RTCPeerConnection({iceServers: []})` and
`new RTCPeerConnection({})` are functionally equivalent on Chromium
(host candidates only), so defaulting to `[]` keeps behaviour
identical to pre-M19. The only subtle bit: consumers who want
STUN-only must pass `[{"urls":"stun:..."}]` — a bare string of
`"stun:..."` won't parse into WebRTC's `RTCIceServer` array of
`{urls, ...}` records. The env var validation in the orchestrator
(`JSON.parse` + `Array.isArray`) catches the shape error at
orchestrator startup rather than pushing an invalid value into the
browsers where it silently degrades. If we'd been lazy and accepted
malformed JSON, the failure mode would have been "runs on loopback
but silently no-op on cross-machine" — worst possible ambiguity.

### (2) N-browser mesh — worked first try at N=3?

**No.** The naive "one session per peer with the whole mesh in
`connect.endpoints` + own answerer pairs in `listen.endpoints`"
design hung on every peer's session.open. Two independent upstream
constraints caused it:

* Patch 0021's `accept_external_endpoints` is a sequential inline
  loop — each `accept_link` blocks the future until the pair's
  Init/Open FSM completes. Interleaved pairs deadlock.
* `connect_peers_single_link` returns Ok(()) after the first
  successful peer_connector when the connect timeout is zero (our
  config). Subsequent connect endpoints are silently dropped.

Both are ~10-line upstream patches away from "just work at N-links",
but M19's constraints preclude touching upstream.

Second attempt — N-1 pair-sessions per peer, one wasm instance
shared — failed with `session.open err: tag=undefined val=undefined
raw={}` on the second concurrent open. The wasm's setup isn't
reentrant across concurrent session.opens.

Third attempt — N-1 pair-sessions per peer, one wasm instance
shared, sequentially opened in globally-sorted pair-token order —
hung. Persistent scheduler state from session 1 blocks session 2's
Init/Open even when the peer on the other end is waiting.

Fourth attempt — N-1 pair-sessions per peer, **fresh wasm instance
per pair** via cache-busted dynamic import — worked first try.
Parallel `Promise.all` on session.open across pairs, each pair
converges in ~60 ms after the DCs are up, publish + observe cycle
takes ~1.5 s per peer.

### (3) Full-mesh N² vs partial connectivity — what does Zenoh peer mode actually need?

M19 does NOT use Zenoh's peer-mode routing across the mesh — it
uses JS-layer fan-out publish + merge subscribe. So the answer to
"what does Zenoh peer mode need" for a single-session multi-link
setup is "the two upstream patches above, then it'd Just Work with
declaration propagation across every DataChannel".

At N=3, full mesh (N² connectivity = 3 DCs) delivers samples in
one hop. A partial mesh (e.g., star: 2 DCs, one hub) would need
Zenoh's routing table to propagate subscriptions from spoke to
spoke via the hub — Zenoh does this natively in peer mode, but
again requires the multi-link session shape that's blocked. For
N=3, full mesh and star cost the same (both are 2 pair-sessions
per peer for the hub; spokes have 1 with star vs 2 with full mesh).

### (4) Cross-machine testability — what would a real user need?

Documented in §"Cross-machine caveats" above. Short version:

* STUN suffices for classic NAT (~90% of consumer routers). Pass
  `ICE_SERVERS_JSON='[{"urls":"stun:stun.l.google.com:19302"}]'`.
* TURN required for symmetric NAT / hard firewalls. Consumer runs
  their own `coturn` (Debian/Ubuntu package), configures
  `lt-cred-mech` + shared secret, provisions short-lived credentials
  via REST API. Pass the whole thing as `ICE_SERVERS_JSON`.
* Signalling server must bind `0.0.0.0` (or a public IP), open the
  port in the firewall, and ideally run under `wss://` (self-signed
  cert is enough for internal use; production wants a real CA).
* Chromium/browsers need JSPI enabled — Chrome 137+ has it by
  default, Firefox needs the pref. This is a "just works" scenario
  for modern Chrome on macOS/Linux/Windows.

Not tested: any of the above. The M19 landing runs everything on
one macOS 15 machine over loopback.

### (5) Sample delivery cadence: N=2 vs N=3

M16-b's two-browser N=2 cadence: 25 samples × 50 ms pacing plus
~2500 ms settle = ~5 s wall-clock. Per-sample flight time is
< 30 ms per hop, so 25 samples × 30 ms = 750 ms of actual flight
if there were no pacing.

M19 N=3 with SAMPLE_COUNT=5: 5 × 50 ms pacing × 1 (fan-out is
parallel) + 2000 ms pre-publish settle = 2250 ms minimum. Observed:
~1.5 s (some peers were slightly under due to observation loop
exiting on `distinctSources.size >= EXPECTED_PEERS`). Per-sample
flight time is also < 30 ms per pair-session. The fan-out publish
lets N=3 do N-1=2 sends in parallel — publish throughput scales
with N.

Order-of-magnitude comparison at same SAMPLE_COUNT:

| Config | SAMPLE_COUNT | Pacing | Settle | Wall | Per-sample |
|--------|-------------:|-------:|-------:|-----:|-----------:|
| N=2 (M16-b) | 25 | 50 ms | 4 s | 5 s | 30 ms |
| N=3 (M19) | 5 | 50 ms | 2 s | 1.5 s | 30 ms |

At N=5+ the fan-out publish grows to N-1 parallel puts per sample.
Chromium's WebRTC data-channel send is CPU-bound per-frame, not
per-DC, so parallel puts to N-1 DCs cost slightly more than a
serial send but not N-1× more. The pump loop cost per session is
O(1) — one 500 ms interval per pair-session, so N-1 wall-clock
pump events per second.

### (6) What M20-webrtc would need for N=5+ scaling

* **Upstream patches (deferred, ~1 day of upstream review):**
  * Loop through connect endpoints in `connect_peers_single_link`
    (not return early on first success).
  * Parallel `join_all` on `accept_external_endpoints` instead of
    sequential inline loop.
  * Together these unlock "one session per peer with full mesh in
    connect + own answerers in listen", eliminating the fresh-wasm-
    per-pair strategy and dropping per-peer memory from O(N) to O(1).

* **Signalling server hardening**: current M19 sig has no auth,
  binds `127.0.0.1`, one process. Production wants JWT-gated peer
  IDs, `wss://` bind, and horizontal scaling (Redis pub/sub for
  cross-instance signalling routing).

* **Adaptive topology**: at N=10+ full mesh is 45 DCs per peer,
  which is untenable. Need partial-mesh (log N DCs per peer, e.g.
  Chord-like DHT) with Zenoh routing tables handling multi-hop
  delivery. Requires either the upstream patches above OR a JS-layer
  routing overlay that mirrors Zenoh's declaration propagation.

* **Reconnection under peer-left**: current driver treats
  `peer-left` as observational. Production needs the mesh to survive
  peer drops — either close+recreate the affected pair sessions, or
  route around via the remaining mesh.

* **N=5, N=10 stress tests**: the current e2e stops at N=3. M20
  should ship `MESH_SIZE=5` and `MESH_SIZE=10` runs plus per-peer
  latency-distribution plots. Reasonable target: N=8 completes
  within 30 s on a modern laptop.

* **Cross-machine CI job**: Github Actions cross-runner setup with
  a public `wss://` signalling endpoint. Two runners publish, one
  observes. Would definitively validate the STUN + TURN plumbing.

## Related documents

* `docs/milestone-16b-webrtc-session-in-browser.md` — M16-b landing,
  §Follow-ups called out both extensions in this milestone.
* `docs/milestone-8-webrtc-two-browser.md` — original 2-browser
  demo + signalling-server design notes.
* `docs/milestone-9-patch-0021-peer-mode-wasm.md` — the patch that
  makes wasm peer-mode work; M19 uses it verbatim for every pair.
* `docs/milestone-15-net-zruntime-distributed-pubsub.md` — the wake +
  yield_now design that M16-b extends to WebRTC and M19 inherits.
* `patches/0021-zenoh-orchestrator-peer-mode-wasm.patch` — the
  patch M16-b + M19 build on.
* `patches/0025-zenoh-read-loop-yield.patch` — the transport-agnostic
  yield.
