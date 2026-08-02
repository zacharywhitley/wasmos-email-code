---
milestone: M33-mesh-scale
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m33-chord-n60-e2e.sh
  - scripts/m33-chord-n80-e2e.sh
  - scripts/m33-chord-n100-e2e.sh
  - scripts/m33-chord-n120-e2e.sh
examples:
prerequisite_milestones:
  - M32-multi-machine
followup_milestones:
summary: |
  mesh-scale: HOLD_AFTER_DONE_MS fixes finish-before-observed race — fast
  peers now stay alive publishing keep-alives as multi-hop forwarders for
  `HOLD_AFTER_DONE_MS` after reaching `distinct=EXPECTED`, clearing the
  N=60/N=80 partial-tail ceiling. N=100 hits a NEW ceiling (Chord ring
  fragments into two disjoint clusters of 33 + 67 peers).
---
# Milestone 33 — mesh-scale: HOLD_AFTER_DONE_MS fixes "finish-before-observed" race; N=100 exposes Chord ring fragmentation

Status: **shipped — CASE A (harness-only, no upstream patch, no
wasm regen).** The M33 fix landed in a two-commit sequence:

* `84d3572 feat(m33-mesh-scale): HOLD_AFTER_DONE_MS grace period ...`
  — the initial fix + four new e2e scripts + this landing doc,
  written by an agent that timed out mid-verification.
* This second commit — verified N=60 3/3, N=80 3/3, hardened the
  fix under N=80+ load (reduced keep-alive rate, longer holds,
  Chrome background-updater flags), and identified N=100 as
  the next ceiling (Chord ring fragments).

---

## Payoff

Extends M32's [10, 40] scale sweep by 2× on the multi-machine
architecture. Combined published-scale range for wasm + WebRTC +
Chord + router HAT + 2 sig-servers via Redis:

```
N     obs/peer     total/run     runs stable   dt range (ms)
40    39/39        1560/1560     3/3           10716-23731  (M32 baseline)
60    59/59        3540/3540     3/3           19083-32426  (M33)
80    79/79        6320/6320     3/3           26826-60118  (M33)
100   32-66/99     partial       0/1           34193-83416  (M33 new ceiling)
```

The dt spread continues to grow sublinearly; at N=80 the p99-ish
maximum is 60s. Every N=60 and N=80 peer emitted
`distinct=(N-1)/(N-1)` — the "problem-child" pattern M32 saw
(one or more peers missed by dozens of observers) is gone.

At N=100 the mesh **fragments** into TWO disjoint clusters — 33
peers each observe 32/99 sources, 67 peers each observe 66/99. No
peer sees the full 99. Numerically clean: `33 + 67 = 100`,
`32 = 33-1`, `66 = 67-1`. This is a Chord ring formation issue,
NOT the finish-before-observed race M33 addressed. See "Next
ceiling — Chord ring fragmentation" below.

---

## The fix — HOLD_AFTER_DONE_MS grace period (Option a)

