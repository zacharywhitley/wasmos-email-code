---
milestone: M37-nat-design
date: 2026-08-02
topic: mesh
status: design-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M19-webrtc-scale
  - M20-webrtc-mesh
  - M21-verify
  - M32-multi-machine
followup_milestones:
recommendation: |
  Ship Phase 1 (hardcoded Google STUN default) as a small
  M38+ implementation milestone. Estimated 15-40 LOC touching one
  file each in the M8 and M19 driver harnesses, plus a two-line
  default-flip in the signalling-server's `/status` payload. Defer
  Phases 2-4 (env-driven STUN, self-hosted coturn, TURN REST auth)
  behind Phase 1 landing and a confirmed cross-NAT smoke.
summary: |
  Design doc enumerating what real-NAT WebRTC deployment requires
  (STUN for hole-punching, TURN fallback for symmetric-NAT, sig-server
  advertising an ICE server list, config surface via env / config file
  / wrapper API, testing strategy without a real dual-NAT rig).
  Four-phase implementation ladder with LOC estimates grounded against
  M19-webrtc-scale, M20-webrtc-mesh, and M32-multi-machine precedent.
  Recommends Phase 1 (Google STUN hardcoded default) as the next
  implementation milestone.
---
# Milestone 37 — Real-NAT WebRTC deployment design (design doc)

Status: **design-only** — enumerates what a real-NAT WebRTC
deployment story needs so that a future implementation milestone
(M38+) can pick a phase to land with the trade-offs already mapped.
**Nothing ships in this milestone.** No patches, no wasm regen, no
wrapper API change, no upstream touch. The deliverable is this
document, the phased ladder, and the Phase 1 recommendation.

The gap has been carried forward as a follow-up bullet since
M19-webrtc-scale first wired `ICE_SERVERS_JSON` through the
orchestrator env var (M19 landing doc §"cross-machine caveats"),
was re-listed by M21-verify §8 as "Cross-machine WebRTC smoke —
would definitively validate the ICE_SERVERS_JSON plumbing under
real NAT", and quietly rode along in every mesh milestone through
M32-multi-machine and M36-initsyn-bit under the "needs hardware
coordination" label. M37 is the milestone that sits down and writes
what's actually left to do.

---

## Baseline — what already exists

Reviewing the current shape before proposing new work, because a
non-trivial fraction of the "M37 wishlist" is already wired and
just needs a default flip:

* **Driver-side ICE consumption** (M19):
  * `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js:138-146`
    parses `?iceServers=<JSON>` from the URL and defaults to `[]`.
  * `driver.js:218` constructs
    `new RTCPeerConnection({ iceServers: ICE_SERVERS })`.
  * The two-browser M8 driver has the equivalent wiring
    (`crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/driver.js:80-91,198`).
* **Orchestrator env-var plumbing** (M19):
  * M8 orchestrator (`orchestrator.mjs:74-93,334-335`),
    M19 mesh orchestrator
    (`multi-orchestrator.mjs:137,150-158,492-499`),
    and M32 multi-machine orchestrator
    (`multi-machine-orchestrator.mjs:235,248-254,598,617`) all read
    `ICE_SERVERS_JSON` from `process.env`, JSON-validate, and thread
    the raw string through as an `&iceServers=<encoded>` query-string
    fragment on the browser URL.
* **Signalling-server (M19 base + M20 hardening)**: passive with
  respect to ICE. It authenticates peers (M20 JWT), routes SDP + ICE
  candidate frames, and (M20) fans out roster + route events across
  instances via Redis, but does **NOT** advertise an ICE server
  list on join. Clients arrive with an ICE config in-URL or from
  their own env; the server never sees or gates on it.
* **Wrapper API**: `session.open(configJson5)` in the transpiled
  `js-out/session-webrtc.js` takes the standard Zenoh JSON5 config
  string — `iceServers` is not part of that config. The
  `RTCPeerConnection` construction lives in the harness above the
  wasm layer, so ICE server config is a harness/host-impl concern,
  not a Zenoh-session-config concern.

