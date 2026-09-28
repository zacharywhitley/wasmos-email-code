---
milestone: M32-issue-footer
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M31-readme-badge
followup_milestones:
summary: |
  Machine-parseable JSON footer on nightly-status issue body — the
  `nightly-status.yml` github-script step now stamps a hidden HTML-comment
  JSON footer carrying the badge summary so future consumers could switch
  to a dynamic-badge Option B without changing the workflow.
---
# Milestone 32 — machine-parseable JSON footer on nightly-status issue body

**Status:** Shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

Closes the M31-readme-badge M32-followup called out in
`docs/milestone-31-readme-badge.md`:

> Auto-update the workflow to include an issue-body machine-
> parseable footer (e.g., a hidden HTML comment carrying the
> badge summary as JSON) so future consumers could switch to
> Option B without changing the workflow's JSON-emission path.
> Cheap forward-compat; deferred as unclear whether Option B is
> ever worth the pivot.

## Design — hidden HTML-comment JSON footer

The `nightly-status.yml` github-script step already computes an
"X/N green" summary for the M31 shields.io badge JSON at
`.github/badges/nightly.json`. That same summary is now also
serialised into a hidden HTML comment appended to the tracking
issue body, so a future consumer can grep the issue raw body for
a stable machine-parseable payload without having to fetch the
committed badge JSON.

The footer takes the shape:

```markdown
<!-- M32-footer: {"schemaVersion":1,"greens":21,"total":21,"color":"brightgreen","message":"21/21 green","lastRun":"2026-08-02T10:00:00.000Z","workflowRunId":"999999"} -->
```

Placed on the last line of the issue body, after the existing
`Last updated: … — [this update run](…)` marker. HTML comments
are stripped by GitHub's markdown renderer, so the footer is
invisible to a human viewing the tracking issue but present in
the raw body served by
`GET /repos/{owner}/{repo}/issues/{number}` and by "raw" view.

### Payload schema

| Field           | Type    | Meaning                                                                                                        |
|-----------------|---------|----------------------------------------------------------------------------------------------------------------|
| `schemaVersion` | integer | Payload schema version. `1` today; bump if a future change is non-additive.                                    |
| `greens`        | integer | Number of the last 7 scheduled `cross-browser.yml` runs that were all-browser green.                           |
| `total`         | integer | Denominator — number of runs actually surfaced (0 while history is empty; ≤ 7).                                 |
| `color`         | string  | shields.io colour name (`brightgreen` / `yellow` / `orange` / `red` / `lightgrey`). Same value as badge JSON.  |
| `message`       | string  | Human summary — `"X/N green"` or `"no data"`. Same value as badge JSON `message`.                              |
| `lastRun`       | string  | ISO-8601 timestamp of the `nightly-status.yml` update run that produced this footer (not of the matrix run).   |
| `workflowRunId` | string  | `github.run_id` of the `nightly-status.yml` update run, for click-through to the update-run log.               |

The `schemaVersion` / `color` / `message` triple mirrors
`.github/badges/nightly.json` verbatim so a consumer that
already knows the shields.io endpoint schema needs no
translation. The added `greens` / `total` expose the underlying
counts (which the badge JSON encodes only inside `message`), and
`lastRun` / `workflowRunId` cross-reference the specific
nightly-status update run — useful for a consumer that wants to
know "was this footer produced by the run I just saw fire, or
by an older run I'm still reading a stale body from?".

### Why on the issue body and not (only) the badge JSON

Two consumers with different failure modes:

- The badge JSON lives on `main` and is fetched via
  `raw.githubusercontent.com`. A commit-push loop failure (auth,
  branch-protection tightening, GitHub outage) can leave the
  badge JSON stale-on-disk while the tracking-issue body update
  — a pure API write — succeeds.
- The tracking-issue body is rewritten via
  `github.rest.issues.update`; if that fails, the whole
  `github-script` step fails and the workflow surfaces red.

So a consumer that wants "the freshest signal the workflow
successfully emitted" should prefer the issue-body footer over
the committed badge JSON on days the commit-push step regresses.

## Consumer pattern

To retrieve the footer JSON from the tracking issue body:

```bash
gh issue list --repo tegmentum/zenoh-wasm --label nightly-status \
    --state open --json body --jq '.[0].body' \
  | grep -oE '<!-- M32-footer: .* -->' \
  | sed -E 's|^<!-- M32-footer: (.*) -->$|\1|' \
  | jq .
```

Or from the GitHub REST API directly:

```bash
gh api repos/tegmentum/zenoh-wasm/issues \
    -f state=open -f labels=nightly-status --jq '.[0].body' \
  | grep -oE '<!-- M32-footer: .* -->' \
  | sed -E 's|^<!-- M32-footer: (.*) -->$|\1|' \
  | jq .
```

Parser rule of thumb: match `<!-- M32-footer:` up to the first
` -->`. `JSON.stringify` never emits an unescaped `--` inside a
string, so the closing token cannot legitimately appear inside
the payload — a simple non-greedy regex is safe.

If a consumer wants only the top-level count:

```bash
… | jq '{greens, total, color}'
```

## Implementation

Extended `.github/workflows/nightly-status.yml`'s inline
`github-script` step:

1. Hoisted the M31 "X/N green" summary computation up above the
   issue-body construction. The counts already existed for the
   badge JSON write; they now feed the body render too, so a
   single pass over `rows` serves both consumers. The badge
   write further down is now a straight serialisation of the
   already-computed `badgeMessage` / `badgeColor`.
2. Introduced `nowIso` (full ISO-8601) and `runId` at the top of
   the script alongside the existing `today` (YYYY-MM-DD) and
   `runUrl` — kept `today` unchanged so the visible "Last
   updated" line renders identically to M30/M31 output.
3. Built the `footerPayload` object and appended
   `<!-- M32-footer: <JSON> -->` as the final line of the issue
   body.

Net change: ~50 LOC of workflow YAML (mostly comments;
executable delta is ~15 lines).

## Verification

- `actionlint .github/workflows/nightly-status.yml` — clean.
- `node --check` on the extracted inline script — clean.
- End-to-end simulation of the script against a fake
  `github` / `context` (see
  `.claude/worktrees/*/scratchpad/simulate.mjs` at authoring
  time) exercised three scenarios — all-green (7/7 brightgreen),
  mixed (5/7 yellow), no-data (0/0 lightgrey). All three
  produced a body ending in a valid `<!-- M32-footer: {…} -->`
  comment; the JSON parsed and carried the expected
  `schemaVersion` / `greens` / `total` / `color` / `message` /
  `lastRun` / `workflowRunId` fields. Stripping HTML comments
  from the body (mimicking GitHub's rendered-markdown view)
  removed the footer entirely — confirming invisibility to a
  human reader.
- Baseline preserved: `scripts/m11-cross-session-e2e.sh` —
  20/25 (unaffected; CI-only change).

## Non-goals

- **Not switching README.md to shields.io Option B.** The M31
  Option A (commit `.github/badges/nightly.json` + shields.io
  endpoint URL) still ships the README badge. This milestone
  only lays the forward-compat rails so a future switch would
  need no workflow change.
- **Not versioning the payload schema out-of-band.** The
  `schemaVersion` field is present but no bump plan is defined
  — the current shape is small enough that the first consumer
  to need a breaking change can drive the versioning
  discussion.
- **Not adding a schema file / JSON-schema validator.** Payload
  is trivially small; a shape drift would be caught by the
  first consumer failing to parse. Deferred pending an actual
  consumer.

## M33 followup

- **shields.io dynamic-badge Option B, if any consumer
  demands it.** With the footer in place, the switch is a
  `README.md` badge-URL swap only:
  ```
  https://img.shields.io/badge/dynamic/json?url=
    https://api.github.com/repos/tegmentum/zenoh-wasm/issues/<n>
    &query=$.body
    &prefix=...&suffix=...
  ```
  plus an extractor query — see shields.io `dynamic/json`
  docs. Not undertaken now: the M31 committed-JSON path works
  and shields.io's `dynamic/json` extractor over a large
  free-text body is fragile (regex-shaped queries; rate-limited
  proxying). Revisit only if the commit-push loop becomes a
  liability or a second consumer independently needs the
  footer.

## Deliverables

- `.github/workflows/nightly-status.yml` — footer render added,
  badge summary hoisted above body render.
- `docs/milestone-32-issue-footer.md` — this landing.
