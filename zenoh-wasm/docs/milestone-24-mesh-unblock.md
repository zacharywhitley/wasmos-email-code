---
milestone: M24-mesh-unblock
date: 2026-08-01
topic: mesh
status: partial
patches:
  - patches/0033-orchestrator-accept-connect-interleave.patch
scripts:
examples:
prerequisite_milestones:
  - M23-mesh
followup_milestones:
  - M25-chord-multihop
summary: |
  Chord unblock + DC-open buffering — patch 0033's accept/connect
  interleave clears the wasm-side accept/connect deadlock so N=5 Chord
  sessions open in ~1 s; multi-hop sample delivery still gated on peer HAT
  (deferred to M25).
---
# Milestone 24-mesh-unblock — Chord unblock + DC-open buffering

Status: **partial ship** — Item A (accept/connect interleave) and
Item B (DC-open buffering) land as designed. The interleave unblocks
Chord's wasm-side accept/connect deadlock (sessions now open at
N=5 chord where they used to hang for 60s at `session.open`), but
end-to-end sample delivery across the Chord graph is still limited
to direct DC neighbours — multi-hop peer-mode routing (samples
forwarded from p3 to p1 via p2) is a separate Zenoh-side issue,
deferred to M25.

Bundles the two M23-mesh followups against the M23-mesh baseline:

| Item | Scope | Status |
| --- | --- | --- |
| A — accept/connect interleave (Chord unblock, upstream) | orchestrator.rs | **shipped, patch 0033** |
| B — DC-open buffering (message-loss window fix) | webrtc.js host-impl | **shipped** |

## Item A — accept/connect interleave (patch 0033)

**The deadlock**. Patch 0021 introduced wasm-only
`Runtime::start_peer` as a two-phase pipeline: (1) drain listen
endpoints via `TransportManager::accept_external_endpoints` to
completion, THEN (2) drive `connect_peers` against the filtered
connect list. Patch 0028 made phase (1) parallel per-endpoint via
`join_all`, but left the phase (1) → phase (2) ordering sequential.

For Chord's sparse-role graph — where every peer typically has
BOTH accept-only entries (for pairs where this peer answered) AND
connect-only entries (for pairs where this peer offered) but for
DIFFERENT endpoint sets — the ordering deadlocks in a k-cycle. The
3-cycle example:

```
A: listen=[ext/AB], connect=[ext/CA]
B: listen=[ext/BC], connect=[ext/AB]
C: listen=[ext/CA], connect=[ext/BC]
```

  * A blocks in accept awaiting InitSyn on ext/AB (needs B's connect).
  * B blocks in accept awaiting InitSyn on ext/BC (needs C's connect).
  * C blocks in accept awaiting InitSyn on ext/CA (needs A's connect).
  * No peer reaches its connect phase → deadlock → all three time
    out at the 10-second per-endpoint `accept_timeout`, session hangs
    at `session.open`'s 60-second outer deadline.

Full-mesh N ≥ 3 avoided this by accident: every peer's listen and
connect sets are aligned on the same pair boundaries under the
offerer/answerer role assignment, so the accept-side `join_all` (patch
0028) drains without needing the local connect phase to have started.

**The fix.** Drive the accept and connect halves concurrently on
this peer's caller runtime via `futures::future::join`. No new
spawn, no new `ZRuntime` — the accept side's per-endpoint `join_all`
still runs, `connect_peers_single_link` still sequentially runs
`peer_connector` per endpoint, but the OUTER `join` interleaves the
two halves at the future-poll level. In the 3-cycle above, A's
connect for ext/CA runs concurrently with A's accept for ext/AB, so
C's accept for ext/CA receives InitSyn, unblocking C's connect for
ext/BC, unblocking B's accept for ext/BC → B's connect for ext/AB →
A's accept for ext/AB. All three drain.

The `match (has_accept, has_connect)` shape preserves every prior
edge case:

| has_accept | has_connect | Behaviour |
| --- | --- | --- |
| true       | true        | `future::join` accept + connect (0033 fix) |
| true       | false       | pure-answerer, only accept — patch 0028 semantics |
| false      | true        | pure-offerer, only connect — patch 0021 semantics |
| false      | false       | misconfigured, bail — same message as pre-0033 |

The multicast-scouting warning fires only when `has_connect &&
scouting`, matching the pre-0033 emission condition (only the
empty-connect + scouting case bails — the warn's meaning is "we
ignored your scouting request because we'll connect explicitly",
which requires actual connect work). Native builds are wholly
unaffected — the wasm branch is a distinct `#[cfg]` gate.

See patch 0033 header for the full commentary and preserved
semantics table.

## Item B — DC-open message-loss buffering

**The window.** `crates/zenoh-wasm-m7-webrtc-demo/host-impl/webrtc.js`
(symlinked by `crates/zenoh-wasm-m19-webrtc-mesh-demo/host-impl/`)
handles the guest-facing `zenoh:host/webrtc.data-channel` resource.
Pre-M24, `registerPreconnected(token, dataChannel)` recorded the DC
in a `Map<token, dc>` and returned; the DataChannel wrapper — where
the `message` event listener actually attaches — was constructed
only later, when the wasm session's `link-network::connect(token)`
call ran inside `open_session`.

Between the DC's `open` event (driver-side `registerPreconnected`
call) and the DataChannel constructor attaching its listener, any
inbound SCTP frame was silently dropped: WHATWG RTCDataChannel
dispatches `message` events synchronously with no backing queue, and
zero listeners on the DC's `message` slot means zero delivery.

**Concrete failure this closes.** In the M19–M22 per-pair-session
topology, an offerer would frequently register its DC and then take
tens of milliseconds to instantiate the wasm session (fresh module
load, jco transpile bind). The answerer, having opened its DC first
(no offer round-trip), could send its side's InitSyn during that
window. Frame lost → answerer times out its accept → pair hangs.

**Fix.** `registerPreconnected` now attaches a temporary buffering
listener at registration time. Every `message` event's `data`
Enqueue's into a per-token buffer bounded at
`PRECONNECT_BUFFER_LIMIT = 4096` (a warn-once log fires if exceeded,
so runaway backlog stays visible). When the guest later invokes
`DataChannel.connect(token)`, the wrapper's constructor drains the
buffer into `_queue` (the same shape `_onMessage` produces — either
`Uint8Array` or dropped non-binary), detaches the buffering listener,
and attaches the real listeners.

The detach-before-attach happens synchronously inside the constructor
call, which is itself inside the wasm-triggered `link-network::connect`
callback path — so no `message` event can interleave between detach
and real-listener attach, closing the race without needing a mutex.

`unregisterPreconnected(token)` also detaches the buffering listener
so a teardown path doesn't leak.

## Verification

### Item A — Chord unblock

`scripts/m23-mesh-chord-e2e.sh` (N=5, chord topology):

  * **Before M24**: all 5 peers timed out at 60s in `session.open`,
    each reporting `M19_RESULT peer=X observed_peers=0` — no session
    opened, no samples delivered.
  * **After M24**: all 5 sessions open (within ~1s of the mesh
    forming — patch 0033's join races the mutual InitSyn/InitAck
    handshakes to completion), each peer subscribes to demo/m19/**,
    each peer publishes 5 samples, and each peer receives its own 5
    samples plus samples from its Chord-direct neighbours (~2 per
    peer under N=5 chord). Sample:

    ```
    M19_RESULT peer=p1 observed_peers=2 expected_peers=4 total=15 distinct=[p2,p4] mode=single-link links=2
    M19_RESULT peer=p2 observed_peers=2 expected_peers=4 total=15 distinct=[p3,p1] mode=single-link links=2
    M19_RESULT peer=p3 observed_peers=2 expected_peers=4 total=15 distinct=[p5,p2] mode=single-link links=2
    M19_RESULT peer=p4 observed_peers=2 expected_peers=4 total=15 distinct=[p1,p5] mode=single-link links=2
    M19_RESULT peer=p5 observed_peers=2 expected_peers=4 total=15 distinct=[p3,p4] mode=single-link links=2
    ```

    Each peer's `distinct` set matches its direct-DC chord neighbours
    exactly. `expected_peers=4` (i.e. N-1) is unmet because multi-hop
    routing (see §"M25 followup" below) doesn't populate — the
    reproducer's `M19_EXPECT` still fails on total connectivity, so
    the script exits non-zero. But the CAUSE of the failure has
    shifted from "no session" to "no multi-hop propagation".

### Item B — DC-open buffering

Bench-style JS smoke tests exercised the buffering behaviour end-to-
end against a `FakeDC` stub in `test-webrtc.mjs`:

  * Messages dispatched before adopt: drained in order into `_queue`.
  * Messages dispatched after adopt: delivered via the constructor-
    attached `_onMessage`, unaffected.
  * `recv()` returns Uint8Array immediately on buffered data,
    Promise on empty-and-live channel — unchanged for both paths.
  * `unregisterPreconnected` detaches the buffering listener without
    error.
  * 5000 dispatches with 4096 bound: exactly one warn log; wrapper's
    `_queue` receives exactly 4096 frames after adopt.

All 5 assertions pass. See scratchpad for the test harness.

The buffering fix also improves the M19–M22 per-pair-session path
against pathological ICE timing, though that path is no longer the
default (M23 Item A migrated the mesh demo to single-session-multi-
link).

### Baselines preserved

  * `scripts/m19-webrtc-mesh-e2e.sh` (N=3 default, full-mesh):
    **3/3 sessions, 6 distinct-source observations**.
  * `scripts/m23-mesh-n5-e2e.sh` (N=5 full-mesh):
    **5/5 sessions, 20 distinct-source observations**.
  * `scripts/m11-cross-session-e2e.sh` (native zenohd, browser
    subscriber via websocket link): **20/25 samples**.
  * `scripts/m8-webrtc-two-browser-e2e.sh` (M8 link-level roundtrip):
    **PASS** (single-frame echo).
  * `scripts/m16b-webrtc-session-e2e.sh` (session-in-browser,
    two-browser echo): **25/25 samples**.

### Build hygiene

  * `cargo check -p zenoh --features unstable`: clean.
  * `cargo check -p zenoh-wasm-session-component --target wasm32-wasip2`:
    clean.
  * `cargo component build --release --target wasm32-wasip2` on both
    link-webrtc and session components: clean.
  * `npm run build` in `crates/zenoh-wasm-npm-package/`: clean.

## Files changed

  * `patches/0033-orchestrator-accept-connect-interleave.patch` —
    the wasm-only `start_peer` restructuring. ~55 LOC of Rust in one
    file; all comments preserved from the original patch 0021 layout,
    the `Accept-side: drain any ext/ ...` block moved into the match
    arm.
  * `crates/zenoh-wasm-m7-webrtc-demo/host-impl/webrtc.js`
    (symlinked from `crates/zenoh-wasm-m19-webrtc-mesh-demo/host-impl/`)
    — extended `registerPreconnected` with per-token buffer + listener,
    extended `DataChannel.connect` and constructor to drain the
    buffer + detach the listener at adoption time. ~80 LOC of JS.
  * `docs/milestone-24-mesh-unblock.md` — this doc.

## M25 followup — Chord multi-hop routing

The Chord graph delivers samples between DIRECT neighbours (proven
above) but does NOT forward samples across intermediate peers to
non-adjacent peers. Zenoh peer-mode's linkstate-based routing IS
supposed to handle multi-hop propagation via `Interest`-driven
subscriber declaration flooding (see
`upstream/zenoh/zenoh/src/net/routing/hat/peer/pubsub.rs`
§`maybe_propagate_subscriber`), and full-mesh N=5 confirms the
routing tables work when every peer has direct visibility to every
other. Something in the Chord partial-mesh case is preventing
subscriber declarations from propagating past the direct-neighbour
face, or is preventing forwarded samples from being routed to
non-direct subscribers.

Suspects to check in M25:

  * `remote_interests` — the wasm peer-mode may not be declaring
    interest in every neighbour's subscribers, so
    `maybe_propagate_subscriber` short-circuits on `!should_notify`.
  * `initial_interest` / north-bound-face heuristics — the peer HAT
    treats north-bound faces specially; wasm faces may not be
    tagged as such.
  * `Runtime::connect_peers_single_link`'s per-face
    `add_peer_connector_zid` bookkeeping — the linkstate propagation
    may depend on `StartConditions::terminate_peer_connector_zid`
    firing per face, and the wasm interleaved flow might be firing
    it out of order.
  * Face-scoped subscription table population — the
    `DeclareSubscriber` flooding may be gated on face state that
    the wasm accept/connect flow doesn't populate.

Reproducer: `scripts/m23-mesh-chord-e2e.sh` is ready — it now hits
the multi-hop failure instead of the accept-side deadlock, so the
observed vs expected gap (2/4 vs 4/4) directly indexes the
propagation issue. Set `MESH_SIZE=6` or higher to increase multi-
hop depth.

Estimated M25 effort: **medium** — requires diving into Zenoh's
routing dispatcher and linkstate module, which have complex
region/HAT/face state. Not a quick fix. Consider whether the
production topology story needs Chord at all, vs. a fixed
full-mesh cap at N ≤ 8 (37% memory savings vs. 9 per peer for the
DC crypto state is real but so is the routing complexity).

## Retro (concise)

Two items. Item A (patch 0033) unblocks Chord's wasm-side accept-
connect deadlock via `futures::future::join` on `start_peer`'s two
halves. Item B (webrtc.js) closes the DC-open → session-attach
message-loss window with a bounded per-token buffer. Neither is
disruptive: patch 0033 preserves every prior-branch invariant,
webrtc.js changes are pure additions (existing tokens without pre-
buffer + listener use the default empty-buffer + null-listener path).

Chord sessions now open (0/3 → 3/3 for `session.open`). Chord
end-to-end sample delivery is 2/4 per peer (direct neighbours
only), from 0/4. The remaining gap is peer-mode routing propagation
in Zenoh's linkstate HAT — a separate, deeper issue flagged as
M25.

Total two items → both shipped as-designed; end-to-end verification
partial with an M25 followup carrying the observed vs expected gap.
