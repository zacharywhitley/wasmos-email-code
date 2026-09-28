---
milestone: M30-chord-large
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m30-chord-n15-e2e.sh
  - scripts/m30-chord-n20-e2e.sh
examples:
prerequisite_milestones:
  - M29-chord-scaling
followup_milestones:
  - M31-chord-n30
  - M31-chord-multi-orch
summary: |
  Chord multi-hop scales to N=15 and N=20 — with harness fixes for the two
  Chromium bottleneck classes M29 pre-registered; no upstream tuning
  needed. Ceiling now sits above N=20 on the M30 orchestrator.
---
# Milestone 30-chord-large — Chord multi-hop scales to N=15 and N=20

Status: **shipped — CASE B (harness fixes required)**. The
M28-chord-verify router HAT multi-hop fix scales past M29's N=10
verification to N=15 (3/3 stable, `distinct=14/14`) and N=20 (3/3
stable, `distinct=19/19`) after harness fixes for the two Chromium
bottleneck classes M29 pre-registered. No upstream tuning was
needed; `TREES_COMPUTATION_DELAY_MS` remains at its default 100ms
and settle stays at M28's 10s. The ceiling now sits above N=20 with
the M30 orchestrator; M31 can push further and characterise the
Chromium-per-machine limit.

---

## Payoff

M29 covered the Chord router mesh at N=7 and N=10. M30 extends
verification to N=15 and N=20. Combined published-scale range for
wasm + WebRTC + Chord + router HAT:

```
N     obs/peer   total/run   runs stable   dt range (ms)
5     4/4        20/20       3/3           1275–4595   (M28+M29)
7     6/6        42/42       3/3           3083–5039   (M29)
10    9/9        90/90       3/3           2560–9179   (M29)
15    14/14      210/210     3/3           4424–7587   (M30)
20    19/19      380/380     3/3           6139–13209  (M30)
```

`dt` grows sublinearly in N; the p99-ish max at N=20 is 13.2s,
still under the driver's 20 000 ms `SAMPLE_IDLE_TIMEOUT_MS`.

---

## Which case fired

**CASE B** — clean pass at every tested N in [5, 20] with the M28
default `M19_SETTLE_MS=10000` and default
`TREES_COMPUTATION_DELAY_MS`, but only after fixing the two
harness bottleneck classes M29 pre-registered:

- (1) Chromium spawn/attach overhead — split into (1a) per-peer
  navigate stagger (was 500ms, cut to 200ms) and (1b) simultaneous
  Chrome boot contention (new `M19_CHROME_SPAWN_STAGGER_MS=50` +
  N-scaled `M19_CDP_WAIT_TIMEOUT_MS`).
- (2) CDP port conflicts — no observed conflicts at N=20 with the
  default 9340 base (range 9340–9359 stays well below any macOS
  ephemeral collision), but added an explicit ceiling check that
  bails with a clear diagnostic if `CDP_PORT_BASE + MESH_SIZE - 1
  > 9999`.

Bottleneck classes (3) signalling-server WS concurrency and (4)
router HAT tree-recompute cost did not fire in [15, 20]. The
signalling server handles 20 concurrent WS peers cleanly; the
router HAT trees converge inside the 10s settle window at N=20.

---

## Which bottleneck class bit at N=20 (pre-fix diagnosis)

Reproduced twice at N=20 with M29's unchanged orchestrator:

```
Error: Chrome CDP did not come up on port 9349 in 15000ms
    at waitForCdp (orchestrator.mjs:309:11)
```

Port 9349 corresponds to peer p10 (base 9340 + index 9). This is
**bottleneck class (1b)**: 20 Chromium processes launched
simultaneously via `spawn(CHROME, ...)` contend for CPU/disk while
booting, and Chrome's CDP HTTP server does not come up inside the
default 15s wait window. The mesh-partition failure mode observed
in one earlier run (11/8 cluster split) traced to the same class:
some Chromes exceeded the CDP wait, orchestrator threw, cleanup
tore down half the mesh mid-run, and the remaining peers reported
`distinct` sets bounded by their surviving Chord neighbourhoods.

**No routing pathology.** Every peer that fully joined saw every
other peer through router-HAT multi-hop; the topology graph is
correct at N=20 (Chord fingertip count = ceil(log2(20)) = 5 +
reciprocals gives 5–10 DCs per peer, well-connected). The failure
was purely harness plumbing.