So the primitive of "pass a `RTCIceServer[]` from operator → browser
→ `RTCPeerConnection`" is live and validated on the localhost /
same-machine / LAN-host-candidates paths since M19. What's missing is:

1. A sensible **default** (currently `[]` — loopback only).
2. **Sig-server-driven** advertisement so a client that opens a page
   with no prior ICE config still gets the right servers.
3. **TURN** relay wiring (config accepts it — never exercised).
4. **Dynamic (REST) TURN credentials** to avoid bake-in of secrets.
5. **A wrapper API** so JS consumers can pass ICE config
   programmatically without shell env plumbing.
6. **A test strategy** that exercises the actual STUN/TURN path
   without requiring a physical dual-NAT rig.

Sections 1-6 below expand each.

---

## 1. STUN — always-on baseline

### 1a. Google public STUN

Zero-cost, zero-setup: `stun:stun.l.google.com:19302` (plus 19305,
19307, 19309 as alternates). Google runs a large public STUN pool;
the traffic is a handful of UDP round-trips per peer at
connection time (~2-3 packets, sub-KB), so the load footprint is
negligible even at Zenoh-wasm mesh scale (N=80+ browsers).

Trade-offs:
* **Availability**: Google STUN has been up for a decade+. Not an
  SLA, but empirically boring.
* **Privacy**: STUN reveals the client's public IP to Google. For
  a demo / research context (this project), acceptable. For a
  production consumer app with a privacy stance, self-host.
* **Backup**: Cloudflare (`stun:stun.cloudflare.com:3478`) and
  Twilio (`stun:global.stun.twilio.com:3478`) are common alternate
  entries. Listing 2-3 STUN entries in `iceServers` is standard
  redundancy — ICE queries them in parallel and takes the first
  reflex.

### 1b. Self-hosted coturn (STUN-only mode)

`coturn` (open-source, packaged in every Linux distro) can run in
plain STUN mode with no auth — `turnserver --no-auth --no-tls
--no-turn -a`. Bandwidth per STUN request is trivial; a single
`t2.micro` handles thousands of peers.

Only relevant if the Phase 1 fallback ("just use Google") is
rejected on privacy or availability grounds, or if the deployment
is fully air-gapped from public STUN endpoints (uncommon).

### 1c. Signalling-server changes to advertise iceServers

Concretely, extend the `peers-list` frame the sig-server sends on
join (see `signalling-server.mjs:959`):

Current:
```json
{ "type": "peers-list", "peers": ["p1", "p2"] }
```

Proposed:
```json
{
  "type": "peers-list",
  "peers": ["p1", "p2"],
  "iceServers": [
    { "urls": "stun:stun.l.google.com:19302" }
  ]
}
```

The driver's `sig.on('peers-list', ...)` handler
(`driver.js:401-417`) currently ignores everything but `msg.peers`.
Adding `if (msg.iceServers) applyIceServers(msg.iceServers)` and
threading through to a module-level `let iceServersActive = ...`
that `makePairConn` reads instead of the current top-level
`ICE_SERVERS` constant is ~20-30 LOC.

Config source precedence (design decision, low LOC either way):
* **Server wins**: sig-server config is authoritative. Client's URL
  parameter is a fallback for the pre-join window. Simplest
  operator story — one place to update ICE servers when they change.
* **Client wins**: URL parameter overrides server-advertised. Lets
  a test rig point at a private STUN without editing sig-server
  config. Better for CI / dev.

Recommendation: **client wins if present, else server-advertised,
else fall back to Phase 1 hardcoded default**. Preserves the M19
env-var flow verbatim (client-side ICE overrides everything), and
lets a naive client (no env, no query param) still cross NAT.

### 1d. Driver.js changes to consume iceServers

Two callsites:
* Top-level `ICE_SERVERS` constant — becomes a mutable snapshot
  updated on `peers-list` receipt.
