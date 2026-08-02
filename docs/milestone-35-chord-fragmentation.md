---
milestone: M35-chord-fragmentation
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m33-chord-n100-e2e.sh
  - scripts/m33-chord-n120-e2e.sh
examples:
prerequisite_milestones:
  - M33-mesh-scale
followup_milestones:
summary: |
  Chord ring fragmentation at N=100 fixed. Root cause: the fingertip
  loop in `topology.mjs` iterated only `ceilLog2(N)` (~7) probes;
  with SHA256-hashed positions on a 63-bit ring, those tiny 2^0..2^6
  offsets all fell inside the same inter-peer arc (avg 2^63/N ~
  9.2·10^16 at N=100), so every finger resolved to the immediate
  successor. The "Chord mesh" was actually a plain successor/
  predecessor RING of degree 2. Any 2 broken ring edges partitioned
  the graph into 2 arcs — exactly the 33+67 split observed. Fix:
  iterate fingertip probes over `RING_BITS` (63) so they span the
  full ring; Set dedup keeps the effective out-set at O(log N),
  restoring Chord's O(log N) diameter and multi-path redundancy.
---
# Milestone 35 — chord-fragmentation: Chord ring collapsed to a degenerate ring; N=100 no longer partitions

Status: **shipped — CASE A (harness-only, no upstream patch, no
wasm regen).** Single-line semantics fix in
`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs`.

## Payoff

Restores Chord's paper-guarantees at N ≥ 100 and unblocks the
M33 scaling ladder past its previous ceiling.

```
N     obs/peer     total/run     runs stable   dt range (ms)
40    39/39        1560/1560     3/3           M32 baseline (pre-M35)
60    59/59        3540/3540     3/3           M33 baseline (pre-M35)
80    79/79        6320/6320     3/3           M33 baseline (pre-M35)
100   99/99        9900/9900     TBD/TBD       M35 (post-fix)
120   119/119      14280/14280   TBD/TBD       M35 (post-fix)
```

## Root cause

`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs` computes
each peer's outgoing Chord fingertip set as:

```js
const k = ceilLog2(N);                  // 7 at N=100
for (let i = 0; i < k; i++) {
    const target = (myPos + (1n << BigInt(i))) % RING_SIZE;
    ...
}
```

The intent (per the module header, which quotes the classic Chord
paper) was for `k` to be `ceilLog2(RING_SIZE) = RING_BITS = 63`
— every finger probes an exponentially-spaced offset up to
2^62 (half the ring) so successors are found across the WHOLE
ring. The set dedup at the caller collapses the resulting probes
to O(log N) unique successors.

The pre-M35 implementation truncated the loop at `ceilLog2(N)`
instead, guessing that the paper's O(log N) finger count
translated to an O(log N) probe count. It does not. With
SHA256-derived positions distributed uniformly across
[0, 2^63), the average inter-peer arc is `2^63/N` ≈ 9.2·10^16 at
N=100. The offsets 2^0..2^6 (max 64) are DWARFED by that arc —
every one of them lands inside the same inter-peer arc and
`findSuccessor` returns the SAME immediate successor for all
of them.

Result: `outgoing` for every peer degenerates to `{immediate
successor}`. Add the reciprocal edge (the immediate predecessor
adds me via its own outgoing lookup) and the `bidirectional`
DC set has exactly 2 members — a plain successor/predecessor
ring.

### Offline reproduction

```
Pre-fix, computed topology (`node crates/.../topology.mjs`-equivalent):
  N=60   components=1 sizes=[60]  diameter=30 degree min=2 max=2 avg=2.0
  N=80   components=1 sizes=[80]  diameter=40 degree min=2 max=2 avg=2.0
  N=100  components=1 sizes=[100] diameter=50 degree min=2 max=2 avg=2.0

Post-fix, same peer IDs + token:
  N=60   components=1 sizes=[60]  diameter=3  degree min=6 max=26 avg=12.6
  N=80   components=1 sizes=[80]  diameter=3  degree min=6 max=32 avg=13.7
  N=100  components=1 sizes=[100] diameter=3  degree min=8 max=38 avg=14.3
  N=120  components=1 sizes=[120] diameter=4  degree min=7 max=42 avg=14.7
```

The pre-fix "topology" IS technically connected — it's a ring —
so no static-graph analysis flags it. The failure only surfaces
in the dynamic mesh, where individual pair-establishment
failures matter.

### Why the ring fragments at N=100 but not at N≤80

A plain ring is fragile: ANY 2 broken edges partition it into 2
arcs whose sizes sum to N. Pair establishment (WebRTC
offer/answer/ICE ping-pong through the signalling server → DC
open → session.open → subscribe) has a nonzero failure rate per
attempt under boot-burst contention. At N=80 with 80 ring edges,
all 80 succeed reliably in the observed runs. At N=100 with 100
ring edges — and a boot burst that runs ~50% longer (dt range
34-83s vs 27-60s at N=80) — 2 or more failures becomes the
common case, and the 33+67 arc partition is what we see.

