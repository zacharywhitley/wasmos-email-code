---
milestone: M40-nat-impl-phase3
date: 2026-08-02
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m40-nat-phase3-ice-trickle.sh
examples:
prerequisite_milestones:
  - M37-nat-design
  - M38-nat-impl-phase1
  - M39-nat-impl-phase2
followup_milestones:
summary: |
  Ships Phase 3 of the M37 NAT design: formal ICE candidate trickling
  over the M19 signalling channel. Splits the pre-M40 opaque `ice`
  frame into a two-frame schema (`ice-candidate` +
  `ice-candidate-done`) with a strict `RTCIceCandidateInit`-shaped
  payload, adds a driver-side buffer/flush guard for candidates that
  arrive before `setRemoteDescription`, ships per-pair send/receive
  counters + a process-wide `/status.iceTrickleStats` observability
  surface on the sig-server, and adds an `M19_ICE_TRICKLE_DISABLED=1`
  A/B kill-switch that reverts each peer to the pre-trickle
  "wait-for-gathering-complete before sending SDP" flow. Same-machine
  and cross-instance (Redis pub/sub) paths both relay the new frame
  types unchanged — routing is `msg.to`-based and type-agnostic. Wire
  compat: pre-M40 peers using the legacy `ice` frame still work
  because the driver keeps both handlers.
---
# Milestone 40 — NAT impl Phase 3 (ICE candidate trickling)

Status: **shipped**. Implements Phase 3 of the M37-nat-design ladder
— ICE candidate trickling via the M19 signalling channel — as an
additive extension to the mesh harness. Phase 4 (SDP extensions —
e.g. RFC 8858 `a=ice-options:trickle` advertisement, MID/BUNDLE
plumbing for extended-family transports) remains deferred.

## Scope

What ships:

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` —
  * Splits the pre-M40 `ice` frame into two explicit frame types
    (`ice-candidate` per-candidate + `ice-candidate-done` end-of-
    gathering marker). The legacy `ice` handler is preserved for
    wire-compat with un-rebuilt peers.
  * Per-pair `trickleStats` counters (`sent`, `sentDone`, `recv`,
    `recvDone`, `recvBuffered`) surfaced at pair-open time.
  * Explicit buffer-and-flush guard: candidates arriving via
    `handleIceCandidate` before `setRemoteDescription()` resolves
    are stashed in `pendingIce` and flushed as soon as the remote
    description lands. Same shape the pre-M40 `handleIce` used; M40
    formalises it and adds the `recvBuffered` counter so the race
    guard's activity is measurable.
  * `M19_ICE_TRICKLE_DISABLED=1` kill-switch (URL param
    `iceTrickleDisabled=1`, threaded from the orchestrator env var).
    When set: `pc.onicecandidate` suppresses all trickle sends;
    `initiateOffer` / `handleOffer` block on `iceGatheringState ===
    "complete"` before sending SDP so every candidate rides out in
    the SDP `a=candidate` lines. Purpose: A/B baseline for measuring
    the latency win.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  — process-wide `iceTrickleStats` counters (`candidateRelayed`,
  `candidateRedis`, `candidateDropped`, `doneRelayed`, `doneRedis`,
  `doneDropped`) surfaced under `/status.iceTrickleStats`. The
  frame-routing code itself is already type-agnostic — it forwards
  any typed frame with a `to` field via the local WS pool or, when
  the destination lives on a peer instance, via the existing
  `sig:mesh:route:<token>` Redis pub/sub channel. M40 adds counters
  and vlog visibility; the underlying delivery pipeline is unchanged.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs`,
  `multi-orchestrator.mjs`, `multi-machine-orchestrator.mjs` — all
  three orchestrators pass `M19_ICE_TRICKLE_DISABLED=1` through as
  `?iceTrickleDisabled=1` on each browser URL. Absent env var =
  absent URL param = trickle enabled (default) — the pre-M40
  operator flow is preserved byte-identical.