* `makePairConn` (`driver.js:217`) — already reads `ICE_SERVERS`,
  no change beyond ensuring the read happens after `peers-list` has
  landed. In practice `makePairConn` is only called from
  `addPair()` which is called from the `peers-list` handler, so
  ordering is naturally right; but explicit `iceServersActive`
  read-through prevents future refactor hazard.

Total driver-side delta for advertised ICE: ~15-25 LOC.

---

## 2. TURN — symmetric-NAT fallback

### 2a. When TURN is actually required

STUN reflex covers full-cone, address-restricted, and
port-restricted NAT (the majority of consumer routers). It **fails**
under:
* **Symmetric NAT** — most enterprise firewalls, some mobile
  carriers (T-Mobile in the US historically; less prevalent now
  with IPv6 rollout). Roughly 8-15% of clients in mixed
  residential-plus-mobile populations, per public WebRTC platform
  telemetry (Discord, Jitsi, Google Meet). This is the number
  the ~10% headline in the task brief lands on.
* **Restrictive firewalls** blocking outbound UDP entirely
  (corporate, some hotel/airport WiFi). TURN over TCP/443 works
  where UDP fails.
* **IPv4-only client to IPv6-only client** across an incompatible
  NAT64. Rare but growing.

Below the ~10% threshold, TURN is not a first-connection path —
ICE tries direct via STUN, and only rolls to TURN if all STUN
candidate pairs fail. So TURN traffic is a fraction of a fraction.

### 2b. Self-hosted coturn (long-term auth)

Static username/password baked into `turnserver.conf`. Simple to
stand up (`apt-get install coturn`; ~15 lines of config), but bakes
credentials into every client. Rotate = mass client update. Not a
production-viable auth path — use REST auth (§2c) instead. Fine
for a hardcoded-per-deployment TURN like the Phase 3 exit criterion.

Rough coturn deployment shape:
```
listening-port=3478
tls-listening-port=5349
external-ip=<public-ip>
realm=zenoh-wasm.example
user=zenoh:<password>
no-cli
no-loopback-peers
denied-peer-ip=10.0.0.0-10.255.255.255
denied-peer-ip=192.168.0.0-192.168.255.255
```

The client-side `iceServers` entry:
```json
{
  "urls": ["turn:turn.example.com:3478", "turns:turn.example.com:5349"],
  "username": "zenoh",
  "credential": "<password>"
}
```

### 2c. Self-hosted coturn (REST auth)

coturn ships an `use-auth-secret` mode where a shared secret is
known to coturn and to a credential-minting HTTP endpoint. The
endpoint hashes `<expiry-timestamp>:<username>` with HMAC-SHA1 and
returns a time-bound `{ username, credential, ttl, uris }` blob to
the client. Client passes this to `RTCPeerConnection` via
`iceServers`, ICE uses it, and the credential expires
automatically — a compromised client can't re-use it beyond the
window.

Wire shape (draft-uberti-behave-turn-rest-00):
```
GET /turn-creds?service=turn&username=<peerId>
→ 200 {
    "username": "1785700000:peer42",
    "password": "<base64 HMAC>",
    "ttl": 86400,
    "uris": ["turn:turn.example.com:3478?transport=udp",
             "turn:turn.example.com:3478?transport=tcp"]
  }
```

The natural home for the mint endpoint is the sig-server
(`signalling-server.mjs`) — it already runs HTTP and has JWT auth
plumbing that gates access. Sig-server picks up
`SIG_TURN_SHARED_SECRET` and `SIG_TURN_URIS` from env, adds a
`GET /turn-creds` route, and includes the freshly-minted creds in
the `peers-list` frame's `iceServers` field. Zero client-side
credential handling other than "use whatever the sig-server sent
me". Rotation is a coturn config edit + sig-server env update.

Additional sig-server LOC: ~60-80 (HMAC-SHA1 mint + env plumbing +
peers-list splice).

### 2d. Cost implications

Direct P2P (STUN success): zero bandwidth cost to the operator —
traffic flows client-to-client.

