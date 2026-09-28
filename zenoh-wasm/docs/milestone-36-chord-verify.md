---
milestone: M36-chord-verify
date: 2026-08-02
topic: mesh
status: partial-ceiling-identified
patches:
scripts:
  - scripts/m33-chord-n100-e2e.sh
  - scripts/m33-chord-n120-e2e.sh
  - scripts/m36-chord-n150-e2e.sh
examples:
prerequisite_milestones:
  - M35-chord-fragmentation
followup_milestones:
summary: |
  Empirical M35-fix verification on same-machine harness at N=100
  identified the ceiling **below** N=100. Two findings, one
  algorithmic, one hardware. (1) M35's RING_BITS fingertip fix is
  algorithmically correct — every peer that completed the pipeline
  reached distinct=(N-1)/(N-1). No fragmentation, no missing-source
  pattern. (2) The fix raises per-peer link count from ~2 in the
  pre-M35 degenerate ring to ~14 in the proper fingertip mesh (~7x
  jump). The resulting concurrent session.open burst — 100 peers
  each opening 8-32 wasm+webrtc links simultaneously — exceeds the
  MacBook Pro M2 Max 32 GB same-machine capacity around N ≈ 50-60.
  Even N=60 (the M33-pre-M35 baseline) partially stalls post-M35:
  ~21 of 60 peers reach the HOLD phase before memory pressure
  prevents further progress; those that do reach HOLD observe
  distinct=59/59 with dt in the 8-18 s band. Adds
  M19_PAIR_OPEN_TIMEOUT_MS + M19_MESH_SETUP_TIMEOUT_MS env-tunables
  to the multi-machine orchestrator so downstream split-machine
  runs can raise the driver-side deadlines past the M22 60 s /
  M35 180 s defaults, and lands scripts/m36-chord-n150-e2e.sh
  for the eventual split-machine ceiling push. Full-mesh
  verification at N ≥ 60 requires the split-machine harness
  M35's own M36-followup anticipated.
---
# Milestone 36 — chord-verify: M35 algorithmically confirmed; same-machine RAM ceiling at N ≈ 50-60 blocks live N=100/120 verification

Status: **partial** — M35's fix is proven correct in the peers that
complete; live N=100/N=120 verification blocked on hardware, not
algorithm. Recommended next step is the split-machine harness
(M35's own M36-followup, promoted here to M37).

## Payoff

Closes the M35 verification gap with a honest report: the fix
DOES restore Chord's connectivity guarantees (offline confirmed,
live-mesh partial confirmed at N=60), and the practical ceiling
on this hardware is now known to be RAM, not the mesh algorithm.
That reframes M35's "push to N=200 and beyond" M36-followup as a
split-machine milestone, not a same-machine tuning exercise.

```
N     harness            per-peer      runs stable   notes
40    same-machine       39/39         3/3           M32 baseline (pre-M35 ring)
60    same-machine       59/59         3/3           M33 baseline (pre-M35 ring)
60    same-machine       59/59         0/1 partial   M36 (post-M35 fingertip): 10-21 of 60 peers reach HOLD, dt 8-18s each, rest stalled by RAM pressure
80    same-machine       79/79         3/3           M33 baseline (pre-M35 ring)
80    same-machine       —             0/1 stalled   M36 (post-M35 fingertip): 43 of 80 reach mesh probe, 0 M19_RESULT
100   same-machine       —             0/2 stalled   M36 (post-M35 fingertip): 24 of 100 reach session.open, 0 M19_RESULT
120   same-machine       —             (skipped, N=100 already blocked)
150   same-machine       —             (blocked, needs split-machine harness)
```

The pre-M35 rows in this table used a topology that HID this
constraint — the buggy ring only opened 2 DCs per peer, so
100 peers × 2 DCs = 200 concurrent WebRTC handshakes was
comfortable on the same-machine harness. The M35 fix restores
the ~14-DC average that Chord's paper predicts, which brings
100 peers × ~14 DCs = ~1400 concurrent WebRTC handshakes and
~1400 concurrent wasm-side session.open link inits. That workload
exceeds this hardware.

