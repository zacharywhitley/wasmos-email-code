---
milestone: M28-auto-close
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M27-issue-dedupe
  - M26-toolchain-check
followup_milestones:
  - M29-ci-polish
summary: |
  Auto-close tracking issue on two-consecutive-greens — mirror image of
  the existing two-consecutive-weeks-red open gate; the drift tracking
  issue now auto-closes when two consecutive scheduled runs report
  all-green.
---
# Milestone 28 — Auto-close tracking issue on two-consecutive-greens

**Status:** Shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

Closes the follow-up called out in
`docs/milestone-27-issue-dedupe.md` — the mirror image of the
existing two-consecutive-weeks-red open gate. When the drift is
silently fixed by another maintainer (`regen-runtime.sh --clean` +
commit, or a toolchain pin), the tracking issue currently lingers
open until someone remembers to `close(reason: completed)` by hand.
This milestone auto-closes it after two consecutive scheduled runs
report all-green.

## Background

M27-issue-dedupe (commit `e945696`) shipped the `report-drift` job
that opens a tracking issue when two consecutive scheduled runs
fire red. Its escape hatch is one-way: closing the issue
acknowledges the drift; the next two-week-consecutive red opens a
fresh ticket. The M27 landing doc closed with:

> **Auto-close on green.** The current escape hatch is one-way…
> The inverse — three consecutive scheduled greens auto-closes the
> open tracking issue — would tidy up the case where a maintainer
> opens the issue, someone else refreshes `runtime/wasm/` and lands
> a commit, and the ticket is left dangling.

M28 lands that inverse, with two calibrations against the M27 sketch:

1. **N = 2, not 3.** Symmetry with the open gate (also N = 2) is the
   dominant argument. If two-consecutive-red is trusted to open a
   ticket, two-consecutive-green is trusted to close one — otherwise
   the asymmetry needs its own justification. A single-week transient
   green after a red streak is possible (a partial toolchain refresh
   that later re-drifts), and two-week green is the same "the pattern
   is real, not a hiccup" threshold. N = 3 would delay a legitimate
   close by an extra week for no additional signal at the observed
   ~one-drift-per-quarter cadence.
2. **Escape hatch: `toolchain-drift-noclose` label.** N-of-anything
   gates are hard to override for the one case per year where a
   maintainer wants the issue to stay open across a two-green window
   (pending a related PR review, an audit trail for a stakeholder,
   etc.). A label opt-out is the same one-click mechanism GitHub
   already uses for `stale`/`no-stale` bot flows.

## What ships

One new job in `.github/workflows/toolchain-check.yml`:

- **`auto-close-drift`** — depends on both detection jobs, runs on
  `if: needs.toolchain-drift.result == 'success' &&
   needs.cold-regen-drift.result == 'success'`, holds the scoped
  `issues: write` permission (same grant `report-drift` already
  holds — no new secret / no broadened blast radius on the
  detection jobs).

## Close policy

The script mirrors the M27 open-side dedupe path:

1. **Dedupe first.** Query `issues.listForRepo` with
   `labels=toolchain-drift`, `state=open`. If no issue matches,
   there is nothing to close — return early with a log line.
2. **Escape hatch.** If the open issue also carries
   `toolchain-drift-noclose`, leave it open and log the reason.
   The label is not auto-created (unlike `toolchain-drift`); a
   maintainer applies it by hand from the issue sidebar when they
   want the opt-out. Documenting a "how to keep this open" ritual
   on the tracking issue itself is out of scope for this milestone
   — a maintainer who needs the opt-out will find the label on the
   issue's label picker and the workflow log line explains what it
   does.
3. **Two-consecutive-greens gate.** On a scheduled fire, call
   `actions.listWorkflowRuns(workflow_id='toolchain-check.yml',
   event='schedule', status='completed')` and inspect the previous
   scheduled run's conclusion. Close only if it was also `success`.
   Same `context.runId` filter as the open-side to guard against a
   future API change surfacing the currently-in-progress run.
4. **Workflow_dispatch bypass.** A maintainer running
   `workflow_dispatch` after a fix should be able to close the
   tracking issue in one click; waiting for a scheduled second-week
   green after they already know the drift is fixed would defeat
   the point. Mirrors the open-side bypass.
5. **Resolution comment + `state_reason: completed`.** The
   comment names both run URLs (previous green and this one) so the
   audit trail on the closed issue reads "here is the pair of runs
   that satisfied the gate" without a click through to the Actions
   tab. `state_reason: completed` renders as a green check on the
   issue timeline (drift resolved), distinguishing from
   `not_planned` (grey circle, would read as "we gave up").