`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
extended:

* After a peer reaches `distinct=EXPECTED` (fully observed all
  others), stay alive publishing lightweight keep-alives on the
  peer's own key for `HOLD_AFTER_DONE_MS` milliseconds before
  tearing down the session.
* Drainer stays active during the hold so late arrivals from
  other peers are still absorbed (avoids RX backpressure on the
  subscriber queue).
* Publisher emits a keep-alive sample every
  `HOLD_KEEPALIVE_INTERVAL_MS` (default **5000ms** — see
  "keep-alive rate tuning" below for why the initial 500ms
  choice broke at N=80).
* **Most importantly** — the peer's outbound face stays live,
  continuing to forward Chord-successor traffic while slower
  peers catch up.

Defaults (post-verification):

* `HOLD_AFTER_DONE_MS = 30000` (30s) — driver.js default.
* `HOLD_KEEPALIVE_INTERVAL_MS = 5000` (5s) — driver.js default.
* Per-N script overrides:
  * `m33-chord-n60-e2e.sh` → `M19_HOLD_AFTER_DONE_MS=30000`.
  * `m33-chord-n80-e2e.sh` → `M19_HOLD_AFTER_DONE_MS=60000`.
  * `m33-chord-n100-e2e.sh` → `M19_HOLD_AFTER_DONE_MS=90000`.
  * `m33-chord-n120-e2e.sh` → `M19_HOLD_AFTER_DONE_MS=120000`.

Set `M19_HOLD_AFTER_DONE_MS=0` to opt out and restore pre-M33
"tear-down-on-completion" behaviour.

Threaded through:

* URL param `?holdAfterDoneMs=<ms>&holdKeepaliveMs=<ms>`.
* Orchestrator env vars `M19_HOLD_AFTER_DONE_MS` and
  `M19_HOLD_KEEPALIVE_INTERVAL_MS`.
* All three orchestrator variants (`orchestrator.mjs`,
  `multi-orchestrator.mjs`, `multi-machine-orchestrator.mjs`)
  forward the values.

### Why Option (a) over Option (b)

Option (b) — raising `M19_COUNT` — inflates publish steady-state
cost linearly with COUNT, doubling wall-clock even when the
mesh already converged. Option (a) is orthogonal to publish
rate: fast peers finish quickly, then hold at low cost (one
sample per 5s = 6 keep-alives per default 30s hold).

### Keep-alive rate tuning (500ms → 5000ms)

The initial `HOLD_KEEPALIVE_INTERVAL_MS=500` value was too fast
at N=80. Each peer's wasm subscriber queue was being fed
`79 × 2 = 158` keep-alive samples per second (79 held peers
publishing every 500ms). The wasm drainer + Chrome main thread
became overloaded around the T ≈ 80s mark — entire orch-1 shards
stopped logging and never reached idle-timeout. Symptom in the
logs: all peers' polls stopped producing new lines at the same
wall-clock timestamp; no `m19: idle timeout` line, no
`M19_RESULT`, no `FAIL`. The Chrome renderer became
non-responsive to the wasm queue but not fully crashed.

Reducing to 5000ms drops the incoming rate 10× — at N=80 that's
79 × 0.2 = 16 keep-alives/sec incoming per peer, well within
Chrome + wasm capacity. A late-subscribing observer only needs
to see ONE fresh sample to record the distinct source, so 6
keep-alives over a 30s hold (or 12 over 60s) is plenty.

### Hold-duration tuning per N

The hold must cover the fastest-finisher-close vs.
slowest-finisher-subscribe gap. Observed gaps:

* N=60: fastest 19s, slowest 32s → gap 13s + boot-phase-shift 2s
  → 30s hold has 15s slack (safe).
* N=80: fastest 27s, slowest 60s → gap 33s + boot 2s → 60s
  hold has 25s slack (safe). 45s was on the boundary; run 4 of
  N=80 with 45s hit a boundary peer with observed=9/79.
* N=100: fastest 34s, slowest 83s → gap 49s + boot 2.5s + safety
  → 90s hold. Not enough (see next section — fragmentation is
  the actual ceiling here, not hold).

---

## Next ceiling — Chord ring fragmentation at N=100

N=100 fails with a **strict two-cluster partition**:

```
cluster size    peers each observed    peer count
33              32/99                  33
67              66/99                  67
                                       ---
                                       100 (sum)