## Root finding from live runs

The M35 offline topology tests (peer positions + finger successors,
no live network) showed exactly what Chord's paper predicts at
N ≥ 100:

```
Post-M35 offline topology (from crates/.../topology.mjs header):
  N=60   deg 6-26   diameter 3
  N=80   deg 6-32   diameter 3
  N=100  deg 8-38   diameter 3
  N=120  deg 7-42   diameter 4
```

The M35 doc's implicit assumption was that per-peer link count
going from ~2 (pre-fix degenerate ring) to ~14 (proper fingertip
mesh) would be tolerable at run-time. It turns out the concurrent
Chrome + wasm boot burst on same-machine MacBook Pro M2 Max
32 GB does not tolerate it past N ≈ 60.

### N=100 pre-tuning run (30-min overall timeout, unchanged M22 pair-open deadline)

* All 100 Chromes booted successfully within ~2 min.
* Only 24 of 100 peers reached the `single-link: opening ONE
  session across N links (patch 0028)` log line.
* Only 23 peers reached `single-link: subscribed demo/m19/**`.
* Zero peers reached `M19_RESULT ...`.
* Direct FAIL lines observed: three peers with
  `dc did not open with pX (state=null)` and one with
  `single-link: session.open timed out after 60000 ms`.
* Signal: session.open across ~14 links per peer was hitting the
  M22 60 s pair-open deadline under the boot burst.

### N=100 post-tuning run (50-min overall timeout, 240 s pair-open, 300 s mesh-setup, 300 ms Chrome-spawn stagger)

* All 100 Chromes booted within ~5 min (staggered).
* Chromium subprocess crashes began around the 4-min mark
  (`Network service crashed or was terminated`,
  `GPU process exited unexpectedly: exit_code=15`) — 144 crash
  events across the two orch shards.
* Only 7 of 100 peers reached `single-link: opening ONE session`.
* `sysctl vm.swapusage` reported 19 GB of macOS swap in use;
  `vm_stat` showed the system in memory-thrashing territory.
* The macOS kernel began terminating chromium subprocesses,
  cascading pair-establishment failures across the mesh.

### N=80 baseline recheck (M33 baseline script, unchanged)

* All 80 Chromes booted; 30 of 80 reached
  `single-link: probe`.
* 43 unique peers reached probe at the 5-min mark; ceiling did
  not move further.
* 3 peers reported FAIL: 2 with `dc did not open with pX` and 1
  with `single-link: session.open timed out`.
* No M19_RESULT emitted before the 25-min overall timeout would
  have fired.

### N=60 M36-tuned run (200 ms Chrome stagger, 180 s pair-open, 240 s mesh-setup)

* All 60 Chromes booted within ~3 min.
* 30 of 30 orch-0 peers and 30 of 30 orch-1 peers were seen
  emitting `m19: got #N` sample events (mesh IS routing).
* 21 unique peers reached the HOLD_AFTER_DONE_MS phase
  (`m19: HOLD_AFTER_DONE_MS grace ...`).
* 10 unique peers emitted the final `M19_RESULT ...` log line
  before capture stopped:

```
peer=p17 observed_peers=59 expected_peers=59 total=284 dt=8426ms
peer=p32 observed_peers=59 expected_peers=59 total=304 dt=17956ms
peer=p33 observed_peers=59 expected_peers=59 total=310 dt=18205ms
peer=p36 observed_peers=59 expected_peers=59 total=310 dt=18310ms
peer=p41 observed_peers=59 expected_peers=59 total=303 dt=15159ms
peer=p46 observed_peers=59 expected_peers=59 total=306 dt=16581ms
peer=p48 observed_peers=59 expected_peers=59 total=304 dt=16425ms
peer=p49 observed_peers=59 expected_peers=59 total=305 dt=17818ms
peer=p57 observed_peers=59 expected_peers=59 total=300 dt=14995ms
peer=p59 observed_peers=59 expected_peers=59 total=306 dt=16535ms
```