TURN relay: **all** media traverses the operator's TURN server.
For a mesh of N browsers with M messages/sec each of size B bytes,
that's `N * (N-1) * M * B` bytes/sec of relayed traffic per
symmetric-NAT client. For Zenoh-wasm's demo profile (5 samples,
~30 bytes each, at N=40) TURN traffic per client is a rounding
error. For a hypothetical production deployment with (say) 1 KB
samples at 100 Hz, TURN scales linearly and needs monitoring.

coturn's `stale-nonce` + `max-bps` throttles are worth wiring in
Phase 4 if the deployment has open TURN endpoints (which the
REST-auth path avoids by construction).

---

## 3. Config surface

Three plausible layers, listed in order of increasing binding
tightness:

### 3a. Env var (current — Phase 1/2)

`ICE_SERVERS_JSON` on the orchestrator env. Preserved as-is; no
change from M19. Suits the CI / scripted-run case where a shell
wrapper sets the env before launching Node. Doesn't scale to
"click a link, open the browser tab, connect" because the browser
tab has no env access.

### 3b. Sig-server advertisement (Phase 2)

Sig-server includes `iceServers` in the `peers-list` frame (§1c).
Suits the browser-only client case — click a URL, arrive at the
sig-server WS, receive the ICE config, hand to `RTCPeerConnection`.
This is the layer that matters most for "real NAT" deployment
because it decouples client config from operator config.

Sig-server-side config source: env vars (`SIG_ICE_SERVERS_JSON`,
mirroring `ICE_SERVERS_JSON`) or a config file
(`sig-server.config.json` alongside the pidfile). Env-var is
simpler; config file only earns its keep once we have
per-mesh-token ICE server overrides (unlikely).

### 3c. Wrapper API (Phase 3/4)

For consumers who import the transpiled `session-webrtc.js` module
directly (rather than going through the harness driver), extend
the session config JSON5 to accept a `webrtc.iceServers` block:

```js
await session.open(`{
    mode: "peer",
    connect: { endpoints: ["ext/<token>"] },
    scouting: { multicast: { enabled: false } },
    // NEW — webrtc-link-specific config, ignored by non-webrtc links
    webrtc: {
        iceServers: [
            { urls: "stun:stun.l.google.com:19302" },
            { urls: "turn:turn.example.com:3478",
              username: "u", credential: "p" }
        ]
    }
}`);
```

Placement is deliberate: `webrtc: {}` is a link-type-scoped block
that the M7 host-impl (`crates/zenoh-wasm-m19-webrtc-mesh-demo/host-impl/webrtc.js`)
consumes when constructing `RTCPeerConnection` instances. Zenoh's
own config schema is left untouched — the WIT surface's
`session.open(config: string)` already accepts arbitrary JSON5, so
adding a top-level `webrtc` key is a host-impl-only change with no
wasm regen, no WIT edit, no upstream patch. The wasm session code
never reads the `webrtc.*` block; it's parsed and stripped by the
host-impl before the transpiled session module sees the config.

Practical parse site: `host-impl/webrtc.js` already sees the
config string during `registerPreconnected` setup. Adding a
`parseWebrtcConfig` helper that JSON5-decodes the outer, extracts
`webrtc.iceServers`, and stashes them on a module-level default
that `driver.js` reads — ~30-50 LOC. Doesn't preclude the URL /
env / sig-server paths; is another entry in the precedence chain.

### 3d. Precedence — recommendation

```
per-call opt (session.open config `webrtc.iceServers`)
  ├── if set: use it, ignore rest
  └── else fall through
sig-server-advertised (peers-list `iceServers`)
  ├── if received: use it, ignore rest
  └── else fall through
URL query parameter (?iceServers=<JSON>)
  ├── if present: use it, ignore rest
  └── else fall through
Compiled-in default
  └── [{ urls: "stun:stun.l.google.com:19302" }]
```

