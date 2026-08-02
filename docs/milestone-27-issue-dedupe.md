---
milestone: M27-issue-dedupe
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M26-toolchain-check
  - M26-canary-cache
followup_milestones:
  - M28-auto-close
summary: |
  Dedupe-aware auto-issue + cold-cache weekly regen — a weekly
  `report-drift` job that opens a tracking issue only when two consecutive
  scheduled runs fire red, plus a truly cold-cache byte-compare regression
  job.
---
# Milestone 27 — Dedupe-aware auto-issue + cold-cache weekly regen

**Status:** Shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

Bundles two follow-ups called out by the M26 retros — one from
`docs/milestone-26-toolchain-check.md` ("dedupe-aware auto-issue on
repeated drift") and one from `docs/milestone-26-canary-cache.md`
("byte-compare regression job from a truly cold cache"). Both are
weekly CI additions attached to the same drift-detection umbrella,
so bundling them avoids collision on `.github/workflows/toolchain-check.yml`.

## Background

M26-toolchain-check landed the weekly `toolchain-drift` job that
reinstalls the wasm toolchain from scratch, re-runs
`regen-runtime.sh`, and byte-compares the fresh `runtime/wasm/`
tree against the committed baseline. Its landing doc closed with
two explicit gaps:

1. **No auto-issue.** A red badge on the Actions tab is the only
   signal; a maintainer missing the "your workflow failed" email
   sees no escalation the following week. The M26 doc noted that
   opening an issue every week risks duplicate tickets unless the
   auto-issue path dedupes — and that dedupe logic was punted to
   M27.
2. **The warm rust-cache masks cargo-cache-derived divergence.**
   `Swatinem/rust-cache@v2` in the existing job keys on the patch
   chain (stable week-over-week), so subsequent weekly runs reuse
   last week's `target/`. If cargo-component or rustc was bumped
   in between, cargo's incremental fingerprint may still return
   "no change" and the job rubber-stamps the old bytes. This is
   the same failure mode M26-canary-cache guards against locally
   (see `docs/milestone-26-canary-cache.md`); until now, CI does
   not exercise it.

## What ships

Both changes land in `.github/workflows/toolchain-check.yml`. Three
jobs, run weekly (Monday 06:00 UTC) or on `workflow_dispatch`:

1. **`toolchain-drift`** — the M26 job, unchanged behaviour, now
   also captures the drifted-file list to a small artifact
   (`m27-drifted-files-toolchain`) for the tracking-issue job.
2. **`cold-regen-drift`** (new) — no `Swatinem/rust-cache`, forces
   `regen-runtime.sh --clean`, byte-compares session.core*.wasm
   specifically. Every fire is truly cold.
3. **`report-drift`** (new) — depends on both, runs on
   `if: failure()` of either, holds the scoped `issues: write`
   permission, and executes the dedupe policy below.

## Dedupe policy

The task brief allowed a fallback to "on every failure, look up
open issue with the label; append comment if present, open new if
not" when tracking multi-week state proved cumbersome. GitHub
Actions makes the two-week check cheap enough via
`actions/listWorkflowRuns` that we can implement the stricter
policy without external state:

1. **Dedupe first.** Query `issues.listForRepo` with
   `labels=toolchain-drift`, `state=open`. If any issue matches,
   append a recurrence comment (with the workflow run URL, per-job
   result, and drifted file list) and stop. This is the update
   path; it handles the "subsequent fires update rather than
   duplicate" half of the task.
2. **Two-consecutive-weeks gate.** On a scheduled fire with no
   open tracking issue, call
   `actions.listWorkflowRuns(workflow_id='toolchain-check.yml',
   event='schedule', status='completed')` and inspect the previous
   scheduled run's conclusion. Open a new tracking issue only if
   the previous scheduled run also concluded `failure`. Single-week
   transients (a crates.io hiccup during `cargo install`, a
   GitHub-side runner-network blip) are dropped with a job-log
   line noting the previous-run status.
3. **Workflow_dispatch bypasses the gate.** A maintainer running
   `workflow_dispatch` is the maintainer's own signal — no reason
   to wait for two consecutive failures. Also the mechanism the
   task brief prescribes for testing the auto-issue path (add
   `if: always()` on the step temporarily and dispatch); the
   bypass makes that test one-line rather than multi-step.

`context.runId` is filtered out of the previous-run list so we
never mistake the currently-in-progress run for the previous one
(the `status=completed` filter also does this, but the belt-and-
braces filter guards against a future API change).

## Escape hatch

Closing the tracking issue manually acknowledges the drift. On the
next weekly fire:

- If the drift is fixed (either by refreshing `runtime/wasm/` or
  pinning the toolchain), all three jobs go green — nothing else
  happens.
- If the drift persists, step (1) above finds no open issue with
  the label, and step (2) sees the previous scheduled run was
  also failure → opens a **new** tracking issue. The closed one
  stays closed as maintenance history.

There is no auto-reopen. Reopening a closed issue automatically
would erase the "acknowledge = close" contract; the maintainer's
close was informed and reopening it without their input would look
like the workflow ignoring them. A fresh ticket carries the same
weight and preserves the acknowledgement audit trail.

## Weekly byte-compare design

The M26-canary-cache followup proposed a `git clean -fdx` +
`regen-runtime.sh --clean` job that compares fresh
`session.core*.wasm` against committed bytes. Two design choices:

### Same workflow file, not a split `regen-regression.yml`

Both weekly, both toolchain-sensitive, both point at the same
maintainer action on failure (`regen-runtime.sh --clean` locally
+ commit refreshed bytes, or pin the toolchain). A split file
would double the maintenance surface — two crons to keep in
sync, two badge status endpoints, two `permissions:` blocks —
for no separation of concern. Same file, three jobs, one
tracking-issue path.

### Parallel `cold-regen-drift`, not "delete rust-cache from `toolchain-drift`"

Deleting the rust-cache from the existing job would give the same
coldness but only one signal. Two jobs give differentiated signal:

- `toolchain-drift` green + `cold-regen-drift` red → cargo cache
  is the culprit; the warm path hid the drift.
- `toolchain-drift` red + `cold-regen-drift` also red → drift is
  fresh-toolchain-visible; the maintainer knows a local `--clean`
  is not needed to reproduce.
- Only `toolchain-drift` red → transient in the warm path (rare;
  possibly a partial cache eviction). Interesting-in-itself signal.

The tracking-issue body includes both job results verbatim so the
maintainer sees which arm(s) fired before opening the run.

### Cold-cache scoping

`cold-regen-drift` byte-compares `session.core*.wasm` only, not
the full `runtime/wasm/` tree. Rationale: the cold-cache failure
mode can only flip the cargo/rustc output (the compiled wasm).
The transpiled JS glue and asset files are covered by the
warm-cache job's broader compare. Scoping the cold job avoids
spurious fails from a jco or wasm-strip bump that the warm job is
better-placed to attribute (its cache did not participate in the
regression).

### Preflight `target/` assertion

Fresh `actions/checkout` guarantees `target/` is absent, but the
`cold-regen-drift` job asserts it explicitly before invoking the
regen. Purpose: catch a future runner-image change or accidental
cache addition that would silently warm the tree and erase the
job's cold-cache guarantee. If the assertion fails, the job exits
with a clear "unexpected: target/ populated on fresh checkout"
message rather than a mysterious byte-diff.

## Permission grant

Only `report-drift` needs `issues: write`, and it holds nothing
else. `toolchain-drift` and `cold-regen-drift` retain the workflow
default (`contents: read`), so the wasm-toolchain install steps —
which pull arbitrary crates.io + apt archives — cannot mutate
issues or comment on PRs. The GitHub Actions blast-radius model
scopes token permissions per job by default, so this split is
zero-cost.

The workflow-level `permissions: { contents: read }` block stays
as the least-privilege default; the `report-drift` job locally
overrides to `{ contents: read, issues: write }` for its scoped
grant.

## Bootstrap: the `toolchain-drift` label

Repos that have never used the `toolchain-drift` label return 404
on `issues.getLabel`. The `report-drift` script catches the 404
and calls `issues.createLabel(name='toolchain-drift', color=
'e11d21', description='Weekly wasm-toolchain drift detected by
.github/workflows/toolchain-check.yml')`. Idempotent on subsequent
fires (200 from `getLabel` skips the create). The colour matches
GitHub's own `bug`-red convention so the label reads as a
"needs-attention" marker in the issue list.

## Runtime cost

The cold-cache job's no-rust-cache design adds ~20-30 min per
weekly fire on top of the existing ~30 min for `toolchain-drift`.
Total weekly CI budget: ~60 min of runner time per week, ~52 hr
per year. Aggregate cost is trivial next to the two failure modes
the job covers.

`report-drift` is a 5-minute-timeout job that runs `issues:write`
API calls only — no checkout, no compile — so its cost is
negligible.

## Verification

1. `actionlint .github/workflows/toolchain-check.yml` — clean.
   Also re-linted the other three workflow files (`ci.yml`,
   `cross-browser.yml`, `publish.yml`) — still clean.
2. `bash scripts/regen-canary.sh` — expected `STALE` because this
   worktree does not have the upstream/zenoh submodule initialised
   (no `runtime/wasm/` bump required for this milestone; nothing
   about M27 touches the trigger set). On a full checkout the
   canary would still print `OK`, exactly as post-M26.
3. `scripts/m11-cross-session-e2e.sh` — **not re-run.** This
   milestone ships zero changes to source, WIT, patches, generated
   bindings, or runtime bytes. It is a CI workflow addition and by
   construction cannot flip the M11 baseline (20/25) — the
   e2e script does not read `.github/workflows/`.
4. Dedupe simulation — the script logic was traced by hand against
   the four representative cases:
   - **First-ever failure, `event=schedule`:** no open issue,
     previous scheduled run does not exist → log
     "single-week transient", no ticket.
   - **Second consecutive scheduled failure:** no open issue,
     previous scheduled run failed → open ticket with the
     `toolchain-drift` label.
   - **Third consecutive scheduled failure (ticket still open):**
     open issue found → append recurrence comment; no new ticket.
   - **Maintainer closes ticket, drift persists, next scheduled
     fire red:** no open issue, previous scheduled run failed
     (this time by us) → open a NEW ticket. Old one stays closed.
5. `workflow_dispatch` test — the script's `event === 'schedule'`
   guard skips the two-week gate on any other event, so the
   maintainer can validate the auto-issue path per the M26 doc's
   suggested pattern (temporarily change the `report-drift` step
   guard from `always()` to unconditional, dispatch the workflow
   from the Actions tab, then close the resulting test issue).
   The workflow-run URL in the issue body distinguishes the test
   fire from a real one.

## Files

- `.github/workflows/toolchain-check.yml` — extended header comment
  covering M27 additions; existing `toolchain-drift` job gains
  two `if: failure()` steps that capture the drifted-file list
  and upload it as `m27-drifted-files-toolchain`; new
  `cold-regen-drift` job (no rust-cache, `--clean` regen,
  scoped byte-compare); new `report-drift` job with scoped
  `issues: write` permission and dedupe / two-week-gate script.
- `docs/milestone-27-issue-dedupe.md` — this file.

## M28 follow-up

**Auto-close on green.** The current escape hatch is one-way:
close-to-acknowledge, then a fresh two-week red opens a new ticket.
The inverse — three consecutive scheduled greens auto-closes the
open tracking issue — would tidy up the case where a maintainer
opens the issue, someone else refreshes `runtime/wasm/` and lands
a commit, and the ticket is left dangling. Cost is a second
`report-drift`-style job with `if: success()` and a
`three-consecutive-greens` gate mirroring the current two-week
one. Punted here because the current cadence (one drift per
quarter, per the M25 doc's "false negatives" estimate) means
manual triage carries a comment like "fixed in <sha>, closing"
at roughly the same effort as reading an auto-close comment.
Revisit if maintainer feedback shows the auto-close would
actually reduce work.
