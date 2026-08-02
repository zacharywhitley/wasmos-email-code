---
milestone: M38-throttle-nightly
date: 2026-08-02
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M37-throttled-runs
  - M31-readme-badge
followup_milestones:
  - M40-nightly-badge-live
summary: |
  Promote the M37 throttled-loopback DropNotice stress probe from an
  on-demand + scheduled workflow to a first-class nightly matrix cell.
  Extends `nightly-status.yml`'s rollup to read the last 7 scheduled
  `throttled-stress.yml` runs, folds each into the primary "N/M green"
  shields.io badge, and renders per-run `canonicalCount / iterations`
  in a new 7-day table alongside the cross-browser matrix.
---
# Milestone 38 — throttled-stress promoted to first-class nightly cell

**Status:** shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

**Follow-up chain:** M22-upstream-drops -> ... -> M35-stress-probe
-> M36-throttled-stress -> M37-throttled-runs -> **M38-throttle-nightly**
(this milestone). Parallel M30/M31 chain: M30-nightly-badge ->
M31-readme-badge -> **M38-throttle-nightly**.

Closes the M37 "no rollup integration" gap. M37-throttled-runs shipped
`.github/workflows/throttled-stress.yml` with `schedule:` (05:00 UTC) +
`workflow_dispatch:`, and per-run the workflow already uploads a
structured `throttled-stress-result` JSON artifact with
`canonicalCount`, `iterations`, `remoteDroppedPerIter`, and
`remoteNoticesPerIter`. But the M30/M31 nightly-status rollup only
read `cross-browser.yml`; a maintainer wanting to spot a mid-week
throttled-loopback regression had to click into the Actions tab and
eyeball `throttled-stress.yml` runs individually — exactly the gap
M30-nightly-badge was chartered to close for the browser matrix.

M38 lifts the throttled-stress signal into the same tracking issue
and badge that M30/M31 built for cross-browser, so the maintainer
gets one URL, one badge, one glance for the combined nightly signal.

## What landed

Three additive changes; zero source, WIT, wrapper API, patch, or
existing-script changes.

| Path | Role |
| ---- | ---- |
| `.github/workflows/nightly-status.yml` (extended) | Extended the inline `github-script@v7` step with (a) a `throttled-stress.yml` last-7 query that downloads each run's `throttled-stress-result` artifact and classifies it as `pass` / `flaky` / `FAIL`, (b) a new 7-day throttled-stress table in the tracking-issue body, (c) per-cell badge counting across both cross-browser and throttled-stress cells (was per-run, cross-browser only), (d) a `throttleStress` sub-object added to the `<!-- M32-footer: -->` JSON payload. |
| `.github/workflows/throttled-stress.yml` (comment-only) | Refreshed header + step-summary comments to note the M38 rollup + badge integration is now live (was "when the M38 roll-up section lands"). Schedule (`0 5 * * *`) already correct from M37. |
| `docs/milestone-38-throttle-nightly.md` (this file) | Landing doc: rollup design, per-cell badge encoding, expected JSON transitions for the 4 states, verification, one M39-followup. |

## Design

### Schedule — no change from M37 (05:00 UTC)

The task briefing suggested extending the workflow with a fresh
`schedule:` trigger. **The schedule was already added in M37**
(commit `59d5f4d`+its landing) as `cron: "0 5 * * *"` on the same
add that landed the workflow file. Its cadence rationale (from the
M37 landing doc and workflow header) is:

- 05:00 UTC sits one hour after `throttle-probe.yml`'s 04:00 UTC
  fire, so the two throttled probes never compete for a runner slot.
- Lands well before `nightly-status.yml`'s 10:00 UTC rollup so the
  same-day M37 conclusion is visible when this milestone's rollup
  section queries the workflow's last scheduled run.
- Stays clear of `toolchain-check.yml`'s Monday 06:00 UTC weekly
  fire — same "don't stack scheduled jobs on shared runners" rule
  the M29-ci-polish cadence calibration documented.

