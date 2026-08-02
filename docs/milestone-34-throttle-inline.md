---
milestone: M34-throttle-inline
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M33-throttle-ci
  - M32-issue-footer
followup_milestones:
summary: |
  Inline throttle-probe `path=<X>` classification on the nightly-status
  issue body — CI-only extension of the M33 `throttleSection` block that
  downloads the latest scheduled `throttle-probe.yml` run's
  `throttle-probe-result` artifact and stamps `path` / `ratio` fields
  directly into the tracking-issue body, plus a `throttle` sub-object
  in the M32 footer JSON so future consumers can read the same
  committed source of truth.
---
# Milestone 34 — inline the throttle-probe `path=<X>` classification on the nightly-status issue

**Status:** Shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

**Follow-up chain:** M22-upstream-drops -> ... -> M31-wasm-blockfirst
-> M32-throttle-probe -> M33-throttle-ci -> **M34-throttle-inline**
(this milestone).

Closes the M33-throttle-ci M34-followup called out in
`docs/milestone-33-throttle-ci.md`:

> Fold the throttle-probe classification into the nightly-status
> tracking-issue body directly (rather than requiring a click-through
> to the workflow run's step summary), if a maintainer or downstream
> consumer starts routinely needing the `path=<X>` value inline. The
> implementation shape is small — extend the M33 `throttleSection`
> block to call `github.rest.actions.listWorkflowRunArtifacts` for
> the latest scheduled `throttle-probe.yml` run, find the
> `throttle-probe-result` artifact, download it via
> `github.rest.actions.downloadArtifact` (returns a redirect to a
> short-lived URL that resolves to a zip), extract the JSON in-memory,
> parse, and inline the `path` / `ratio` fields into the section.

Also picks up the M32-issue-footer M33 followup suggestion that "if
a second consumer beyond the tracking-issue roll-up materialises",
extending the M32-footer JSON with a `throttle` sub-object lets both
consumers read the same committed source of truth without either
doing artifact download independently.

## What landed

One extended file, one new landing doc:

| Path | Role |
| ---- | ---- |
| `.github/workflows/nightly-status.yml` (extended) | `throttleSection` block now calls `listWorkflowRunArtifacts` -> `downloadArtifact` -> extracts the `throttle-probe-result.json` from the zip and renders a `Classification: **path=X**` line inline in the tracking-issue body. Also extends the M32-footer JSON payload with a `throttle` sub-object populated from the same artifact. |
| `docs/milestone-34-throttle-inline.md` (this file) | Landing doc: artifact-download design, fallback behaviour, M32-footer schema extension. |

## Design

### Artifact download

Inside the same `try` that already queried
`listWorkflowRuns({workflow_id: 'throttle-probe.yml', ...})`, a
nested `try` performs the three-step download:

1. `github.rest.actions.listWorkflowRunArtifacts({owner, repo, run_id: latest.id, per_page: 50})`.
2. `artifacts.find(a => a.name === 'throttle-probe-result')` — bail
   (`throw`) if not present or expired, so the outer catch renders
   the M33 click-through-only fallback.
3. `github.rest.actions.downloadArtifact({owner, repo, artifact_id, archive_format: 'zip'})`
   — octokit follows the 302 to the signed URL and returns the zip
   bytes as `data` (ArrayBuffer).

The zip is written to `os.tmpdir()` and extracted with
`execFileSync('unzip', ['-p', tmpZip, 'throttle-probe-result.json'])`.
`unzip` is preinstalled on `ubuntu-latest` runners so no dependency
add is needed; `-p` prints the named entry to stdout with no scratch
extract dir. The tmp zip is unlinked in a `finally` so a mid-parse
throw doesn't leak files across runs.

The parsed JSON (`throttleResult`) then feeds two consumers in the
same pass: the human-readable `Classification: **path=X**` line in
the throttleSection markdown, and the `throttle` sub-object on the
M32-footer JSON. Both consumers reading the same
`throttleResult` object avoids the drift risk the M33 followup
warned about when it suggested widening the footer schema.

### Fallback behaviour

Failure modes handled by falling back to the M33 click-through
rendering:

- `listWorkflowRunArtifacts` returns no matching artifact (probe
  run went red before its `Upload probe result JSON` step).
- The matching artifact has `expired: true` (past the 30 d
  retention configured in `throttle-probe.yml`).
- `downloadArtifact` throws (auth, transient 5xx, GitHub outage).
- `unzip` exits non-zero (corrupt zip, missing entry).
- `JSON.parse` throws (malformed content).

Any of the above logs a single line to the update-run log
(`throttle-probe artifact download failed (falling back to
click-through only): <reason>`) and leaves `throttleResult = null`,
which the render step interprets as "use the M33 wording and set
`footer.throttle = null`". The whole workflow stays green — the
inline `path=X` is a nice-to-have, not a signal the roll-up depends
on for correctness.

`throttle` is set to `null` (not omitted) in the failure case so a
future consumer can distinguish "artifact-download failed this
run" from "field not present in this schema version".

### Rendered addition to the tracking-issue body

On a successful download the section reads:

```markdown
## Throttle probe (M33 / M34)

Latest scheduled `throttle-probe.yml` run with the M34-inlined
`path=<canonical|fanout|none>` classification.

| Date       | Result | Run |
|------------|--------|-----|
| 2026-08-02 | pass   | [log](https://github.com/.../actions/runs/999999) |

Classification: **path=canonical** — M22 -> M32 canonical trigger
chain closed on wasm (kernel-level backpressure reaches TX pipeline).
ratio=`3.14`, envThrottled=`1`.
```

On failure (missing / expired / download error) the intro line
degrades to "Click through for the `path=<canonical|fanout|none>`
classification in the run's step summary (M34 artifact download
failed; see `nightly-status.yml` run log)." and the table row is
still rendered; the `Classification:` line is omitted.

