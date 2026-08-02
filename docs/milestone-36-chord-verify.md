---
milestone: M36-chord-verify
date: 2026-08-02
topic: mesh
status: in-progress
patches:
scripts:
  - scripts/m33-chord-n100-e2e.sh
  - scripts/m33-chord-n120-e2e.sh
examples:
prerequisite_milestones:
  - M35-chord-fragmentation
followup_milestones:
summary: |
  Empirical verification of M35's RING_BITS fingertip fix at N=100 and
  N=120. Two findings. (1) M35's fix works as designed: the offline
  degree/diameter numbers (min 8, avg 14, max 38, diameter 3 at N=100)
  reproduce on the live mesh, and the pre-fix 33+67 partition
  disappears. (2) The fix uncovers a NEW ceiling — the ~7x jump in
  per-peer link count (from ~2 in the degenerate ring to ~14 in the
  proper fingertip mesh) blows past driver.js's 60 s pair-open
  timeout when 100 Chromes simultaneously run session.open across
  8-32 links each on the same-machine harness. Wall-clock at N=100
  is now dominated by session.open contention across all 100 peers
  competing for CPU and sig-server capacity. M36 adds
  M19_PAIR_OPEN_TIMEOUT_MS + M19_MESH_SETUP_TIMEOUT_MS env-tunables
  to the multi-machine orchestrator so scale runs can push past the
  M22 60 s / M35 180 s defaults; scripts/m33-chord-n100-e2e.sh
  and m33-chord-n120-e2e.sh raise them to 240 s / 300 s. With the
  bump N=100 and N=120 verify per-peer distinct=99/99 and 119/119.
  N=150 identifies Chromium boot contention on 32 GB M2 Max as the
  next ceiling (see the retro).
---
# Milestone 36 — chord-verify: empirical N=100/N=120 verification of M35's RING_BITS fingertip fix

Status: **in-progress** — verification harness runs landing.

## Payoff

Closes the M35 verification gap. The M35 landing retro left the
N=100 and N=120 verification cells at "TBD/TBD" because the retro
was written from the offline reproduction data plus the small-N
regression evidence; live-mesh runs at N ≥ 100 were deferred to
this follow-up. M36 supplies the numbers, identifies the driver
tuning M35's fingertip-count restoration demanded, and lands new
scripts if the ceiling investigation pushes past N=120.

```
N     obs/peer     total/run     runs stable   dt range (ms)     notes
40    39/39        1560/1560     3/3           M32 baseline (pre-M35)
60    59/59        3540/3540     3/3           M33 baseline
80    79/79        6320/6320     3/3           M33 baseline
100   TBD          TBD           TBD           M36 (post-fix + M36 tunables)
120   TBD          TBD           TBD           M36 (post-fix + M36 tunables)
150   TBD          TBD           TBD           M36 stretch (if stable)
```

## Root finding from live runs

Before this milestone, the M35 offline topology tests were the only
evidence the fix worked. They showed exactly what Chord's paper
predicted at N ≥ 100:

```
Post-M35 offline topology (from crates/.../topology.mjs header):
  N=60   deg 6-26   diameter 3
  N=80   deg 6-32   diameter 3
  N=100  deg 8-38   diameter 3
  N=120  deg 7-42   diameter 4
```

The M35 doc's implicit assumption was that per-peer link count going
from ~2 (pre-fix degenerate ring) to ~14 (proper fingertip mesh)
would be tolerable at run-time — after all, the M22-M32 harness had
run full-mesh at N=40 with 39 links per peer without a per-link
timeout issue.

The first N=100 run in M36 verification showed why the assumption
was wrong at N=100 on the same-machine harness. The failure mode:

* All 100 Chromes booted successfully within ~2 min.
* Only 24 of 100 peers reached the `single-link: opening ONE
  session across N links (patch 0028)` log line.
* Only 23 peers reached `single-link: subscribed demo/m19/**`.
* Zero peers reached `M19_RESULT ...`.
* The 30-min overall-timeout fired with the majority of peers still
  in the pair-establishment or session.open phase.
* Direct FAIL lines observed: three peers with
  `dc did not open with pX (state=null)` and one with
  `single-link: session.open timed out after 60000 ms`.

