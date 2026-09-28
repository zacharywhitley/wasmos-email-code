---
milestone: M30-nightly-badge
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M29-ci-polish
followup_milestones:
  - M31-readme-badge
summary: |
  Nightly cross-browser matrix status roll-up — a workflow that queries
  `actions.listWorkflowRuns(event='schedule', per_page=7)` and posts a
  daily summary comment on a nightly-status tracking issue.
---
# Milestone 30 — nightly cross-browser matrix status roll-up

**Status:** Shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

Closes the M30 follow-up called out in
`docs/milestone-29-ci-polish.md`. After M29-ci-polish added a
nightly `schedule:` trigger to `cross-browser.yml` at 03:00 UTC
(with `M27_VIDEO=on` for free frame-accurate playback on any
regression), each morning produces three per-engine matrix cell
results — chromium / firefox / webkit — in the Actions tab.

The M29 landing doc closed on:

> A maintainer still has to eyeball the recent-runs list to spot a
> Firefox-only WebKit regression that started mid-week. A tiny
> follow-up workflow that queries
> `actions.listWorkflowRuns(event='schedule', per_page=7)` and posts
> a weekly summary comment on a "nightly-status" tracking issue (or
> updates an issue body / a README badge) would give at-a-glance
> signal without adding runner cost.

This milestone lands exactly that: a new `nightly-status.yml`
workflow that rolls the last seven scheduled `cross-browser.yml`
runs into a markdown table (browser × day → pass/fail) and pins
the table in the body of a `nightly-status`-labelled tracking
issue, rewriting the body on every daily fire.

## Design — Option A (status issue), not Option B (README badge)

The M30 brief laid out three options: (A) status issue body
update, (B) README shields.io badge, (C) both. This milestone ships
A alone. The trade-off:

| Axis                          | A (issue body)          | B (README badge)        |
| ----------------------------- | ----------------------- | ----------------------- |
| Information density           | Full 7×3 table + URLs   | One green/red pill      |
| Discovery from repo landing   | Label search / pin      | Front-page glance       |
| External dependency           | None (github-script)    | shields.io endpoint     |
| Commit noise on `main`        | Zero (mutates an issue) | One commit per update   |
| Reuse of existing infra       | Same REST surface as M27 `report-drift` / M28 `auto-close-drift` | New badge URL contract  |
| Cost when signal is boring    | One issue-body edit     | One README commit + PR-review noise |

A wins on information density (full table + click-through URLs vs.
one pill), on zero commit noise (a badge commit on every daily fire
would clutter `git log` for zero source-code signal), and on
infrastructure reuse (M27/M28 already exercise the same
`github.rest.issues.*` / `actions.listWorkflowRuns` surface, so
there is no new failure mode to reason about). B wins on discovery
— you see the badge just by opening the repo — but a badge that
shows only "did last night pass?" fails at exactly the case this
milestone exists to catch: a mid-week regression that self-heals
by the next fire.

**Option B is deferred to M31** rather than dropped. Revisit once
we know whether maintainers actually open the tracking issue often
enough (label search or pin) to justify a landing-page pill on top.

Option C (ship both together) was rejected as premature: the badge
URL contract can be added without disturbing this workflow if the
data proves it's worth it.

## What ships

One new workflow, `.github/workflows/nightly-status.yml`:

- **Triggers.** `schedule: - cron: "0 10 * * *"` (daily 10:00 UTC),
  plus `workflow_dispatch` for manual re-runs after a workflow
  edit or to bootstrap the tracking issue on a fresh repo. Cadence
  rationale: 07:00 after the nightly `cross-browser.yml` fire
  clears the ~5-8 min per-cell wall clock; before the
  European-morning triage sweep that the M29-ci-polish nightly
  cadence itself targets; well clear of `toolchain-check.yml`'s
  Monday 06:00 UTC weekly fire so the two scheduled jobs don't
  stack on shared runners.
- **Permissions.** `contents: read` + `issues: write` scoped to
  this workflow only. `cross-browser.yml` deliberately does NOT
  get the write grant — least-privilege keeps the browser install
  / Playwright / wasm-build blast radius unchanged (same rationale
  M27 / M28 used to scope `issues: write` to `report-drift` /
  `auto-close-drift` on `toolchain-check.yml`, not to the
  detection jobs themselves).
- **Concurrency.** `nightly-status-${{ github.workflow }}`,
  `cancel-in-progress: false`. A scheduled fire and a manual
  dispatch landing together would both try to rewrite the same
  issue body; serialising (rather than cancelling) makes sure the
  manual update completes rather than losing its edit to a race.
- **Script.** One `github-script@v7` step:
  1. Idempotent `getLabel` / `createLabel` bootstrap for the
     `nightly-status` label (mirrors `report-drift`'s
     `toolchain-drift` bootstrap in `toolchain-check.yml`).
  2. `listWorkflowRuns(workflow_id: 'cross-browser.yml', event:
     'schedule', status: 'completed', per_page: 7)` — single-
     workflow query, no pagination needed. The M30 brief called
     out pagination as a fallback trigger for a
     `past-24-hours-only` simplification; this call stays inside
     one page so the fallback does not apply.
  3. Per run, `listJobsForWorkflowRun` and pluck the per-browser
     matrix cell conclusion by lowercased-tail-match on job name
     against `['chromium', 'firefox', 'webkit']`. Robust to
     em-dash vs. hyphen in the `name:` template; the summary job
     `Cross-browser matrix summary` does not end in a browser
     token so it is ignored naturally.
  4. Build a markdown table with a compact conclusion vocabulary
     (`pass` / `FAIL` / `skipped` / `cancelled` / `-`) and a
     legend, plus a "last updated" footer with a link to this
     workflow's run for provenance.
  5. `listForRepo(state: 'open', labels: 'nightly-status')` → if
     an issue exists, `issues.update(body: ...)`; else
     `issues.create` with title `[nightly-status] nightly
     cross-browser matrix status` and the label attached.