Fix (in `orchestrator.mjs`):

- New env `M19_CHROME_SPAWN_STAGGER_MS` (default 50ms) — small
  inter-spawn stagger during `chromeSpawn` prevents thundering-herd
  Chrome boot at scale. Total added wall clock at N=20: 20 × 50 =
  1s.
- New env `M19_CDP_WAIT_TIMEOUT_MS` (default `15000 + 500 × max(0,
  N-10)`) — scales the CDP-ready wait with mesh size so a Chrome
  needing 20+ seconds under load isn't cut off. At N=20 the default
  becomes 20 000 ms (=15s + 5s).
- New env `M19_NAV_STAGGER_MS` (default 200ms, was hard-coded 500ms)
  — the per-peer navigate stagger already exists for join ordering;
  M30 makes it env-overridable and lowers the default. At N=20 this
  saves 20 × 300 = 6 s of pre-run wall clock relative to M29.

Post-fix: 3 consecutive N=20 runs clean with `distinct=19/19` per
peer.

---

## Settle-vs-N model at higher N

M29's model held: convergence is essentially flat in the tested
range. Empirical dt distributions at the M28 default 10s settle:

```
N     dt min / median / max (ms)
5     1275 /  ~2000 /  4595
7     3083 /  ~4000 /  5039
10    2560 /  ~5000 /  9179
15    4424 /  ~6000 /  7587
20    6139 /  ~9000 / 13209
```

dt grows roughly O(log N), consistent with Chord's log-diameter
routing. The 20 000 ms driver `SAMPLE_IDLE_TIMEOUT_MS` is well
above the observed p99-ish upper bound at N=20 (13.2 s). Extrapolation
suggests the 10s settle would still cover convergence at N=32 with
the current M28/M29 defaults; the harness overhead would dominate
first.

TREES_COMPUTATION_DELAY_MS analysis from M29 stands: no change
needed at N=20 either. The 100ms default gives ~10 recomputes/second
per HAT region, absorbing the wider linkstate graph at N=20 without
compressing convergence into an unsafe window.

---

## Files changed

- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs`
  — three new env knobs (`M19_NAV_STAGGER_MS`,
  `M19_CHROME_SPAWN_STAGGER_MS`, `M19_CDP_WAIT_TIMEOUT_MS`) + CDP
  port ceiling guard. Backward-compatible: N=5 baselines run
  faster (50ms × 5 = 250ms Chrome stagger, 200ms × 5 = 1s
  navigate stagger, both well under M29's total spawn budget) but
  give the same `distinct=4/4` result.
- `scripts/m30-chord-n15-e2e.sh` — new. `MESH_SIZE=15` wrapper
  around the M26 script; 420 000 ms overall timeout budget.
- `scripts/m30-chord-n20-e2e.sh` — new. `MESH_SIZE=20` wrapper;
  540 000 ms overall timeout budget.
- `docs/milestone-30-chord-large.md` — this doc.

No source-code changes to zenoh proper, no upstream patch, no wasm
regen, no wrapper API change.

---

## Verification

### Environment

- macOS 24.5.0, Node 26.5.0 (v26.5.0), cargo 1.97.1,
  cargo-component 0.21.1, wac-cli 0.10.1, wasm-tools present, jco
  present.
- Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`.
- Upstream submodule at `81c6c93`; patches 0001–0046 applied.
- Wasm bundles built by `scripts/m26-chord-router-e2e.sh` steps
  1–4 (unchanged from M28).

### Primary N=15 results

Three consecutive runs with `M19_SETTLE_MS=10000`:

```
Run 1: all 15 peers distinct=14/14, total 210 obs, dt 4424–7587 ms
Run 2: all 15 peers distinct=14/14, total 210 obs, dt 4424–6800 ms
Run 3: all 15 peers distinct=14/14, total 210 obs, dt 4424–5173 ms
```

### Primary N=20 results (post-fix)

Three consecutive runs with `M19_SETTLE_MS=10000` and the M30
orchestrator harness fixes:

```
Run 1: all 20 peers distinct=19/19, total 380 obs, dt 6139–11610 ms
Run 2: all 20 peers distinct=19/19, total 380 obs, dt 7599–13209 ms
Run 3: all 20 peers distinct=19/19, total 380 obs, dt 6900–11535 ms
```

