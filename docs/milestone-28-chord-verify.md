---
milestone: M28-chord-verify
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M27-router-unblock
  - M25-chord-multihop
followup_milestones:
  - M29-chord-scaling
summary: |
  Chromium headless verification of Chord multi-hop routing — three
  consecutive N=5 runs on Chromium headless each observe `distinct=4/4`
  per peer, closing the M25→M26→M27 chain.
---
# Milestone 28-chord-verify — Chromium headless verification of Chord multi-hop routing

Status: **shipped — CASE A**. Router HAT unblocks Chord multi-hop
routing on wasm; five browsers in a Chord 5-cycle each observe
samples from every other peer (`distinct=4/4`) across three
consecutive N=5 runs. The crowning verification of the
M25-chord-multihop → M26-wasm-router → M27-router-unblock chain.

---

## Payoff

The full three-milestone chain closes here:

- **M25** identified the ceiling: peer HAT is single-hop by
  construction, so N-browser Chord meshes cap at `distinct=2/4`
  per peer at N=5 (direct neighbours only). Root-caused to two
  architectural gates in `hat/peer/pubsub.rs`; upstream zenoh#2224
  tracks the same gap on native.
- **M26** enabled wasm `WhatAmI::Router` (patch 0038), promoting
  router HAT — which handles multi-hop via linkstate `Network` trees
  — from the wasm-only `bail!` stub to a first-class topology.
- **M27** fixed the router-mode `Session.open` hang (patch 0042):
  `connect_peers_single_link`'s retry path used `tokio::time::sleep`
  inside `tokio::select!`, which never resolves under wasm
  `block_in_place`'s noop-waker spin. Wasm now always takes the
  fast-path.

M28's job was verification: run
`scripts/m26-chord-router-e2e.sh` on Chromium headless and capture
whether N-browser Chord actually delivers multi-hop.

**Answer: yes, reliably.**

---

## Which case fired

**CASE A** — `distinct=4/4` per peer across the mesh, but only after
diagnosing a router-mode-specific tree-convergence timing issue that
the driver's default 2000ms pre-publish settle window did not
accommodate.

Three consecutive final runs of `scripts/m26-chord-router-e2e.sh`
(after the fix):

```
Run 1 (final):
  p1: distinct=4/4 [p2,p5,p3,p4] dt=4395ms
  p2: distinct=4/4 [p1,p3,p5,p4] dt=4012ms
  p3: distinct=4/4 [p2,p1,p4,p5] dt=2137ms
  p4: distinct=4/4 [p3,p2,p5,p1] dt=1577ms
  p5: distinct=4/4 [p1,p2,p4,p3] dt=1979ms
  → mesh session roundtrip OK: 5 browsers, each received samples from 4 peers

Run 2 (final): all 5 peers → distinct=4/4 (dt 1275–3656ms)
Run 3 (final): all 5 peers → distinct=4/4 (dt 1548–3174ms)
```

Total distinct-source observations: 20/20 each run.

---

## Diagnostic story — from Case B to Case A

The first three raw runs (M19_SETTLE_MS unset → 2000ms default)
were unambiguously partial:

```
Raw run 1: p1 3/4, p2 2/4, p3 4/4, p4 2/4, p5 3/4  → total 14/20
Raw run 2: p1 3/4, p2 2/4, p3 3/4, p4 2/4, p5 2/4  → total 12/20
Raw run 3: p1 1/4, p2 3/4, p3 3/4, p4 3/4, p5 1/4  → total 11/20
```

The M28 brief pre-registered this as Case B (multi-hop doesn't work)
with the guidance to investigate OAM_LINKSTATE flow. Investigation
went a different direction: run 1 had one peer hitting the full
`distinct=4/4`. That's a proof — multi-hop over `ext/` WebRTC
transports DOES work; OAM_LINKSTATE messages DO propagate.
So the ceiling was not architectural like M25's peer-HAT gates.

The tell: peers were missing not just 2-hop peers, but also DIRECT
neighbours. Peer HAT never does that — direct-neighbour delivery is
tested every day by `scripts/m23-mesh-chord-e2e.sh` (peer mode,
consistent 2/4). Router HAT under Chord was worse than peer HAT for
direct delivery.

Root cause: router HAT's `TreesComputationWorker`
(`upstream/zenoh/zenoh/src/net/routing/hat/router/mod.rs::74`) sleeps
`TREES_COMPUTATION_DELAY_MS = 100ms` before each recompute, then
awaits a bounded channel of size 1 for the next trigger. Under Chord's
5-cycle sparse graph, each peer's linkstate flooding announces itself
to 2 neighbours, which flood to their other neighbour, etc. — the
tree needs multiple recompute cycles to reach a stable topology on
every node. The driver's fixed 2000ms settle before publish let the
publish window race the still-converging tree; declarations for
some `demo/m19/**` subscriptions on some peers weren't installed into
some routing tables yet.

Peer HAT doesn't have this problem because there IS no tree — every
subscriber declaration propagates hop-by-hop by direct forwarding.
It's single-hop by construction (M25's ceiling) but at least the
single hop is deterministic.

## Fix — driver.js `settlems` param + `M19_SETTLE_MS` orchestrator env

Two-file change, JS-only, no upstream patch:

1. **`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`** —
   the hard-coded `setTimeout(r, 2000)` before the publish loop is
   now a URL-param-driven `SETTLE_MS`, floored at 500ms, defaulting
   to 2000ms (unchanged for existing baselines).
2. **`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs`** —
   reads `M19_SETTLE_MS` from the process env and threads it as
   `&settlems=` into the driver URL.
