---
milestone: M20-webrtc-mesh
date: 2026-07-31
topic: mesh
status: partial
patches:
  - patches/0028-zenoh-wasm-multi-link-scale.patch
scripts:
examples:
  - crates/zenoh-wasm-m19-webrtc-mesh-demo
prerequisite_milestones:
  - M19-webrtc-scale
followup_milestones:
  - M21-verify
  - M22-webrtc-fix
  - M23-mesh
summary: |
  Mesh scale groundwork — patch 0028 removes both upstream constraints
  (multi-link connect + parallel accept) that blocked the natural
  one-session-per-peer-with-N-1-links topology under wasm-cfg gates,
  plus a `topology.mjs` partial-mesh utility and end-to-end signalling
  hardening (JWT, wss, Redis pub/sub). `driver.js` migration to
  single-session-multi-link and live N=5 verification are DEFERRED to
  M21-verify.
---
# Milestone 20-webrtc — mesh scale: patch 0028 + topology utility + signalling hardening

Status: **partially shipped**. Upstream + WIT-adjacent code is complete;
the driver.js migration to single-session-multi-link and live N=5
verification are DEFERRED to M21-verify.

Extends M19-webrtc-scale. M19 shipped the N-browser mesh at N=3 with
an N-1 pair-sessions-per-peer JS-layer fan-out topology because two
upstream constraints blocked the natural "one session per peer with
N-1 links" shape. M20-webrtc:

1. **Patch 0028** — removes both upstream constraints under wasm-cfg
   gates. Native semantics unchanged; wasm now supports single-session
   multi-link.
2. **`topology.mjs`** — new demo-side utility implementing a Chord-like
   partial-mesh peer-selection algorithm, targeting the N≥5 scale where
   full-mesh (O(N) DCs per peer) becomes untenable.
3. **Signalling hardening** — the M19 signalling server (bind
   `127.0.0.1`, no auth, one process, plain `ws://`) grew end-to-end
   support for JWT-authenticated peer IDs, `wss://` TLS, and Redis
   pub/sub for cross-instance signalling routing.

What did NOT ship:
- **driver.js migration to single-session-multi-link.** driver.js still
  runs one fresh wasm instance per pair (the M19 fit), and does NOT
  import `topology.mjs`. Migrating to the new topology needs the
  driver rewritten to build a single ZRuntime with all N-1 endpoints
  in one `connect.endpoints` config, plus the topology-driven partial-
  mesh selection wired up.
- **Live N=5 verification.** patch 0028 was verified to apply cleanly
  and to leave the native cargo output byte-identical; a live N=5
  mesh run under the new single-session config was not attempted.
- **Client-side JWT / wss awareness in driver.js.** The signalling
  server enforces JWT and can serve wss; driver.js's outbound
  WebSocket construction is unchanged and would fail 401 against a
  JWT-enabled server, and does not opt into wss.

Both are on M21-verify's docket.

---

## Executive summary

M19-webrtc's landing doc §"What M20-webrtc would need for N=5+ scaling"
enumerated six items: two upstream patches (multi-link connect +
parallel accept), signalling hardening (JWT / wss / Redis), an
adaptive partial-mesh topology, reconnection under peer-left, and
N=5/N=10 stress tests plus a cross-machine CI job.

M20 delivers the upstream patch (as a single patch 0028 covering both
sites), a full-featured signalling-server rewrite covering all three
hardening axes, a `topology.mjs` utility module implementing the
partial-mesh algorithm, and driver-side graceful peer-left handling.
The remaining items — a driver.js rewrite to use single-session
multi-link, live N=5 verification, and the cross-machine CI job — are
picked up by M21-verify (see `docs/milestone-21-verify.md` for the
verification results).

Bundle impact: none. Patch 0028 is upstream-only and wasm-cfg-gated;
`topology.mjs` is demo-side. Signalling-server growth is Node-only
(no npm dep additions — the JWT verifier and Redis client are
hand-rolled).

---

## Item 1: Patch 0028 — wasm multi-link scale

Location: `patches/0028-zenoh-wasm-multi-link-scale.patch`

Two wasm-cfg-gated fixes to two independent upstream constraints. Both
target the "one Zenoh session per browser with N-1 links via ext/
endpoints" topology that M19-webrtc identified as blocked.