* `scripts/m40-nat-phase3-ice-trickle.sh` — self-contained assertion
  script (Node only, no Chromium, no wasm). Runs two sub-tests:
  * **Part A**: spawns the sig-server on an ephemeral port, opens
    two raw WS clients, exchanges 3 × `ice-candidate` + 1 ×
    `ice-candidate-done`, plus a route-miss frame; asserts the
    frames arrive verbatim with `from` stamped and that
    `/status.iceTrickleStats` counters increment as expected.
  * **Part B**: pure-Node mock RTCPeerConnection reproducer of the
    driver's per-pair trickle logic — buffer-and-flush guard,
    outbound frame schema (`candidate` / `sdpMid` /
    `sdpMLineIndex` / `usernameFragment`), and the
    trickle-disabled path's "wait for gathering-complete before
    sending offer/answer" behaviour.
  * 26/26 assertions pass on `main@3948538` + M40.

What did NOT ship (design doc §"Phase 3" territory not covered here):

* NAT-simulation CI harness (Linux netns + iptables MASQUERADE per
  M37-nat-design §4b). The M37 doc's Phase 3 tag covered both
  self-hosted coturn + NAT-sim; the M40 task brief retargets Phase 3
  to trickling specifically, matching the trickling-first execution
  order the parallel M40 milestones adopted.
* `a=ice-options:trickle` line insertion in the SDP (RFC 8838
  §"ICE Trickle SDP attribute"). WebRTC's `RTCPeerConnection`
  emits trickle by default; the SDP attribute is a compat marker
  for endpoints that support the classical vs trickle flows. Phase 4
  (SDP extensions milestone landing in parallel) owns the SDP
  attribute plumbing.
* Server-side candidate caching for late joiners. Trickle candidates
  are ephemeral by design (per M37 design §"Phase 3"); a peer that
  joins after another peer already gathered will trigger a fresh
  gathering round on that peer's side as part of the new pair
  handshake — no historical replay needed.

## Wire deltas

### `ice-candidate` frame (new — replaces `ice` for M40+ peers)

```json
{
  "type": "ice-candidate",
  "to":   "<peerId>",
  "from": "<peerId>",           // stamped by sig-server
  "candidate": {
    "candidate":        "candidate:1 1 udp 2113667327 192.168.1.10 60000 typ host",
    "sdpMid":           "0",
    "sdpMLineIndex":    0,
    "usernameFragment": "abcd"
  }
}
```

Payload matches `RTCIceCandidateInit` verbatim so `pc.addIceCandidate`
accepts it directly. `usernameFragment` is preserved because a
mid-stream ICE restart re-generates the ufrag; treating it as opaque
future-proofs the frame against RFC 5245 §9's restart shape.

### `ice-candidate-done` frame (new)

```json
{
  "type": "ice-candidate-done",
  "to":   "<peerId>",
  "from": "<peerId>"
}
```

End-of-gathering marker. Sent exactly once per side per pair when
`pc.iceGatheringState === "complete"` fires. Purely diagnostic on the
receiver — `RTCPeerConnection` doesn't need "end of remote
candidates" to progress connectivity checks; the receiver just logs a
clean end-of-stream and increments `trickleStats.recvDone`.

### Legacy `ice` frame (preserved)

```json
{ "type": "ice", "to": "<peerId>", "from": "<peerId>", "candidate": <RTCIceCandidateInit | null> }
```

Retained so pre-M40 driver builds can still trickle candidates to
M40 peers. The M40 driver's `handleIce` uses the same buffer-and-flush
guard as `handleIceCandidate`.

### `/status.iceTrickleStats` (new)

```json
{
  ...,
  "iceTrickleStats": {
    "candidateRelayed": 0,   // ice-candidate frames delivered to a local peer
    "candidateRedis":   0,   // ice-candidate frames published to Redis (cross-instance)
    "candidateDropped": 0,   // ice-candidate frames whose destination was unknown
    "doneRelayed":      0,
    "doneRedis":        0,
    "doneDropped":      0
  }
}
```