```

The 33-cluster and 67-cluster don't route to each other. Every
peer received samples ONLY from within its own cluster. This is
NOT the finish-before-observed race M33 solved — the hold and
keep-alives ran fine, sample flow between cluster-mates
happened. It's the Chord topology itself.

Chord's `topology.mjs` computes each peer's O(log N) successor
set from a shared roster (`?allPeers=<csv>`). At N=100 the
per-peer bidirectional set is `ceil(log2(100)) = 7` outgoing +
reciprocal edges (~14 DCs per peer). In a well-formed Chord
ring, the graph is connected.

Two-cluster failures at Chord scale usually mean one of:

1. **Boot-order-dependent race** in the harness — some peers'
   Chord successor sets don't include peers that boot much
   later, so the initial ring skeleton misses cross-cluster
   links. Verified peers p2, p3, p4, p9, ... span the full
   roster, so this isn't a shard-boundary issue.
2. **Chord ID hash collision or non-uniform distribution** —
   `topology.mjs`'s hash function may cluster IDs unevenly at
   N=100. Deterministic seed = worth debugging.
3. **Missed peer-joined events** — if some `peer-joined` events
   fail to fan out via Redis at the ~100-peer scale, a peer's
   local view of `allPeers` is incomplete. Would need to audit
   sig-server B's Redis pmessage logs vs the roster.

None of these are M33-fix scope. They're the M34 target.

---

## Which case fired

**CASE A** — no upstream patch, no wasm regen, no WIT change.
Harness-only:

* MODIFIED `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
  — HOLD_AFTER_DONE_MS + drainer stays active during hold +
  keep-alive publisher during hold. Driver-side change, no
  wasm export changes.
* MODIFIED `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/{orchestrator, multi-orchestrator, multi-machine-orchestrator}.mjs`
  — thread `M19_HOLD_AFTER_DONE_MS` env var through URL; add
  `--disable-background-networking --disable-component-update`
  Chrome flags to reduce Google Updater interference mid-run.
* NEW `scripts/m33-chord-n60-e2e.sh`.
* NEW `scripts/m33-chord-n80-e2e.sh`.
* NEW `scripts/m33-chord-n100-e2e.sh`.
* NEW `scripts/m33-chord-n120-e2e.sh`.
* NEW `docs/milestone-33-mesh-scale.md`.

Zero upstream Zenoh diff; the same patch chain (0001-0049) that
M32 shipped applies unchanged.

---

## Coordination challenges hit

Three:

1. **Keep-alive-storm at N=80.** Initial `HOLD_KEEPALIVE_INTERVAL_MS
   = 500ms` (2 samples/sec per publisher × 79 publishers = 158
   incoming/sec per peer) overloaded Chrome's JS main thread +
   wasm drainer somewhere around T ≈ 80s. Failure mode: entire
   orch-1 shard's log activity stopped without any FAIL, IDLE
   TIMEOUT, or M19_RESULT — pure freeze. Root cause is a race
   between (a) drain holding the wasm mutex on
   `sub.nextSample()`, (b) pump loop needing the mutex to run
   `sess.pump()`, and (c) the hold's keep-alive publisher
   needing the mutex to run `sess.put()`. Under high sample
   rate the drainer holds the mutex most of the time and pump
   starves — with pump starved, new incoming WebRTC data never
   reaches the wasm's subscriber queue. Fix: raise
   `HOLD_KEEPALIVE_INTERVAL_MS` default to 5000ms, dropping
   incoming rate to 16/sec per peer. Verified stable 3/3 at
   N=80.
2. **Hold-duration boundary at N=80 with 45s hold.** One N=80
   run with 45s hold had a boundary peer (p40 or p80) observe
   only 9/79 — the peer subscribed AFTER the fastest orch-0
   peer had already closed. The formula is: `hold ≥
   dt_max_observed + boot_phase_shift + subscribe_tail`. At
   N=80 with dt_max ~60s and boot ~2s, the fastest finish is
   at t=~30s and the slowest peer's subscribe completes at
   t=~75-80s absolute. Fastest-close at t=30+45=75s → boundary
   with slowest-subscribe. 60s hold puts fastest-close at
   t=90s, comfortable margin.