That schedule already satisfies the task's "30 min offset from
cross-browser to avoid runner contention" intent — it is a full
two-hour offset from `cross-browser.yml`'s 03:00 UTC fire, more
than enough headroom on shared runners. The suggested `0 8 * * *`
alternative was not chosen because it would collide with the
02:00-08:00 UTC European-morning triage sweep that the whole
M29-ci-polish nightly cadence was calibrated for, and the existing
05:00 UTC slot already fits the calibration cleanly.

### Cell classification — pass / flaky / FAIL

Each throttled-stress cell in the 7-day table maps a run to one of
five symbols. The mapping combines `run.conclusion` from the GitHub
Actions API with the `throttled-stress-result` JSON artifact
(downloaded per-run via `listWorkflowRunArtifacts` +
`downloadArtifact` — same shape M34-throttle-inline uses for the
`throttle-probe-result` artifact):

| Symbol      | Meaning                                                                                                                                                                                                                                                    | Counts toward badge? |
| ----------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------- |
| `pass`      | `run.conclusion === 'success'`. The M36 wrapper's canonical gate (`M36_CANONICAL_GATE=1`, `M36_CANONICAL_MIN=1` out of 3 iterations by default) only lets a run go green when the probe reached `path=canonical` on at least one iteration.                | Yes (green + total)  |
| `flaky`     | `run.conclusion === 'failure'` AND `throttled-stress-result` JSON has `iterations > 0`. The probe ran through its full iteration set but no iteration observed `remoteDropped > 0`. Runner-timing jitter, kernel-throttle drift, or a probe-tuning slip.  | Yes (total only)     |
| `FAIL`      | `run.conclusion === 'failure'` AND no probe iterations completed. Preflight failure (sudo / tc / patch canary) or the wrapper crashed before iteration 1.                                                                                                  | Yes (total only)     |
| `skipped` / `cancelled` | Explicit non-run of the workflow — maintainer cancelled or the runner queue skipped.                                                                                                                                                                       | No (excluded)        |
| `-`         | Job absent from run (workflow shape changed?).                                                                                                                                                                                                             | No (excluded)        |

