---
milestone: M34-mesh-verify
date: 2026-08-01
topic: mesh
status: superseded
patches:
scripts:
examples:
prerequisite_milestones:
  - M33-mesh-scale
followup_milestones:
summary: |
  M34 verification was scoped to complete N=80/N=100/N=120 runs
  under the M33 HOLD_AFTER_DONE_MS fix. Two agent attempts hit
  timeouts before starting mesh runs. Meanwhile, an M33-mesh-scale
  zombie-monitor from the earlier timed-out agent kept running
  verification in the background and eventually committed the
  completed retro at `b1b47eb` — landing verified N=60/N=80
  numbers plus a new N=100 Chord-ring-fragmentation ceiling
  finding. This M34 doc reduces to a pointer at the true source
  of truth.
---
# Milestone 34 — mesh-verify: superseded by M33 zombie-monitor completion

## Status — SUPERSEDED

M34-mesh-verify was scoped to complete the N=80/N=100/N=120
verification range under M33's `HOLD_AFTER_DONE_MS` fix.
Two agent attempts stalled at the mesh-run phase (fresh
worktree cold-build + port collisions from other zombie
processes) without capturing verification data.

**Meanwhile**, the M33-mesh-scale zombie monitor (from an
earlier timed-out agent) kept running verification runs in
the background and eventually committed a completed retro at
`b1b47eb` — landing verified N=60/N=80 numbers plus a NEW
N=100 Chord-ring-fragmentation ceiling finding.

## Where the M34 numbers actually live

See `docs/milestone-33-mesh-scale.md` (updated by `b1b47eb`).

Summary of what landed there:

| N   | Runs stable | dt range (ms) | Per-peer distinct |
| --- | ----------- | ------------- | ----------------- |
| 60  | 3/3 clean   | 19083-32426   | 59/59             |
| 80  | 3/3 clean   | 26826-60118   | 79/79             |
| 100 | 0/1 partial | 34193-83416   | 33 @ 32/99, 67 @ 66/99 |
| 120 | skipped     | —             | —                 |

## New ceiling — Chord ring fragmentation at N≥100

Strict two-cluster partition observed at N=100 (33 + 67 =
100 peers, distinct sets are exactly cluster-size − 1). This
is a topology-level bug distinct from M32's finish-before-
observed race that M33 solved:

- Small-cluster peers span both orch shards, so it's not a
  Redis fan-out boundary.
- Both clusters reach `distinct=cluster-size − 1` cleanly —
  each is internally consistent as a Chord ring.
- The two rings just don't span each other.

## What M34's HOLD tuning + keep-alive tuning contributed

Real fixes that landed via `47de202` (M34-redis-manifest bundle)
+ `b1b47eb` (this zombie completion):

- `HOLD_KEEPALIVE_INTERVAL_MS` default 500ms → **5000ms**
  (`47de202`): fixed keep-alive-storm at N=80 where 158
  samples/sec incoming per browser overwhelmed wasm drainer
  + Chrome main thread.
- Per-N `HOLD_AFTER_DONE_MS` tuning in `scripts/m33-chord-n{80,100,120}-e2e.sh`
  (`47de202` + `b1b47eb`):
  - N=80: 30000ms → 45000ms → 60000ms (final).
  - N=100: 60000ms → 90000ms.
  - N=120: 75000ms → 120000ms.

## M35 followup — Chord ring fragmentation

Debug `topology.mjs` at N=100. Two probes:

1. Instrument each peer to log its computed `bidirectional`
   set at boot; diff cross-peer at N=100 to see whether
   successor sets differ across peers.
2. Audit sig-server B's Redis `pmessage` receive log vs
   sig-server A's `PUBLISH` count to check if roster fan-out
   drops events at ~100-peer scale.

The dt-range at N=100 (34-83s) suggests some peers DO get
through the full mesh at N=100, so it's not a hard limit.
Something in the topology computation or roster propagation
mis-partitions.

## Structural lesson — zombie-monitor pattern

The M33 → M34 chain revealed a useful pattern: agents that
time out on API errors can leave live background loops that
continue useful work. Their subsequent re-arm notifications
can deliver progress data (as documented in earlier M33
retros), and in this case, the loop even committed its final
retro directly to main without going through the merge-back
salvage path.

For M35+: consider whether the runner scripts should have
a longer-lived "shepherd" process that reports periodic
progress to a well-known location so subsequent agents can
pick up where the previous one left off, instead of relying
on unpredictable zombie survival.

## Baseline

Docs-only landing. No code changes here (all real changes
landed via `47de202` and `b1b47eb`).