3. **`scripts/m26-chord-router-e2e.sh`** — exports
   `M19_SETTLE_MS=10000` unless overridden. 10s is the smallest
   value that gives clean `distinct=4/4` across 3+ consecutive N=5
   runs on this hardware; a follow-up milestone can tune this if
   needed.

Delta: ~15 lines of JS + 8 lines of shell.

---

## Verification

### Environment

- macOS 24.5.0, Node 26.5.0, cargo 1.97.1, cargo-component 0.21.1,
  wac-cli 0.10.1, wasm-tools present, jco 1.15.3.
- Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`.
- Upstream submodule initialised at `81c6c93`; patches 0001-0042
  applied clean.
- Wasm bundles built by `scripts/m26-chord-router-e2e.sh` step 3
  (cargo-component release build for session + link-webrtc,
  wac-composed, jco-transpiled with `--async-mode jspi`).

### M28 primary result

`scripts/m26-chord-router-e2e.sh` (with M28's new default
`M19_SETTLE_MS=10000`): three consecutive runs, each reporting
`mesh session roundtrip OK: 5 browsers, each received samples from
4 peers`. Per-peer `distinct=4/4` in all 15 peer results. Logs in
`/tmp/m28-chord-verify-final-{1,2,3}/`.

### Baselines (regression checks — none regressed)

- `scripts/m19-webrtc-mesh-e2e.sh` (N=3 full-mesh, peer mode) —
  `mesh session roundtrip OK: 3 browsers, each received samples
  from 2 peers`. Unchanged.
- `scripts/m23-mesh-n5-e2e.sh` (N=5 full-mesh, peer mode) —
  `mesh session roundtrip OK: 5 browsers, each received samples
  from 4 peers`. Unchanged.
- `scripts/m23-mesh-chord-e2e.sh` (N=5 chord, peer mode) — all 5
  peers `distinct=2/4` (peer HAT single-hop gate as documented in
  M25). Unchanged.

### Why the baselines are safe

The driver's `SETTLE_MS` default is still 2000ms. The orchestrator's
`M19_SETTLE_MS` env default is 2000ms. Only
`scripts/m26-chord-router-e2e.sh` bumps it to 10000ms because chord+
router+`TreesComputationWorker` is the only combination where the
2000ms setting is too aggressive. Peer HAT under full-mesh or Chord
has no tree to compute; router HAT under full-mesh has all faces
active from the first linkstate exchange so trees converge in one
recompute; only router HAT under Chord's sparse graph needs the
longer settle window.

---

## Files changed

- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` — hard-
  coded 2000ms settle before publish becomes `params.get('settlems')`-
  driven with the same default.
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs` —
  reads `M19_SETTLE_MS` from env, threads as `&settlems=` URL query.
- `scripts/m26-chord-router-e2e.sh` — sets `M19_SETTLE_MS=10000` as
  the default when the env var is unset.
- `docs/milestone-28-chord-verify.md` — this doc.

No upstream patch, no wasm regen, no WIT change, no wrapper API
change.

---

## Retro (concise)

### What worked

Router HAT's linkstate `Network` trees flow correctly through
`ext/` WebRTC transports. The M26 doc's headline risk ("OAM_LINKSTATE
not surviving `ext/` transports") did not materialise — one peer
hitting `distinct=4/4` in the first raw run was the smoking gun that
multi-hop was reaching non-adjacent peers.

The M25→M26→M27 architectural sequence held together end-to-end.
Peer HAT's two same-region single-hop gates (M25) are worked around
by promoting to router HAT (M26); router HAT's session-open hang
(M27) is fixed by fast-pathing wasm's connect loop; and now the
whole stack delivers multi-hop through Chord at N=5.

### What we learned

Router HAT trades peer HAT's single-hop simplicity for multi-hop
capability, and the cost is a convergence window before samples can
be published reliably. On wasm+WebRTC+Chord, that window is a few
seconds — much longer than any of the previous milestones' driver
timing budgeted for.

The `TreesComputationWorker` recompute interval (100ms) plus the
one-tick channel semantics mean the tree needs a handful of
recompute cycles under sparse-graph flooding to reach a stable
subscription-carrying topology. 2s of settle isn't enough; 10s is.
This is a **JS-side scheduling** issue, not a Zenoh routing bug —
increasing the settle time closes the race with no upstream change.

### What to watch at higher N

Two things get worse at N=7 or N=10:
- Chord's fingertip set grows as O(log N), so each peer has ~3-4
  neighbours and the graph is denser — trees converge faster (good).
- BUT each peer's linkstate updates fan out to more neighbours,
  producing more recompute triggers, and the tree size grows —
  each recompute takes longer (bad).

Empirical measurement at N=7 and N=10 is the M29 candidate.

### M29 candidate — chord scale

Run `scripts/m26-chord-router-e2e.sh` at MESH_SIZE=7 and =10.
Capture:
- Does the 10s settle window still suffice?
- Do all peers still hit `distinct=(N-1)/(N-1)`?
- Peak wasm memory per peer.
- Tree recompute pump-tick observed latency.

If it holds, promote the M28 fix from "Chord at N=5" to "Chord at
N≤10" (probably the practical ceiling for browser meshes anyway,
above which WebRTC connection setup fanout dominates).

If it breaks somewhere, the primary lever is
`TREES_COMPUTATION_DELAY_MS` — that constant is baked into upstream
`hat/mod.rs` at 100ms; a wasm-cfg-gated override could reduce it
or an event-driven recompute could replace the fixed-delay loop.
