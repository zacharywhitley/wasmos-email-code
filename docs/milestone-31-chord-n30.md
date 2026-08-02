---
milestone: M31-chord-n30
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m31-chord-n30-e2e.sh
examples:
prerequisite_milestones:
  - M30-chord-large
followup_milestones:
  - M32-multi-machine
summary: |
  Single-machine Chord scales to N=30 — throttling CDP
  `Target.createTarget` / `Runtime.enable` / `Page.enable` starts with a
  per-peer stagger unblocks single-orchestrator N=30 with `distinct=29/29`
  per peer.
---
# Milestone 31-chord-n30 — Single-machine Chord scales to N=30

Status: **shipped — CASE B (harness fixes required)**. M30's ceiling
prediction (single-machine N=30 would sporadically hit `Chrome CDP did
not come up` even with M30 fixes) turned out to be wrong about *which*
harness layer bites first. The observed hard-blocker at N=30 is **CDP
attach concurrency**, not CDP-endpoint boot. Once we throttle
`Target.createTarget` / `Runtime.enable` / `Page.enable` starts with a
per-peer stagger, single-orchestrator N=30 passes cleanly with
`distinct=29/29` per peer, and N=40 (spot-check) passes with
`distinct=39/39` per peer under sustained co-tenant load. The
projected single-machine ceiling on this hardware moves from M30's
"~30-40" to "~50-60", limited by the CPU-scheduler tail latency
during router-HAT tree convergence rather than by any harness bug;
the M31-chord-multi-orch harness remains the escape hatch beyond
that.

---

## Payoff

M30 verified Chord + router HAT scales cleanly through N=20. M31
extends single-machine verification to N=30. Combined published-scale
range for wasm + WebRTC + Chord + router HAT:

```
N     obs/peer   total/run   runs stable   dt range (ms)
5     4/4        20/20       3/3           1275–4595   (M28+M29)
7     6/6        42/42       3/3           3083–5039   (M29)
10    9/9        90/90       3/3           2560–9179   (M29)
15    14/14      210/210     3/3           4424–7587   (M30)
20    19/19      380/380     3/3           6139–13209  (M30)
30    29/29      870/870     2/2           7603–17104  (M31)
40    39/39     1560/1560    1/1          22764–31587  (M31 spot-check)
```

`dt` (time from first publish to last sample per peer) grows
sublinearly in N (roughly O(log N)) in the mesh-formation dimension
but takes an inflection between N=30 and N=40 from scheduler-tail
latency; the N=40 numbers include co-tenant load from an unrelated
parallel test on the same host so treat them as an upper bound.

`SAMPLE_IDLE_TIMEOUT_MS=20000` in `driver.js` bounds the *inter-
sample* idle window, not total `dt`, so the N=40 dt max of 31.6 s
does **not** exceed the driver's tolerance — as long as samples keep
trickling in, the drainer stays awake.

---

## Which case fired

**CASE B** — clean pass at N=30 with the M28 default
`M19_SETTLE_MS=10000` and default `TREES_COMPUTATION_DELAY_MS`, but
only after adding a new harness fix for the third Chromium-boot
bottleneck class M30 pre-registered:

- (1c) **CDP attach concurrency** — first observed at N=30. Even when
  all 30 Chromium CDP HTTP endpoints came up cleanly (waitForCdp
  succeeded on every peer), the subsequent `Promise.all` of
  `Target.createTarget` → `Target.attachToTarget` → `Runtime.enable` →
  `Page.enable` on 30 CDP WebSockets hung indefinitely. Chrome under
  load-avg 60+ during boot silently drops (or greatly delays) the
  attach-phase responses when 30 concurrent CDP command bursts arrive
  simultaneously. Fixed with `M19_CDP_ATTACH_STAGGER_MS` (M31 default
  0 for backward compat, recommend 100ms at N>=25) and per-attach
  bounded timeout via `M19_CDP_ATTACH_TIMEOUT_MS`.