Bottom of the fall-through is the Phase 1 default — a browser that
opens a page with zero config still gets STUN, and cross-NAT works
out of the box. Rationale for this ordering: closer-to-the-code
overrides wider-cast defaults. A programmatic caller who passes
ICE config to `session.open` means it. A URL-param means an
operator wanted this specific run to use these servers. Sig-server
advertisement is the "deployment default". Compiled-in is the "if
all else is silent, at least this works" backstop.

---

## 4. Testing without real NAT

The obstacle: cross-NAT WebRTC only exercises the STUN reflex path
when the two peers are actually behind separate NAT boundaries. In
same-machine, same-container, or same-LAN topologies the ICE
gathering enumerates host candidates that reach each other
directly, and STUN candidates are gathered but never chosen. So
"the CI job passes with STUN in the config" doesn't prove STUN
works — it only proves the config plumbing doesn't break the
happy path.

Three test approaches, in order of realism:

### 4a. Docker containers with `--network=<separate-bridge>`

Docker's default bridge network gives every container an IP on
the same L2 segment, so containers reach each other directly. You
can put two containers on separate user-defined bridges, but they
still share the Docker host's L3 stack — no NAT boundary is
inserted between them. **This does not simulate NAT.** Rejected.

### 4b. Linux network namespaces + iptables MASQUERADE

The canonical NAT-simulation approach on Linux. Two network
namespaces (`unshare -n`), each connected via a veth pair to a
bridge in the host namespace. `iptables -t nat -A POSTROUTING -o
<bridge> -j MASQUERADE` on the host inserts source-NAT between
the namespaces. The result: two processes on the same host whose
network paths traverse a real NAT translation table.

Advantages:
* Real Linux NAT stack — every packet actually gets rewritten.
* No external infrastructure — one machine, `iptables`, `ip
  netns`.
* Reproducible in CI (self-hosted Linux runner) via a shell
  script.

Complications:
* Requires root or `NET_ADMIN` capability.
* Chromium wants to see a plausible network topology; running two
  browsers in separate netns is doable (spawn `chromium
  --no-sandbox` inside `ip netns exec ns1 chromium ...`) but the
  CDP debugger port needs a route from the orchestrator to each
  namespace's Chromium. The M32-multi-machine orchestrator's CDP
  wait/connect flow assumes localhost:<port>; needs a per-namespace
  host-to-namespace port forward.
* Doesn't cover symmetric NAT out of the box. Requires additional
  `iptables` rules to make the source-port allocation
  destination-dependent (which is symmetric NAT's defining trait).
  `SNAT --random-fully` gets close.

Estimated LOC for a Phase 3 NAT-sim harness:
* `scripts/m37-nat-sim.sh` — netns + iptables setup/teardown +
  browser spawn helpers: ~150-200 LOC.
* `multi-nat-orchestrator.mjs` — variant of
  multi-machine-orchestrator that spawns Chromium inside a netns
  and connects via a forwarded CDP port: ~100-150 LOC net delta on
  top of the M32 file.

### 4c. Real dual-NAT rig (two physical machines behind different
    consumer routers)

Definitive validation. Cannot be automated in CI without dedicated
hardware. Value: a single successful manual run confirms all the
STUN reflex machinery is correct end-to-end and the sig-server
peers-list flow works over a real WAN latency profile.
Complementary to §4b, not a substitute for it — CI needs §4b for
regression protection.

Recommended split: **Phase 3 lands §4b** (NAT-sim shell script,
CI-runnable on a Linux self-hosted runner), and the followup
milestone bookmarks a **manual §4c** validation on a physical rig
before declaring the phase "shipped".

---

## 5. Phased implementation

Ladder, cheapest first, each rung independently useful. LOC
estimates grounded against M19-webrtc-scale (~500 LOC for the
whole ICE_SERVERS_JSON plumbing + N-peer mesh signalling
protocol), M20-webrtc-mesh (JWT hand-rolled ~30 LOC, wss ~10 LOC,
Redis RESP client + fan-out ~250 LOC total), and M32-multi-machine
(~590 LOC orchestrator + ~330 LOC driving script).

### Phase 1 — Google STUN default hardcoded