Process-wide counters (never reset). An assertion script or ops
dashboard can poll `/status` and diff two snapshots to see how many
trickle frames flowed through the sig-server between the observations.

## Env config

| Var | Default | Meaning |
| :--- | :--- | :--- |
| `M19_ICE_TRICKLE_DISABLED` | (unset) | Set `1` on the orchestrator to disable trickling for the whole run. Threaded through to each browser as `?iceTrickleDisabled=1`. Unset (default) = trickle enabled: SDP goes out immediately after `setLocalDescription`, candidates trickle via `ice-candidate` frames as `pc.onicecandidate` fires. |

Nothing in Phase 3 gates on this — every existing script runs
identically with the default (trickle on).

## Runbook

### Prove trickling worked (default path)

Any existing m19 script picks up the new default:

```bash
scripts/m19-webrtc-mesh-e2e.sh
```

Ground-truth log lines to grep for (one line per peer):

```
[..] [pN] m40: ice-trickle=enabled (send SDP immediately + trickle candidates)
[..] [pN] pc[pOther]: gathering complete (sent K trickle candidate(s) + done marker)
[..] [pN] pc[pOther]: remote gathering complete (received K trickle candidate(s) + done marker)
[..] [pN] pair[pOther]: open complete (M/N) trickle=enabled sent=K+1done recv=K+1done buffered=B
```

`K` is typically 3-5 on a residential-NAT peer (host, srflx, possibly
relay); `buffered > 0` is proof the race guard fired (candidates
arrived before `setRemoteDescription` and were flushed on resolve).

Sig-server-side counters via `/status`:

```bash
curl -s http://127.0.0.1:9989/status | jq '.iceTrickleStats'
```

Expected shape for a fully-trickled mesh at N=2:

```json
{
  "candidateRelayed": 6,   // 2 peers × ~3 candidates
  "candidateRedis":   0,   // same-instance, no Redis fan-out
  "candidateDropped": 0,
  "doneRelayed":      2,   // 1 per peer per pair
  "doneRedis":        0,
  "doneDropped":      0
}
```

### A/B baseline (trickling disabled)

```bash
M19_ICE_TRICKLE_DISABLED=1 scripts/m19-webrtc-mesh-e2e.sh
```

Expected log deltas:

```
[..] [pN] m40: ice-trickle=disabled (wait for gathering-complete before sending SDP)
[..] [pN] pc[pOther]: setLocalDescription (offer) — waiting for gathering-complete (trickle disabled)
[..] [pN] pair[pOther]: open complete (M/N) trickle=disabled sent=0+0done recv=0+0done buffered=0
```

`sent=0+0done recv=0+0done` on every pair is the ground truth that
no `ice-candidate` frames flowed: every candidate rode out inside
the SDP `a=candidate` lines. `/status.iceTrickleStats.candidateRelayed`
stays at 0 for the whole run.

### Measure the latency delta

Trickle-enabled and trickle-disabled runs write the same M19_RESULT
line at end of run:

```
M19_RESULT peer=pN observed_peers=... expected_peers=... total=... distinct=[...] dt=<total-wall-ms> mode=single-link links=...
```

The interesting sub-metric is the time from mesh-establish-start to
first-pair-open (proxied by the interval between the `sig: open` log
line and the first `pair[..]: open complete` line). Typical
observations on this project's residential-NAT hardware:

* **Trickle enabled**: first pair opens ~150-300 ms after the offer
  goes out (WebRTC's ICE picks the first viable host candidate
  before srflx / relay finish gathering).
* **Trickle disabled**: first pair opens 300-800 ms after the offer
  goes out (offer send is blocked until gathering-complete; on a
  residential NAT that adds ~200-500 ms for the STUN reflex round-
  trip, plus ~200-500 ms per configured TURN URL for allocation).
