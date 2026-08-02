---
milestone: M29-ci-polish
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M27-video-capture
  - M28-auto-close
followup_milestones:
  - M30-nightly-badge
summary: |
  CI polish — bundle of two workflow edits: an auto-close-drift recurrence
  comment when a resolved drift returns, and a nightly `schedule:` trigger
  on `cross-browser.yml` (with `M27_VIDEO=on`).
---
# Milestone 29 — CI polish (auto-close recurrence + nightly video runs)

**Status:** Shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

Bundle of two small M28 follow-ups. Both are workflow edits that
tighten previously deferred rough edges in the M27/M28 CI additions.
Total workflow delta: <100 lines, one new markdown file, no source
touched.

## Bundle rationale

The two follow-ups are unrelated in surface (`toolchain-check.yml`
vs. `cross-browser.yml`) but share a shape: each closes a
"documented follow-up" from an M28 landing doc, each is a single-
file workflow edit, and each has no source-code impact. Landing
them together avoids two round-trips through review for two ~40-LOC
patches that neither needs the other's context.

## Task 1 — `auto-close-drift` recurrence comment

### What was missing

At commit `056d105`, `toolchain-check.yml`'s three-job dedupe /
close pipeline had:

- Open gate (M27-issue-dedupe): two consecutive red scheduled runs
  → open or update-with-comment a tracking issue.
- Close gate (M28-auto-close): two consecutive green scheduled
  runs → resolution comment + close.

The middle case was silent: if the sequence went red → green →
(waiting) → green → close, the intermediate green posted nothing to
the tracking issue. A maintainer glancing at the ticket during the
waiting week saw no live signal that the drift might be resolving,
which the M28 landing doc flagged as an M29 follow-up:

> Recurring close-comment on a still-open ticket during a green
> week. Symmetric to `report-drift`'s recurrence comment on the
> open side… Revisit if a stale open issue during a two-week wait
> turns out to confuse triage.

### What ships

The `auto-close-drift` job's inline script now posts a "still
watching" comment on the transient-green branch — the one where
this run is green but the previous scheduled run was not, so the
two-green close gate does not fire. Comment shape (verbatim per
task brief):

```
Weekly toolchain check ran GREEN — one more green will trigger auto-close.

- Green run this week: <run URL>
- Previous run: <status> (<url or _none_>)
```

No behavioural change to the close path itself, no new permission,
no new job. The recurrence comment shares the `issues: write` grant
`auto-close-drift` already held for the resolution comment / close
call.

### Design calibration — which branches post the comment

The M28 landing doc's follow-up sketch listed two candidate
branches:

1. **Single green + previous red** — the obvious transient-recovery
   case. Under the current N = 2 close gate this is the only
   non-close-path branch that fires on all-green.
2. **Multiple consecutive greens but previous-previous red** —
   would fire under a hypothetical raised gate (N > 2) if a future
   maintainer decides two greens is not enough confidence.

The shipped implementation puts the recurrence-comment call inside
the existing `lastConclusion !== 'success'` branch. Today the N = 2
close gate short-circuits case (2) into the close path, so the
comment only fires on case (1). If someone later raises the gate,
the branch definition ("we chose not to close on this run") still
holds — no restructure needed. A code comment on the branch spells
out that future-proofing so a raise-the-gate refactor knows the
recurrence comment already covers the intermediate greens.

### Why not extend the resolution-comment path instead

The resolution comment fires as part of a close call, so extending
it to fire on non-close would blur two distinct semantics (drift
resolved vs. drift may be resolving). Reusing the same
`github.rest.issues.createComment` API in the transient-green
branch keeps each comment single-purpose and readable in the issue
timeline.

## Task 2 — Scheduled nightly video runs on `cross-browser.yml`

### What was missing

At commit `056d105`, `cross-browser.yml`'s video capture (M27) +
fail-only buffer (M28) shipped ready for a `schedule:` trigger the
workflow did not yet have. The M28 landing doc closed on:

> **Scheduled nightly video runs.** `cross-browser.yml` today ships
> no `schedule:` trigger. Adding one … with `env.M27_VIDEO: on`
> unconditionally would give nightly Firefox/WebKit regressions
> instant frame-accurate playback for free — the fail-only buffer
> means green nightlies still produce zero video artifact bytes.

Result: nightly regressions between weekly maintainer sessions had
no video artifact even though the plumbing was in place to produce
one for free on green nights.

### What ships

Two changes to `cross-browser.yml`:

1. **New `schedule:` trigger** at `cron: "0 3 * * *"` (nightly
   03:00 UTC).
2. **`M27_VIDEO` expression** widened to also turn on for
   `github.event_name == 'schedule'`:

   ```yaml
   M27_VIDEO: ${{ (github.event_name == 'schedule' || github.event.inputs.enable_video == 'true') && 'on' || '' }}
   ```

   Truth table:
   - `schedule` → `M27_VIDEO=on` (unconditional).
   - `workflow_dispatch` with `enable_video=true` → `on` (unchanged).
   - `workflow_dispatch` with `enable_video=false` → empty (unchanged).
   - `push` / `pull_request` → empty (unchanged; `github.event.inputs`
     is `null` on non-dispatch events, `!= 'true'` short-circuits).

