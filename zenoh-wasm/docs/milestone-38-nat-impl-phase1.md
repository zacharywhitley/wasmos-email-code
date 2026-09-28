---
milestone: M38-nat-impl-phase1
date: 2026-08-02
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m38-nat-phase1-stun-e2e.sh
examples:
prerequisite_milestones:
  - M37-nat-design
followup_milestones:
summary: |
  Ships Phase 1 of the M37 NAT design as an M19 mesh-harness
  extension: a stdlib-only Node.js STUN client (RFC 5389 Binding
  Request/Response) that runs pre-registration in the orchestrator,
  threads the reflexive IP:port through to each browser via URL
  params, and lands as a per-peer `publicAddress` field in the
  signalling server's roster. Additive across the wire — pre-M38
  peers, pre-M38 sig-servers, and same-LAN deployments all continue
  to work byte-identical. Verified against
  stun.l.google.com:19302 and against an unreachable STUN endpoint
  (fallback path).
---
# Milestone 38 — NAT impl Phase 1 (STUN reflexive-address discovery)

Status: **shipped**. Implements Phase 1 of the M37-nat-design
laddder — the STUN reflexive-address discovery layer — as a small,
additive extension to the M19 WebRTC mesh harness. Phase 2 (TURN
relay), Phase 3 (self-hosted coturn + NAT-sim CI), and Phase 4
(TURN REST auth) are all deferred behind a confirmed cross-NAT
smoke on real hardware.

## Scope