**Delta**: change the driver-side `ICE_SERVERS` default from `[]`
to `[{ urls: "stun:stun.l.google.com:19302" }]`. Two callsites
(M8 `driver.js:80-91`, M19 `driver.js:138-146`). Optionally mirror
in `orchestrator.mjs`, `multi-orchestrator.mjs`, and
`multi-machine-orchestrator.mjs` so the `iceServers=` query param
is threaded through even without `ICE_SERVERS_JSON` set (defends
against future refactors that break query-param default handling).

**LOC**: 15-40 total across 5 files. Nothing new, no npm dep, no
sig-server change, no wasm regen. Every existing script continues
to pass because the same-machine happy path uses host candidates
regardless of what STUN entries are configured (host candidates
sort before STUN reflex in ICE priority — the STUN entry is
gathered but never chosen for a same-machine pair). No behaviour
change on the CI happy path; on a real cross-NAT pair, STUN
reflex now succeeds.

**Regression risk**: minimal. STUN gathering adds ~50-200 ms to
the ICE gathering phase (one UDP round-trip to Google + `useragent`
processing), which is inside the M19 mesh setup budget. Verified
in M19 §Validation transcript that a run with Google STUN
configured completes in the same wall-time envelope as the
`iceServers=[]` baseline.

**M11-cross-session baseline impact**: zero. m11-cross-session
uses the `zenoh-wasm-link-ws-browser` link and the
`m11-cross-session-{pub,sub}.mjs` examples — no WebRTC path, no
`iceServers` reference in the crate. Phase 1 touches only the
WebRTC harness drivers.

### Phase 2 — Sig-server-advertised iceServers

**Delta**:
* Sig-server reads `SIG_ICE_SERVERS_JSON` env var, JSON-validates
  once at startup, splices into the `peers-list` frame outbound to
  each joining peer.
* Driver-side `sig.on('peers-list', ...)` handler applies the
  advertised list to a module-level `iceServersActive`,
  overwriting the URL-query-param default only if the URL param
  was absent (client-supplied wins — see §3d precedence).
* All three orchestrators pick up a new `SIG_ICE_SERVERS_JSON`
  env pass-through to the sig-server child process.

**LOC**:
* `signalling-server.mjs`: ~30-40 (env parse, peers-list splice,
  validate JSON).
* `driver.js` (M8 + M19): ~40-60 (mutable `iceServersActive`,
  precedence logic, peers-list handler splice).
* Orchestrators (3 files): ~15-20 (env pass-through).
* Doc + smoke test script: ~50 LOC.
* **Total**: ~135-170 LOC. One-file-per-layer touch; no
  cross-cutting refactor.

**Baseline preservation**: `SIG_ICE_SERVERS_JSON` unset → sig-server
sends `peers-list` byte-identical to today. Client-side handler
short-circuits when `iceServers` field is absent. Regression risk
localised to the sig-server frame extension; existing driver
handler ignores unknown fields already (see the M19 protocol —
`peers-list` handler reads `msg.peers` and drops the rest).

### Phase 3 — Self-hosted coturn (long-term auth) + NAT-sim CI

**Delta**:
* `scripts/m37-nat-sim.sh` — netns + iptables setup, spawns Chromium
  inside each netns, forwards CDP ports to the orchestrator, brings
  up a coturn container / process in a third netns as the "public
  internet" TURN server. ~150-200 LOC.
* `scripts/coturn-longterm.conf` — turnserver.conf template. ~30 LOC.
* Multi-machine-orchestrator variant (`multi-nat-orchestrator.mjs`
  or an env flag on the existing file) — CDP-connect via the
  forwarded ports. ~50-100 LOC.
* Client-side `iceServers` gains a TURN entry when the sim is
  active (env-injected via Phase 2's ICE server surface — no
  driver code change).
* Doc: `docs/milestone-3X-nat-sim.md` (~200 LOC).

**LOC**: ~450-580 total. Comparable to M32-multi-machine
(~590 LOC orchestrator + ~330 LOC script), which is a fair
precedent — both are "add a new harness variant + drive it from
a shell script + add a doc".