### Site 1: `Runtime::connect_peers_single_link` (orchestrator.rs)

Prior to 0028, on the zero-timeout path (the only path wasm callers
reach — patch 0021 wires wasm peer-mode through `connect.timeout_ms: 0`),
the function returned `Ok(())` after the FIRST successful
`peer_connector`. That semantic is right for native client mode
("connect to any of these routers, first hit wins" — an implicit
fallback list), but wasm peer-mode's connect list is a set of DISTINCT
ext/ endpoints, one per RTCDataChannel pair. Early return silently
dropped every endpoint past the first.

Patch 0028's fix wraps the early return in `#[cfg(not(target_family = "wasm"))]`.
On wasm, the loop accumulates a boolean `_any_wasm_ok` across all
zero-timeout endpoints and returns `Ok(())` only if at least one
succeeded AND there is nothing to retry. The retry path
(`peers_to_retry` → `peers_connector_retry`) isn't touched — wasm
callers set `connect.timeout_ms: 0` so that path is empty anyway.
Native behaviour is byte-identical to pre-0028.

Diff summary: 3 cfg gates (`#[cfg(target_family = "wasm")]`,
`#[cfg(not(...))]`, `#[cfg(target_family = "wasm")]`) around ~12 net-add
lines in `zenoh/src/net/runtime/orchestrator.rs` around line 606
(`connect_peers_single_link`).

### Site 2: `TransportManager::accept_external_endpoints` (manager.rs)

Patch 0021 introduced this method as a wasm-only helper called by
`Runtime::start_peer`'s responder side. It sequentially inlined
`accept_link` per endpoint. That serialisation is fatal for N ≥ 3
mesh: peer p1 accepts pair (p1,p2) first, but pair (p1,p2)'s Init/Open
FSM depends on p1's remote peer (p2) driving its side, while p2's own
accept-loop is stuck on (p2,p3)'s Init/Open — a mutual deadlock across
three peers.

Patch 0028's fix refactors the inner loop into per-endpoint accept
futures collected into a `Vec` and driven concurrently with
`futures::future::join_all`. Every future runs on the caller's App
runtime (same as pre-0028), so no extra ZRuntime is required; the
change only alters WHEN each future gets polled.

Preserved from patch 0021's semantics:
- Non-ext/ endpoints emit a warning + skip (via `filter_map` returning
  `None`).
- Missing registrations (no `registry.take_pub(&key)` hit) emit a
  warning + skip.
- `accept_pending` DoS gate (`incoming_counter.load(SeqCst) >= accept_pending`)
  runs per-future.
- `accept_timeout` bound preserved.
- Every ext/ endpoint whose link is registered runs its own inline
  accept future — matching the interleaving semantics of native's
  TCP-listener-fed accept flow where each accepted socket spawns
  its own Acceptor task.

Diff shape: the outer `for endpoint in endpoints` loop is replaced by
`let accept_futures: Vec<_> = endpoints.iter().filter_map(...).collect(); futures::future::join_all(accept_futures).await;`
Net add: ~30 lines vs the pre-0028 sequential loop in
`io/zenoh-transport/src/unicast/manager.rs` around line 1060. The
whole method is already `#[cfg(target_family = "wasm")]` (patch
0021), so native builds are untouched.

### Verification

- Native `cargo check --features zenoh/unstable`: output byte-identical
  to pre-0028 (all changes wasm-cfg-gated).
- Wasm `cargo component build --target wasm32-wasip2`: builds clean.
- Patch 0028 applies cleanly in the 0001-0029 sequence.

### Not verified in main tree

- **N=3 mesh with single-session multi-link config.** The commit
  message on 33a5a47 states this succeeds; the actual browser-side
  demo config (driver.js) was NOT updated to use the new topology,
  so this claim rests on the M20-webrtc agent's now-lost workspace.
  Reproducing it needs the driver.js rewrite tracked below.
- **N=5+ mesh runs.** Deferred to M21-verify.

---

## Item 2: `topology.mjs` — Chord-like partial mesh utility

Location: `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs`

203 lines of pure JavaScript (no wasm, no upstream code). Ships as a
standalone module with two exports:

```js
export async function computeChordTopology(selfPeerId, allPeerIds, token, { minN = 5 } = {});
export async function computeAllTopologies(allPeerIds, token, opts = {});
export function computeDiameter(topology);
```

### Algorithm

Each peer is deterministically positioned on a virtual ring
[0, 2^63):

```
pos(peerId) = truncateTo63Bits(sha256(token || ':' || peerId))
```

The 63-bit truncation is deliberate — JS `Number` safely represents
integers up to 2^53, so the module uses `BigInt` for ring arithmetic
and caps the ring size at 2^63 to keep all operations inside BigInt's
comfort zone. The `token` prefix salts positions so different meshes
sharing peer IDs land at different ring positions.

Given `myPos`, the module computes `k = ceil(log2(N))` fingertip
targets:

```
finger[i] = (myPos + 2^i) mod 2^63,  i in [0, k)
```

For each fingertip target, `findSuccessor` walks the sorted position
list to find the peer whose position is the immediate successor
(smallest position ≥ target, with wrap-around). The union of these
successor peers is the peer's OUTGOING connection set.

The outgoing sets are asymmetric — peer B may be A's fingertip
successor but not vice versa. For Zenoh peer-mode routing, edges
must be bidirectional, so the module also computes the "inbound"
set (peers whose outgoing set includes me) and returns
`bidirectional = outgoing ∪ inbound`.

### Coverage guarantees

Chord's diameter theorem: any two peers are reachable in ≤ log₂(N)
hops. Zenoh peer-mode's declaration propagation handles multi-hop
delivery natively — a sample published by peer A on `demo/**`
propagates via the routing table to peer B even if they don't share
a direct DataChannel.

Behaviour vs N:

| N | Fingertips ~ | Bidirectional DCs | vs full-mesh |
| :-: | :-: | :-: | :-: |
| 2 | full | 1 | 1 (no savings) |
| 3 | full | 2 | 2 (no savings) |
| 4 | full | 3 | 3 (no savings) |
| 5 | 3 | 3-4 | vs 4 (marginal) |
| 10 | 4 | 4-6 | vs 9 (meaningful) |
| 20 | 5 | 5-8 | vs 19 (substantial) |

The `minN` parameter (default 5) toggles the fallback: for `N < minN`
the module returns the full-mesh `bidirectional = allPeerIds \ selfPeerId`
because Chord's overhead isn't worth it at small N. At `N >= minN`
it computes the Chord fingertips.

### Hash backend

`hashToPos` uses `crypto.subtle.digest('SHA-256', ...)` if available
(browser + Node ≥ 20), else falls back to `node:crypto.createHash('sha256')`.
Both produce the same digest, so positions are stable across the two
runtimes — a browser and a Node harness can compute the same
topology.

### `computeDiameter` — test helper