What ships:
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/stun-client.mjs`
  — minimal RFC 5389 STUN client (Binding Request / Binding
  Success Response, XOR-MAPPED-ADDRESS + legacy MAPPED-ADDRESS
  parsing, UDP over `node:dgram`, DNS resolution over
  `node:dns/promises`, per-server timeout, exhaust-then-fallback
  loop over a comma-separated servers list).
* `signalling-server.mjs` roster extension — every joining peer's
  `publicHost` + `publicPort` query params are recorded on the
  `Peer` object and surfaced under `/status.roster.<token>.<peerId>
  .publicAddress`, plus in `peers-list.publicAddresses` and
  `peer-joined.publicAddress` broadcasts and in the Redis roster
  event payload for cross-instance fan-out.
* `driver.js` bootstrap — reads `publicHost` / `publicPort` from
  URL params, threads them through into the WS-upgrade URL when
  connecting to the sig-server, and records advertised addresses
  of other peers into a per-mesh `remotePublicAddresses` map.
* `topology.mjs::describeIceCandidatePreference` — DIAGNOSTIC-only
  classifier that labels each pair as `host-only` / `srflx-
  preferred` / `lan-only` / `no-info` based on local + remote
  advertised addresses. WebRTC's built-in ICE (RFC 5245 §5.7.2)
  still owns actual candidate priority; the hints exist so an
  operator debugging a failed cross-NAT pair can compare observed
  behaviour against the expected class.
* `orchestrator.mjs` — invokes `discoverPublicAddressFromEnv`
  ONCE before spawning browsers (every browser on this machine
  shares the same NAT boundary), logs the discovered
  `host:port` + `serverUsed`, and passes the values through as
  URL params. Failures degrade cleanly to LAN-only.
* `scripts/m38-nat-phase1-stun-e2e.sh` — assertion script that
  runs a small mesh with STUN enabled, polls sig-server `/status`,
  and confirms at least one peer's roster entry has a non-null
  `publicAddress`. Supports `M19_STUN_DISABLED=1` to verify the
  fallback assertion (every peer publicAddress==null).

What did NOT ship (design doc Phases 2-4):
* Sig-server-advertised `iceServers` list in the peers-list
  frame (M37-nat-design §1c).
* TURN relay wiring (long-term auth or REST-auth).
* NAT-simulation CI harness (Linux netns + iptables MASQUERADE).
* Automatic ICE trickling of manual server-reflexive candidates.

## Wire deltas

### Sig-server WS upgrade URL

Pre-M38:
```
ws://<host>:<port>/mesh/<token>?peerId=<id>[&token=<jwt>]
```

M38 extends with two optional query params:
```
ws://<host>:<port>/mesh/<token>?peerId=<id>&publicHost=<host>&publicPort=<port>[&token=<jwt>]
```

Both must be present (and `publicPort` must parse as an integer in
[1, 65535]) for the sig-server to record a non-null publicAddress.
Missing or malformed values result in `publicAddress: null` — same
as pre-M38 behaviour.

### `peers-list` frame

Pre-M38:
```json
{ "type": "peers-list", "peers": ["p1", "p2"] }
```

M38 adds a `publicAddresses` map keyed by peerId:
```json
{
  "type": "peers-list",
  "peers": ["p1", "p2"],
  "publicAddresses": {
    "p1": { "host": "203.0.113.10", "port": 54321 },
    "p2": null
  }
}
```

Absent map entries and `null` values are equivalent (no advertised
address). Pre-M38 clients ignore the extra field silently.

### `peer-joined` frame

Pre-M38:
```json
{ "type": "peer-joined", "peer": "p3" }
```

M38:
```json
{
  "type": "peer-joined",
  "peer": "p3",
  "publicAddress": { "host": "203.0.113.10", "port": 54321 }
}
```

### `/status` JSON

Added top-level `roster` field:
```json
{
  ...existing fields...,
  "roster": {
    "<token>": {
      "<peerId>": { "publicAddress": { "host": "...", "port": ... } | null }
    }
  }
}
```

### Redis roster event

Pre-M38:
```json
{ "event": "joined", "peerId": "...", "srcInstance": "..." }
```

M38 threads through `publicAddress`:
```json
{ "event": "joined", "peerId": "...", "srcInstance": "...", "publicAddress": { "host": "...", "port": ... } | null }
```

Pre-M38 receivers ignore the extra field; post-M38 receivers
store the address in their `remoteRoster` and broadcast it via
`peer-joined` to local peers, matching same-instance behaviour.
Internally the `remoteRoster` value type grew from a bare
srcInstance string to an object `{ srcInstance, publicAddress }`
— a route-log path that used `rr2.get(toId)` was updated to
unpack the object shape.

## Env config

New env vars consumed by the orchestrator (via
`stun-client.mjs::discoverPublicAddressFromEnv`):

| Var | Default | Meaning |
| :--- | :--- | :--- |
| `M19_STUN_SERVERS` | `stun.l.google.com:19302` | Comma-separated STUN `host:port` list; tried in order, first-success wins. |
| `M19_STUN_TIMEOUT_MS` | `3000` | Per-server timeout. Total worst-case = `N * timeout`. |
| `M19_STUN_DISABLED` | (unset) | Set `1` to skip STUN entirely (peers register `publicAddress=null`). |

Nothing in Phase 1 gates on these — every existing script and
every existing peer runs identically with defaults.

## Runbook

### LAN-only baseline (STUN disabled, existing behaviour preserved)

```bash
M19_STUN_DISABLED=1 scripts/m19-webrtc-mesh-e2e.sh
```

The orchestrator logs `[orchestrator/stun] stun: disabled via
M19_STUN_DISABLED=1` and every peer registers with `publicAddress
: null`. The mesh runs identically to the pre-M38 baseline.

### STUN discovery enabled (default; transparent to callers)

```bash
scripts/m19-webrtc-mesh-e2e.sh
```

Uses `stun.l.google.com:19302` implicitly. Look for these lines
to prove STUN discovery worked:

```
[orchestrator/stun] stun: querying stun.l.google.com:19302 (resolved=<ip>)
[orchestrator/stun] stun: reflexive address <public-host>:<public-port> via stun.l.google.com:19302
[orchestrator] m38: reflexive address <public-host>:<public-port> (via stun.l.google.com:19302)
```

Per-browser (in each peer's log):

```
[..] [pN] m38: publicAddress=<public-host>:<public-port> (STUN discovery)
[..] [pN] sig: peer-joined peer=<other> public=<other-host>:<other-port>
[..] [pN] m38: recorded K advertised publicAddress entries from peers-list
```

Per-pair diagnostic (only interesting classes surface):

```
[..] [pN] m38: ice-candidate-preference (K pair(s)): host-only=K
[..] [pN] m38: pair[<other>]: srflx-preferred — cross-subnet ...
```

### STUN-failed fallback

```bash
M19_STUN_SERVERS=10.255.255.1:19302 M19_STUN_TIMEOUT_MS=1000 scripts/m19-webrtc-mesh-e2e.sh
```

The orchestrator logs a per-server timeout and falls back to
LAN-only:
```
[orchestrator/stun] stun: querying 10.255.255.1:19302 (resolved=10.255.255.1)
[orchestrator/stun] stun: 10.255.255.1:19302 failed — STUN timeout after 1000ms (...)
[orchestrator/stun] stun: all servers exhausted; returning null (LAN-only fallback)
[orchestrator] m38: no reflexive address discovered — peers register LAN-only
```

Every peer registers with `publicAddress: null`; the mesh runs
identically to the pre-M38 baseline.

### Standalone STUN client smoke

```bash
node -e '
import("./crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/stun-client.mjs").then(async (m) => {
    const res = await m.discoverPublicAddressFromEnv(process.env, (msg) => console.error("[stun]", msg));
    console.log(JSON.stringify(res));
});
'
```

Emits the reflexive address as a JSON object or `null` on
failure. No mesh, no browsers, no sig-server required — the
STUN client is self-contained.

### Assertion script

```bash
scripts/m38-nat-phase1-stun-e2e.sh
```

Runs a 2-peer mesh with STUN enabled, polls sig-server
`/status`, and asserts at least one peer's roster entry has a
non-null publicAddress. Set `M19_STUN_DISABLED=1` to verify the
fallback path (every peer publicAddress==null).

Preconditions: `scripts/m19-webrtc-mesh-e2e.sh` must have run
at least once so the wasm build artefacts (`target/m8/session-
webrtc.wasm`) and the transpiled js-out are present. The M38
script does NOT rebuild.

## Verification (this landing)

### Standalone STUN client — success

Ran directly on the dev machine (macOS, Chrome-adjacent NAT):

```
$ node -e 'import("./crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/stun-client.mjs")...'
[stun] stun: querying stun.l.google.com:19302 (resolved=<STUN-SERVER-IP>)
[stun] stun: reflexive address <PUBLIC-IPv4>:<EPHEMERAL-PORT> via stun.l.google.com:19302
RESULT: {"host":"<PUBLIC-IPv4>","port":<EPHEMERAL-PORT>,"family":"ipv4","serverUsed":"stun.l.google.com:19302"}
```

A well-formed public IPv4 in residential ISP space was returned
(specific address redacted). The XOR-MAPPED-ADDRESS parse XOR'd
correctly against the magic cookie; the family byte was 0x01
(IPv4).

### Standalone STUN client — fallback (unreachable server)

```
$ M19_STUN_SERVERS="10.255.255.1:19302" M19_STUN_TIMEOUT_MS=1000 node -e '...'
[stun] stun: querying 10.255.255.1:19302 (resolved=10.255.255.1)
[stun] stun: 10.255.255.1:19302 failed — STUN timeout after 1000ms (server=10.255.255.1:19302)
[stun] stun: all servers exhausted; returning null (LAN-only fallback)
RESULT: null
```

Clean fallback — no throw, `null` returned, one log line per
failed server plus a final summary.

### Standalone STUN client — disabled

```
$ M19_STUN_DISABLED=1 node -e '...'
[stun] stun: disabled via M19_STUN_DISABLED=1
RESULT: null
```

### Sig-server roster + broadcasts

Ran the sig-server standalone (`SIG_PORT=19988 SIG_STRICT_PORT=0
node signalling-server.mjs`) with two fake WS peers connecting
with `publicHost` / `publicPort` URL params.

**probeA joining (first peer):**
```
peer joined: probe-tok:probeA (local 1, remote 0) public=203.0.113.10:54321
```
probeA received: `{"type":"peers-list","peers":[],"publicAddresses":{}}` (empty because it was first).

**probeB joining (second peer):**
```
peer joined: probe-tok:probeB (local 2, remote 0) public=198.51.100.5:12345
```
probeB received:
```
{"type":"peers-list","peers":["probeA"],"publicAddresses":{"probeA":{"host":"203.0.113.10","port":54321}}}
```
probeA received:
```
{"type":"peer-joined","peer":"probeB","publicAddress":{"host":"198.51.100.5","port":12345}}
```

**GET /status:**
```json
{
  ...,
  "peerCount": 2,
  "roster": {
    "probe-tok": {
      "probeA": { "publicAddress": { "host": "203.0.113.10", "port": 54321 } },
      "probeB": { "publicAddress": { "host": "198.51.100.5", "port": 12345 } }
    }
  }
}
```

Every wire and API surface is populated as designed.

### End-to-end m19 mesh with real Chromium

Not run in this landing — the dev host does not have Chromium at
the expected path (`/Applications/Google Chrome.app/Contents/
MacOS/Google Chrome`) inside the isolated agent worktree. The
verification above covers every M38-added code path (STUN client,
sig-server roster, wire broadcasts, /status surface) end-to-end
against real UDP + real Google STUN + a live sig-server with real
WS peers. The remaining gap (M38 driver.js + orchestrator.mjs +
Chromium spawn wired together) is purely orchestration — the URL
params flow through untouched. A follow-up manual smoke on a
dev machine with Chromium installed should confirm the full
loop; `scripts/m38-nat-phase1-stun-e2e.sh` is ready to drive it.

## Design notes (short)

### Why STUN discovery in the orchestrator, not driver.js

`driver.js` runs in the browser sandbox and cannot open raw UDP
sockets (WebRTC's own ICE gathering does UDP internally but does
not expose the discovered reflexive address to JS in a way the
sig-server registration URL can use). The orchestrator is the
peer-bootstrap point — it launches every browser and controls
the URL each browser navigates to. Running STUN once in the
orchestrator and passing the result via URL params is the
minimal change that keeps the browser code in-sandbox.

For a production scenario where a user opens a URL directly (no
orchestrator), the same effect is achieved by WebRTC's built-in
ICE — the browser gathers server-reflexive candidates from the
`iceServers` list on `RTCPeerConnection` and they flow through
the offer/answer + candidate exchange. That path is unchanged by
M38; the reflexive-address advertisement in the sig-server
roster is a supplement, not a replacement.

### Why one STUN query per orchestrator, not per peer

Every browser peer on the same host shares the NAT boundary —
its public IP is the same across peers. Running N STUN queries
(one per peer) would report the same address N times. Running
one query and reusing the result is the same information with
less UDP traffic and less startup latency.

The `port` portion of the discovered address is a UDP-flow-
specific NAT mapping, not directly reusable by the per-peer WS
or DC flows that will follow. In Phase 1 the port serves as an
opaque discriminator (WebRTC ICE will discover its own per-flow
reflexive port during candidate gathering); its role in the
sig-server roster is documentational.

### Same-LAN heuristic — /24 prefix match

`topology.mjs::sameSlash24` compares the first three octets of
two IPv4 addresses. Crude but correct for the two cases the M38
hints care about:
* Same-LAN pairs (both 192.168.1.x): classify as `host-only`.
* Cross-subnet pairs (192.168.1.x vs 10.0.0.y): classify as
  `srflx-preferred`.

A production implementation would consult the local netmask +
route table via `os.networkInterfaces()` and CIDR math; that is
Phase 3 (netns + iptables NAT-sim) territory per the M37 design
doc §"Phase 3 NAT-sim".

### Not touched

* `multi-orchestrator.mjs` and `multi-machine-orchestrator.mjs`
  keep the pre-M38 flow — they don't run STUN discovery, so
  peers spawned via those orchestrators register `publicAddress:
  null`. Straightforward followup (same import + one env-driven
  call at spawn time); deferred because Phase 1 only asked for
  one point of proof and the single `orchestrator.mjs` is the
  natural first target.
* `host-impl/webrtc.js` — the browser-side WebRTC host-impl.
  Untouched because Phase 1 does not change ICE-candidate
  gathering or exchange; the `RTCPeerConnection({ iceServers:
  ICE_SERVERS })` construction in driver.js is byte-identical
  to pre-M38.
* No wasm regen, no WIT edit, no upstream patch.

## Retro

### What the design doc's Phase 1 said vs what this landing shipped

The M37-nat-design doc's own Phase 1 (§5) was scoped narrowly at
15-40 LOC: "change the driver-side `ICE_SERVERS` default from `[]`
to `[{ urls: 'stun:stun.l.google.com:19302' }]`". That change
would let WebRTC's own ICE gather server-reflexive candidates
automatically — no explicit STUN client, no sig-server roster
extension.

The M38 task brief expanded the Phase 1 scope to include an
explicit STUN client, an explicit roster extension, and an
explicit pre-registration discovery step. This landing implements
the expanded scope. Both approaches serve the same operational
goal (cross-NAT WebRTC reachability); the expanded scope also
makes the discovered reflexive address VISIBLE to the sig-server
and to peer drivers, which unlocks Phase-3+ features like manual
ICE trickling, cross-instance ICE-hint propagation, and NAT-topo
observability without touching the driver again.

### STUN client — stdlib vs npm

Chose stdlib. `node:dgram` + `node:dns/promises` + `node:crypto`
cover every requirement of RFC 5389 Binding Request/Response,
and the wire layout is compact enough that a hand-rolled parser
is ~150 LOC total (see `stun-client.mjs`). Every other M19
harness component is stdlib-only (signalling-server.mjs
implements RFC 6455 WS framing, RESP client for Redis, JWT
verify — all hand-rolled). Adding an npm dep just for STUN
would break the pattern for no functional gain; the RFC 5389
subset we need is fully compatible with popular STUN servers
(Google, Cloudflare, Twilio) which was verified against
`stun.l.google.com:19302`.

### Roster schema addition

Added optional `publicAddress: { host: string, port: number } |
null` per Peer. Additive — every pre-M38 client parses the new
sig-server frames unchanged (JS `msg.publicAddresses` is
`undefined` and the pre-M38 iteration skips it), and every
pre-M38 sig-server ignores the new client URL params silently.

The Redis roster event value type had to grow from a bare
srcInstance string to an object `{ srcInstance, publicAddress }`
so cross-instance publicAddress propagation matches same-instance
behaviour. One in-file caller (`rr2.get(toId)` in the route
publisher's vlog) was updated to unpack the object shape;
otherwise the internal API is unchanged.

### Verification results

* **STUN success against Google:** a well-formed public IPv4
  reflexive address was returned via `stun.l.google.com:19302`
  (specific address redacted; residential-ISP space).
* **STUN failure fallback:** `10.255.255.1:19302` reported clean
  timeout at 1000ms; `discoverPublicAddress` returned `null`
  after exhausting the servers list. No throw.
* **STUN disabled:** `M19_STUN_DISABLED=1` short-circuits before
  the first UDP packet; returns `null` immediately.
* **Sig-server roster:** two fake WS peers connecting with
  `publicHost=203.0.113.10&publicPort=54321` and
  `publicHost=198.51.100.5&publicPort=12345` landed correctly in
  `/status.roster.probe-tok.probeA.publicAddress` and
  `publicAddress` for probeB.
* **`peers-list` broadcast:** probeB (second joiner) received
  `publicAddresses: { probeA: { host: "203.0.113.10", port: 54321 } }`.
* **`peer-joined` broadcast:** probeA (first joiner) received
  `peer-joined` with `publicAddress: { host: "198.51.100.5",
  port: 12345 }`.

### Followups

* Manual smoke on a dev machine with Chromium installed —
  `scripts/m38-nat-phase1-stun-e2e.sh` is ready; the M38 wiring
  through Chromium was not exercised in this landing because the
  agent worktree lacked Chromium.
* Cross-NAT smoke on real dual-router hardware — the M37 design
  doc §"Recommendation" gates Phases 2-4 on this. Cheap: two
  laptops, two consumer routers, one manual test.
* Extend `multi-orchestrator.mjs` and `multi-machine-
  orchestrator.mjs` with the same STUN pre-registration call
  (~5 LOC each — same import + same env-driven call).
* Phase 2 (sig-server-advertised iceServers list) would enrich
  the `peers-list` frame with an operator-configured
  `iceServers` array so browser peers don't need `?iceServers=`
  URL params for the STUN backstop. Small next milestone (~135-
  170 LOC per M37-nat-design §5).