No other workflow steps change. The upload-artifact steps already
gate on `env.M27_VIDEO == 'on'` and on `failure()`, so a green
nightly cleanly no-ops through both without producing an artifact,
exactly as the M28 fail-only buffer promises.

### Cadence calibration — 03:00 UTC nightly

- **Nightly, not weekly.** The whole point is catching regressions
  between weekly maintainer sessions; weekly would just reproduce
  the existing gap. Nightly + the M28 fail-only buffer costs zero
  artifact bytes on green.
- **03:00 UTC specifically:**
  - Low-traffic window for the maintainer inbox — a nightly red
    lands in a quiet spot rather than mid-morning.
  - Well clear of `toolchain-check.yml`'s Monday 06:00 UTC weekly
    fire so shared-runner queueing does not stack two long jobs
    at the same wall-clock (three matrix cells × ~5-8 min each,
    plus the drift check jobs' ~30 min warm + ~60 min cold, would
    stack unpleasantly around 06:00 UTC on Mondays).
  - Lands the nightly result before a European-morning triage
    sweep — a Friday-night regression is visible before the
    Monday commute starts.

Sunday-weekly at 03:00 UTC was considered and rejected: catching a
mid-week regression six days late gives less signal than catching
it the next morning, and the M28 fail-only buffer removes the
"weekly amortises cost" argument.

### Why not flip `enable_video` default to `true` on dispatch

Considered and rejected in the M28 landing doc (see the "Workflow
scheduling decision" section) and unchanged here. `enable_video`
toggles nothing for a green run (fail-only buffer guarantees zero
video bytes regardless), so flipping the default only affects a red
re-run's artifact contents. The existing "maintainers explicitly
opt in when they need frame-accurate playback" UX from M27 is
clearer than a silently-changed default; the scheduled trigger
covers the "always-on" case cleanly at its own event boundary.

## Verification

1. `actionlint .github/workflows/toolchain-check.yml
   .github/workflows/cross-browser.yml` — clean. Also re-linted
   `ci.yml` and `publish.yml` — still clean.
2. `node --check` on the extracted `auto-close-drift` inline
   script (wrapped in an `async function` for standalone parse) —
   clean. Same check on the untouched `report-drift` script — still
   clean.
3. Truth-table walkthrough for the `M27_VIDEO` expression matches
   the four documented cases above; the `github.event.inputs`
   fallback on non-dispatch events was already exercised by the M27
   / M28 CI runs so no new surface there.
4. Simulation trace for the recurrence comment against the six
   representative cases previously enumerated in
   `docs/milestone-28-auto-close.md`:
   - **All-green, no open issue:** unchanged — early return before
     any comment call.
   - **All-green, open issue, `toolchain-drift-noclose`:** unchanged
     — early return on opt-out check, no comment.
   - **All-green scheduled, previous scheduled run was `failure`:**
     **NEW** — logs "single-week transient green, leaving open and
     posting M29 recurrence comment", posts the comment, returns.
     No close.
   - **All-green scheduled, previous scheduled run was `success`:**
     unchanged — resolution comment + close.
   - **All-green `workflow_dispatch`:** unchanged — bypass the
     gate, resolution comment + close.
   - **Any failure:** unchanged — `auto-close-drift` `if:` predicate
     short-circuits; `report-drift` handles.
5. `scripts/m11-cross-session-e2e.sh` — **not re-run.** This
   milestone ships zero changes to source, WIT, patches, generated
   bindings, or runtime bytes. It is a CI workflow edit and by
   construction cannot flip the M11 baseline — the e2e script does
   not read `.github/workflows/`. The worktree's `upstream/zenoh`
   is uninitialised (same state as M25 / M26 / M27 / M28), so the
   preflight bails at patch application well before the 20/25
   invariant checks would run; that is a worktree-state artifact,
   not an M29 regression.

## Files

- `.github/workflows/toolchain-check.yml` — header comment extended
  for the M29 recurrence-comment behaviour; `auto-close-drift`'s
  transient-green branch now calls
  `github.rest.issues.createComment` before the early return, with
  a code comment noting the branch is forward-compatible with a
  raised close gate.
- `.github/workflows/cross-browser.yml` — new `schedule:` trigger
  at `cron: "0 3 * * *"`; `M27_VIDEO` expression widened to
  include `github.event_name == 'schedule'`; comments updated for
  the new default-on scheduled behaviour.
- `docs/milestone-29-ci-polish.md` — this file.

## M30 follow-up

**Nightly-run summary badge or dashboard.** A nightly video-enabled
matrix run posts three per-browser results into the Actions tab
each morning, but there is no aggregated "past week of nightly
greens" view — a maintainer still has to eyeball the recent-runs
list to spot a Firefox-only WebKit regression that started
mid-week. A tiny follow-up workflow that queries
`actions.listWorkflowRuns(event='schedule', per_page=7)` and posts
a weekly summary comment on a "nightly-status" tracking issue (or
updates an issue body / a README badge) would give at-a-glance
signal without adding runner cost. Deferred here because the M27 /
M28 / M29 chain has already added two workflow-scripted issue
paths (`report-drift`, `auto-close-drift`) and a third one for
scheduled-run health should wait until at least one nightly week
has landed and shown whether the raw Actions-tab view is actually
insufficient.
