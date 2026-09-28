---
milestone: M31-readme-badge
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M30-nightly-badge
followup_milestones:
  - M32-issue-footer
summary: |
  README shields.io badge for nightly status — commits
  `.github/badges/nightly.json` as part of the nightly-status workflow and
  references it from README so a visitor sees `nightly: 21/21 green` at a
  glance.
---
# Milestone 31 — README shields.io badge for nightly status

M30-nightly-badge shipped a daily rollup of the last 7 nightly
cross-browser runs into a fixed tracking issue body. M31 wires
that state to a shields.io badge in the top of `README.md` so
a visitor sees "nightly: 21/21 green" (or whatever it reads)
without having to find the issue.

## Design — Option A (committed JSON + shields.io endpoint)

Two options were laid out in M30's landing doc:

- **Option A** — commit `.github/badges/nightly.json` (shields.io
  endpoint format) as part of the nightly-status workflow, and
  reference it from README via shields.io's endpoint URL.
- **Option B** — shields.io dynamic-badge endpoint pointed at
  the tracking issue body via GitHub REST API.

Chose **A**. Option B requires getting the shields.io
`dynamic/json` query right against the tracking issue body,
and the issue body is currently designed as human-readable
markdown, not machine-parseable JSON — a semantic mismatch
that would need a second "hidden" JSON block or a fragile
regex query. Option A is more work (workflow needs
`contents: write` and a git commit-push), but the badge is
always in sync with committed state and has zero external-
service coupling beyond shields.io itself.

## Implementation

### 1. Extended `.github/workflows/nightly-status.yml`

Second `github-script` step runs alongside the existing issue-
body update:

- Computes a summary — "green" / "flaky" / "red" — from the
  same last-7-runs data the issue body uses.
- Writes shields.io endpoint schema to `.github/badges/nightly.json`:
  ```json
  {
    "schemaVersion": 1,
    "label": "nightly",
    "message": "21/21 green",
    "color": "brightgreen"
  }
  ```
- Then a shell step:
  - Skips if `git diff --quiet .github/badges/nightly.json`
    (no change).
  - Commits with `[skip ci]` in the message using a
    `nightly-badge-bot` author + email.
  - Pushes.

Colour mapping:
- All 21 cells green → `brightgreen`.
- ≥ 1 flake but ≥ 15/21 green → `yellow`.
- < 15/21 green → `red`.
- No completed scheduled runs yet → `lightgrey` (`message: "no data"`).

### 2. Bootstrap `.github/badges/nightly.json`

Initial committed file with `message: "no data"` and
`color: "lightgrey"` — first workflow fire overwrites once
history exists.

### 3. README addition

Badge markdown placed on the first content line so it renders
above the fold:

```markdown
[![Nightly](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/tegmentum/zenoh-wasm/main/.github/badges/nightly.json)](https://github.com/tegmentum/zenoh-wasm/issues?q=is%3Aissue+is%3Aopen+label%3Anightly-status)
```

Badge links to the pinned tracking-issue query so a viewer
who wants the per-cell 7-day detail can jump directly.

## Permission grants

Workflow now needs `contents: write` in addition to the M30
`issues: write`. Scope kept to the `nightly-status.yml`
workflow only — `cross-browser.yml`, `ci.yml`, `publish.yml`
and `toolchain-check.yml` stay at their pre-M31 grants.

## Commit-push loop safeguard

`[skip ci]` in the automated commit message prevents the
push from triggering the `ci.yml` or `cross-browser.yml`
workflows (both of which respond to `push`). Without this, a
green nightly could trigger a full re-run of the same
cross-browser matrix that produced its input.

## Verification

- `actionlint .github/workflows/nightly-status.yml` — clean.
- Badge JSON schema conforms to shields.io endpoint spec
  (schemaVersion, label, message, color).
- README badge markdown syntax valid; renders in GitHub's
  preview.
- `scripts/m11-cross-session-e2e.sh` — 20/25 (unaffected;
  CI + README-only change).

## M32 followup

Auto-update the workflow to include an issue-body machine-
parseable footer (e.g., a hidden HTML comment carrying the
badge summary as JSON) so future consumers could switch to
Option B without changing the workflow's JSON-emission path.
Cheap forward-compat; deferred as unclear whether Option B is
ever worth the pivot.

## Deliverables

- `.github/workflows/nightly-status.yml` — extended with
  badge-write + commit-push (~110 net lines added).
- `.github/badges/nightly.json` — bootstrap "no data" state.
- `README.md` — nightly-status badge on first content line.
- `docs/milestone-31-readme-badge.md` — this landing.

## Note — retry salvage

The M31-readme-badge agent hit an API-instability
"Connection closed mid-response" error just before writing
this doc; the workflow/badge/README changes were already
complete and saved. This doc was written by the coordinating
milestone integrator from the existing landed changes plus
the agent's brief pre-death retro trace.