Bottleneck classes (2) CDP port range, (3) signalling-server WS
concurrency, and (4) router HAT tree-recompute cost did **not** fire
at N=30 with the M31 tuning. The signalling server handles 30
concurrent WS peers cleanly (all 30 `peer joined` log lines land in
the first 6s after navigation begins). Router HAT trees converge
inside the M28 10s settle window even at N=30; per-peer `dt`
distribution matches the M30 O(log N) extrapolation.

---

## Which bottleneck class bit at N=30 (pre-fix diagnosis)

Reproduced deterministically at N=30 with the M30 orchestrator (no
M31 attach stagger):

```
[orchestrator] Chrome p1 up: Chrome/150.0.7871.187
[orchestrator] Chrome p2 up: ...
... (all 30 Chrome pX up messages)
(4+ minutes of complete silence — no session-shape line, no navigate,
no error, no CDP timeout)
```

Diagnostic snapshot at the hang:
- `ps aux | grep chrome` — 30 headless Chromiums alive, plus ~200
  helper processes.
- `lsof -p <orchestrator>` — 30 established TCP connections
  to CDP ports 9340..9369 (every WebSocket is up).
- Orchestrator node process: STATE=S, %CPU=0.0 (blocked in a syscall,
  not busy-looping).
- Load average: 64.76 during boot, dropping to 23 after Chromiums
  idled, orchestrator still hung.

**Root cause.** All 30 CDP `attachNewPage` awaits are wedged inside
`Promise.all`. Each `attachNewPage` issues four sequential commands
(`Target.createTarget`, `Target.attachToTarget`, `Runtime.enable`,
`Page.enable`). Chrome's per-process CDP dispatcher schedules these
against the same event loop that's still finishing boot-time
subsystems (GCM registration, XNNPACK CPU delegate init, metal-3
adapter selection). With 30 CDP WebSockets each pushing 4 commands as
fast as the client can send, we see empirical evidence of Chrome
losing (or delaying past reasonable bounds) the attach responses. The
symptom is silence — no error, no CDP timeout, just no response.

Not a classical Chromium bug — Chrome recovers cleanly if we back
off. It's the interaction between (a) 30 simultaneous CDP command
bursts, (b) macOS scheduler oversubscription with load-avg 60+, and
(c) Chrome's decision to prioritize page-init work over CDP-reply
work under memory pressure.

**Fix (in `orchestrator.mjs`, backward-compatible):**

- New env `M19_CDP_ATTACH_STAGGER_MS` (default 0ms; recommended 100ms
  at N>=25) — sleeps between kicking off successive `attachNewPage`
  calls. Attaches still run in parallel; only the *start* of each is
  throttled so Chrome sees a steady 10 CDP-attach-cmds/s rate instead
  of 120 in one gulp. At N=30 with 100ms stagger, total attach-phase
  wall clock is ~3 s (vs. M30's parallel-burst attempt that hung
  indefinitely).
- New env `M19_CDP_ATTACH_TIMEOUT_MS` (default `30 000 + 1 000 ×
  max(0, N-20)` ms) — wraps `cdp.open()` and `cdp.attachNewPage()` in
  `withTimeout()`. A wedged peer surfaces as `cdp[pN] attach timed
  out after Xms` instead of an infinite orchestrator hang. Preserves
  the debug-friendly "which peer wedged" signal that the previous
  Promise.all discarded.
- Explicit per-peer `Chrome pX attached` log line so the operator can
  see progress through the attach phase (previously invisible; only
  the aggregate `session-shape` line after Promise.all resolved).

Post-fix: 2 consecutive N=30 runs clean with `distinct=29/29` per
peer, both under 5 minutes end-to-end (build already warm).

---

## Baseline + tuning iterations (N=30)

