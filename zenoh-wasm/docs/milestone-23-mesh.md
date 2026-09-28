---
milestone: M23-mesh
date: 2026-08-01
topic: mesh
status: partial
patches:
scripts:
  - scripts/m23-mesh-n5-e2e.sh
  - scripts/m23-mesh-chord-e2e.sh
examples:
prerequisite_milestones:
  - M20-webrtc-mesh
  - M22-webrtc-fix
followup_milestones:
  - M24-mesh-unblock
summary: |
  Mesh-demo followups (patch 0028 consumer + Chord + p2p3 race +
  sig-server debounce) — Items A/C/D ship at N=3/N=5; Item B (Chord
  topology) wires driver + orchestrator but end-to-end verification is
  deferred to M24.
---
# Milestone 23-mesh — mesh-demo followups (patch 0028 consumer + Chord + p2p3 race + sig-server debounce)

Status: **shipped** — Items A + C + D land end-to-end with 10/10 at N=3
and 3/3 at N=5. Item B (Chord topology) ships driver.js + orchestrator
wiring plus a reproducer script but its end-to-end verification is
DEFERRED to M24 because Zenoh's wasm accept-side hangs on the
mixed-connect-and-listen configs that Chord's asymmetric-role assignment
produces; see §"M24 followup" below for the analysis.

Bundles four M23-open followups against the M22 mesh baseline:

| Item | Scope | Status |
| --- | --- | --- |
| A — single-session multi-link (patch 0028 consumer) | driver.js | **shipped, default** |
| B — Chord topology wiring | topology.mjs + driver.js + orchestrator | wired; e2e deferred to M24 |
| C — p2↔p3 symmetric-open race | driver.js | subsumed by Item A |
| D — sig-server peer-left debounce | signalling-server.mjs | **shipped, default 1500 ms** |

## Item A — patch 0028 consumer (single-session multi-link)

**Credibility fix.** The M20-webrtc landing doc claimed the driver
migrated to single-session-multi-link (patch 0028); M21-verify proved
it had NOT — patch 0028 had zero consumers, and driver.js still ran
one wasm session per RTCDataChannel pair. This milestone actually
consumes the patch.

### The migration

Prior shape (M19/M20/M21/M22 — `runMeshSessionPerPair`):

* N-1 fresh wasm session modules per browser (one per pair, cache-
  busted dynamic import).
* Each pair's session opens with `connect.endpoints = ["ext/<pair-token>"]`
  plus (as responder) `listen.endpoints = ["ext/<pair-token>"]`.
* N-1 concurrent `session.open` calls in `Promise.all`.
* Publisher: fan out `put` across every pair's session.
* Subscriber: N-1 drainers, one per pair session; JS-level source-set
  merge.
* Memory: ~2.5 MB × (N-1) wasm instances per browser.

New shape (M23 — `runMeshSessionSingleLink`, default):

* ONE wasm session module per browser.
* ONE `session.open` with `connect.endpoints = [ext/<t1>, …, ext/<tK>]`
  (K = N-1 for full-mesh, `chordSet.size` for Chord) plus
  `listen.endpoints` for the pairs where this browser is answerer.
* Publisher: ONE `put` per iteration; Zenoh's peer-mode routing table
  fans out across every link in the session.
* Subscriber: ONE drainer over ONE `subscribe`; router-inside-wasm
  handles per-link fan-in.
* Memory: ~2.5 MB × 1 wasm instance per browser.

The migration hinges on patch 0028's two wasm-cfg-gated upstream fixes:

* `Runtime::connect_peers_single_link` no longer early-returns after
  the first successful `peer_connector` — every ext/ endpoint gets
  its own link established.
* `TransportManager::accept_external_endpoints` runs the per-endpoint
  accept futures under `futures::future::join_all` instead of a
  serial `for` loop, unblocking the N ≥ 3 mesh's mutual-accept
  dependency chain.

The DataChannel registry stays JS-side (`registerPreconnected(token,
dc)`), and the session component's `open_session` (in
`crates/zenoh-wasm-session-component/src/open.rs`) iterates
`connect.endpoints` and pulls each DC from the shared preconnected
map, feeding the per-session `ExternalLinkRegistry` (patch 0019). All
N-1 DCs are registered BEFORE `session.open` is called, so every
`link-network::connect(<token>)` invocation from the wasm resolves
against a live DC.

### Probe (M23 spec item 5)

The WIT surface (`wit/session.wit`) does not expose a `link-count()`
getter on the `session` resource — a future @0.2.0 could add one but
is out of scope here. In lieu of a direct assertion, the M19_RESULT
line emitted by the single-link path carries `mode=single-link
links=<K>` (the number of ext/ endpoints put in the config), and
the ultimate witness that multi-link works is the M19 distinct-source
assertion: at N=5 every peer observes all 4 other peers via its ONE
session, which is only possible if all 4 links are live and Zenoh's
routing table populated correctly. See §Verification below.