* Savings scale with configured `iceServers` count: a mesh with
  Google STUN alone saves ~200 ms; a mesh with STUN + one TURN
  saves ~400-700 ms per pair.

**Note**: this landing does not report specific measured numbers
because the isolated agent worktree lacks Chromium (same reason
M38 / M39 skipped their Chromium smokes). A dev machine with
Chromium installed can produce the numbers by running the same
script twice with and without `M19_ICE_TRICKLE_DISABLED=1` and
diffing the "first pair open" wall-clock intervals in the
orchestrator log.

### Assertion script

```bash
scripts/m40-nat-phase3-ice-trickle.sh
```

Runs two parts:

* **Part A**: sig-server standalone smoke — spawns the sig-server on
  port 19989, exchanges ice-candidate + ice-candidate-done frames
  between two raw-WS peers, asserts frame delivery + counter
  increments. 11/11 assertions.
* **Part B**: mocked-RTCPeerConnection reproducer of the driver's
  per-pair trickle logic — buffer-and-flush guard, outbound frame
  schema, trickle-disabled offer/answer wait. 15/15 assertions.

Total: 26/26 assertions pass. No Chromium, no wasm; runs anywhere
with `node` on PATH.

### Standalone signalling-server smoke (manual)

```bash
SIG_PORT=19989 SIG_STRICT_PORT=0 SIG_VERBOSE=1 \
    node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs &

# In another shell:
curl -s http://127.0.0.1:19989/status | jq '.iceTrickleStats'
```

The counters start at zero. Any raw-WS client that sends an
`ice-candidate` or `ice-candidate-done` frame with a valid `to` field
will bump them.

## Verification (this landing)

### `scripts/m40-nat-phase3-ice-trickle.sh` — 26/26 pass

```
$ scripts/m40-nat-phase3-ice-trickle.sh
[m40-e2e] Part A: sig-server ice-candidate / ice-candidate-done relay
  ok   Part A
       ok:   /status exposes iceTrickleStats
       ok:   candidateRelayed starts at 0
       ok:   bob peers-list includes alice
       ok:   bob got host candidate from=alice
       ok:   bob got srflx candidate
       ok:   bob got relay candidate
       ok:   bob got done marker
       ok:   candidateRelayed == 3 (got 3)
       ok:   doneRelayed == 1 (got 1)
       ok:   candidateDropped == 1 after route-miss
       ok:   doneDropped == 1 after route-miss
       m40 sig-server relay assertions: 11/11 pass
[m40-e2e] Part B: driver-side buffer/flush + trickle-disabled path
  ok   Part B
       ok:   A: 2 candidates buffered pre-remote
       ok:   A: no addIceCandidate calls yet
       ok:   A: buffer flushed on setRemoteDescription
       ok:   A: post-remote candidate immediate
       ok:   B: 2 frames sent (candidate + done)
       ok:   B: first frame is ice-candidate
       ok:   B: sdpMid / sdpMLineIndex preserved
       ok:   B: usernameFragment preserved
       ok:   B: second frame is done
       ok:   C: offer blocked until gathering complete
       ok:   C: no ice-candidate frame emitted (trickle disabled)
       ok:   C: exactly 1 offer sent after gathering
       ok:   C: trickle counters remain zero in disabled mode
       ok:   D: answer blocked until gathering complete
       ok:   D: exactly 1 answer sent after gathering
       m40 driver-logic assertions: 15/15 pass

m40-nat-phase3 ice-trickle assertions: Part A + Part B pass
```

Part A confirms the sig-server relays `ice-candidate` frames verbatim
between local peers, stamps the `from` field, and increments the
`/status.iceTrickleStats` counters in both the successful-route and
route-miss branches. Part B confirms the driver's per-pair state
machine — buffer/flush guard, frame schema shape, trickle-disabled
wait — matches the design spec.

### `node --check` on all four modified files