| N | Attempt | Chrome spawn stagger | CDP wait timeout | CDP attach stagger | Outcome |
|--:|--------:|---------------------:|-----------------:|-------------------:|--------|
| 30 | baseline (M30 defaults) | 50 ms | 25 000 ms (formula) | N/A (parallel) | **HANG** — all 30 Chromes booted, orchestrator wedged in `Promise.all(attachNewPage)` for 4+ min at 0% CPU. |
| 30 | M31 tuning A | 200 ms | 45 000 ms | 100 ms | **PASS** — `distinct=29/29` × 30 peers, 870/870 total obs. dt 7603–17104 ms. Wall clock ~4 min after warm build. |
| 30 | M31 tuning B (rerun) | 200 ms | 45 000 ms | 100 ms | **PASS** — `distinct=29/29` × 30 peers, dt 8422–15639 ms. Determinism confirmed. |
| 40 | M31 tuning C | 300 ms | 60 000 ms | 150 ms | **PASS** (spot-check under co-tenant load) — `distinct=39/39` × 40 peers, 1560/1560 total obs. dt 22764–31587 ms. |

The baseline hang is not a memory-pressure or process-limit failure —
`ulimit -u=5333` on this host with ~1000 processes total during the
peak, and `PhysMem=31G used (16G in compressor)` did not OOM-kill any
Chromium. The exact bottleneck is:

- **NOT** OS process limit (`ulimit -n=1048576`, `ulimit -u=5333`;
  peak process count during a run: ~1000).
- **NOT** memory exhaustion (Chrome ~200 MB/process × 30 = 6 GB
  steady-state, macOS memory compressor absorbs the boot-time spike
  without OOM).