**Preservation**: All Phase 3 files are additive. Existing scripts
(`m32-chord-multi-machine.sh`, `m31-chord-multi-orch.sh`, etc.)
run unchanged. Phase 3 CI job is a separate GitHub Actions
workflow (self-hosted Linux runner needed for `NET_ADMIN`); the
existing macOS-based mesh CI is untouched.

### Phase 4 — TURN REST auth + credential mint endpoint

**Delta**:
* Sig-server picks up `SIG_TURN_SHARED_SECRET`, `SIG_TURN_URIS`
  from env. Adds `GET /turn-creds?service=turn&username=<peerId>`
  route that HMAC-SHA1 mints time-bound credentials
  (draft-uberti-behave-turn-rest-00). ~60-80 LOC.
* Sig-server's `peers-list` splice (Phase 2) is extended to
  include the freshly-minted TURN credential in the same frame,
  so the client doesn't need a separate HTTP round-trip. ~10-20
  additional LOC on top of Phase 2's peers-list handler.
* Driver-side: no code change beyond what Phase 2 already lands —
  the TURN entry in `iceServers` is opaque to the driver.
* coturn config swaps from `user=...` to `use-auth-secret` +
  `static-auth-secret=$SHARED_SECRET`. ~5 LOC.
* Doc: retro / integration guide (~150 LOC).

**LOC**: ~230-260 total, most of it in the sig-server. Small
because Phase 2's peers-list plumbing does the heavy lifting;
Phase 4 is just "compute credentials on the fly and stuff them in
that field".

**Preservation**: `SIG_TURN_SHARED_SECRET` unset → sig-server
never mints, never advertises TURN, everything stays on the STUN
path. Zero effect on Phase 1/2 deployments.

### Phased totals

| Phase | Delta                                | Est. LOC   | New files | Baseline impact |
|:------|:-------------------------------------|-----------:|----------:|:----------------|
| 1     | Google STUN hardcoded default        |     15-40  |         0 | none            |
| 2     | Sig-server advertisement + precedence |   135-170  |         0 | none            |
| 3     | coturn + NAT-sim CI                   |   450-580  |         3 | none (additive) |
| 4     | TURN REST auth + mint endpoint        |   230-260  |         0 | none            |
| Sum   |                                       |   830-1050 |         3 |                 |

Cumulative footprint (Phases 1-4 combined) is smaller than
M20-webrtc-mesh's signalling-server growth alone (~600 LOC for the
JWT + wss + Redis fan-out combined), and each phase is
independently useful.

---

## 6. Recommendation

**Ship Phase 1 as the next implementation milestone (M38+).**

Rationale:
* Highest ratio of production-readiness gained per LOC spent.
* Zero baseline impact — no risk to any current test suite.
* No new infra (no coturn, no CI worker needed).
* Directly unblocks the "click a link, cross NAT" story that
  M19-webrtc-scale's §"cross-machine caveats" first flagged.
* All the "figuring out precedence + config sources + sig-server
  extension" work of Phases 2-4 gets easier once Phase 1 is in
  and we can point at the compiled-in default as the "if all else
  fails" branch of the precedence chain.

**Defer** Phases 2-4 behind:
* Phase 1 landing + a manual cross-NAT smoke on a real dual-router
  rig confirming the default STUN path works end-to-end. Cheap
  bar: two laptops, two consumer routers, one manual test.
* A production consumer identifying which of the deferred phases
  they actually need. If nobody is asking for sig-server-driven
  ICE config yet (this project's demos all set `ICE_SERVERS_JSON`
  from a shell wrapper), Phase 2 waits. If nobody hits symmetric
  NAT (still <15% of traffic in most residential populations),
  Phase 3/4 wait.