### Baselines (regression checks — none regressed)

- `scripts/m19-webrtc-mesh-e2e.sh` (N=3 full-mesh, peer mode) — 6/6.
- `scripts/m23-mesh-n5-e2e.sh` (N=5 full-mesh, peer mode) — 20/20.
- `scripts/m26-chord-router-e2e.sh` (N=5 chord, router mode) — 4/4.
- `scripts/m29-chord-n7-e2e.sh` (N=7 chord router) — 6/6.
- `scripts/m29-chord-n10-e2e.sh` (N=10 chord router) — 9/9.

---

## Retro (concise)

### N numbers

M30 completes the [5, 20] scale sweep. At `M19_SETTLE_MS=10000`
(M28 default), every N in {5, 7, 10, 15, 20} gives
`distinct=(N-1)/(N-1)` per peer across 3 consecutive runs. Total
observations scale exactly as `N × (N-1)`: 20 → 42 → 90 → 210 →
380. Zero flake in 15 measured runs POST-FIX; one pre-fix flake at
N=20 (mesh partition) diagnosed as harness-layer Chrome-boot
contention, not routing pathology.

### Bottleneck classes fired

- **(1a) Per-peer navigate stagger overhead** — mitigated by
  lowering the fixed 500ms/peer to 200ms/peer (env-overridable).
  At N=20 saves 6s of pre-run wall clock.
- **(1b) Chromium simultaneous boot contention** — first observed
  at N=20 as a `Chrome CDP did not come up in 15000ms` timeout on
  a single peer, which cascaded into partial-mesh reports.
  Mitigated by (i) a 50ms inter-spawn stagger during `chromeSpawn`
  (adds 1s at N=20; eliminates thundering herd) and (ii) N-scaled
  CDP wait timeout (`15s + 500ms × max(0, N-10)`, so N=20 waits
  20s vs. N=10's 15s).
- **(2) CDP port range** — no conflicts observed at N=20 (default
  base 9340 → ports 9340–9359, safe). Added a ceiling guard for
  N > 660 (i.e., BASE + N > 9999) that bails with a clear
  diagnostic.
- **(3) Signalling-server WS concurrency** — not reached. The
  hand-rolled RFC6455 server in `signalling-server.mjs` handles
  N=20 concurrent WS + all pairwise offer/answer round-trips
  synchronously without backpressure symptoms.
- **(4) Router HAT tree recompute** — not reached. Trees converge
  inside the 10s M28 settle default at N=20; dt distributions grow
  O(log N) as expected. `TREES_COMPUTATION_DELAY_MS` unchanged.

### Ceiling identified

Above N=20 the projected bottleneck is (1b) again — Chrome boot
contention becomes the constraint before routing does. On this
hardware (Apple M-series, macOS 24.5, 16GB RAM per user data
directory), 20 concurrent headless Chromiums each with 5–10 open
RTCPeerConnections is roughly where the machine's disk/CPU
converge on saturation during boot. Ceiling estimate: N ≈ 30–40
with the current single-orchestrator single-machine harness; past
that would require multi-process orchestration (Chromiums split
across two orchestrator machines with a shared signalling server)
or a Chromedriver-style connection pool that reuses browser
processes.

### M31-followup

**Push toward the actual machine ceiling and prove out the
multi-orchestrator path.** Two concrete probes:

1. `scripts/m31-chord-n30-e2e.sh` — MESH_SIZE=30 on a single
   machine to characterise where (1b) becomes hard-blocking. Predict
   N=30 will start hitting sporadic `Chrome CDP did not come up`
   even with the M30 fixes; if so, quantify the CPU/disk-saturation
   floor.
2. `scripts/m31-chord-multi-orch.sh` — pilot two orchestrators
   against one shared signalling server (leveraging M20's Redis
   pub/sub roster fan-out already in `signalling-server.mjs`).
   Target: N=30 or N=40 with 15/20 Chromiums per orchestrator.
   Success demonstrates the harness scales past the single-machine
   ceiling.

If either probe re-opens bottleneck class (4) — router HAT tree
recompute — the fix is still the `TREES_COMPUTATION_DELAY_MS`
zconfigurable knob; nothing routing-side needs new code.
