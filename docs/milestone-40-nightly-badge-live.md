---
milestone: M40-nightly-badge-live
date: 2026-08-02
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M38-throttle-nightly
followup_milestones:
summary: |
  Live-validate the M38-throttle-nightly badge integration. First
  scheduled fire of the extended rollup returned HTTP 403 on
  `actions:read`; added the missing permission grant and broadened
  the throttled-stress query to include maintainer `workflow_dispatch`
  seeding so the M38 doc's own validation recipe actually works.
---
# Milestone 40 — live validation of the M38 throttle-nightly badge

**Status:** shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

The M38-throttle-nightly landing doc deferred live validation to a
future maintainer session per its "Do NOT actually trigger a live
CI run" instruction. This milestone runs that validation and
patches the two issues the first live fire surfaced.

## Findings summary

| Finding | Category | Fix landed here? |
| ------- | -------- | ---------------- |
| First scheduled fire of `nightly-status.yml` at 2026-08-02T11:10Z failed with `HttpError: Resource not accessible by integration` on `listWorkflowRuns` — token lacked `actions:read`. | M38 blocker | Yes — added `actions: read` to `permissions:`. |
| M38 doc's manual-seeding recipe (`gh workflow run throttled-stress.yml --ref main` → `gh workflow run nightly-status.yml --ref main`) never surfaced the dispatched throttled-stress run in the rollup because the query filtered on `event: 'schedule'` only. | M38 recipe gap | Yes — broadened the throttled-stress query to merge scheduled fires with main-branch `workflow_dispatch` runs. |
| Shields.io endpoint at `https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/tegmentum/zenoh-wasm/main/.github/badges/nightly.json` returned `custom badge: resource not found` because `tegmentum/zenoh-wasm` is a private repo and `raw.githubusercontent.com` denies anonymous requests. | Pre-existing M31 latent bug (repo visibility, not badge shape) | No — out of M40 scope. See "M41-followup" below. |
| `throttled-stress.yml` run itself failed at the patch-canary step (`patch 0050 (M33-dropnotice) not applied (drop_notice module canary missing)`), exit code 3, before any probe iteration ran. | Pre-existing M37 workflow gap (patch-apply doesn't distinguish `already applied` from `does not apply`) | No — out of M40 scope. Documented as a finding so the FAIL row in the tracking issue is expected rather than surprising. |

## The two workflow-YAML fixes

Both changes are additive edits to `.github/workflows/nightly-status.yml`.

### 1. Add `actions: read` to `permissions:`

The M38 landing doc claimed:

> The new `listWorkflowRunArtifacts` + `downloadArtifact` calls
> needed for the throttled-stress rollup use `actions:read`, which
> is included in the default `GITHUB_TOKEN` scope for `contents:`
> reads.

That is incorrect. When a workflow declares an explicit
`permissions:` block, GitHub Actions reduces the `GITHUB_TOKEN`
scope to exactly what is listed — the default-token behaviour no
longer applies. With just `contents: write` + `issues: write`,
the token has zero `actions:*` access, and every
`github.rest.actions.listWorkflowRuns`,
`github.rest.actions.listWorkflowRunArtifacts`, and
`github.rest.actions.downloadArtifact` call returns
`403 Resource not accessible by integration` with response
header `x-accepted-github-permissions: actions=read`.

M40 adds `actions: read` explicitly. The M31 `contents: write`
(for the badge commit-push) and the M30 `issues: write` (for the
tracking issue rewrite) grants are unchanged.

### 2. Broaden the throttled-stress query to include `workflow_dispatch`

The pre-M40 throttled-stress query:

```javascript
github.rest.actions.listWorkflowRuns({
    ...,
    workflow_id: 'throttled-stress.yml',
    event: 'schedule',
    status: 'completed',
    per_page: historyLimit,
});
```

The M38 landing doc's validation recipe:

> - `gh workflow run throttled-stress.yml --ref main` to seed a
>   first cell
> - `gh workflow run nightly-status.yml --ref main` to trigger the
>   rollup

`gh workflow run` produces a `workflow_dispatch` event, which the
`event: 'schedule'` filter excluded. Result: a maintainer following
the M38 recipe would see the workflow succeed and the rollup
succeed, but the throttled-stress table would still show
`_No completed scheduled runs of `throttled-stress.yml` yet._`
even after their dispatched run completed. The first empirical
validation of the throttled-stress cell was gated on tomorrow
morning's 05:00 UTC scheduled fire.

M40 folds a second `workflow_dispatch` (`branch: 'main'`) query
alongside the pre-existing `schedule` query, merges the two arrays,
sorts by `run_started_at` descending, and takes the first
`historyLimit`. The main-branch filter keeps a hypothetical
PR-branch dispatch from polluting the table. Cross-browser query
left as `event: 'schedule'` untouched — it already sees its
scheduled fire and cross-browser also runs on `push`, so
broadening it symmetrically would risk flooding the table with PR
merges.

## Live validation timeline

All timestamps 2026-08-02, UTC.

| Step | Wall clock | Duration | Outcome |
| ---- | ---------- | -------- | ------- |
| Dispatch `throttled-stress.yml --ref main` | 16:44:48Z | -- | run [30757320332](https://github.com/tegmentum/zenoh-wasm/actions/runs/30757320332) queued |
| Push M40 fix commit `ccf0db1` to `main` | ~16:49:53Z | -- | -- |
| Dispatch `nightly-status.yml --ref main` (validate `actions:read` fix; throttled-stress not yet complete) | 16:50:36Z | -- | run [30757544528](https://github.com/tegmentum/zenoh-wasm/actions/runs/30757544528) queued |
| `nightly-status.yml` run 1 completes | 16:50:56Z | ~20s | success; badge `3/3 green` brightgreen (0 throttled cells; wrapper still in-flight) |
| `throttled-stress.yml` run completes | 16:51:49Z | ~7 min 1s | failure — preflight patch-canary rc=3 before any iteration |
| Dispatch `nightly-status.yml --ref main` (validate throttled-stress row surfacing) | 16:52:38Z | -- | run [30757618649](https://github.com/tegmentum/zenoh-wasm/actions/runs/30757618649) queued |
| `nightly-status.yml` run 2 completes | 16:52:52Z | ~14s | success; badge shifted to `3/4 green` yellow (1 throttled FAIL cell folded in) |

Total elapsed from first dispatch to full validation: ~8 minutes.

## Observed badge JSON transitions

**Before any M40 fix (from the 2026-08-02T11:10Z scheduled fire that failed):**

```json
{
  "schemaVersion": 1,
  "label": "nightly",
  "message": "no data",
  "color": "lightgrey"
}
```

(pre-existing state; workflow never completed a successful run so
`nightly.json` still held the M31 bootstrap value.)

**After M40 fix + nightly-status run 1 (cross-browser only, throttled-stress not yet complete):**

```json
{
  "schemaVersion": 1,
  "label": "nightly",
  "message": "3/3 green",
  "color": "brightgreen"
}
```

**After M40 fix + throttled-stress FAIL + nightly-status run 2:**

```json
{
  "schemaVersion": 1,
  "label": "nightly",
  "message": "3/4 green",
  "color": "yellow"
}
```

The `3/4` denominator is `3 browser cells + 1 throttled-stress cell = 4`, exactly the per-cell counting the M38 landing doc's "Counting semantics" section defined. Colour shifted from `brightgreen` (all green) to `yellow` (>= 50% green) per the M31 thresholds M38 preserved.

## Observed tracking-issue body

Post-M40, post-second nightly-status run. `throttled-stress` section rendered exactly as the M38 doc's "Tracking-issue body layout" section specified:

```markdown
## Throttled stress (M37 / M38)

Nightly `throttled-stress.yml` matrix cell — last 7 scheduled runs. The `Canonical` column shows `canonicalCount / iterations` from the uploaded `throttled-stress-result` artifact; `-/-` means the artifact was not available (preflight failure, expired retention, or download error).

| Date       | Throttle | Canonical | Run |
|------------|----------|-----------|-----|
| 2026-08-02 | FAIL     | 0/0       | [log](https://github.com/tegmentum/zenoh-wasm/actions/runs/30757320332) |

`pass` — canonical path reached (`canonicalCount >= 1`) · `flaky` — wrapper ran but no iteration hit `path=canonical` · `FAIL` — preflight or probe failed to start · `skipped` / `cancelled` — cell did not run · `-` — job absent from run
```

Cross-browser section, throttle-probe section, and closing timestamp all unchanged from their M30 / M34 / M32 shapes. The section ordering matches the M38 doc's spec: cross-browser first, throttled-stress second, throttle-probe third.

Footer JSON (the `<!-- M32-footer: ... -->` hidden comment) carried the M38-added `throttleStress` sub-object with per-run classifications:

```json
{
  "schemaVersion": 1,
  "greens": 3,
  "total": 4,
  "color": "yellow",
  "message": "3/4 green",
  "lastRun": "2026-08-02T16:52:45.582Z",
  "workflowRunId": "30757618649",
  "throttle": { "path": "unknown", "ratio": "", "envThrottled": "", "runUrl": "...", "lastRun": "..." },
  "throttleStress": {
    "cells": 1,
    "greens": 0,
    "flakies": 0,
    "fails": 1,
    "runs": [
      {
        "date": "2026-08-02",
        "result": "FAIL",
        "canonicalCount": 0,
        "iterations": 0,
        "runUrl": "https://github.com/tegmentum/zenoh-wasm/actions/runs/30757320332"
      }
    ]
  }
}
```

`schemaVersion` stayed at 1 per the M32 additive-change rule.

## Match against M38's expected JSON transitions

M38's landing doc laid out four canonical states with mocked
inputs. Live validation only exercised two of them (bootstrap
partial + the "FAIL cell surfaces in yellow" transition). The
observed output matches those two exactly:

| M38 state | Live-observed | Match |
| --------- | ------------- | ----- |
| State 2 — mixed (`23/28 green` yellow) — badge shape | Live badge `3/4 green` yellow — same shape, denominator dynamic per M30 bootstrap semantics | Same message format, same colour rule, same per-cell counting |
| State 4 — no-data (`"no data"` lightgrey) | Pre-M40 badge, before any successful nightly-status fire | Same shape |

State 1 (`28/28 green`) and State 3 (`0/28 green`) require 7 days
of accumulated matrix history and were not exercised. Both are
covered by the M38 simulator's 7-state trace and by the same
badge-computation code path the two observed transitions
exercised — the denominator is dynamic and the colour thresholds
are the only branch that differs, both of which are unit-tested
by the M38 simulator.

## Shields.io render — pre-existing latent bug (out of scope)

```bash
curl -s -L 'https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/tegmentum/zenoh-wasm/main/.github/badges/nightly.json' \
    | grep -oE 'aria-label="[^"]*"'
# → aria-label="custom badge: resource not found"
```

The badge JSON at `.github/badges/nightly.json` is committed correctly
(observed above), but shields.io cannot fetch it because
`tegmentum/zenoh-wasm` is a private repository and
`raw.githubusercontent.com` denies anonymous requests. This is a
pre-M38 latent bug in the M31-readme-badge design — M31 assumed
public repo visibility, which was correct at M31 landing and has
since flipped. Not a regression introduced by M38 or M40; see
"M41-followup" below.

## Not in scope

- **Fix the throttled-stress patch-apply failure.** The
  `throttled-stress.yml` run's `Apply zenoh patches 0001..` step
  suppresses `git apply --check` stderr into
  `/dev/null` and prints a single "skipping X (already applied
  or does not apply)" line for every patch. When patch 0050
  legitimately fails to apply (e.g. a preceding patch has moved
  the target hunks), the step emits the same silent-skip message
  as the "already applied" happy path, and the M36 wrapper's own
  canary catches the missing module a step later. Fixing that
  ambiguity is an M37/M40+X follow-up; the M40 doc records the
  observed FAIL as expected data rather than a M40 regression.
- **Make the repo public / route the badge through a proxy.**
  Making the repo public is a repo-level policy call outside a
  CI validation task. Routing the badge JSON through a public
  proxy (e.g. a small Cloudflare Worker or GitHub Pages) is a
  workable alternative but a whole design decision of its own,
  captured as an M41-followup.
- **Retrigger `throttled-stress.yml` to try for a green cell.**
  The patch-apply failure is deterministic on the current tree;
  a re-dispatch would produce another FAIL row, not new signal.
  A future milestone that fixes the patch-apply step is the
  right place to observe the first `pass` row.

## M41-followup

**Publicise the badge JSON despite the private repo.** Two
mechanically-viable options:

- **Small proxy Worker.** A public Cloudflare Worker (or similar)
  that fetches the badge JSON from the private repo using a
  narrowly-scoped token and re-serves it publicly. shields.io
  then endpoints off the Worker's public URL. Adds one external
  dependency but zero repo-visibility change.
- **GitHub Pages branch.** Publish the badge JSON to a
  `gh-pages` branch (public even when the main repo is private,
  provided Pages is enabled). shields.io endpoints off the
  `github.io` URL. No external dependency but requires enabling
  Pages on the private repo and an extra push step in the workflow.

Not lifted into M40 because both changes touch the M31 landing-
doc design (shields.io endpoint URL, workflow permission surface)
and want their own milestone slot for the trade-off write-up.

**Fix the throttled-stress patch-apply silent-skip.** As
documented in "Not in scope" above, the current
`git apply --check ... 2>/dev/null` pattern conflates two
outcomes. A small additive fix — capture stderr and if `--check`
fails, distinguish "patch already applied" from "patch conflicts
with current tree" by grepping the stderr — would surface a real
patch conflict at the workflow step level rather than deep inside
the M36 wrapper's canary. Same pattern applies to all workflows
that use this apply-loop shape (`ci.yml`, `cross-browser.yml`,
`throttle-probe.yml`, `throttled-stress.yml`).

## Verification

- `python3 -c 'import yaml; yaml.safe_load(open(".github/workflows/nightly-status.yml"))'` — clean.
- Extracted the inline `github-script` body from the fixed workflow, wrapped in `async function testWrapper(github, context) { ... }`, and ran `node --check` on it — clean.
- Live end-to-end: dispatch `throttled-stress.yml`; dispatch `nightly-status.yml` before completion (validates permission fix in isolation); dispatch `nightly-status.yml` after completion (validates throttled-stress row surfacing) — both `nightly-status.yml` runs succeeded, badge JSON transitioned as expected, tracking issue body updated as expected.

## Retro

The M38 landing doc's "cannot fire live" simulator strategy
correctly caught every logic-shape issue with the badge counting
and issue-body layout, but it could not catch the two issues M40
found because both are properties of the GitHub Actions runtime
environment, not of the JS itself:

1. **Permission scoping.** The workflow's `permissions:` block
   is opaque to the JS running under it. A local `node --check`
   plus a simulator run against mocked `github.rest.*` shapes
   cannot observe the 403 that a real GITHUB_TOKEN's reduced
   scope produces at API call time.
2. **Event-type filtering matching the seeding recipe.** The
   simulator mocked `listWorkflowRuns` to return an array of
   fake runs; it did not model the `event:` query parameter's
   actual effect on which runs are surfaced. A maintainer
   following the M38 recipe hits this mismatch on first attempt.

Both are cheap to catch in-CI: the first would need a
`gh workflow run nightly-status.yml --ref main` on a branch with
the `actions: read` grant removed to reproduce the 403; the
second is caught by the exact recipe the M38 doc printed. M40
now runs both.

The throttled-stress `FAIL` classification path (probe never
reached iteration 1, wrapper exit code 3, artifact JSON with
`iterations: 0`) turned out to be a useful M40 test vector — the
M38 simulator covered it with a mocked "no iterations" artifact
but did not exercise the end-to-end wiring from artifact upload
→ artifact download in the rollup → `flaky vs FAIL` branch. That
path is now empirically validated as well as simulated.