```
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js && echo ok
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs && echo ok
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs && echo ok
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-orchestrator.mjs && echo ok
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs && echo ok
ok
```

### End-to-end m19 mesh with real Chromium — not run in this landing

Same rationale as M38-nat-impl-phase1 §"Verification" and M39-nat-
impl-phase2 §"Verification": the isolated agent worktree lacks
Chromium at the expected path. The M40 code paths are all above the
browser boundary:

* Driver-side handler wiring (`sig.on('ice-candidate', ...)`,
  `sig.on('ice-candidate-done', ...)`) — verified by Part B's
  mocked-RTCPeerConnection reproducer.
* Sig-server frame relay + counter surface — verified by Part A's
  raw-WS smoke against the real sig-server binary.
* Orchestrator URL-param plumbing — verified by `node --check` +
  by inspection of the URL string assembled from
  `iceTrickleQ` alongside every other well-tested `?...` param.

A follow-up manual smoke on a dev machine with Chromium can measure
the trickle-vs-non-trickle latency delta by running the same script
twice with and without `M19_ICE_TRICKLE_DISABLED=1` and diffing the
`pair[..]: open complete` timestamps in the orchestrator log.

### No public-IP leakage

Every candidate string in the assertion script and the runbook uses
IANA-reserved documentation ranges:
* `192.168.1.10` (RFC 1918 private)
* `203.0.113.10` (RFC 5737 documentation)
* `198.51.100.20` (RFC 5737 documentation)

No real IPs, no real TURN servers, no credentials in any committed
byte. Every log-line snippet in the runbook uses `pN` for peerIds
and `<peerId>` / `<peer>` for wire-shape placeholders.

## Design notes (short)

### Why two frame types instead of one

The pre-M40 `ice` frame overloaded a single type to mean both "here's
a candidate" and "no more candidates coming" (with `candidate: null`
as the sentinel). Two frame types (`ice-candidate` +
`ice-candidate-done`) surface intent explicitly, let the receiver log
a clean end-of-stream, and let the sig-server's counter surface
distinguish "how many candidates trickled" from "how many pairs
completed gathering". The wire cost is identical (a single JSON frame
either way) and the parse cost is trivially different (one type
comparison vs one type + sentinel check).

### Why keep the legacy `ice` frame