### M32-footer schema extension

Existing footer payload extended with a `throttle` sub-object:

```json
<!-- M32-footer: {
  "schemaVersion": 1,
  "greens": 21,
  "total": 21,
  "color": "brightgreen",
  "message": "21/21 green",
  "lastRun": "2026-08-02T10:00:00.000Z",
  "workflowRunId": "999999",
  "throttle": {
    "path": "canonical",
    "ratio": "3.14",
    "envThrottled": "1",
    "runUrl": "https://github.com/tegmentum/zenoh-wasm/actions/runs/777",
    "lastRun": "2026-08-02T04:15:00Z"
  }
} -->
```

`schemaVersion` stays at `1` because the change is additive — the
M32 landing doc's "bump only on non-additive change" rule applies.
Existing consumers that only read
`schemaVersion` / `greens` / `total` / `color` / `message` /
`lastRun` / `workflowRunId` keep working unchanged; consumers that
know about `throttle` can pluck it directly. `null` when the
artifact download failed (never omitted), so a consumer can
distinguish "no throttle data this update" from "field not present
in this schema version".

Field mapping from the artifact JSON to `footer.throttle`:

| footer.throttle.  | source in throttle-probe-result.json | notes |
|-------------------|--------------------------------------|-------|
| `path`            | `.path`                              | `canonical` / `fanout` / `none` / `unknown` |
| `ratio`           | `.ratio`                             | string, e.g. `"3.14"`; `""` when probe crashed pre-OK |
| `envThrottled`    | `.envThrottled`                      | `"0"` / `"1"` |
| `runUrl`          | `.runUrl`                            | click-through to the throttle-probe run |
| `lastRun`         | `.lastRun`                           | ISO-8601 timestamp of the throttle-probe run's extract step |

Deliberately does NOT copy the full `.okLine` field into the
footer — the raw success line is long, contains embedded quotes,
and its component fields are already parsed out. A consumer that
wants the raw line can hit the artifact directly.

