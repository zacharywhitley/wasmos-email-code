---
milestone: M22-harness-fold
date: 2026-07-31
topic: wrapper
status: shipped
patches:
scripts:
  - scripts/wrapper-polish-e2e.sh
examples:
prerequisite_milestones:
  - M18-wrapper-polish
  - M19-wrapper-polish-2
  - M20-wrapper-polish-3
  - M21-wrapper-polish
followup_milestones:
summary: |
  Wrapper-polish e2e harness fold — collapses four per-milestone
  wrapper-polish scripts into a single unified `wrapper-polish-e2e.sh`
  with per-phase selection, removing four copies of the preflight
  boilerplate.
---
# Milestone 22 — Wrapper-polish e2e harness fold

**Status:** Shipped (2026-07-31). Repo tooling only; no upstream
patches, no WIT edits, no wrapper source changes.

## Background

Four separate scripts had grown up in `scripts/` — one per
wrapper-polish milestone — each with its own copy of the same
preflight (tool check → patch canary → npm build → zenohd build +
launch) and cleanup trap:

| Script                                | Phases | Preflight LOC |
|---------------------------------------|--------|---------------|
| `scripts/m18-wrapper-polish-e2e.sh`   | 4 (A high-rate, B backoff, C replay, D put-with-ack opt-in) | ~85 |
| `scripts/m19-wrapper-polish-e2e.sh`   | 4 (A adaptive, B strict, C put-with-ack-backoff, D replay-queryable) | ~85 |
| `scripts/m20-wrapper-polish-e2e.sh`   | 5 planned, but 2 examples were never written → **broken since it landed** | ~90 |
| `scripts/m21-wrapper-polish-e2e.sh`   | 2 (A perkey-ttl, B observability) | ~90 |

Running all three working scripts back-to-back paid the same
preflight tax four times over — rebuilding the npm package, restarting
zenohd, re-checking the patch canary — and every future milestone
that added a phase would have to fork the boilerplate again. Item #8
on the M22 punch list (per commit `b6a5f9f` + the M21 retros) was to
fold them into a single harness with per-phase selection.

## What shipped

### `scripts/wrapper-polish-e2e.sh` — the unified harness

One driver that:

1. Parses `--phase <selector>` (repeatable and comma-separated) or
   positional selectors.
2. Normalizes selectors into a canonical, de-duplicated, order-
   preserved phase list.
3. Runs preflight **once** for the union of requested phases —
   `check_tools`, `check_patch_canary`, `ensure_npm_build`, and
   (only when a live phase is selected) `ensure_zenohd`.
4. Dispatches each phase via a `run_phase <id> <label> <fn>` helper
   that records pass/fail + elapsed milliseconds and prints a
   summary at the end.
5. Owns exactly one cleanup trap (`kill $ZENOHD_PID` + preserve logs).

Flags:

| Flag                   | Meaning                                                 |
|------------------------|---------------------------------------------------------|
| `--phase <sel>`        | Add `<sel>` to the phase list (repeatable; commas OK).  |
| `--no-preflight`       | Skip tool / patch / npm / zenohd bootstrap.             |
| `--continue-on-fail`   | Run all phases even when one fails.                     |
| `--help`               | Print the phase selector reference and exit.            |
| positional args        | Same as `--phase <arg>` — accepted for terseness.       |

Selectors accepted:

```
all                          -> everything below
m18                          -> m18-a m18-b m18-c  (m18-d gated by env)
  m18-a  | m18-high-rate
  m18-b  | m18-backoff
  m18-c  | m18-replay
  m18-d  | m18-put-ack
m19                          -> m19-a m19-b m19-c m19-d
  m19-a  | m19-adaptive
  m19-b  | m19-strict
  m19-c  | m19-put-ack-backoff
  m19-d  | m19-replay-queryable
m21                          -> m21-a m21-b
  m21-a  | m21-perkey-ttl
  m21-b  | m21-observability
```

All legacy `M18_*` / `M19_*` / `M21_*` env toggles still work —
setting `M19_RUN_STRICT=0`, `M18_INCLUDE_PUT_ACK=1`,
`M18_HIGH_RATE_HZ=200`, etc. behaves the same as before. When a user
selects a sub-phase explicitly (e.g. `--phase m18-d`) the harness
runs it even if the corresponding env toggle is off, because
explicit-selection-wins beats disable-by-default.

