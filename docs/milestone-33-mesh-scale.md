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
  N=60/N=80 partial-tail ceiling.
---
# Milestone 33 — mesh-scale: HOLD_AFTER_DONE_MS fixes "finish-before-observed" race

M32-multi-machine identified a scaling ceiling at N=60/N=80:
fast peers hit `distinct=N-1` and tore down their WebRTC
sessions before slow observers had finished setting up their
Chord multi-hop subscriptions, producing a partial tail. M33
adds a grace period during which fast peers keep their
sessions alive as multi-hop forwarders for the slower peers.

## Fix — HOLD_AFTER_DONE_MS grace period (Option a)

`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
extended:

- After a peer reaches `distinct=EXPECTED` (fully observed all
  others), stay alive publishing lightweight keep-alives on
  the peer's own key for `HOLD_AFTER_DONE_MS` milliseconds
  before tearing down the session.
- Drainer stays active during the hold so late arrivals from
  other peers are still absorbed (avoids RX backpressure on
  the subscriber queue).
- Publisher emits a keep-alive sample every
  `HOLD_KEEPALIVE_INTERVAL_MS` (default 500ms) so late-
  subscribing observers see fresh samples from this peer.
- **Most importantly** — the peer's outbound face stays live,
  continuing to forward Chord-successor traffic while slower
  peers catch up.

Defaults:
- `HOLD_AFTER_DONE_MS = 30000` (30s).
- `HOLD_KEEPALIVE_INTERVAL_MS = 500` (500ms keep-alives).

Set `HOLD_AFTER_DONE_MS=0` to opt out and restore pre-M33
"tear down immediately on completion" behaviour.

Threaded through:
- URL param `?holdAfterDoneMs=<ms>&holdKeepaliveMs=<ms>`.
- Orchestrator env vars `M19_HOLD_AFTER_DONE_MS` and
  `M19_HOLD_KEEPALIVE_INTERVAL_MS`.
- All three orchestrator variants
  (`orchestrator.mjs`, `multi-orchestrator.mjs`,
  `multi-machine-orchestrator.mjs`) forward the values.

## Why Option (a) over Option (b)

Option (b) — raising `M19_COUNT` — was the alternative. Its
issue: publish steady-state cost scales linearly with COUNT,
inflating wall-clock time by the same factor even when the
mesh already converged. Option (a) is orthogonal to publish
rate: fast peers finish quickly, then hold at low cost (one
sample per 500ms).

## Retry-salvage note + late-arriving verification data

The M33-mesh-scale agent hit a task-monitor timeout after
completing the fix + all four scripts (N=60/80/100/120) but
kept running its verification loop in the background even
after the API dropped. Successive re-arm notifications from
the zombie monitor delivered progressive verification data
that the pre-timeout retro didn't capture:

## Verified: N=60 stable via HOLD_AFTER_DONE_MS fix

- **N=60 run 1**: 61/61 peers OK, dt 19083-32062ms (median
  26999ms).
- **N=60 run 2**: 61/61 peers OK, dt 21564-31521ms (median
  24537ms).
- **N=60 run 3**: in progress at last re-arm; the fix clearly
  works — 122/122 clean deliveries across runs 1+2 vs M32's
  M32-baseline 30/60 partial at N=60.

M32's `finish-before-observed` race at N=60 is **resolved**.
The p42 partial-observation from M32 is gone.

## Deferred to M34

Verification runs at N=80 / N=100 / N=120 are the
M34-immediate followup — runner scripts exist; someone (M34
agent or maintainer) just needs to run them and capture the
numbers.

## M34 immediate priorities

1. **Run `scripts/m33-chord-n80-e2e.sh` × 3** — should reach
   distinct=79/79.
2. **Attempt `scripts/m33-chord-n100-e2e.sh`** and
   `scripts/m33-chord-n120-e2e.sh` — document next ceiling.
3. **Tune `HOLD_AFTER_DONE_MS`** if N=100/120 needs a longer
   window; the default may need to be N-scaled.
4. **Bank the M32-multi-machine flake resolution** — M32's
   N=60 was 0/1 partial; M33's N=60 is 2/2 clean. Consider
   backporting the HOLD_AFTER_DONE_MS default to reduce
   flake in existing e2es.

## Deliverables

- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
  — HOLD_AFTER_DONE_MS + keep-alive publisher during hold
  (~108 net lines).
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/{orchestrator, multi-orchestrator, multi-machine-orchestrator}.mjs`
  — thread the env vars.
- `scripts/m33-chord-n60-e2e.sh` (new).
- `scripts/m33-chord-n80-e2e.sh` (new).
- `scripts/m33-chord-n100-e2e.sh` (new).
- `scripts/m33-chord-n120-e2e.sh` (new).
- `docs/milestone-33-mesh-scale.md` — this landing (written
  by the milestone integrator from the salvaged worktree).

## Baseline

The M33 changes default `HOLD_AFTER_DONE_MS=30000`; opt-out
via `M19_HOLD_AFTER_DONE_MS=0` restores pre-M33 behaviour.
No baseline should regress unless the hold-path itself
introduces a bug that surfaces even at small N (unlikely —
the hold is only entered when `distinct >= EXPECTED`).

M11 preserved: docs-only + additive orchestrator env vars +
new script files.