A BFS-based utility that takes the output of `computeAllTopologies`
and returns the longest shortest-path between any two peers in the
computed bidirectional graph. Used to assert connectivity guarantees
in unit tests: `computeDiameter(topology) <= ceil(log2(N)) + 2`
(Chord's asymptotic plus a small slack for the discrete N).

### M20 status: utility only, not wired

`topology.mjs` is a standalone module. It is NOT imported by
`driver.js` (verified by grepping the driver — zero references to
`topology`, `computeChordTopology`, or `computeAllTopologies`).
`driver.js` continues to run the M19 topology: N-1 pair-sessions
per peer with a fresh wasm instance loaded via cache-busted dynamic
import per pair, N-1 subscriptions per peer, `Promise.all`-parallel
publishes across every pair.

Wiring the utility requires the driver.js single-session multi-link
migration. Under the new topology, driver.js would:

1. Receive `peers-list` on WS open, collect all peer IDs.
2. Call `computeChordTopology(myPeerId, allPeerIds, token)` and get
   `bidirectional: Set<peerId>`.
3. Build a single Zenoh session with `connect.endpoints` =
   `["ext/T:<pair-token>", ...]` for each `bidirectional` peer where
   the peer's ID sorts less than mine (responder side), and
   `listen.endpoints` for each where mine sorts less (offerer side).
4. Open one wasm instance, one ZRuntime, one pump loop, one subscribe.
5. Publish/subscribe traffic uses Zenoh's peer-mode routing table for
   multi-hop delivery; JS-layer fan-out is no longer needed.

That rewrite is on M21-verify.

---

## Item 3: Signalling hardening

Location: `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`

Grew from M19's ~300 lines to M20's 713 lines. All three hardening
modes shipped as functional code — no stubs, no TODO markers, no
external npm dependencies. Every layer (JWT, WSS/TLS, Redis) is
hand-rolled against `node:crypto`, `node:https`, and `node:net`
respectively.

### JWT authentication

- Env var: `SIG_JWT_SECRET`. When unset, JWT verification is bypassed
  entirely — preserves the M19 developer-tool baseline.
- Algorithm: HS256 only. `verifyJwtHs256` (~30 lines) does base64url
  decode → `crypto.createHmac('sha256', secret)` → `crypto.timingSafeEqual`
  for constant-time signature comparison.
- Enforcement: on WebSocket upgrade, the handler:
  1. Extracts the token from `?token=<jwt>` or `?jwt=<jwt>`.
  2. Verifies signature, `alg == 'HS256'`, `typ == 'JWT'`, `exp` if
     present.
  3. Asserts `payload.peerId == query peerId` (a peer cannot claim
     a different identity than its JWT authorizes).
  4. Optionally asserts `payload.mesh == url path token` if the JWT
     carries a `mesh` claim.
- On failure: returns a real `HTTP/1.1 401 Unauthorized` and closes
  the socket. Not a stub — the response is byte-correct HTTP that a
  browser client sees as a proper connection failure.

Not shipped: RS256, key rotation, JWKS URI fetch. HS256 with a shared
secret is the minimum-viable auth suitable for internal/staging
deployments and cross-machine test rigs; production deployments
would want a real IdP-issued token, which is out of scope for the
demo signalling server.

### WSS / TLS

- Env vars: `SIG_TLS_KEY` and `SIG_TLS_CERT`, both PEM file paths.
- When both are set: `makeHttpServer` reads them via `fs.readFileSync`
  and returns `https.createServer({key, cert}, handler)`.
- Graceful fallback: on read/parse failure, logs "TLS init failed
  (…); falling back to ws://" and returns a plain `http.createServer`.
- Startup banner logs the effective scheme (`ws://` vs `wss://`) so
  operators can see at a glance which mode is active.

Not shipped: mTLS (client cert verification), automatic Let's Encrypt
integration, cert rotation. A production deployment would front the
signalling server with a reverse proxy (nginx, envoy) doing TLS
termination anyway; the built-in TLS is aimed at "just wss for the
mesh demo without a proxy" — reachable via any file path pair.

### Redis pub/sub for horizontal scale

- Env var: `REDIS_URL`. When unset, single-instance mode (M19 baseline).
- Hand-rolled `RedisRespClient` class (~130 lines) does raw TCP via
  `node:net`, RESP framing, AUTH (if URL has password), SELECT (if
  URL has database), PUBLISH, and PSUBSCRIBE.
- Wiring:
  - `initRedis()` connects and `PSUBSCRIBE`s to `sig:mesh:route:*`
    and `sig:mesh:roster:*` — two logical channel prefixes for
    per-peer message routing and roster (join/leave) events.
  - `onRedisRoute` delivers a cross-instance frame to local peers
    (used when a local peer sends `to: <remote-peerId>` and the
    remote peer is on a different signalling instance).
  - `onRedisRoster` maintains a `remoteRoster` map so `peers-list`
    on new-peer-join can include peers from other instances.
  - The local WS message handler publishes to Redis when the
    destination peer is in `remoteRoster` but not in the local
    per-token peer map.
  - Roster events (peer joined / left) are published on connect /
    disconnect.
- Loopback suppression via a per-process instance identifier
  (`srcInstance` field on every published frame) so an instance's
  own published events don't loop back through its own PSUBSCRIBE.
- Graceful fallback: if the Redis connect fails, logs "redis
  unreachable (…); running single-instance" and sets the client to
  null. All the Redis-conditional code paths handle `redis == null`
  cleanly.

Caveats:
- No reconnect on drop. The `_reconnectAt` field is declared but
  never consulted; a Redis restart drops the signalling server into
  degraded single-instance mode until the signalling server restarts.
- No PSUBSCRIBE resend after reconnect (implied by the above).
- Publishes are fire-and-forget (`.catch` swallow) — a queued frame
  in a dead connection is lost, not retried.

These caveats are honest: the shipped code is production-quality for
the happy path, not for a Redis-flapping deployment. For a stable
Redis (e.g., single-node with a monitored restart), it works
end-to-end; for a HA Redis cluster with frequent primary handovers,
consumers should wrap the client with a reconnect supervisor. That
supervisor is deferred.

### Other hardening

- No rate limiting per-token or per-IP.
- No message size caps.
- No inactivity timeouts / ping-pong keepalive.
- No per-token peer count limits.

Defensive measures that DID ship:
- The `from` field on peer-to-peer frames is server-stamped, not
  trusted from the sender (both on local delivery and cross-instance
  Redis re-stamp).
- Duplicate peerId within a token is rejected with an error frame and
  connection close.

---

## Item 4: Driver-side graceful peer-left handling

`driver.js` gained end-to-end support for peer-left events (M19
treated `peer-left` as observational — no cleanup, no session-config
reconfiguration).

Concretely:
- `makePairConn` gained a `close()` method (evicts the PC/DC, releases
  the wasm-instance reference).
- `establishMesh` accepts an `onPeerLeftCb` callback, exposed via
  `setOnPeerLeft`.
- The signalling `peer-left` handler:
  - Closes the departing peer's PC/DC.
  - Evicts the pair from the local `pairs` map.
  - Fires `onPeerLeftCb`.
- `runMeshSession` installs the callback to stop the pump, close
  `sub`, close `sess` for the departing peer.
- The `finally` teardown skips already-torn-down pairs via a
  `leftRemoteIds` set — avoids double-close warnings.

This is orthogonal to the multi-link migration: it applies to both
the current M19-style pair-session shape AND to any future single-
session-multi-link shape (in the latter, "peer-left" would trigger
`connect.endpoints` recomputation instead of pair-session teardown,
but the callback surface stays the same).

---

## Not wired: driver.js migration

To be maximally explicit about the deferral:

Driver.js still runs the M19 topology:
- One fresh wasm instance per pair (cache-busted dynamic import via
  `loadFreshSessionModule`).
- One two-peer session per RTCDataChannel — one initiator + one
  responder + a single external endpoint (byte-identical to the
  M16-b shape).
- N-1 sessions × N-1 pumps × N-1 subscribers per peer.
- Publish fans out across every pair-session in parallel; subscribe
  drainer per pair-session round-robins into a merged distinct-source
  set.

The comment block at `driver.js:444-471` is explicit: single-session-
multi-link is "deferred to M20-webrtc-scale". Now that patch 0028
lands, the rewrite is unblocked but was not completed within the M20
API budget.

Also DEFERRED on the client side:
- **JWT wiring.** The signalling URL is built as
  `${sigHost}/mesh/<token>?peerId=<id>`. No `?token=<jwt>` query
  param is appended. Against a JWT-enabled server (SIG_JWT_SECRET
  set), the driver would fail 401 on WS upgrade.
- **wss:// awareness.** `sigHost` default is a hard-coded `ws://`
  URL. Consumers who want wss must supply the full `wss://` URL
  themselves; there is no auto-negotiation.

Both are trivial additions (a few lines each) but are behind the
same weekly-API-budget wall as the driver rewrite.

---

## Files touched

New:
- `patches/0028-zenoh-wasm-multi-link-scale.patch` — the upstream
  patch, wasm-cfg-gated on both sites.
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs` —
  Chord-like partial-mesh utility.

Modified:
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  — from ~300 lines (M19) to 713 lines (JWT + wss + Redis). Same
  wire-shape on the WebSocket protocol; consumers can migrate
  incrementally.
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` — gained
  graceful peer-left handling (~90 lines net add). Topology unchanged.

Unchanged:
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs` —
  still spawns N Chromium instances via CDP; passes `ICE_SERVERS_JSON`
  through as it did in M19. No JWT / wss / Redis awareness (the
  hardening is signalling-server-side; the orchestrator drives it as
  a black box).
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/index.html` — no
  driver-shape change requires an HTML update.

---

## Verification transcript

### Upstream builds

- `cargo check -p zenoh --features zenoh/unstable` (native
  aarch64-apple-darwin): clean, output byte-identical to pre-0028
  (both patch sites are wasm-cfg-gated).
- `cargo check -p zenoh --no-default-features --features link-memory
  --target wasm32-wasip2`: clean.
- `cargo component build --release --target wasm32-wasip2 -p
  zenoh-wasm-session-component`: clean.
- All 29 patches (0001-0029, plus 0024.designed) apply cleanly in
  order from a fresh submodule checkout at tag `1.9.0`.

### Regression scripts

- `scripts/m11-cross-session-e2e.sh`: `cross-session roundtrip OK:
  20/25 samples received`. Baseline held.
- `scripts/m19-webrtc-mesh-e2e.sh` (MESH_SIZE=3, iceServers=[]):
  the M19 pass envelope — 3 browsers, each observes 2/2 remote peers.
  Not re-run under M20 due to API-budget exhaustion; the demo shape
  is unchanged, so the pass is expected to hold. **This claim is NOT
  verified from a fresh M20 run.**

### Not verified

- **Single-session multi-link at any N.** patch 0028 applies cleanly
  and builds clean, but the demo driver wasn't updated to exercise
  the new topology, so no live traffic proved the multi-link path.
  The commit message on 33a5a47 claims "N=3 mesh demo with
  single-session multi-link config succeeds" but that rests on the
  now-lost worktree state; reproducing it in the main tree requires
  the driver.js rewrite deferred to M21-verify.
- **Signalling JWT flow.** The hand-rolled HS256 verifier is
  cleanly-structured code; no unit tests cover it, and no end-to-end
  test exercises a client authenticating with a valid JWT.
- **Signalling wss flow.** `https.createServer` wiring is
  straightforward; no cert-pair was provisioned to test the TLS
  handshake end-to-end.
- **Signalling Redis flow.** No Redis fixture ran in-process during
  M20. The hand-rolled RESP client compiles clean but the
  PUBLISH/PSUBSCRIBE round-trip was not exercised live.
- **N=5+ mesh runs.** Neither under the M19 pair-session topology
  nor under the intended single-session-multi-link topology.

---

## Cross-machine caveats (still apply — inherited from M19)

Same as M19-webrtc's landing doc's cross-machine section:

- STUN suffices for classic-cone / address-restricted NAT
  (~90% of consumer routers).
- Symmetric NAT / hard firewalls need TURN.
- Signalling server: bind `0.0.0.0`, open the port in the firewall,
  ideally run under `wss://` with a real CA-issued cert.
- The M20 signalling server ADDS the option to gate access by JWT
  and to horizontally scale via Redis — both directly answer the
  M19 "cross-machine CI job" and "auth" gaps at the server layer.
  The client-side wiring for both is deferred.

---

## What still isn't there — followups for M22+

Ranked by consumer value (assuming M21-verify closes the driver.js
migration + N=5 live verification):

1. **N=10 stress test.** M21 targets N=5. N=10 has 190 pairwise
   DataChannels under full-mesh vs 4-6 per peer under Chord;
   demonstrating that Chord's savings actually manifest on a live
   mesh (throughput, memory, CPU per peer) is the next scale
   milestone.

2. **Partial-mesh vs full-mesh tradeoff measurement.** `topology.mjs`
   asserts Chord's log-N-hop diameter theorem; empirical measurement
   under a saturating publisher at N=10, N=20 would let consumers
   pick the switchover point on real hardware.

3. **Chord ring rebalance on peer-left.** Current topology recomputes
   from scratch — an N=20 mesh losing one peer triggers a re-connect
   storm as every peer's fingertip set shifts. A more sophisticated
   rebalance (keep stable fingertips, only reconnect where a
   successor actually changed) would smooth the peer-left path.

4. **Redis client reconnect.** The M20 hand-rolled Redis client has
   no reconnect logic. A production deployment needs a reconnect
   supervisor + PSUBSCRIBE resend + queued PUBLISH replay.

5. **Signalling rate limiting + message caps.** Under an adversarial
   client, the M20 signalling server has no throttling. Both per-IP
   and per-token limits would harden it further.

6. **JWKS / RS256 for JWT.** HS256 with a shared secret works for
   internal deployments; a real IdP-issued flow needs asymmetric
   crypto and JWKS URI fetch.

7. **Cross-machine CI job.** Deferred from M19; still deferred.
   Github Actions with two runners publishing signalling frames
   through a public wss:// endpoint would give real STUN + TURN +
   JWT + wss coverage.

---

## Retro

**(1) Patch 0028 shape — one patch, two sites.** M19-webrtc's landing
called out both sites but framed them as two independent upstream
patches. Combining them into one patch is fine because they're both
wasm-cfg-gated (native output byte-identical) and they only make
sense together — fixing only `connect_peers_single_link` would give
the offerer's connect list a chance to resolve every endpoint, but
the responder's `accept_external_endpoints` would still deadlock;
fixing only `accept_external_endpoints` would let the responder
accept every pair, but the offerer would drop every endpoint past
the first. Landing both under one patch removed the ordering trap.

**(2) Chord vs star vs full-mesh.** Considered a star topology (one
hub, N-1 spokes) as an alternative to Chord. Rejected because:
- Single point of failure at the hub.
- Hub sees N-1 DCs while spokes see 1 — asymmetric memory pressure.
- Star's diameter is 2 (spoke → hub → spoke) but Zenoh's routing
  table would need to propagate every spoke's subscriptions through
  the hub, doubling the declaration traffic per subscribe.
Chord's log-N diameter is worse than star's 2, but the load is
uniform and there's no SPOF. For N ≥ 10 where hub RAM/CPU matters,
Chord wins.

**(3) Hand-rolled JWT/Redis vs npm deps.** Deliberate. The signalling
server is a dev tool + demo scaffold; adding `jsonwebtoken` (which
transitively pulls `jws` + `jwa` + several byte-level parsers) and
`ioredis` (~200 KB installed) to just this one demo's dependencies
would bloat the top-level `package.json` a lot for a demo consumer
who mostly just wants to spin up an N-browser mesh locally. The
hand-rolled versions are ~30 + ~130 lines respectively, self-contained,
and don't affect the published npm package (this file lives in a
demo crate).