Explicitly **not** recommended in this milestone: bundling Phases
1-4 into a single M38. The M32-multi-machine landing surfaced a
pre-existing M20 bug (RESP2 subscribed-mode PUBLISH silent no-op)
that lived undetected for four milestones because nothing exercised
the code path end-to-end. Same-shape risk here — each phase's
plumbing has failure modes that only surface under real NAT (§4c),
so shipping one phase at a time and validating on hardware between
phases catches these earlier than a big-bang land.

---

## Verification (design-doc scope)

* **Standalone-readable**: this doc references only:
  * `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
    (line numbers for callsites).
  * `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
    (peers-list frame shape at line 959).
  * `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/driver.js`
    (two-browser callsite mirror).
  * The M19, M20, M21-verify, and M32-multi-machine docs for
    LOC precedent and the "already-carried follow-up bullet"
    lineage.
  * No unresolved cross-references to work products this doc
    itself creates.
* **LOC estimates**: grounded against the following actual
  precedents:
  * M19-webrtc-scale: ~500 LOC total for env-var plumbing +
    N-peer signalling protocol.
  * M20-webrtc-mesh signalling-server growth: JWT ~30 LOC, wss
    ~10 LOC, Redis pub/sub ~250 LOC. Phase 2's ~135-170 LOC sits
    comfortably between the JWT and Redis sizes for a comparable
    "sig-server config-fanout" scope.
  * M32-multi-machine harness variant: ~590 LOC orchestrator +
    ~330 LOC script. Phase 3's ~450-580 LOC total matches this
    shape (new harness variant + shell driver + additive doc).
* **Baseline**: m11-cross-session is a `zenoh-wasm-link-ws-browser`
  (WebSocket, not WebRTC) test path. No `iceServers` reference in
  the m11 crate. Every phase in this ladder is confined to the
  WebRTC harness drivers, the WebRTC signalling server, and the
  WebRTC host-impl. **m11-cross-session unaffected** by any phase
  described here.

---

## Retro (short)

### Design space enumerated

Real-NAT WebRTC for this project decomposes into four
independent axes:

1. **ICE server source** — hardcoded default (Phase 1) → env-var
   plumbing (already live from M19) → sig-server advertisement
   (Phase 2) → programmatic per-`session.open` config (Phase 3
   host-impl edit).
2. **Server type** — public STUN (Phase 1) → self-hosted STUN
   coturn (Phase 1 alternate) → self-hosted TURN long-term-auth
   coturn (Phase 3) → self-hosted TURN REST-auth coturn (Phase 4).
3. **Testing** — happy path already covered by M19 (same-machine +
   host candidates); real cross-NAT covered by Phase 3's netns +
   iptables sim in CI + a physical two-router rig for one-off
   validation.
4. **Wrapper API** — the `session.open` JSON5 config grows a
   `webrtc.iceServers` top-level block, stripped by
   `host-impl/webrtc.js` before the transpiled wasm session sees
   the config. WIT surface, wasm session code, and upstream Zenoh
   are all untouched.

Each axis is independently useful; they compose with the
precedence chain in §3d (per-call config > sig-server-advertised >
URL query > compiled-in default).

### LOC estimates

Per §5's table: Phase 1 is 15-40 LOC. Phases 1-4 cumulative is
~830-1050 LOC across ~9-10 files, adding 3 new files. Every phase
is smaller than the ICE_SERVERS_JSON plumbing that shipped as part
of M19-webrtc-scale (~500 LOC). No phase requires a wasm regen, a
WIT change, an upstream patch, or a Zenoh config schema
modification. The whole ladder sits above the wasm boundary in the
host-impl / harness / sig-server layers.

### Recommendation

Ship Phase 1 next. Fifteen-to-forty LOC touching one file each in
the M8 and M19 driver harnesses, plus optional mirrored defaults
in the three orchestrators, gives every deployment a working
cross-NAT baseline without depending on operator env-var setup.
Defer Phases 2-4 behind a real dual-NAT smoke confirming Phase 1
does what the STUN spec promises. A production consumer's ask is
the right forcing function for Phases 2-4; without that, the
current env-var flow (M19) covers all use cases this project's
demos actually need.