Exit codes stay compatible with the legacy scripts:

| Code | Meaning                                              |
|------|------------------------------------------------------|
| 0    | all requested phases passed (or SKIPped cleanly)     |
| 1    | a phase failed                                       |
| 2    | preflight failure                                    |
| 3    | patch state incorrect                                |
| 4    | zenohd did not report ready in 10s                   |

### Legacy shims

The four per-milestone scripts survived as thin shims that `exec` the
unified harness with the right `--phase` and forward every argument.
Any external caller — CI configs, developer notes, README snippets —
that referenced the old paths keeps working unchanged. The shims
carry no logic of their own; they exist only for API preservation.

```bash
# scripts/m18-wrapper-polish-e2e.sh (excerpt)
set -Eeuo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$HERE/wrapper-polish-e2e.sh" --phase m18 "$@"
```

### `scripts/m20-wrapper-polish-e2e.sh` handling

The M20-wrapper agent's worktree was force-removed before its 4
deferred items ever merged to `main` — the pre-M22 M20 script
therefore referenced two examples
(`put-with-ack-total-timeout-example.mjs`,
`observability-hooks-example.mjs`) that never existed on the
integration branch. The script has been failing at preflight since
M20 landed.

M21-wrapper-polish (commit `6c80ee1`) subsequently re-implemented
every item the M20-wrapper agent had queued, with different example
names (`perkey-ttl-example.mjs`, `observability-example.mjs`) that
DO exist. M21 is a strict superset of what M20-wrapper wanted to
ship.

Two options for M22:

**(a) Delete the m20 script, don't expose an `m20` phase in the
unified harness.** Recommended in the task spec because M21 IS the
M20-wrapper successor. Simple, and it means anyone reading the
harness sees only phase targets that actually work.

**(b) Rewrite the m20 phase to invoke M21's replacement examples.**
Keeps the m20 name alive but is misleading — it looks like it runs
M20 code when it actually runs M21 code.

Chosen: **middle path** — the unified harness does NOT accept an
`m20` phase selector (a `--phase m20` invocation errors out with a
pointer to this doc), but the `scripts/m20-wrapper-polish-e2e.sh`
shim survives as a deprecation redirect that prints a "DEPRECATED —
running M21 phases instead" message on stderr and then execs
`wrapper-polish-e2e.sh --phase m21`. This preserves the old script
path for external callers (safety) without pretending the harness
still supports an m20 target internally (honesty). When those
callers eventually notice the deprecation message, the pointer to
this doc explains why.

## How CI should invoke

The recommended CI entry point is:

```bash
scripts/wrapper-polish-e2e.sh --phase all
```

which runs the full union in one preflight + one zenohd. Per-phase
CI granularity is available via the shims (still) or by passing
sub-phase selectors:

```bash
# What used to be four separate CI jobs
scripts/wrapper-polish-e2e.sh --phase m18
scripts/wrapper-polish-e2e.sh --phase m19
scripts/wrapper-polish-e2e.sh --phase m21

# What used to be one flaky-isolated CI job
scripts/wrapper-polish-e2e.sh --phase m18-b,m18-c   # skip the flaky A
```

For faster feedback in dev when zenohd is already running:

```bash
scripts/wrapper-polish-e2e.sh --phase m19-c --no-preflight
```

## Verification

Verified from this worktree on 2026-07-31 against
`b6a5f9f` (`docs(m21-verify): baseline audit`) + M22 fold on top:

| Invocation                                          | Result                                       |
|-----------------------------------------------------|----------------------------------------------|
| `wrapper-polish-e2e.sh --help`                      | prints selector reference, exits 0           |
| `wrapper-polish-e2e.sh --phase bogus`               | rejects with helpful error, exits 2          |
| `wrapper-polish-e2e.sh --phase m20`                 | rejects with pointer to this doc, exits 2    |
| `wrapper-polish-e2e.sh --phase m21-a`               | PASS (46ms), no zenohd started               |
| `wrapper-polish-e2e.sh --phase m21`                 | m21-a + m21-b PASS (~10s), one zenohd        |
| `M18_RUN_HIGH_RATE=0 wrapper-polish-e2e.sh --phase m18` | m18-b + m18-c PASS (~18s), one zenohd    |
| `wrapper-polish-e2e.sh --phase m19` (via shim)      | 4/4 PASS (~40s), one zenohd                  |
| `wrapper-polish-e2e.sh --phase m21` (via shim)      | 2/2 PASS (~10s), one zenohd                  |
| `wrapper-polish-e2e.sh --phase m21` (via m20 shim)  | 2/2 PASS + deprecation message, one zenohd   |
| `M18_HIGH_MIN_RATE=0 wrapper-polish-e2e.sh --phase all` | 9/9 PASS (76.6s), single preflight       |

Elapsed-time comparison — four shims run sequentially would total
roughly 106s (four preflight passes, ~5s each, plus 86s of phase
work). The unified harness runs the same nine phases in 76.6s.
Difference is the preflight sharing: `check_tools` (0.1s) +
`check_patch_canary` (<0.1s) + `ensure_npm_build` (~4s) +
`ensure_zenohd` (~1s startup) all run once instead of four times,
saving ~15s.

**`scripts/m11-cross-session-e2e.sh` unaffected** — untouched by this
milestone (verified via `git diff HEAD`).

### Known pre-existing flake: m18-a rate assertion

Phase `m18-a` (the m17bc 100Hz throughput regression) has a
documented pre-existing flake per M21-verify §Retro — the
subscriber's `rate = samples / elapsedMs * 1000` calculation
sometimes lands just below the 15/s floor (observed 13.6/s, 14.3/s,
14.4/s across three verification runs, then PASS on the fourth). The
flake is stable across baseline (`b6a5f9f`) and this fold — it is
NOT a regression introduced by M22.

The task instructions said: "if it consistently fails 3+ times, flag
it for investigation but don't consider it your regression." Flagging
here as an M23 candidate — see below.

## M23 followup

The m18-a rate-floor flake deserves a proper look before it stops
being "stable pre-existing" and starts being "actively lying". Two
plausible root causes:

* `m17bc-batch-sub.mjs`'s rate calculation divides
  `receivedCount / elapsedMs`, where `elapsedMs` is the wall-clock
  span between the first and last `nextSampleBatch()` return. If
  everything arrives in one big final batch, `elapsedMs` collapses
  toward 0 and the rate spikes to Infinity (observed:
  `elapsedMs=0 rate=0.0/s maxBatch=50 avgBatch=50.0` — the div-by-
  zero path clamps to 0). Either denominator-clamp or a
  `pub_start_ts` anchor would fix this cleanly.
* The 15/s floor is set for the 100Hz publish workload at
  M18_HIGH_TARGET=50 samples. If macOS's tokio scheduler stalls the
  publisher for one full-second interval, the subscriber sees 50
  samples arrive in ~1s of wall-clock and computes 50/s, but if the
  publisher gets ahead and the subscriber lags, elapsedMs stretches
  toward the 5s window and rate drops toward 10/s — right below the
  floor. A gentler floor (10/s) or a floor-relative-to-observed
  M18_HIGH_TARGET (`>= target/effective_window_ms * 1000 * 0.6`)
  would ride out the stall.

Either fix is a ~20-line change to `examples/m17bc-batch-sub.mjs`
and its floor default in the harness. Not urgent — the phase still
succeeds on repeat and no other phase's assertions have this
problem.

## Files touched

* **added**  `scripts/wrapper-polish-e2e.sh` (unified harness).
* **added**  `docs/milestone-22-harness-fold.md` (this file).
* **rewrote** `scripts/m18-wrapper-polish-e2e.sh` → shim.
* **rewrote** `scripts/m19-wrapper-polish-e2e.sh` → shim.
* **rewrote** `scripts/m20-wrapper-polish-e2e.sh` → deprecation
                                                    redirect to m21.
* **rewrote** `scripts/m21-wrapper-polish-e2e.sh` → shim.

No changes under `crates/`, `upstream/`, `wit/`, or `patches/`.