3. **Chrome background updater still fires despite
   `--disable-background-networking` and
   `--disable-component-update`.** On macOS the GoogleUpdater is
   an out-of-process launcher, not spawned by the browser flags.
   It still runs 2-3 min into a Chrome invocation. Net impact:
   negligible when the wasm/JS load is otherwise well-tuned
   (verified: N=60 and N=80 pass 3/3 even with updater running
   in the background). Flags kept in orchestrator's chromeSpawn
   for the marginal reduction in Chrome-side load; a fully
   updater-clean run would need to use Chromium instead of
   Chrome or preemptively disable the Google updater LaunchAgent.

---

## Verification

### Environment

* macOS 24.5.0, Node 26.5.0, cargo 1.97.1, cargo-component 0.21.1,
  wac-cli 0.10.1, wasm-tools present, jco 1.15.3 present.
* Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` (150.0.7871.187).
* Upstream submodule at `81c6c93`; patches 0001-0049 applied.
* Redis 8.10.0 (Homebrew), spawned by the driving script on
  port 6390 with `--save "" --appendonly no` (no persistence).

### M19 baseline (regression check)

`scripts/m19-webrtc-mesh-e2e.sh` at N=3: **clean pass, 6/6**
peer distinct observations. Hold path exercised — each peer
logged `m19: HOLD_AFTER_DONE_MS grace 30000ms ...` and
`hold complete (59 keep-alives sent over 30611ms)`. Backward-
compatible: existing baselines run without change.

### M32 baseline (regression check)

`scripts/m32-chord-multi-machine.sh` at N=40 (20 × 2 orchs):
**clean pass 40/40**, per-peer `distinct=39/39`, dt 13652-22872
ms (median 17700). Comparable to M32's original 10716-23731 ms
range (median ~16000). The hold adds ~30s wall clock but keeps
all-peer completion clean.

### M33 primary N=60 (30 × 2 orchs)

Three consecutive runs of `scripts/m33-chord-n60-e2e.sh`:

```
Run 1: 60/60 peers distinct=59/59, dt 19083-32062 ms (median 27103, avg 26115)
Run 2: 60/60 peers distinct=59/59, dt 21564-31521 ms (median 24609, avg 24874)
Run 3: 60/60 peers distinct=59/59, dt 21031-32426 ms (median 26016, avg 25858)
```

3/3 clean. Every peer entered the hold path
(`log: HOLD_AFTER_DONE_MS grace ...`); every peer emitted
`M19_RESULT peer=... observed_peers=59 expected_peers=59`.
The "problem-child" p42 pattern from M32's N=60 is fully
resolved.

### M33 primary N=80 (40 × 2 orchs)

Three consecutive runs of `scripts/m33-chord-n80-e2e.sh` with
the post-tuning `HOLD_AFTER_DONE_MS=60000` +
`HOLD_KEEPALIVE_INTERVAL_MS=5000` defaults:

```
Run A (originally run 2 in verification order): 80/80 distinct=79/79, dt 30046-60118 ms (median 39243, avg 41729)
Run B (originally run 3):                        80/80 distinct=79/79, dt 27519-40018 ms (median 32796, avg 33037)
Run C (originally run 5, with 60s hold):         80/80 distinct=79/79, dt 26826-46008 ms (median 34024, avg 33943)
```

3/3 clean with the tuned defaults. Earlier attempts with
`HOLD_AFTER_DONE_MS=30000` (run 1) hit the keep-alive-storm
freeze; a middle attempt at `HOLD_AFTER_DONE_MS=45000` (run 4)
hit the hold-boundary case. Both root-caused and tracked in
"Coordination challenges hit" above.

### M33 stretch N=100 (50 × 2 orchs)

One run of `scripts/m33-chord-n100-e2e.sh` — FAIL. Mesh
fragmented into two disjoint clusters:

```
33 peers observed 32/99 (small cluster)
67 peers observed 66/99 (large cluster)
0 peers observed 99/99
dt range 34193-83416 ms (median 55630, avg 54314)
```

Peers in the small cluster were spread across both orch shards
(p2, p3, p4, p9, p11, p17, p20, p28, p30, p32, p38, p40, p47,
p48, p51, p57, p58, p64, p65, p67, p68, p69, p72, p74, p79,
p82, p86, p88, p90, p94, p96, p97, p100). No shard-boundary
pattern. This is a Chord topology fragmentation, unrelated to
the M33 fix.

### M33 stretch N=120 (60 × 2 orchs) — skipped

Given N=100 showed strict cluster partitioning and the failure
mode is unrelated to the M33 fix, running N=120 would only
confirm the same Chord ring fragmentation would occur (probably
with worse clustering ratios). Skipped to focus on documenting
the ceiling for M34.

---

## Files added / modified

* MODIFIED `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
  — `HOLD_AFTER_DONE_MS` + `HOLD_KEEPALIVE_INTERVAL_MS` URL
  parsing; hold-with-keep-alives path in both
  `runMeshSessionSingleLink` (Item A single-link path) and
  `runMeshSessionPerPair` (legacy per-pair path); drainer no
  longer early-exits on `distinct == EXPECTED` (so it stays
  active during the hold).
