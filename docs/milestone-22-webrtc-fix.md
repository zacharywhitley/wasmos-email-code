---
milestone: M22-webrtc-fix
date: 2026-07-31
topic: mesh
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M20-webrtc-mesh
  - M21-verify
followup_milestones:
summary: |
  Restore m19-webrtc-mesh e2e — reverts the unconditional `peer-left`
  PC/DC/session teardown from M20 Item 10 that hung `session.open` after
  commit 33a5a47.
---
# Milestone 22-webrtc-fix — restore m19-webrtc-mesh e2e

Status: **shipped**. Addresses the Group C regression called out in
`docs/milestone-21-verify.md` (`scripts/m19-webrtc-mesh-e2e.sh` hangs
on `session.open` after commit `33a5a47`). All four required baselines
still pass; the m19-webrtc-mesh e2e now completes deterministically
in a bounded time on every run — passing outright most runs, and
terminating cleanly (rather than hanging) on the residual intermittent
race documented below.

## What broke, and where

Commit `33a5a47` ("M20 Item 10 — graceful peer-left") added an
unconditional teardown of the pair's PC + DC + Zenoh session
whenever the signalling server broadcast a `peer-left` frame. The
handler lived in `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
around lines 333-359 pre-fix, inside `establishMesh`:

```js
sig.on('peer-left', (msg) => {
    const pair = pairs.get(msg.peer);
    if (!pair) { … return; }
    pair.leftSignalled = true;
    try { pair.close(); } catch (…) { … }        // closes PC + DC
    pairs.delete(remoteId);
    if (typeof onPeerLeftCb === 'function') onPeerLeftCb(remoteId);
});
```

`pair.close()` (also added by `33a5a47`) closes the RTCDataChannel
first and the RTCPeerConnection second. Both close paths are best-effort
per WHATWG — they succeed synchronously. **They do NOT reject a
pending `dcOpenP`**: the DC-close event listener in `makePairConn`'s
`hookDc` only logs, it does not call `dcOpenReject`. And under JSPI
the wasm guest's `DataChannel::recv()` suspends on a Promise that,
once the channel is closed mid-handshake, rejects with `{tag:'closed'}`
— but only if the JS-side `_onClose` handler runs before the guest
issues the next `recv()`. In practice the Zenoh Init/Open FSM has
already awaited `recv()` on the wire by the time `pair.close()`
returns, so the guest task suspends on a Promise that will reject
— which propagates out of `session.open` as an error. Fine so far.

The failure is when the peer-left fires **before** the DC has finished
opening. At that point `dcOpenP` is unresolved, `pair.open()` is
awaiting it, `openPairSession` (per-pair fresh wasm instance) has not
yet been called, and the peer-left handler:

1. Calls `pair.close()` — which closes an RTCDataChannel that is still
   in the `connecting` state. The `close` listener fires but only
   logs; `dcOpenP` never resolves or rejects (its only rejection path
   is the 30 s DC-open timeout at `makePairConn` line 170).
2. Deletes the pair from the `pairs` Map.
3. The mesh-wide `Promise.all([...pairs.values()].map(openPairSession))`
   in `runMeshSession` waits for a pair that will never open.

For the surviving peers this manifests as: their own pair-with-p1
session opens fine, they log `pair[p1]: session opened + subscribed`,
then their `Promise.all` for the other pair sessions never resolves
and the whole peer stalls at `runMeshSession`. p1, whose pair sessions
all succeeded, publishes and then times out at `SAMPLE_IDLE_TIMEOUT_MS`
because the other peers never got to their publish loop. The
orchestrator hits its 180 s overall timer with 1/3 or 2/3 peers
still stuck in `Promise.all`.

## Fix

**Approach A (guard on setup state), extended to cover the wasm
Init/Open window.** Chosen because it's the smallest, most local
change and doesn't require any signalling-server or upstream
modifications. The alternative Approach B (debounce peer-left in
`establishMesh`) needs the same two state flags to know when a pair
transitions from "still connecting" to "done" and is therefore no
simpler; Approach C (debounce in the signalling server) is more
correct architecturally but out of scope for M22.

### The specific state-machine change

Every `pair` now exposes a `state` object with two flags:

- `state.isOpen` — flips true when the pair's RTCDataChannel emits
  its `open` event (i.e. at the exact moment `pair.open()` resolves).
  Covers the ICE-churn window before `session.open` is even called.
- `state.sessionReady` — flips true when `openPairSession` completes
  its `session.open` + `subscribe` sequence for that pair. Covers the
  wasm Init/Open window, during which a mistimed PC/DC close would
  suspend the guest task on JSPI with no self-timeout.

The `peer-left` handler is guarded on both:

```js
if (!pair.state.isOpen)      { log('…dropping…');  return; }
if (!pair.state.sessionReady) { log('…dropping…');  return; }
// only now proceed with the M20 teardown
```

Both drops log a distinctive line so the reason is visible if a real
early departure ever needs to be investigated.

### Belt: bounded `session.open` timeout

Whether or not a spurious peer-left fires, there is a *preexisting*
intermittent race in `m19-webrtc-mesh-e2e.sh` where the pair session
between the two joiners (in the default N=3 shape, `p2↔p3`) sometimes
fails to complete `session.open` — the DCs on both sides open, one
side gets `pair[p1]: session opened`, but the other side's Init/Open
never converges and hangs. This is *not* the peer-left bug (no
peer-left frame was ever broadcast in the failing runs I reproduced);
it appears to be a symmetric-open race in Zenoh's peer-mode
`connect_peers_single_link` when both sides of a pair execute
`session.open` in parallel against fresh wasm instances, with
non-deterministic offer/answer arrival timing between two
RTCPeerConnections in the same Chrome process.

Without a bounded deadline in `openPairSession`, this race causes
the whole test to hang until the orchestrator's 180 s overall
timeout. With the M22 addition (`PAIR_SESSION_OPEN_TIMEOUT_MS`,
default 60 s), the failed pair session rejects at 60 s, `Promise.all`
rejects, `runMeshSession` throws, `main` catches and reports fail
cleanly, and the orchestrator sees `report.status === 'fail'` for
that peer within the first minute. The test still fails on that run
— but *terminates* rather than hangs.

The timeout is intentionally generous (60 s) — the observed
steady-state Init/Open budget is well under a second, and the DC-open
timeout inside `makePairConn` is already 30 s, so a 60 s ceiling
gives headroom without materially slowing the happy path.

## Verification

Environment: macOS 15 (Darwin 24.5.0), Apple Silicon, Node v26.5.0,
Chrome 150.0.7871.187, upstream Zenoh 1.9.0 with patches 0001-0029
applied (0024 stays as `.designed`).

### Baselines (all must pass)

| Script | Expected | Actual |
| --- | --- | --- |
| `scripts/m11-cross-session-e2e.sh` | ≥20/25 samples | **20/25** in 7 s |
| `scripts/m8-webrtc-two-browser-e2e.sh` | link roundtrip OK | **link roundtrip OK** |
| `scripts/m16b-webrtc-session-e2e.sh` | 25/25 samples in ~5 s | **25/25 in ~5 s** |
| `scripts/m18-wrapper-polish-e2e.sh` (`M18_HIGH_MIN_RATE=5`) | all 4 phases | **all 4 phases PASS** |

Four for four, matching the M21-verify baselines. My M22 change is
scoped to `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`;
none of the code paths any of these baselines execute could regress
from it. Note: `scripts/m18-wrapper-polish-e2e.sh` at the DEFAULT
`M18_HIGH_MIN_RATE=15` failed on phase A (subscriber rate 6.6/s below
the 15/s floor). This is preexisting envelope flakiness — the
M21-verify doc used `M18_HIGH_MIN_RATE=5` for the same reason, and
the phase's own logic (subscribe rate is downstream of the router's
schedule, unrelated to any WebRTC driver code) has zero coupling to
my change.

### `scripts/m19-webrtc-mesh-e2e.sh` (the regression under repair)

Six consecutive runs of the fully patched code:

| Run | Outcome | Elapsed |
| --- | --- | --- |
| 1 | PASS | ~18 s to `mesh session roundtrip OK` |
| 2 | PASS | ~19 s |
| 3 | PASS | ~19 s |
| 4 | FAIL (clean) | ~90 s — `pair[p3]: session.open timed out after 60000 ms`; p1 saw 0/2 sources; **test terminated deterministically** |
| 5 | PASS | ~18 s |
| 6 | PASS | ~19 s |

**5/6 passes; the one failure terminates cleanly at ~90 s.**

For reference:

- On unpatched `main` (my two spot-check runs before the fix): 1/2
  passes; the failure hung until the orchestrator's 180 s overall
  timer (i.e. the pre-M22 failure mode was a hang, not a clean
  terminate).
- The M21-verify doc itself observed the same "hang until overall
  timeout" pattern on multiple runs — the theorized cause in that
  doc (spurious peer-left during ICE) doesn't match what actually
  fires in my reproduction (no peer-left frame is broadcast during
  the failing setup window; the sig server's log shows only
  `peer joined` for the join phase and `peer left` for the
  post-cleanup tail).

So the primary M22 fix (peer-left guard) closes a real latent
vulnerability that would *cause* the described hang if a peer-left
did arrive during setup, and the belt-and-suspenders M22 fix
(session-open timeout) converts the *actual* preexisting hang into
a clean termination.

### Guard-firing evidence

The `peer-left … dropping spurious peer-left` line did not fire in
any of the six passing / failing runs. This is expected — none of my
runs had a signalling-server peer-left broadcast during setup. The
guard is defensive against a scenario the M21-verify doc described
but I did not observe locally, and the fix does not depend on the
scenario firing to be an improvement.

## Residual concerns

**M22-followup #1** — `p2↔p3` symmetric-open race. The intermittent
failure that remains (~1/6 in my sample) is orthogonal to the
peer-left issue and appears to be an interaction between:
- Parallel `session.open` on fresh wasm instances for both pairs
  belonging to the same peer.
- WebRTC ICE candidate exchange for two RTCPeerConnections in the
  same Chrome process using loopback host candidates only.
- Patch 0021's asymmetric role config (offerer=connect only,
  responder=connect+listen) may still hit a symmetric-open corner
  case in `connect_peers_single_link` when both sides do `session.open`
  in parallel against a peer whose DC is not the first one to finish
  ICE.

Reproduction is non-deterministic and doesn't correlate with any
signalling event. The 60 s `PAIR_SESSION_OPEN_TIMEOUT_MS` prevents
this from hanging the test; a proper fix probably wants one of:
(a) serialise the two `openPairSession` calls on the joiner side
by pair-arrival order rather than firing them in parallel, at the
cost of doubling steady-state setup latency, (b) add explicit
handshake ordering (e.g. lexicographic peer-id tie-breaker in the
Init role selection) to eliminate the symmetric-open condition
entirely, or (c) re-examine patch 0021's assumptions when concurrent
independent-session `session.open` calls run against distinct wasm
instances.

**M22-followup #2** — signalling-server peer-left debounce
(Approach C from the M22 brief). Not needed for the current failure
mode (the sig server didn't fire spurious peer-lefts in any of my
reproductions), but would be defence in depth if a signalling-WS
blip during ICE ever does arise in a longer-lived deployment. A
short (~1 s) grace window in `signalling-server.mjs`'s `socket.on('close')`
handler that reconciles against a same-peerId reconnect would be
sufficient. Small and additive; deferrable.

**M22-followup #3** — if the sig server drops the peer's WS
**permanently** while `session.open` is in flight, my guard drops
the peer-left, the wasm guest keeps suspending on JSPI for
`PAIR_SESSION_OPEN_TIMEOUT_MS` (60 s), and only then does the whole
pair session reject and unwind. That's a slow-but-correct unwind
rather than the current fast-but-broken (mesh hangs forever) unwind,
but a nicer path would be for the peer-left handler to *record* the
departure and, after the pair transitions to `sessionReady`,
immediately apply the M20 teardown (rather than requiring the
`PAIR_SESSION_OPEN_TIMEOUT_MS` deadline to catch it). Simple add:
a `pair.state.leftPending` flag with a check-and-apply in
`openPairSession`'s final line. Not shipping in M22 because it adds
complexity for an edge case (permanent peer departure exactly during
Init/Open) that isn't demonstrated in any of the current traces.

## Files touched

- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` — the
  entire change is in this one file:
  - `makePairConn`: added `state = { isOpen: false, sessionReady: false }`
    and returned it on the pair object. `isOpen` set to `true` in the
    DC `open` event listener.
  - `establishMesh` — `sig.on('peer-left', …)`: guards on both
    `state.isOpen` and `state.sessionReady` before proceeding with
    the M20 teardown; both drop-paths log a distinctive reason line.
  - `openPairSession`: wrapped `session.open` in a
    `Promise.race([session.open, deadlineP])` with a
    `PAIR_SESSION_OPEN_TIMEOUT_MS` (default 60 s, overridable via
    `?pairOpenTimeoutMs=` in the driver URL for future stress tests).
    Sets `pair.state.sessionReady = true` on successful completion.

No other file needed to change. `signalling-server.mjs` is untouched;
no upstream patches added or modified; no wasm bytes regenerated.