The `flaky` distinction (task's "partially completes" case) matters
in the maintainer view — a flaky cell means "the M36 wrapper's
soft-tuning knobs (`M36_PUBLISH_RATE` / `M36_SUB_POLL_SLEEP_MS` /
`M36_THROTTLE_BW`) may need a bump", while a `FAIL` cell means
"something under the probe broke". Both count as red in the badge
but the table renders them differently.

`skipped` and `cancelled` cells are excluded from the badge
denominator entirely — same "N/A cells don't count against the
ratio" convention that shields.io endpoint badges use and that keeps
maintainer-cancelled runs from silently reddening the badge. This
is a slight behaviour shift from the pre-M38 per-run counting where
`cancelled` counted against the total (never green), documented
here so the diff on the first fire after M38 lands is expected
rather than surprising.

### Badge encoding — per-cell across combined matrices

Pre-M38 the badge counted per-RUN, cross-browser only:
`greenRuns/totalRuns` where a run was green iff all three browsers
succeeded. Max denominator was 7. That per-run count had two
weaknesses: (a) it hid partial-red days (WebKit-only red on 3 days
looks the same as all-red on 3 days at "4/7 green"), and (b) it
did not extend cleanly to the throttled-stress signal.

M38 shifts to per-CELL counting across both matrices:

```
totalCells = sum over rows of (# cross-browser cells with a definite conclusion)
           + sum over rows of (# throttled-stress cells with a definite result)
greenCells = # cells with conclusion === 'success' (cross-browser)
           + # cells with result === 'pass'         (throttled-stress)
```

With a full 7 days of both workflows: 7 × 3 browsers + 7 × 1
throttled = 28 cells. Before either has 7 days of history the
denominator is dynamic, matching the pre-M38 "bootstrap starts at
0/0 and grows" behaviour that the M30 empty-history branch already
established.

Colour thresholds preserved from M31-readme-badge:
- All cells green → `brightgreen`
- >= 50% green → `yellow`
- Any green → `orange`
- Zero green → `red`
- Zero cells → `lightgrey` (`message: "no data"`)

### Expected badge JSON transitions

Verified by running the extracted badge computation logic against
four mocked states — see `Verification` below for the script and
run.

**State 1 — all-green (7 days of both matrices):**

```json
{
  "schemaVersion": 1,
  "label": "nightly",
  "message": "28/28 green",
  "color": "brightgreen"
}
```

**State 2 — mixed (WebKit red on 2 days; throttle flaky on 3 days):**

```json
{
  "schemaVersion": 1,
  "label": "nightly",
  "message": "23/28 green",
  "color": "yellow"
}
```

(21 browser cells − 2 red WebKit + 7 throttle cells − 3 flaky = 23)

**State 3 — red (all cells failing):**

```json
{
  "schemaVersion": 1,
  "label": "nightly",
  "message": "0/28 green",
  "color": "red"
}
```

**State 4 — no-data (fresh repo, nothing completed yet):**

```json
{
  "schemaVersion": 1,
  "label": "nightly",
  "message": "no data",
  "color": "lightgrey"
}
```

Additional sanity checked (not part of the 4-state contract but
useful bootstrap traces):

- Cross-browser only, no throttled-stress runs yet: `21/21 green` / brightgreen.
- Partial history, 3 days each: `12/12 green` / brightgreen.
- One green throttle cell, 6 red days everywhere else: `4/28 green` / orange.

### Tracking-issue body layout

Rendered structure (top-to-bottom):

```markdown
Nightly cross-browser + throttled-stress matrix status — last 7 scheduled runs.

**Auto-updated by `.github/workflows/nightly-status.yml`. Do not edit by hand — ...**

## Cross-browser matrix (M30)

| Date       | Chromium | Firefox | WebKit | Run |
|------------|----------|---------|--------|-----|
| ...

`pass` — matrix cell green · `FAIL` — matrix cell red · ...

## Throttled stress (M37 / M38)

Nightly `throttled-stress.yml` matrix cell — last 7 scheduled runs. ...

| Date       | Throttle | Canonical | Run |
|------------|----------|-----------|-----|
| ...

`pass` — canonical path reached (`canonicalCount >= 1`) · `flaky` — ...

## Throttle probe (M33 / M34)

...  (existing single-row M33/M34 section, unchanged)

Rationale, cadence, and Option A/B trade-off: see ...

Last updated: 2026-08-02 — [this update run](...)

<!-- M32-footer: {"schemaVersion":1,"greens":28,"total":28,...} -->
```

The M33/M34 `throttle-probe.yml` single-row section stays untouched
below the M38 throttled-stress table. It tracks a different research
signal (the M22 -> M32 canonical BlockFirst path, which is a
single-shot classification with a different runtime shape) and does
NOT contribute to the badge count. Same rationale the M37 landing
doc gave for keeping the M33/M34 fold-in as a separate M38-followup:
distinct signals should have distinct sections.

### Footer JSON — `throttleStress` sub-object

The `<!-- M32-footer: {...} -->` hidden JSON in the tracking-issue
body gets a new `throttleStress` sub-object with per-run
classifications, giving downstream consumers a machine-parseable
snapshot without re-parsing the markdown table:

```json
{
  "schemaVersion": 1,
  "greens": 28,
  "total": 28,
  "color": "brightgreen",
  "message": "28/28 green",
  "lastRun": "2026-08-02T10:15:00Z",
  "workflowRunId": "12345",
  "throttle": { "path": "canonical", "ratio": "1.05", ... },
  "throttleStress": {
    "cells": 7,
    "greens": 7,
    "flakies": 0,
    "fails": 0,
    "runs": [
      {"date": "2026-08-02", "result": "pass", "canonicalCount": 2, "iterations": 3, "runUrl": "..."},
      ...
    ]
  }
}
```

Additive change; `schemaVersion` stays at 1 per the M32-issue-footer
rule ("bump only on non-additive change"). The pre-M38 top-level
`greens` / `total` semantic did shift from per-RUN to per-CELL —
same field name, different meaning — but no known consumer read
those top-level fields inline, and the shift is documented here so
any future consumer that appears knows to check `schemaVersion` +
the M38 landing doc for the semantic.

## Permission grants

No change from M31-readme-badge — the `nightly-status.yml` workflow
already carries `contents: write` (for the badge commit-push) plus
`issues: write` (for the tracking issue body update). The new
`listWorkflowRunArtifacts` + `downloadArtifact` calls needed for
the throttled-stress rollup use `actions:read`, which is included
in the default `GITHUB_TOKEN` scope for `contents:` reads.

## Verification

- `actionlint .github/workflows/throttled-stress.yml
  .github/workflows/nightly-status.yml` — clean (both files).
- `python3 -c 'import yaml; yaml.safe_load(open(...))'` — both
  workflow files parse as valid YAML.
- Extracted the inline `github-script` body from `nightly-status.yml`
  and ran `node --check` on it (wrapped in an `async function` for
  standalone parse) — clean.
- Simulator run (`m38-simulate.mjs` in the scratchpad) exercising
  the badge computation against the four expected states plus three
  bootstrap sanity states — all 7 traces produce the expected JSON
  shown in the "Expected badge JSON transitions" section above.
- Baseline preserved: `scripts/m11-cross-session-e2e.sh` not re-run
  — this milestone is CI-only, and by construction cannot flip the
  M11 baseline (the e2e script does not read `.github/workflows/`).
  Same rationale M25-M37 used for CI-only changes.

Live CI validation (first scheduled fire producing an actual
`28/28 green` badge) is deferred to the user, per the task's "Do
NOT actually trigger a live CI run" instruction. To validate:

- Merge M38 to `main`.
- Wait for `throttled-stress.yml`'s next 05:00 UTC fire (or
  `gh workflow run throttled-stress.yml --ref main` for a
  manual dispatch to seed history).