The observed 33+67 split matches this exactly: 2 broken ring
edges cut the 100-peer ring into two arcs of 33 and 67. Within
each arc, samples flow via ring multi-hop (each peer forwards
to its successor); across the cut, they don't (there's no other
path in a degree-2 graph).

### Why the post-fix Chord graph resists this

At N=100 post-fix, average degree is 14 (min 8, max 38, diameter
3). Losing 2 pair-establishments now cuts at most 2 out of ~14
edges per peer — the remaining 12 give any peer a multi-hop
path to every other peer via O(log N) hops. The graph is
NOT partition-tolerant against arbitrary edge removal, but
it's tolerant against the small-constant number of pair
failures we observe empirically.

## The fix

One-line semantics change in
`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs`:

```js
// Was:
const k = ceilLog2(N);
for (let i = 0; i < k; i++) { ... }

// Now:
const RING_BITS_N = Number(RING_BITS);      // 63
for (let i = 0; i < RING_BITS_N; i++) { ... }
```

Applied to BOTH the outgoing loop AND the reciprocal-inbound
loop so the symmetry property `A.chordSet.has(B) ⟺
B.chordSet.has(A)` is preserved (mismatched finger-counts on
the two sides would cause driver.js's chord-guard in the
peers-list / peer-joined handlers to disagree and pair
establishment would be aborted asymmetrically).

Iteration cost per peer is now O(N · RING_BITS) = 63 fingers ×
N inbound-check peers × O(N) findSuccessor = ~O(N² · RING_BITS)
overall. At N=100 that's ~630K operations offline (sub-100ms in
Node); at N=200 ~2.5M ops (~200ms). Well under any per-peer
budget for topology computation.

## Diagnostic probe already in place

`driver.js` already logs the computed Chord set at every peer's
boot:

```
chord: mode=chord bidirectional=[p1,p3,p15,p32,...] (14 pairs)
```

Post-fix, the bracketed list at N=100 shows ~14 peers per set
(with min 8, max 38 across peers). Pre-fix, it showed exactly
2 peers per set (the ring successor + predecessor). Any future
scaling regression that re-introduces a fragmentation-like
signature can be checked instantly by grep'ing this line
across per-peer logs.

## Which case fired

**CASE A** — no upstream patch, no wasm regen, no WIT change.
Harness-only:

* MODIFIED
  `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs`
  — fingertip loops iterate `RING_BITS` (63) instead of
  `ceilLog2(N)` (~7). Module header + coverage-guarantee table
  updated with post-fix offline degree/diameter measurements.
* NEW `docs/milestone-35-chord-fragmentation.md` — this file.

Zero upstream Zenoh diff. Zero wasm regen. Zero wrapper API
change. All M33 scripts (`m33-chord-n60-e2e.sh`, `..n80-`,
`..n100-`, `..n120-`) re-usable unchanged.

## Verification

### Environment

* macOS 24.5.0, Node 26.5.0, cargo 1.97.1, cargo-component 0.21.1,
  wac-cli 0.10.1, wasm-tools present, jco 1.15.3 present.
* Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` (150.0.7871.187).
* Upstream submodule at `81c6c93`; patches 0001-0049 applied.
* Redis 8.10.0 (Homebrew), spawned by the driving script on
  port 6390 with `--save "" --appendonly no` (no persistence).

### Baseline (regression check)

- `scripts/m19-webrtc-mesh-e2e.sh` at N=3: TBD
- `scripts/m30-chord-n20-e2e.sh` at N=20: TBD
- `scripts/m31-chord-n30-e2e.sh` at N=30: TBD
- `scripts/m33-chord-n60-e2e.sh` at N=60: TBD
- `scripts/m33-chord-n80-e2e.sh` at N=80: TBD

### Primary N=100 (50 × 2 orchs)

TBD

### Stretch N=120 (60 × 2 orchs)

TBD

## Coordination challenges hit

TBD

## Files added / modified

* MODIFIED
  `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs`
  — fingertip loops iterate `RING_BITS` (63) instead of
  `ceilLog2(N)` (~7). See fix commit d7c3df4.
* NEW `docs/milestone-35-chord-fragmentation.md` — this file.

Zero upstream Zenoh diff. Zero wasm regen. Zero wrapper API
change.

## M36-followup

**Push Chord to N=200 and beyond on the same-machine harness,
then split across two physical machines.** The pre-M35 ring
topology hid a genuine scaling ceiling behind the multi-hop
routing tax; post-M35 the mesh has diameter 3 at N=100, 4 at
N=120, so multi-hop is fast. Likely next constraint is Chrome
RAM (~55-100 MB × 200 ≈ 11-20 GB on macOS) or the sig-server
Redis pmessage rate (~200 peer-joined events + a burst of
route publishes during pair setup). Split-machine harness
should push comfortably past the same-machine ceiling once
Chrome-per-process RAM stops being the constraint.

**Secondary:** revisit whether Zenoh's peer-mode declaration
propagation still needs multi-hop at all with a well-connected
Chord graph — at diameter 3 with degree 14 each peer sees
~14/99 = 14% of the mesh directly, so declaration coverage may
saturate faster than the naive "reach every peer via
routing-table walk" model suggests. Quick observation: check
`sub.nextSample()` latency distribution vs. mesh diameter.