## Why a new job, not a branch inside `report-drift`

`report-drift` runs `if: … result == 'failure' || result ==
'failure'`. Extending it to also fire on all-success would need an
`always()` guard plus a branch inside the script (fail-side vs
success-side). Splitting into two jobs keeps each `if:` a single
predicate, the artifact-download steps (which only make sense on
failure) stay scoped to `report-drift`, and the two paths are
visible from the Actions tab as distinct rows. The permission
grant is identical (`contents: read` + `issues: write`), so the
per-job cost is negligible; the readability win pays for the extra
`runs-on: ubuntu-latest` boot (~5 s).

## Escape-hatch label (`toolchain-drift-noclose`)

Not auto-created by the workflow. Rationale:

- The workflow does not need to create it — reading a label the
  issue doesn't have is a noop (falls through to the close path).
- Auto-creating a label on first use would make it appear in the
  repo's label picker before anyone knew what it was for, and
  cost a `label: write` API call every fire.
- A maintainer who wants the opt-out creates it once by hand (or
  types it in the issue label field; GitHub prompts to create on
  first use). The M28 doc's presence in `docs/` is the discovery
  mechanism, not the label list.

If future usage shows maintainers reaching for the label
frequently and forgetting to create it first, add a bootstrap
block mirroring the `toolchain-drift` label bootstrap in
`report-drift` — one label lookup + one create-on-404, ~10 LOC.

## Least-privilege

`auto-close-drift` requests `contents: read` + `issues: write` at
the job level, matching `report-drift`. The workflow-level default
(`contents: read`) stays; only the two report jobs override to add
`issues: write`. The detection jobs (`toolchain-drift`,
`cold-regen-drift`) — which pull arbitrary crates.io + apt archives
— retain the read-only default so their install steps cannot
mutate issues.

## Verification

1. `actionlint .github/workflows/toolchain-check.yml` — clean.
2. `node --check` on the extracted inline JS — clean.
3. Simulation trace — logic walked through the six representative
   cases against the script:
   - **All-green, no open issue:** `openIssues.length === 0` → log
     "No open tracking issue — nothing to auto-close", return.
   - **All-green, open issue, `toolchain-drift-noclose` label
     present:** `hasNoClose === true` → log opt-out, leave open.
   - **All-green scheduled, open issue, previous scheduled run
     was `failure`:** `lastConclusion !== 'success'` → log
     "single-week transient green", leave open.
   - **All-green scheduled, open issue, previous scheduled run
     was `success`:** post resolution comment with both run URLs,
     `issues.update(state: 'closed', state_reason: 'completed')`.
   - **All-green `workflow_dispatch`, open issue:** bypass the
     gate (per the header comment); Green run 1 shows the
     "n/a (manual dispatch)" placeholder, Green run 2 is this
     run's URL; close.
   - **Any failure:** job's `if:` predicate short-circuits to
     `false`; `report-drift` handles instead.
4. Dispatch simulation — the maintainer can validate against a
   test issue by:
   - Opening a hand-crafted issue with the `toolchain-drift` label.
   - `workflow_dispatch` from the Actions tab.
   - Provided both detection jobs pass, the `auto-close-drift`
     script bypasses the two-week gate (per the same
     `event === 'schedule'` guard the open-side uses) and closes
     the test issue with the resolution comment. Green run 1
     shows the "n/a (manual dispatch)" placeholder distinguishing
     it from a real scheduled close.
5. `scripts/m11-cross-session-e2e.sh` — **not re-run.** This
   milestone ships zero changes to source, WIT, patches, generated
   bindings, or runtime bytes. It is a CI workflow addition and by
   construction cannot flip the M11 baseline (20/25) — the e2e
   script does not read `.github/workflows/`.

## Files

- `.github/workflows/toolchain-check.yml` — header comment
  extended for the M28 job; new `auto-close-drift` job appended
  after `report-drift` with the close-side script.
- `docs/milestone-28-auto-close.md` — this file.

## M29 follow-up

**Recurring close-comment on a still-open ticket during a green
week.** Symmetric to `report-drift`'s recurrence comment on the
open side: when a scheduled run is single-week green (previous
scheduled run failed), `auto-close-drift` currently just logs and
returns. Adding a "green this week, still watching — close pending
the next green" comment on the open issue would give the
maintainer live signal that the drift is fading without waiting
for the close event. Deferred here because a green run posts no
signal to the tracking issue today (M27 shipped this way) and no
maintainer feedback yet says the silent-while-fading gap causes
real work. Revisit if a stale open issue during a two-week wait
turns out to confuse triage.