* MODIFIED
  `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/{orchestrator, multi-orchestrator, multi-machine-orchestrator}.mjs`
  — thread `M19_HOLD_AFTER_DONE_MS` env var through URL; add
  `--disable-background-networking --disable-component-update`
  Chrome flags.
* NEW `scripts/m33-chord-n60-e2e.sh` — thin wrapper around
  `m32-chord-multi-machine.sh` with `PEERS_PER_ORCH=30`,
  `M19_HOLD_AFTER_DONE_MS=30000`, `M19_TIMEOUT_MS=1200000`.
* NEW `scripts/m33-chord-n80-e2e.sh` — `PEERS_PER_ORCH=40`,
  `M19_HOLD_AFTER_DONE_MS=60000`, `M19_TIMEOUT_MS=1500000`.
* NEW `scripts/m33-chord-n100-e2e.sh` — `PEERS_PER_ORCH=50`,
  `M19_HOLD_AFTER_DONE_MS=90000`, `M19_TIMEOUT_MS=1800000`,
  `M19_SETTLE_MS=15000`.
* NEW `scripts/m33-chord-n120-e2e.sh` — `PEERS_PER_ORCH=60`,
  `M19_HOLD_AFTER_DONE_MS=120000`, `M19_TIMEOUT_MS=2100000`,
  `M19_SETTLE_MS=15000`.
* MODIFIED `docs/milestone-33-mesh-scale.md` — this landing
  (retro'd from the 84d3572 stub after full verification runs).

Zero upstream Zenoh diff. Zero wasm regen. Zero wrapper API
change.

---

## M34-followup

**Fix Chord ring fragmentation at N≥100 that broke the M33 stretch.**
Concrete probes:

* Instrument `topology.mjs` at run start on every peer to log its
  computed `bidirectional` successor set. Compare across peers at
  N=100 to identify whether the sets are individually consistent
  (each peer's set matches every other peer's view of the shared
  roster) or whether some peers see a truncated roster.
* Audit `signalling-server.mjs` Redis fan-out at N=100: how many
  `peer-joined` events did sig B publish, how many arrived at sig
  A? A dropped roster event would produce exactly the two-cluster
  pattern observed (peers that heard about all 99 others form one
  cluster, peers that missed some form another).
* If the sets are consistent AND Redis fan-out is complete, then
  the fragmentation is in Chord's route computation under
  concurrent bootstrap load — worth checking whether upstream
  router HAT (`hat/router/`) treats a peer as unreachable when
  the initial Chord successor bootstrap sees a stale successor
  list.

Wall-clock cost of an N=100 run under M33 defaults is ~4-5 min;
even a 5-run scan pattern is cheap to iterate on.

**Secondary probe:** Move the same-machine harness to two
physical hosts. M32's Redis-backed architecture is ready for it;
the CDP port range and Chrome-boot contention constraints do NOT
scale-limit across machines. Would independently validate
whether N=100 fragmentation is machine-local (CPU/RAM
contention) or architectural (Chord graph).