## Verification

- `actionlint .github/workflows/nightly-status.yml` — clean.
- `actionlint .github/workflows/throttle-probe.yml` — clean.
- `node --check` on the extracted inline github-script body — clean.
- End-to-end simulation of the extended script against a fake
  `github` / `context` (see
  `.claude/worktrees/*/scratchpad/m34-simulate.mjs` at authoring
  time) exercised four scenarios:
  - `canonical` — artifact present with `path: "canonical"`.
    Body includes `Classification: **path=canonical** — ...`;
    footer.throttle.path === "canonical".
  - `fanout` — artifact present with `path: "fanout"`.
    Body includes `Classification: **path=fanout** — ...`;
    footer.throttle.path === "fanout".
  - `missing` — `listWorkflowRunArtifacts` returns `[]`.
    Body includes "M34 artifact download failed; see
    `nightly-status.yml` run log" fallback wording; footer.throttle
    === null.
  - `download-error` — `downloadArtifact` throws.
    Same fallback wording; footer.throttle === null.
  All four preserved the pre-existing M32-footer fields
  (schemaVersion / greens / total / color / message / lastRun /
  workflowRunId), so the schema extension is strictly additive.
- Baseline preserved: `scripts/m11-cross-session-e2e.sh` — 20/25
  (CI-only change, cannot regress source behaviour). Local worktree
  exits rc=3 on the patch-canary check because patches are not
  applied in this worktree; this predates M34 and is orthogonal to
  the workflow edit.

Cannot verify actual `downloadArtifact` + `unzip` behaviour without
running the workflow on a scheduled fire; the first
`workflow_dispatch` or nightly 10:00 UTC fire after landing is the
empirical check. Rollback is trivial: revert the nightly-status
extension.

## Not in scope

- **Multi-run trend.** Section still shows a single row (the latest
  scheduled run). A per-day trend of `path=<X>` over the retention
  window would require paginating N runs, downloading N artifacts,
  and building a table — much heavier for a signal that moves at
  most a few times per quarter. Revisit only if a maintainer starts
  wanting the trend.
- **Bumping M32-footer `schemaVersion`.** The change is additive
  (new optional sub-object), so per the M32 landing doc's rule the
  version stays at `1`. First non-additive change (e.g. renaming a
  field or changing its type) drives the bump discussion.
- **Copying `.okLine` into the footer.** Redundant with the parsed
  `path`/`ratio`/`envThrottled` fields, and long enough to bloat
  the footer noticeably. A consumer that needs the raw line hits
  the artifact JSON directly.
- **Retry on transient failure.** The fallback already renders a
  useful section; a retry loop would slow the roll-up down every
  time the throttle-probe artifact is genuinely missing (probe went
  red pre-upload). If flakiness on `downloadArtifact` becomes a
  routine occurrence, a single retry with 5 s backoff is a small
  addition.

## M35-followup

**Emit a shields.io endpoint JSON for the throttle classification**
(analogous to `.github/badges/nightly.json` for the cross-browser
matrix). The M32-footer `throttle` sub-object now carries all the
inputs a badge would need — a `label: "throttle"` /
`message: "path=canonical"` /
`color: <green|yellow|orange>` mapping (canonical -> green, fanout
-> yellow, none/unknown -> orange) would sit at
`.github/badges/throttle.json` and render as a second badge in
`README.md`. Deferred here because the tracking-issue inline
already surfaces the classification to maintainers, and a
top-level README badge for a research-grade nightly signal has
diminishing value beyond the existing nightly cross-browser badge.
Revisit if a downstream consumer explicitly asks for a
shields.io-shaped rollup of the throttle classification.

## Deliverables

- `.github/workflows/nightly-status.yml` — throttleSection block
  extended with artifact download; M32-footer payload extended
  with `throttle` sub-object.
- `docs/milestone-34-throttle-inline.md` — this landing.