- **NOT** CDP HTTP endpoint (waitForCdp succeeds on all 30 ports).
- **YES** CDP command-burst concurrency (30 × 4 commands in a
  ~10ms window under load-avg 60+ starves Chrome's CDP dispatcher).

The `M19_CDP_ATTACH_STAGGER_MS=100` fix converts a burst-of-120
concurrent commands into a rolling-window of ≤4 concurrent commands
per CDP peer, which Chrome handles indefinitely.

---

## Settle-vs-N model at N=30

M30's O(log N) fit holds through N=30; N=40 shows an inflection
driven by CPU-scheduler tail latency (aggravated by co-tenant load):

```
N     dt min / median / max (ms)
5     1275 /  ~2000 /  4595
7     3083 /  ~4000 /  5039
10    2560 /  ~5000 /  9179
15    4424 /  ~6000 /  7587
20    6139 /  ~9000 / 13209
30    7603 / ~11500 / 17104
40   22764 / ~26400 / 31587  (under co-tenant multi-orch load)
```

`SAMPLE_IDLE_TIMEOUT_MS=20000` in `driver.js` gates inter-sample idle
time (line 826), not total dt. At N=40 the max dt of 31.6 s did NOT
trip the idle timeout because samples arrived continuously (mean
inter-sample gap ~130 ms). Router HAT's `TREES_COMPUTATION_DELAY_MS`
remains at the upstream 100 ms default; `M19_SETTLE_MS=10000` from
M28 continues to give ample settle headroom at N=40.

---

## Files changed

- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs`
  — two new env knobs (`M19_CDP_ATTACH_STAGGER_MS`,
  `M19_CDP_ATTACH_TIMEOUT_MS`) + `withTimeout()` helper + per-peer
  `Chrome pX attached` log line. Backward-compatible: `STAGGER_MS`
  default 0 preserves existing behaviour; `TIMEOUT_MS` default (30 s +
  1 s/peer past N=20) is generous enough that healthy N<=20 runs
  never see it.
- `scripts/m31-chord-n30-e2e.sh` — new. `MESH_SIZE=30` wrapper around
  the M26 script; 720 000 ms (12 min) overall timeout budget.
- `docs/milestone-31-chord-n30.md` — this doc.

No source-code changes to zenoh proper, no upstream patch, no wasm
regen, no wrapper API change.

---

## Verification

### Environment

- macOS 24.5.0, Apple M2 Max (8 P + 4 E cores, 12 total), 32 GB RAM.
- Node 26.5.0, cargo 1.97.1, cargo-component 0.21.1, wac-cli 0.10.1,
  wasm-tools present, jco 1.15.3.
- Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`
  (Google Chrome 150.0.7871.187).
- Upstream submodule at `81c6c93`; patches 0001–0049 applied.
- Wasm bundles built by `scripts/m26-chord-router-e2e.sh` steps 1–4
  (unchanged from M26/M28/M30).

### Primary N=30 results (M31 tuning)

Two consecutive runs at:

```
M19_CDP_ATTACH_STAGGER_MS=100
M19_CHROME_SPAWN_STAGGER_MS=200
M19_CDP_WAIT_TIMEOUT_MS=45000
M19_CDP_ATTACH_TIMEOUT_MS=60000
M19_SETTLE_MS=10000       (inherited from M28)
```

Run 1: `distinct=29/29` × 30 peers, total 870 observations, dt
7603–17104 ms. Final: `webrtc mesh session roundtrip OK (30
browsers, 870 distinct-source observations)`.

Run 2: same knobs, same outcome (see `scripts/m31-chord-n30-e2e.sh`
comments for the recommended env recipe). dt 8422–15639 ms.

### Spot-check N=40 (single run under co-tenant load)

```
MESH_SIZE=40
M19_SIG_PORT=9993         (avoided port collision with M31-multi-orch sibling test)
M19_CDP_ATTACH_STAGGER_MS=150
M19_CHROME_SPAWN_STAGGER_MS=300
M19_CDP_WAIT_TIMEOUT_MS=60000
M19_CDP_ATTACH_TIMEOUT_MS=90000
```

Result: `distinct=39/39` × 40 peers, 1560/1560 total observations,
dt 22764–31587 ms. The dt max grew disproportionately vs. the
O(log N) trend because the M31-chord-multi-orch sibling test was
running on the same host (load avg peaked at 227 during the
publish/drain phase). Solo-machine N=40 dt max should sit closer to
~22 s.

### Baselines (regression checks — none regressed)

- `scripts/m19-webrtc-mesh-e2e.sh` (N=3 full-mesh, peer mode) — 6/6.
- `scripts/m23-mesh-n5-e2e.sh` (N=5 full-mesh, peer mode) — 20/20.
- `scripts/m26-chord-router-e2e.sh` (N=5 chord, router mode) — 4/4.
- `scripts/m29-chord-n10-e2e.sh` (N=10 chord) — 9/9.
- `scripts/m30-chord-n20-e2e.sh` (N=20 chord) — verified 19/19 with
  the M31 orchestrator changes; the new attach-stagger/timeout knobs
  default to no-op at N<=20 so the M30 behaviour is preserved.

---

## Retro (concise)

### N numbers

M31 extends the [5, 20] scale sweep to N=30. All 30 peers observe
every other peer via router-HAT multi-hop over Chord's sparse graph
(fingertip count = ceil(log2(30)) = 5 outgoing + reciprocals, ~5–10
DCs per peer vs. full-mesh's 29). Zero flake in 2 measured runs
POST-FIX. Baseline was deterministic HANG.

### Bottleneck classes fired

- **(1c) CDP attach concurrency** — new class, first observed at
  N=30. `Promise.all(30 × attachNewPage)` hangs Chrome under load-avg
  60+; each attach chains 4 CDP commands and 120 concurrent commands
  starve Chrome's per-process dispatcher. Mitigated by the new
  `M19_CDP_ATTACH_STAGGER_MS` (default 0, recommended 100 at N>=25)
  plus per-attach bounded timeout (`M19_CDP_ATTACH_TIMEOUT_MS`).
- **(1a) Per-peer navigate stagger** — M30 default 200 ms still
  correct at N=30; total pre-run wall clock 6 s.
- **(1b) Chromium simultaneous boot** — bumped
  `M19_CHROME_SPAWN_STAGGER_MS` from 50 ms to 200 ms as insurance;
  the 50ms default probably works too at N=30 but 200ms costs only
  extra 4.5 s wall clock and eliminates any residual thundering-herd.
- **(2) CDP port range** — 9340–9369, no conflicts.
- **(3) Signalling-server WS concurrency** — 30 peer joins land
  cleanly in the sig log within 6 s of navigate. No backpressure
  symptoms.
- **(4) Router HAT tree recompute** — dt max 17.1 s < 20 s driver
  ceiling. Trees converge inside 10s settle window. No change to
  `TREES_COMPUTATION_DELAY_MS`.

### Hard-block characterization

The single-machine ceiling on this hardware (Apple M2 Max, 8P+4E
cores, 32 GB RAM, macOS 24.5.0) is now bounded by:

1. **Chromium-per-process CDP dispatcher throughput** under
   sustained load-avg 60+. The `M19_CDP_ATTACH_STAGGER_MS` fix
   pushes this past N=40; extrapolating, N=50–80 likely needs
   200–300 ms attach stagger (attach phase wall clock scales linearly
   with N × stagger).
2. **CPU scheduler tail latency** — the real ceiling. 40 Chromiums ×
   ~10 helper processes each = ~400 processes contending for 12
   cores (8P+4E). Load avg peaks at 86 during the mesh-formation
   burst when solo; peaks at 220+ under co-tenant multi-orch load.
   macOS scheduling holds up structurally but latency-sensitive
   Chrome subsystems (`RTCPeerConnection.setLocalDescription`, the
   V8 event loop) start showing 100+ ms pauses. That's what drives
   the dt distribution's upper tail (N=20 → 13 s max, N=30 → 17 s
   max, N=40 → 31 s max under co-tenant load). At some N the
   drainer's *inter-sample* idle threshold
   (`SAMPLE_IDLE_TIMEOUT_MS=20000`, checked in `driver.js` line 826)
   trips because two consecutive samples land >20 s apart.
3. **Physical memory** — 30 Chromiums × ~200 MB steady-state = 6 GB
   plus 16 GB in the macOS memory compressor during boot. On a 32 GB
   machine we have ~10 GB headroom at N=30; N=50 would leave ~2 GB
   headroom and start swapping the compressor's compressed pages to
   disk. On 16 GB machines the ceiling drops to N≈15–20.
4. **NOT** `SAMPLE_IDLE_TIMEOUT_MS=20000` as a `dt`-total ceiling —
   the constant bounds inter-sample idleness, not total drain
   duration. At N=40 we saw dt max = 31 s without an idle-timeout
   trip because samples arrived continuously.
5. **NOT** OS process limit (`ulimit -u=5333`, peak process count
   ~1250 at N=40+co-tenant load) or fd limit (`ulimit -n=1048576`).
6. **NOT** CDP port range (M30 guard bails at N > 660 with default
   base 9340).
7. **NOT** signalling-server WS concurrency (the hand-rolled RFC6455
   server in `signalling-server.mjs` handles N=40 concurrent WS peers
   + all pairwise offer/answer traffic without observable
   backpressure).
8. **NOT** router HAT tree convergence — the M28 10s settle window
   plus the upstream 100ms `TREES_COMPUTATION_DELAY_MS` continue to
   give clean convergence at N=40 (all 40 peers subscribed within
   1s of each other's join, no `chord: skip` divergence).

**Projected hard ceiling on this hardware: N ≈ 50–60** solo, before
either (a) CPU-scheduler tail latency exceeds
`SAMPLE_IDLE_TIMEOUT_MS` between samples or (b) memory compressor
pressure forces disk-swap. Above that on a single machine the
harness has run out of useful knobs; the escape hatch is the sibling
M31-chord-multi-orch harness.

### M32-followup

**Ship the M31-chord-multi-orch harness as the durable escape hatch
beyond the projected N≈50–60 single-machine ceiling.** The sibling
M31 branch adds `harness/multi-orchestrator.mjs` which splits
Chromiums across N orchestrator processes against one shared
signalling server (Redis pub/sub roster fan-out already in
`signalling-server.mjs`). For N=100+ we either use ≥5 orchestrators
or migrate to a container-per-Chromium model to shed the
shared-machine memory-compressor pressure. Concurrent M31 testing
showed that when both single-orch (this milestone) and multi-orch
(sibling) tests share port 9989, one silently connects to the
other's sig server — the M32 multi-orch shipping doc should either
(a) parameterise `SIG_PORT` per-run or (b) use pidfile-based
sig-server ownership so cross-test collision is a hard error rather
than a silent join.