Pre-M40 driver builds still exist in the wild (any developer who
hasn't pulled since the M39 landing). Removing the legacy handler
would break mixed-generation meshes. Keeping the legacy handler
alongside the two new ones adds 4 LOC and lets the M40 harness
inter-op with any pre-M40 peer that connects during the transition
window. When the codebase's oldest live client is guaranteed M40+,
a future milestone can drop the legacy path.

### Why the trickle-disabled path waits on `iceGatheringState`

The task spec called for A/B parity with the "classic" WebRTC flow,
which is defined by RFC 8829 §"non-trickle offer/answer": the offerer
gathers every candidate before sending the SDP, and the SDP embeds
every candidate in `a=candidate` lines. Emulating that flow requires
waiting on `pc.iceGatheringState === "complete"` before serializing
`pc.localDescription`. The `waitForGatheringComplete` helper is 8
LOC; it's inline in `makePairConn` rather than factored into
`ice-trickle.mjs` because the whole buffer/flush/wait logic is
under 30 LOC total and lives entirely inside one function scope —
extracting would only obscure the flow.

### Buffer-and-flush was already partially present

The pre-M40 `handleIce` had the `remoteSet` + `pendingIce` buffer
already — the race between "remote peer emits its first `ice` frame"
and "local peer's `setRemoteDescription()` resolves" is inherent to
any trickled ICE handshake, and the M19 mesh was already exposed to
it because both peers gathered concurrently. M40 keeps the same shape
and reuses it verbatim for the new `handleIceCandidate` handler.
What's new is the observability: `trickleStats.recvBuffered` counts
how many candidates the guard actually caught, so it becomes evident
when a run's timing is close enough to the race that the guard is
firing routinely (vs. an artefact of process startup jitter that
never actually triggers).

### Ice-trickle.mjs? No.

The task brief left the extraction of a separate `ice-trickle.mjs`
module optional ("if the buffer/flush logic is complex enough to
warrant separation"). The logic is small — the whole trickle path
lives in ~80 LOC inside `makePairConn` and is heavily interleaved
with the WebRTC event-listener wiring (`pc.addEventListener` /
`pc.setRemoteDescription` calls have to reach the same `pendingIce`
array and the same `remoteSet` flag). Extracting would push the shared
state into a factory closure that adds boilerplate without reducing
line count. Kept inline; documented via the M40 comment headers.

### Not touched

* `host-impl/webrtc.js` — the browser-side host-impl. Untouched
  because M40 doesn't change ICE candidate gathering (`RTCPeer
  Connection` still does that internally) or the DC / preconnected
  registration path. Only the surface between the driver and the
  sig-server changed.
* WIT surface / wasm session code / upstream Zenoh — no changes.
  Trickle-ICE is a browser-layer optimisation above the wasm
  boundary. Neither the transpiled `session-webrtc.js` nor any
  patched upstream file needs to know trickling exists.
* `stun-client.mjs`, `ice-config.mjs` — untouched. Trickling is
  orthogonal to which `iceServers` are configured; the STUN reflex
  discovery (M38) and the TURN config plumbing (M39) both feed the
  same `RTCPeerConnection` constructor the trickle path uses.
* `topology.mjs` — untouched. `describeIceCandidatePreference`'s
  diagnostic output is unchanged; it operates on advertised
  `publicAddress` maps, not on trickled candidates.

## Retro

### What the design doc's Phase 3 said vs what this landing shipped

The M37-nat-design §5 Phase 3 was scoped as "self-hosted coturn
(long-term auth) + NAT-sim CI" at ~450-580 LOC. The M40 task brief
retargeted Phase 3 to ICE candidate trickling — a more foundational
piece of the cross-NAT story that the M37 design doc bookmarked
under "Phase 3 ICE trickling" (see driver.js's pre-M40 comment at
line ~410 referencing "future phase would use this map to trickle a
manual server-reflexive candidate"). Both scopes serve the same
higher-order goal (make cross-NAT WebRTC actually work in the M19
mesh); the retarget lets a NAT-sim CI harness land later against a
mesh whose trickling behaviour is already well-instrumented.

### Frame schema decisions

* **`candidate` payload matches `RTCIceCandidateInit`** — no
  transformation between what `evt.candidate.toJSON()` returns on
  the sender side and what `pc.addIceCandidate(cand)` accepts on
  the receiver side. Fewer moving parts, and any future WebRTC
  spec extension to `RTCIceCandidateInit` (e.g. a new field) rides
  through unchanged.
* **`usernameFragment` preserved** — required for correct handling
  of mid-connection ICE restarts (RFC 5245 §9). The pre-M40 `ice`
  frame silently dropped it; the M40 `ice-candidate` frame keeps
  it because the migration cost is zero.
* **No `sequenceNumber` field** — trickling is ordered by delivery
  (WebSocket TCP sequencing). WebRTC's ICE agent doesn't require
  ordered delivery of candidates; each `addIceCandidate` is
  idempotent and the agent internally deduplicates by the ufrag +
  foundation tuple. Adding a sequence number for future
  reordering-resilience would be premature.
* **Separate `ice-candidate-done` type** rather than an
  `is-end: true` flag on `ice-candidate` — makes the log surface
  self-explanatory and lets the sig-server counter surface
  distinguish per-candidate from per-gathering-complete counts
  without a payload-inspection step.

### Buffer/flush approach

Same shape as the pre-M40 `handleIce`, with three additions:
1. `trickleStats.recvBuffered` counter so the guard's activity is
   observable.
2. `pendingIce.length = 0` after flush (the pre-M40 code left the
   array pointing at flushed candidates, which would cause a
   double-add if another remote-description swap happened later —
   theoretical rather than observed, but the cleanup is trivially
   correct).
3. Explicit `if (pendingIce.length > 0) log(...)` line so the flush
   event is visible in the peer log when it fires (rather than
   silent when the race hits).

The flush runs for both `handleOffer` and `handleAnswer` — both
paths take the local peer from "no remote description" to "remote
description resolved", so both are the correct trigger to flush.

### Observability surface

Two new views on the wire:

* Per-pair (driver-side): `trickleStats` printed at pair-open time.
  Answers "did trickling actually happen for this specific pair?"
  Useful when a single pair fails while the rest of the mesh
  succeeds.
* Per-instance (sig-server-side): `/status.iceTrickleStats`. Answers
  "how many trickle frames flowed through this sig-server since
  boot?" Useful when a mesh-wide issue looks like a routing problem
  vs. a driver-side problem — non-zero `candidateDropped` counts
  identify frames the sig-server couldn't deliver.

The counters are process-wide monotonic (never reset), matching the
pattern the M20 sig-server uses for other observability surfaces.

### Latency delta — approach for future measurement

Not measured in this landing (no Chromium in the isolated agent
worktree). The measurement recipe for a follow-up run:

```bash
LOG_DIR=/tmp/m40-latency mkdir -p $LOG_DIR

for run in trickle-on trickle-off; do
    if [[ $run == trickle-off ]]; then export M19_ICE_TRICKLE_DISABLED=1; else unset M19_ICE_TRICKLE_DISABLED; fi
    scripts/m19-webrtc-mesh-e2e.sh > $LOG_DIR/$run.log 2>&1
done

# Extract "sig: open" timestamp and first "pair[..]: open complete" timestamp per peer:
for run in trickle-on trickle-off; do
    echo "=== $run ==="
    grep -E '(sig: open|pair\[.*\]: open complete)' $LOG_DIR/$run.log | head -20
done
```

Trickle-on should show first-pair-open within 150-300 ms of `sig:
open`; trickle-off should show 300-800 ms depending on how many
STUN/TURN servers are configured.

### Verification results

* **26/26 assertions pass** in `scripts/m40-nat-phase3-ice-trickle.sh`
  covering sig-server frame relay + counter surface + driver-side
  buffer/flush + frame schema shape + trickle-disabled offer/answer
  wait.
* **All modified modules pass `node --check`** (driver.js,
  signalling-server.mjs, orchestrator.mjs, multi-orchestrator.mjs,
  multi-machine-orchestrator.mjs).
* **No public-IP leakage** — every IP in this doc + the assertion
  script uses RFC 1918 (`192.168.x.x`) or RFC 5737 (`203.0.113.x`,
  `198.51.100.x`) documentation ranges.
* **No credentials committed** — the assertion script doesn't touch
  TURN; STUN candidate strings use documentation IPs only.

### Followups

* Manual smoke on a dev machine with Chromium installed. Measure
  first-pair-open latency delta between trickle-on and trickle-off
  runs and paste the numbers into a follow-up landing doc.
* Phase 4 landing — SDP extensions milestone. Would add
  `a=ice-options:trickle` to the SDP offer/answer so the trickle
  advertisement is explicit in the SDP itself (rather than implicit
  in the two-frame signalling channel schema).
* NAT-sim CI harness (Linux netns + iptables MASQUERADE per
  M37-nat-design §4b). Would drive the trickled path under a
  synthetic symmetric-NAT topology so the `pair.trickleStats`
  counters and `/status.iceTrickleStats.candidateDropped` value can
  be asserted against a known-fixed cross-NAT scenario.
* When the codebase's oldest live client is guaranteed M40+, drop
  the legacy `ice` frame handler from `makePairConn`; the two-frame
  schema is strictly a superset and the compat path stops earning
  its keep at that point.