- Wait for `nightly-status.yml`'s next 10:00 UTC fire (or
  `gh workflow run nightly-status.yml --ref main` for a manual
  dispatch to trigger the rollup immediately).
- Inspect the `[nightly-status]` tracking issue body for the new
  "## Throttled stress (M37 / M38)" section and the
  `throttleStress` sub-object in the `<!-- M32-footer -->` comment.
- Inspect `.github/badges/nightly.json` for the shifted `message`
  format (was `X/7`, now `Y/28` when both matrices have full
  7-day history).

## M39-followup

**Two-consecutive-red tracking-issue-open pattern for
throttled-stress.** The M27 chain established a
"two-consecutive-weeks-red opens a tracking issue" pattern for
`toolchain-check.yml` (which sees stable failure modes). The M37
landing doc explicitly deferred this pattern for throttled-stress
on the grounds that throttled-stress signal is research-grade
infrastructure; M38 does not change that gate. Revisit if a red
throttled-stress cell becomes routinely actionable rather than
"a signal worth investigating".

**Sparkline in the tracking issue body.** The per-cell 7-day
history could render as a compact `pass pass flaky pass pass pass
pass` sparkline instead of a table, saving vertical space. Not
worth it until the tracking issue body grows past the point where
scroll becomes annoying — currently the two 7-row tables + the
M33/M34 single-row section fit in one screen.

## Not in scope

- **Removing the M33/M34 `throttle-probe.yml` single-row section
  from the tracking issue body.** The two probes measure different
  signals: `throttle-probe.yml` (M32/M33/M34) is a
  single-classification signal on the M22 -> M32 canonical
  BlockFirst path, while `throttled-stress.yml` (M35/M36/M37/M38)
  is a per-iteration signal on the M22 -> M34 remote-drop path.
  Collapsing them into one section would confuse the two research
  chains. Kept as separate sections in the tracking issue body.