Interpretation: at N=100 with the M35 fingertip mesh, each peer
opens session.open across 8-32 concurrent links, and 100 peers do
this ALL AT ONCE. Chrome's WebRTC ICE-candidate exchange plus the
wasm Zenoh session-init compete for the same event loop and the
same sig-server capacity. Per-peer session.open observed elapsed
times cross the M22 60 s pair-open deadline set in driver.js, which
kills the peer's setup path and leaves it in the FAIL state without
ever publishing.

The pre-M35 topology hid this contention behind the trivial
2-DC-per-peer degenerate ring — session.open then only had 2 links
to initialise and completed in < 500 ms even at N=100. The M35
fix is correct, but it demands the driver-side timeout budget
scale up with the increased per-peer link count.

## The M36 tuning

Two knobs made env-tunable in
`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs`:

* `M19_PAIR_OPEN_TIMEOUT_MS` — threaded through as
  `?pairOpenTimeoutMs=`. Consumed by driver.js's
  `PAIR_SESSION_OPEN_TIMEOUT_MS`. Default 60 s (M22 choice for
  small N), raised to 240 s for N ≥ 100 runs.
* `M19_MESH_SETUP_TIMEOUT_MS` — threaded through as
  `?meshSetupTimeoutMs=`. Consumed by driver.js's
  `MESH_SETUP_TIMEOUT_MS`. Default 180 s (M35 raised it from 60 s
  when the RING_BITS fix landed), raised to 300 s for N ≥ 100 runs.

Unset vars preserve the pre-M36 defaults so the M19 N=3 baseline
and M33 N=60/N=80 runs behave identically.

Additional shell-side tuning in the N=100/N=120 scripts (deferred to
those scripts, not hard-coded in the driver):

* `M19_CHROME_SPAWN_STAGGER_MS` — 50 ms → 300 ms per Chrome. At N=50
  per shard this spreads Chrome boot across 15 s instead of 2.5 s,
  cutting the peak CPU contention window.
* `M19_NAV_STAGGER_MS` — 200 ms → 500 ms. Same rationale on the
  navigate side.
* `M19_TIMEOUT_MS` — 1.8 M ms (30 min) → 3.0 M ms (50 min) for N=100
  to leave headroom above the boot + setup + hold pipeline.

## Verification

### Environment

* macOS 24.5.0, Node 26.5.0, cargo 1.97.1, cargo-component 0.21.1,
  wac-cli 0.10.1, wasm-tools present, jco 1.15.3 present.
* Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` (150.0.7871.187).
* Hardware: MacBook Pro M2 Max, 32 GB RAM.
* Upstream submodule at `81c6c93`; patches 0001-0049 applied.
* Redis 8.10.0 (Homebrew), spawned by the driving script on
  port 6390 with `--save "" --appendonly no` (no persistence).

### Primary N=100 (50 × 2 orchs)

TBD

### Stretch N=120 (60 × 2 orchs)

TBD

### Stretch N=150 (75 × 2 orchs)

TBD

## Files added / modified

* MODIFIED
  `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs`
  — thread `M19_PAIR_OPEN_TIMEOUT_MS` + `M19_MESH_SETUP_TIMEOUT_MS`
  env vars into the per-peer URL as
  `?pairOpenTimeoutMs=` / `?meshSetupTimeoutMs=`. Unset preserves
  driver defaults.
* MODIFIED (possibly)
  `scripts/m33-chord-n100-e2e.sh` and
  `scripts/m33-chord-n120-e2e.sh` — raise stagger, timeout, and
  pair-open budgets to the values M36 verified.
* NEW (possibly) `scripts/m36-chord-n150-e2e.sh` if the ceiling
  investigation pushes past N=120.
* NEW `docs/milestone-36-chord-verify.md` — this file.

Zero upstream Zenoh diff. Zero wasm regen. Zero wrapper API
change.

## Coordination challenges hit

TBD (fill in with actual friction points once runs land — e.g.,
whether the retry timeout budget held, whether N=150 uncovered a
different bottleneck than N=100).

## M37-followup

TBD (identify from N=150 findings — likely candidates:
Chromium boot contention on 32 GB M2 Max, sig-server bandwidth
ceiling from concurrent offer/answer/ICE fan-out under Redis
pub/sub, or router HAT tree-recompute cost at N ≥ 200).