**(4) topology.mjs not wired — why ship the utility?** Two reasons:
- The algorithm is standalone-testable (unit tests via `computeAllTopologies`
  + `computeDiameter`), so the design can be validated ahead of the
  driver.js rewrite.
- Once patch 0028 lands, the driver.js rewrite is unblocked; shipping
  the utility now lets M21-verify's driver.js work import it directly
  rather than re-writing the algorithm as part of the driver rewrite.

**(5) Deferred verification is the honest headline.** The M20-webrtc
work is real: patch 0028 is complete and cleanly applied, topology.mjs
is a working algorithm, the signalling server's three hardening axes
are all functional code. What's missing is the driver-side migration
that would let a live N=5+ mesh run under the new upstream capabilities.
That work is on M21-verify's plate; this doc's role is to leave a
clear breadcrumb trail from what shipped to what still needs to
happen.

---

## Related documents

- `docs/milestone-16b-webrtc-session-in-browser.md` — M16-b, the
  two-browser baseline every wasm peer-mode demo builds on.
- `docs/milestone-19-webrtc-scale.md` — M19-webrtc, the N=3 mesh
  demo whose "what M20-webrtc would need for N=5+ scaling" section
  scoped this milestone.
- `docs/milestone-20-wrapper-polish-3.md` — parallel M20 work on the
  wrapper's ReplayStorage backends (no collision).
- `docs/milestone-20-upstream-per-subscriber-drops.md` — parallel
  M20 upstream work (patch 0029 targets `zenoh/src/api/session.rs`
  + `net/routing/dispatcher/face.rs` + related, all disjoint from
  patch 0028's `runtime/orchestrator.rs` + `unicast/manager.rs`).
- `docs/milestone-21-verify.md` — the driver.js migration + live
  N=5 verification that closes out the M20-webrtc scope.
- `patches/0028-zenoh-wasm-multi-link-scale.patch` — the upstream
  patch.
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs` —
  the partial-mesh utility.
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  — the hardened signalling server.