Table format (rendered example, seven-day window with a mid-week
Firefox+WebKit slip that recovered):

```
| Date       | Chromium | Firefox | WebKit | Run |
|------------|----------|---------|--------|-----|
| 2026-08-01 | pass     | pass    | pass   | [log](...) |
| 2026-07-31 | pass     | FAIL    | pass   | [log](...) |
| 2026-07-30 | pass     | FAIL    | FAIL   | [log](...) |
| 2026-07-29 | pass     | pass    | pass   | [log](...) |
| 2026-07-28 | pass     | pass    | pass   | [log](...) |
| 2026-07-27 | pass     | pass    | pass   | [log](...) |
| 2026-07-26 | cancelled | cancelled | cancelled | [log](...) |
```

An ASCII conclusion vocabulary (`pass` / `FAIL`) was chosen over
check-mark / ballot-x Unicode symbols to sidestep the mixed
"is this an emoji?" reading and match the project's plain-text
convention in workflow output.

Empty-history case: on a fresh repo before the first scheduled
`cross-browser.yml` run has completed, the table cell reads
`_No completed scheduled runs of \`cross-browser.yml\` yet._`.

## Label bootstrap

The `nightly-status` label is created on the first workflow fire
via the same `getLabel` / `createLabel` pattern the M27 dedupe
path uses for `toolchain-drift`. Colour `0e8a16` (green) —
distinct from `toolchain-drift`'s `e11d21` red so the two never
visually collide in a mixed label list.

No manual bootstrap needed. If a maintainer wants to change the
label colour or add categories (`p1-triage`, `blocker`, etc.),
edit the label in the GitHub UI once; the workflow only touches
the label on the first fire (subsequent runs `getLabel` and
short-circuit past `createLabel`).

## Permission grants

`.github/workflows/nightly-status.yml` requires:

- `contents: read` — default; the `github-script` inline JS only
  reads repo metadata via the REST API and does not touch the
  working tree.
- `issues: write` — needed to create the label (first fire), find
  or create the tracking issue, and rewrite its body on each fire.

This is a NEW grant on a NEW workflow. `cross-browser.yml` is
unchanged and keeps its `contents: read` scope only. Same
least-privilege pattern the M27 / M28 chain used to keep
`issues: write` off the detection jobs on `toolchain-check.yml`.

## Verification

1. `actionlint .github/workflows/nightly-status.yml` — clean. Also
   re-linted `ci.yml`, `publish.yml`, `cross-browser.yml`, and
   `toolchain-check.yml` — all still clean.
2. `node --check` on the extracted `github-script` inline JS
   (wrapped in an `async function` for standalone parse) — clean.
3. Simulation trace: mocked `listWorkflowRuns` +
   `listJobsForWorkflowRun` against a seven-run history including
   an all-green run, a partial-red run, a full-red run, three more
   all-green runs, and a fully cancelled run. The script produces
   the expected table with `pass` / `FAIL` / `cancelled` symbols
   in the right columns and a `create` call on the empty-issue
   branch. Empty-history branch (`runs.length === 0`) produces the
   fallback italic sentence.
4. `scripts/m11-cross-session-e2e.sh` — **not re-run.** This
   milestone ships zero changes to source, WIT, patches, generated
   bindings, or runtime bytes. It is a new CI workflow file and by
   construction cannot flip the M11 baseline — the e2e script does
   not read `.github/workflows/`. Same rationale M25-M29 used for
   the same class of CI-only change.

## Files

- `.github/workflows/nightly-status.yml` — new. Daily 10:00 UTC
  fire + `workflow_dispatch`. `github-script@v7` step reads the
  last seven scheduled `cross-browser.yml` runs and rewrites the
  body of the `nightly-status` tracking issue with a markdown
  table.
- `docs/milestone-30-nightly-badge.md` — this file.

## M31 follow-up

**README badge (Option B).** A shields.io endpoint (or a self-
hosted `nightly.svg` committed alongside the workflow) reflecting
"last N nightlies green" would give at-a-glance signal on the
repo landing page. Deferred here because Option A alone answers
the mid-week-regression question (that was the actual M29 gap)
and adding a commit-on-every-daily-fire path to `README.md` costs
`git log` noise for a signal that duplicates a table already one
click away. Revisit if maintainers report clicking the label
search or the pinned issue often enough that the extra
landing-page pill would earn its keep.

Optional shape when it lands: a second `github-script` step in
this same workflow that computes a `passing / 7` fraction, writes
a shields.io endpoint JSON to `.github/badges/nightly.json`,
commits it with `[skip ci]`, and requires an added `contents:
write` grant. Or use the shields.io dynamic-badge endpoint
against the tracking issue body itself, which avoids the commit
path entirely at the cost of a shields.io round-trip per
README render.