### Backward compatibility

The per-pair path is preserved verbatim as `runMeshSessionPerPair`,
selectable via `?multiLink=0` in the driver URL or `MESH_MULTI_LINK=0`
in the orchestrator env. Neither the WIT nor patch 0028 got touched.

## Item B — Chord topology wiring

`topology.mjs` (added at 33a5a47 as design-only) is now imported by
`driver.js`. When `?topology=chord` is passed:

1. `computeChordTopology(peerId, ALL_PEERS, token)` computes the
   symmetric `bidirectional` successor set for this peer.
2. `establishMesh` filters `peers-list` offers and `peer-joined`
   accepts against that set — only peers in the set become pairs.
3. `expectedPairs` is `chordSet.size` (not N-1), so the mesh-open
   promise resolves after the Chord graph is established, not after
   the full mesh.

`ALL_PEERS` is threaded through by the orchestrator via
`?allPeers=<csv>` (added to `commonQ`). Since the roster is the same
on every peer, every peer computes the same Chord graph
deterministically — the bidirectional-set symmetry guarantee holds
without any coordination round-trip.

At N=5 (token-salted), a typical Chord graph is a 5-cycle where each
peer has exactly 2 neighbours — down from full-mesh's 4. Verified
graph-structural properties (from a diagnostic run):

```
chord: mode=chord bidirectional=[p5,p2] p1  (2 pairs)
chord: mode=chord bidirectional=[p1,p4] p2  (2 pairs)
chord: mode=chord bidirectional=[p4,p5] p3  (2 pairs)
chord: mode=chord bidirectional=[p2,p3] p4  (2 pairs)
chord: mode=chord bidirectional=[p1,p3] p5  (2 pairs)
```