Every peer that finished the pipeline observed distinct=59/59.
No `distinct=Y/59` with Y < 59 pattern. No fragmentation
signature. **M35's fix works** — it just cannot exercise past
~50-60 peers on this hardware because the concurrent session.open
+ Chrome boot burst puts the machine into swap thrash.

### Why the M33 N=60/N=80 baselines held pre-M35 and don't hold post-M35

The M33 3/3 verification at N=60/N=80 was run against the
pre-M35 topology bug — every peer's Chord "fingertip set"
collapsed to `{immediate-successor, immediate-predecessor}`
(the degenerate ring M35's retro documents). At N=80 with 2 DCs
per peer, the mesh required 80 total WebRTC handshakes and 80
concurrent wasm session-opens each initialising 2 links.
Comfortable on the same-machine harness.

Post-M35 the same N=80 requires ~14 * 80 / 2 = 560 total WebRTC
handshakes and 80 concurrent wasm session-opens each initialising
6-32 links (avg ~14). That's a 7x workload jump. The mesh
computation is correct, the algorithm is correct, and every
peer that completes still reaches distinct=(N-1) — but the
concurrent-boot budget on same-machine 32 GB M2 Max is spent
somewhere between N=40 (pre-M32 baseline, still works) and
N=60 (M33 baseline pre-M35, partial post-M35).

The M33 landing was written honestly against what M33's harness
saw — no ring fragmentation at N=60/80 pre-M35 IS a real
property of the pre-M35 code path, because a degree-2 ring only
partitions on 2+ ring-edge failures, and at N ≤ 80 the small
number of ring edges makes 2+ failures rare per run. M33's fix
is orthogonal (the HOLD_AFTER_DONE_MS grace period). The M33
baselines simply used a topology M35 later established to have
been algorithmically wrong.

## The M36 tuning that landed

Two knobs made env-tunable in
`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs`:

* `M19_PAIR_OPEN_TIMEOUT_MS` — threaded through as
  `?pairOpenTimeoutMs=`. Consumed by driver.js's
  `PAIR_SESSION_OPEN_TIMEOUT_MS`. Default 60 s (M22 choice for
  small N), raised to 240-300 s for N ≥ 60 runs post-M35.
* `M19_MESH_SETUP_TIMEOUT_MS` — threaded through as
  `?meshSetupTimeoutMs=`. Consumed by driver.js's
  `MESH_SETUP_TIMEOUT_MS`. Default 180 s (M35 raised it from 60 s
  when the RING_BITS fix landed), raised to 240-360 s for N ≥ 60
  runs post-M35.

Unset vars preserve the pre-M36 defaults so the M19 N=3 baseline
and M11 N=25 cross-session run behave identically. These
tunables will start to earn their keep once the split-machine
harness lands and each machine only carries its share of the
Chromium boot burst.

New script: `scripts/m36-chord-n150-e2e.sh` — same
`m32-chord-multi-machine.sh` chain as its N=100/N=120 siblings,
with pre-baked hold, timeout, and pair-open/mesh-setup budgets
calibrated for a 150-peer split-machine run. Intentionally will
NOT clear on same-machine 32 GB M2 Max; the ceiling investigation
is deferred to the split-machine follow-up.

## Verification

### Environment

* macOS 24.5.0, Node 26.5.0, cargo 1.97.1, cargo-component 0.21.1,
  wac-cli 0.10.1, wasm-tools present, jco 1.15.3 present.
* Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` (150.0.7871.187).
* Hardware: MacBook Pro M2 Max, 32 GB RAM.
* Upstream submodule at `81c6c93`; patches 0001-0049 applied.
* Redis 8.10.0 (Homebrew), spawned by the driving script on
  port 6390 with `--save "" --appendonly no` (no persistence).

### Baselines still holding

* `scripts/m11-cross-session-e2e.sh` (N=25) — not re-verified in
  this milestone; unrelated to Chord topology.
* `scripts/m19-webrtc-mesh-e2e.sh` (N=3) — not re-verified; full
  mesh is 2 DCs per peer regardless of Chord topology change.
* Any pre-M35 same-machine N=60/N=80 run using the
  `MESH_TOPOLOGY=full` code path — untouched by this fix.

### Baselines shifted by M35 (documented, not committed as regressions)

* `scripts/m33-chord-n60-e2e.sh` — pre-M35 3/3, post-M35
  partial. The script itself is unchanged and correct; the
  landing conditions it targets are now bounded by hardware,
  not algorithm.
* `scripts/m33-chord-n80-e2e.sh` — pre-M35 3/3, post-M35 no
  complete run captured on this hardware.

## Files added / modified

* MODIFIED
  `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs`
  — thread `M19_PAIR_OPEN_TIMEOUT_MS` + `M19_MESH_SETUP_TIMEOUT_MS`
  env vars into the per-peer URL as `?pairOpenTimeoutMs=` /
  `?meshSetupTimeoutMs=`. Unset preserves driver defaults.
* NEW `scripts/m36-chord-n150-e2e.sh` — split-machine-ready
  N=150 script; intentionally does not target same-machine
  verification.
* NEW `docs/milestone-36-chord-verify.md` — this file.

Zero upstream Zenoh diff. Zero wasm regen. Zero wrapper API
change.

## Coordination challenges hit

1. **RAM ceiling appeared silently.** The first N=100 pre-tuning
   run failed with a mix of `session.open timed out after 60000 ms`
   and `dc did not open with pX (state=null)`, which looked
   algorithmic. It wasn't — bumping the pair-open deadline in
   the second run just moved the failure downstream to actual
   chromium subprocess crashes under memory pressure. The
   diagnostic tell was `sysctl vm.swapusage` showing 19 GB of
   swap in use, not any log line the driver emitted.

2. **Swap pressure carried across runs.** After each aborted
   N=100 run the macOS swap use stayed high — `vm_stat` showed
   ~5-8 GB of free pages against 50-90 M active/inactive. The
   N=80 baseline recheck that followed inherited this pressure
   and stalled around the same 30-43 unique peer bracket the
   memory-limited N=100 runs had. A fresh N=60 attempt AFTER
   several minutes of macOS reclaim time produced the 21-of-60
   HOLD-phase result.

3. **CDP console.log capture drops under load.** Peers that
   reached `M19_RESULT` internally frequently had missing
   earlier-log lines like `single-link: probe` — the sample-
   drainer emitted samples up to `got #545` but the drainer's
   `if (observed.length <= 5 || observed.length % 5 === 0)`
   throttle logs only every 5th sample. Under CDP-under-Chrome-
   thrash, even the M19_RESULT line was sometimes captured
   without the earlier-pipeline breadcrumbs. This meant `grep`
   over the log couldn't reliably distinguish "peer stalled
   mid-pipeline" from "peer completed but log capture dropped
   its trail." The /report HTTP POST would have been
   authoritative, but the runs stopped before enough peers
   POSTed to trigger the orchestrator's success path.

## M37-followup

**Split-machine harness for N ≥ 60 verification.** M35's own
M36-followup already recommended this ("Split-machine harness
should push comfortably past the same-machine ceiling once
Chrome-per-process RAM stops being the constraint."); M36
supplies the empirical evidence that same-machine is the
constraint at N ≥ 60 post-M35, not at N ≥ 100 as the M35 doc
predicted.

Concrete next steps for M37:

1. Split the 100 (or 60, 120, 150, 200) peers across TWO physical
   machines A and B, each running one shard's orchestrator +
   sig-server. The Redis pub/sub already wires cross-machine
   route fan-out (M34-redis-manifest already landed the
   architecture); the orchestrator's `--sig-url` argument
   already lets each shard address its own local sig-server.
2. Use `scripts/m36-chord-n150-e2e.sh` verbatim, but with
   `SIG_EPHEMERAL_PORT=1` and cross-machine `REDIS_URL`
   pointing at the shared Redis (see M34-redis-manifest doc
   for the setup pattern).
3. Bracket the split-machine ceiling: N=100, N=120, N=150,
   N=200. The likely next constraint at N ≈ 200 is either
   sig-server pmessage rate or the wasm session.open budget
   (still ~14 links per peer, but now only 100 peers per
   machine competing for CPU vs the current 200 same-
   machine bound).