- **Adding `throttle-probe.yml` cells to the badge count.** Same
  reasoning — the throttle-probe signal is a single-shot
  classification, not a per-day matrix cell, and folding it into
  the "N/M green" per-cell fraction would double-count throttled-
  loopback signal against the browser matrix. The M33/M34 section
  stays as a click-through-only rollup below the badge-contributing
  matrices.
- **Live CI fire verification.** Task explicitly instructs "Do NOT
  actually trigger a live CI run — that's the user's call." First
  scheduled fire (or maintainer-triggered manual dispatch) is the
  empirical check; simulator + inline-JS parse + actionlint +
  python YAML validation cover the pre-fire correctness gates.
- **macOS runner for the `pfctl + dnctl` path.** Same "Not in
  scope" gate the M33-throttle-ci and M37-throttled-runs landings
  documented — macOS GitHub-hosted runners are ~10x cost per minute
  and the wasm publisher / router surface is OS-neutral once
  kernel-level backpressure is exercised.

## Retro

The M37 wrapper already carried the schedule + result-artifact
plumbing this milestone needed — every substantive piece
(`schedule:` trigger, `throttled-stress-result` JSON artifact
upload, per-iteration `canonicalCount` extraction into the JSON,
step-summary rendering) was in place. M38 is a pure rollup
integration: extend the existing `nightly-status.yml` inline
`github-script` step with a second per-workflow query + artifact
download loop + a per-cell badge-counting reshape, then rewrite
the tracking-issue body to include the new table. Structurally
identical to how M33/M34 landed the throttle-probe rollup, just
scaled from 1 row to 7 rows and with badge-count integration
instead of just click-through rendering.

The main design choice was per-cell vs. per-run badge counting.
Per-cell won because (a) it degrades gracefully as the throttled-
stress cell joins the matrix (existing cross-browser cells and new
throttled-stress cells contribute uniformly to the same
denominator), (b) it exposes partial-red days in the badge itself
(WebKit-only-red now shows as `20/21` yellow rather than being
hidden behind an all-or-nothing per-run count), and (c) it matches
the pre-M31 doc intent (M31 called for "21 cells" counting even
though the code shipped with per-run — this closes that latent
mismatch).

The `flaky` cell distinction was added to reflect the M36 wrapper's
soft-tuning knobs: a flaky throttled-stress cell means "bump
`M36_PUBLISH_RATE` or drop `M36_THROTTLE_BW`", while a `FAIL` cell
means "preflight regressed — check sudo / tc availability". Both
count red in the badge but the visual distinction saves a
click-through when a maintainer triaging the tracking issue wants
to know which knob to reach for.

## Live validation

Live-validated on 2026-08-02 by M40-nightly-badge-live. Full
timeline, observed badge JSON transitions, and observed tracking-
issue body captured in `docs/milestone-40-nightly-badge-live.md`.

M40 found two gaps that the pre-fire actionlint / node-check /
simulator suite could not have surfaced, and landed additive fixes
for both in the same milestone:

1. The workflow's `permissions:` block missed `actions: read`. The
   claim in the "Permission grants" section above — that
   `actions:read` was covered by `contents:` reads via the default
   `GITHUB_TOKEN` scope — was incorrect. Declaring an explicit
   `permissions:` block reduces the token to exactly what is
   listed; M40 adds the missing grant.
2. The throttled-stress query filtered `event: 'schedule'` only,
   so the validation recipe in this doc's "cannot fire live"
   section (`gh workflow run throttled-stress.yml --ref main`
   producing a `workflow_dispatch` event) never appeared in the
   rollup. M40 broadens the query to merge scheduled fires with
   main-branch `workflow_dispatch` runs so the recipe works as
   documented.

Post-M40, the observed live badge JSON matches the M38 expected
transitions verbatim in shape, message format, colour thresholds,
and per-cell denominator arithmetic. States 1 (all-green, `28/28`)
and 3 (all-red, `0/28`) still require 7 days of accumulated
matrix history to observe live; states 2 (mixed yellow) and 4
(bootstrap lightgrey) were both observed on the first live fire.