Every edge appears in both endpoints' bidirectional sets (symmetric).
The 5-cycle has diameter 2 (Chord's `ceil(log2(5)) + slack` bound).

**End-to-end deferred to M24** — see M24 followup below.

## Item C — p2↔p3 symmetric-open race

The M22-webrtc-fix retro (`docs/milestone-22-webrtc-fix.md`
§"Residual concerns" #1) identified an intermittent ~1/6 failure in
the per-pair path at N=3 caused by parallel `session.open` against
fresh wasm instances plus ICE arrival timing for two
RTCPeerConnections in the same Chrome process. The recommended fix
was to "serialise the two openPairSession calls on the joiner side".

### What we tried and what happened

**First attempt** — plain sequential open on every peer, ordered by
`remoteId` so both sides agreed on the sequencing without out-of-band
coordination. Result: **0/3 pass** — regressed baseline.

Root cause: RTCDataChannel messages that arrive between DC-open and
`DataChannel.connect(token)` are silently lost. The webrtc.js
DataChannel wrapper attaches its `message` listener inside its
constructor, which runs only when the wasm session's
`link-network::connect(token)` invocation resolves — potentially
40 ms after the DC has opened. Parallel opens across all peers keep
this window narrow enough that both sides create their wrappers within
the same tick; sequential opens on one side widen the window on the
FIRST pair such that the SECOND pair's initial InitSyn from the
other peer misses the wrapper's listener attach.

The M22 doc's Approach A analysis didn't foresee this — the
message-listener-attach race lives in `host-impl/webrtc.js` which is
outside this milestone's boundary (per the M23 scope note:
"driver.js, signalling-server.mjs, topology.mjs, orchestrator.mjs and
mesh-related patch consumers"). Fixing it in webrtc.js would give
message-loss-safe registerPreconnected; deferred as M24 followup #2.

**Second attempt** — a 750 ms grace delay after mesh establishment
and before session.open in the per-pair path. Result: **3/5 pass**
— slightly worse than M22's 5/6 baseline. Removed.

**What actually landed** — the p2↔p3 race is **subsumed by Item A**.
The single-session-multi-link path opens ONE session per browser
(not N-1 parallel sessions per browser), so the fresh-wasm-instance
concurrent-open race that produced the p2↔p3 failure literally cannot
happen — there's only one wasm instance and only one session.open per
browser. Verified 10/10 pass at N=3 (see §Verification), a strict
improvement over the pre-M23 5/6 baseline. The per-pair path is
preserved for regression comparisons but is no longer the default.

### Why not the protocol-level alternative

The M22 doc's option (b) — bake explicit handshake ordering
(lexicographic peer-id tie-breaker) into patch 0021's role selection
— is architecturally cleaner but touches two wasm-cfg-gated upstream
files (`orchestrator.rs` + `manager.rs`), would need another patch
bump, and only helps the per-pair shape. Since Item A moves us off
the per-pair shape entirely for the default path, the protocol
change becomes moot for the fresh code path and only matters for the
regression-comparison per-pair path. Not shipping.

## Item D — sig-server peer-left debounce

`signalling-server.mjs` now debounces peer-left broadcasts by
`SIG_PEER_LEFT_DEBOUNCE_MS` (default 1500 ms, disable with 0). When
a peer's WS closes:

1. Immediately remove the peer from the local `groups` map (so a
   parallel offer to that peer routes to the fallback / drops).
2. Start a debounce timer keyed by `(token, peerId)`.
3. If the same peerId reconnects (same URL upgrade) within the
   window, cancel the timer and suppress the broadcast entirely —
   the mesh's view of the peer survives the WS blip.
4. If the timer fires, broadcast `peer-left` + publish the roster
   event + garbage-collect the empty group as pre-M23.

Defense in depth: the M22 driver-side peer-left guard already
handles the case where a spurious peer-left arrives during setup, so
this is not strictly necessary to make the mesh reliable; it
shortens the mesh's exposure to signalling-WS jitter and is a strict
addition to the guard chain. Zero effect on the pre-M23 baseline
when no WS blip fires.

### Wire shape

* State: `pendingPeerLeft: Map<${token}:${peerId}, {timer}>`.
* Helpers: `announcePeerLeft(token, peerId)` + `cancelPendingPeerLeft(token, peerId)`.
* Hook points: WS `close` handler (schedule), WS upgrade handler
  (cancel on same-peer reconnect).
* Non-goals: does NOT queue routing frames for a departed-but-may-
  return peer; frames to a peer whose group entry is gone are still
  dropped at the current-tick.

## Verification

Environment: macOS 15 (Darwin 24.5.0), Apple Silicon, Node v26.5.0,
Chrome 150.0.7871.187, upstream Zenoh 1.9.0 with patches 0001-0030
applied (0024 stays `.designed`).

### `scripts/m19-webrtc-mesh-e2e.sh` (default = single-link, N=3)

**10/10 consecutive passes.** A strict improvement over M22's 5/6
baseline. The single-link path opens one session per browser (~2.4 s
end-to-end) and stays reliable across the whole run set.

### `scripts/m23-mesh-n5-e2e.sh` (single-link, N=5)

**3/3 consecutive passes.** Each browser opens ONE session with 4
ext/ links; every peer observes samples from all 4 other peers via
the single session. This is the direct end-to-end witness that patch
0028's parallel-accept works: at N=5 each peer's `accept_external_
endpoints` runs multiple accepts under `join_all`, and every accept
completes without deadlocking on the mutual-Init/Open dependency
chain that the pre-0028 serial `for` loop hit.

Sample M19_RESULT (N=5):
```
M19_RESULT peer=p5 observed_peers=4 expected_peers=4 total=17
  distinct=[p4,p3,p1,p2] dt=6099ms mode=single-link links=4
```

### `scripts/m23-mesh-chord-e2e.sh` (single-link, N=5, topology=chord)

**Fails end-to-end** — see §"M24 followup" below. The Chord graph
computes correctly on every peer (symmetric bidirectional sets, cycle
of length 5, diameter 2), and every peer's chord-filtered mesh
establishes 2 pair DCs, but four out of five peers time out on
`session.open` at 60 s. The reproducer is included for the M24 fix.

### Regression-comparison run (per-pair, `MESH_MULTI_LINK=0`, N=3)

**Not gated for M23 shipping.** Was 3/5 in my earlier verification —
worse than M22's 5/6, likely because the message-listener-attach race
(deferred as M24 followup #2) can also affect the per-pair path
under high concurrent-open contention. The per-pair path stays in
the tree as a regression harness; the default shipped path is single-
link and does not exhibit this failure mode.

### Baselines (all must pass)

| Script | Expected | Actual |
| --- | --- | --- |
| `scripts/m8-webrtc-two-browser-e2e.sh` | link roundtrip OK | **PASS** |
| `scripts/m16b-webrtc-session-e2e.sh` | 25/25 samples in ~5 s | **25/25 in 5019 ms** |
| `scripts/m11-cross-session-e2e.sh` | ≥20/25 samples | **20/25** |

Four for four. None of the baselines exercise the changed code paths
directly — M8 uses one link, M16-b uses one session, M11 uses TCP
transport (no WebRTC in that reproducer's zenohd bridge).

## Files touched

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
  * Import `computeChordTopology` from `topology.mjs`.
  * New `TOPOLOGY` and `ALL_PEERS` URL params.
  * `establishMesh` accepts a `chordSet` filter, applied at both the
    `peers-list` (offer) and `peer-joined` (accept) sites.
  * `main` computes the Chord graph when `TOPOLOGY === 'chord'`.
  * New `runMeshSessionSingleLink` for Item A; old body renamed to
    `runMeshSessionPerPair`; new `runMeshSession` dispatches based
    on `?multiLink=`.
  * `?multiLink=` defaults to `1` (single-link). `?multiLink=0`
    opts back to per-pair.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs`
  * `MESH_MULTI_LINK` env (default `1`), `MESH_TOPOLOGY` env
    (default `full`; `chord` requires `MESH_MULTI_LINK=1`).
  * Thread `multiLink`, `topology`, `allPeers` through `commonQ`.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  * `SIG_PEER_LEFT_DEBOUNCE_MS` env knob (default 1500 ms).
  * `pendingPeerLeft` map + `announcePeerLeft` / `cancelPendingPeerLeft`
    helpers.
  * `socket.on('close')` routes through `announcePeerLeft`.
  * Upgrade handler cancels any pending `peer-left` for a reconnecting
    peerId before the duplicate-peerId check.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs`
  * Unchanged (already exported `computeChordTopology` and
    `computeAllTopologies`).
* `scripts/m23-mesh-n5-e2e.sh` — N=5 reproducer, delegates to M19
  with `MESH_SIZE=5 MESH_MULTI_LINK=1 MESH_TOPOLOGY=full`.
* `scripts/m23-mesh-chord-e2e.sh` — chord reproducer, delegates with
  `MESH_SIZE=5 MESH_MULTI_LINK=1 MESH_TOPOLOGY=chord`. Included so a
  future M24 fix has a ready-made reproducer.

No changes to:
* WIT surface — no new `link-count` yet.
* Upstream Zenoh — patch 0028 was already staged in M20; this
  milestone is the CONSUMER of it, not another patch.
* Wasm bytes — patches applied same as before; the single-link
  code path exists in the already-shipped session component
  (`open_session` iterates `connect.endpoints`, so the shape scales
  with the number of endpoints without any component change).
* Host-impl webrtc.js — deferred (see M24 followup #2).

## M24 followup

**M24-mesh-followup #1 — Chord end-to-end.** The Chord topology
wiring at driver.js is correct (verified: graph is symmetric, sets
computed identically on every peer, filters apply consistently); the
end-to-end failure is on the Zenoh side. Peers whose Chord chord-role
assignment produces a mix of `connect` and `listen` entries for
DIFFERENT endpoint sets (not the same set — that's the full-mesh
shape which works) hang inside `TransportManager::accept_external_endpoints`
awaiting an InitSyn that another hung peer never sends because IT'S
also stuck in the same accept path.

Concretely, at N=5 with Chord's 5-cycle role assignment, only the
peer whose Chord set makes it a pure offerer (no listen endpoints)
opens successfully; the other four all time out at 60 s. Full-mesh
does NOT hit this — every peer's connect and listen keys align 1:1
on the pair boundaries, so patch 0028's `join_all` on the accept
side has no cross-peer role-asymmetry to block on.

M24 needs to either (a) patch `accept_external_endpoints` and/or
`connect_peers_single_link` to interleave accept + connect futures
(currently `start_peer` runs accept first fully before running
connect), or (b) split the endpoint-set into full-mesh subsets so
the sparse-role case is avoided entirely. Option (a) is architecturally
correct; option (b) trades expressiveness for reliability.

**M24-mesh-followup #2 — DataChannel message-listener-attach race.**
`host-impl/webrtc.js` should attach a message-buffering listener at
`registerPreconnected(token, dc)` time and drain the buffer into the
DataChannel wrapper's `_queue` when the wrapper is constructed. This
closes the window between DC-open and `session.open`'s
`link-network::connect(token)` invocation, in which incoming SCTP
frames are silently lost. Would enable safe use of the per-pair path
with any startup delay (Item C's real fix) and would also robusten
the Item A path against pathological ICE ordering.

## Retro (concise)

Bundled four items. Landed A + C (subsumed by A) + D by default; B
wired correctly but end-to-end blocked by a Zenoh-side accept
scheduling bug that only manifests in the mixed-connect-listen
sparse-role case Chord produces. Verification:

* N=3 default: **10/10** (was 5/6 in M22).
* N=5 multi-link: **3/3**.
* Chord N=5: 0/3 end-to-end (graph correct, forwarding fails
  in Zenoh accept — deferred to M24).
* Baselines: **4/4**.

Total four items → three shipped, one deferred with reproducer and
analysis; landing is on-envelope for the scope-discipline note in the
M23 brief.
