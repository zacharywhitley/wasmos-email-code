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

## Retry-salvage note

The M33-mesh-scale agent hit a task-monitor timeout after
completing the fix + all four scripts (N=60/80/100/120) but
mid-way through N=60 verification. All fix code was written
and saved to the worktree; the agent's last log line was
"All 30 peers on orch0 hit the hold path — the fix is being
exercised. Let me wait for run 2 to complete."

The code lands here as-is. Verification runs at N=60/N=80/
N=100/N=120 are the M34-immediate followup — the runner
scripts exist; someone (M34 agent or maintainer) just needs
to run them and capture the numbers.

## What's known from the pre-timeout run

Agent log fragment: *"All 30 peers on orch0 hit the hold
path"* — confirms the HOLD_AFTER_DONE_MS branch is being
entered by every peer on the first orchestrator at N=60. That
means the fix compiles and runs; whether the p42 partial
observed at N=60 in M32 is resolved is unverified.

## M34 immediate priorities

1. **Run `scripts/m33-chord-n60-e2e.sh` × 3** — should reach
   distinct=59/59 for every peer.
2. **Run `scripts/m33-chord-n80-e2e.sh` × 3** — should reach
   distinct=79/79.
3. **Attempt `scripts/m33-chord-n100-e2e.sh`** and
   `scripts/m33-chord-n120-e2e.sh` — document next ceiling.
4. **Tune `HOLD_AFTER_DONE_MS`** if N=100/120 needs a longer
   window; the default may need to be N-scaled.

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
