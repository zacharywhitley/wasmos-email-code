---
milestone: M26-trace-uploads
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M23-browser-smoke
  - M25-cross-browser-ci
followup_milestones:
  - M27-video-capture
summary: |
  Playwright trace uploads on failure for the cross-browser matrix —
  replaces the smoke.log-only artifact with a per-scenario Playwright
  trace (`--trace on`) upload on the failing matrix cell.
---
# Milestone 26 — Playwright trace uploads for the cross-browser matrix

**Status:** Shipped. CI + driver change; no source, WIT, generated
binding, or public API changes.

## Background

M25 landed the cross-browser IndexedDB smoke matrix
(`.github/workflows/cross-browser.yml`) with one artifact per failing
matrix cell: the shell wrapper's `$LOG_DIR` directory, whose useful
payload was `smoke.log`. That log identifies which scenario failed and
prints the harness's own per-scenario buffer, which is enough to spot a
bad assertion or an obvious error message but nothing more.

The M25 landing doc closed with an explicit follow-up:

> Per-browser trace uploads on failure. Today's `upload-artifact` step
> grabs the `/tmp/m24-cross-browser-<rand>/smoke.log` transcript, which
> is enough to see which scenario failed and the last few lines of
> harness output. A per-scenario Playwright trace (`--trace on`,
> uploaded as `trace.zip`) would let a debugger open
> `trace.playwright.dev` and step through the actual page interaction
> that broke.

This milestone lands that.

## What ships

Three files change:

* `crates/zenoh-wasm-npm-package/scripts/browser-indexeddb-smoke.mjs` —
  the Playwright driver gains two env knobs, `M26_TRACE` and
  `M26_TRACE_DIR`, and a per-scenario tracing chunk that writes
  `trace-<browser>-<scenario>.zip`.
* `scripts/m24-cross-browser-e2e.sh` — forwards the two env vars and
  defaults `M26_TRACE_DIR` to the wrapper's `$LOG_DIR` (absolute path,
  so it survives the driver's `cd $PKG_DIR`).
* `.github/workflows/cross-browser.yml` — sets `M26_TRACE: "on"` in the
  matrix job's env. The existing `upload-artifact` step's `path:
  /tmp/m24-cross-browser-*/` glob already covers the new zips.

The knob defaults to off so M23 and M24 callers see byte-identical
behaviour when `M26_TRACE` is unset — this milestone is additive.

## Trace collection strategy: always-on vs failure-only

CI runs always-on. Two alternatives were considered.

**Failure-only.** Playwright's `@playwright/test` runner has a
`trace: 'on-first-retry'` mode, but this smoke is not a `test.spec`
suite — it is a one-shot Node script that navigates a harness page and
polls a `<pre id="result">` element. There is no retry loop to attach a
first-retry trace to. Implementing failure-only would mean either
(a) running each scenario twice on failure with tracing engaged on the
retry (doubles the wall-clock on a bad run, and a flaky test would show
inconsistent traces) or (b) recording every scenario into a rolling
buffer and only writing to disk when the scenario ended non-ok (adds
in-process state and hides the scenario timeline from
trace.playwright.dev's diffing view).

**Always-on.** Playwright records the trace via
`BrowserContext.tracing.start()` and flushes each scenario chunk via
`tracing.stopChunk({ path })`. Cost measured on this run:

| Browser  | 4 scenarios total | Per scenario |
| -------- | ----------------- | ------------ |
| Chromium | ~265 KB           | 60-80 KB     |
| Firefox  | ~595 KB           | 90-250 KB    |
| WebKit   | ~170 KB           | 22-60 KB     |

Per matrix cell (one browser × four scenarios): 170-600 KB, i.e. well
under 1 MB. GitHub Actions gives 500 MB of free artifact storage per
repo and the workflow's `retention-days: 7` bounds the rolling
footprint. At ~4 PRs/day + main pushes, that's <30 MB/week of trace
artifacts — negligible.

Always-on wins on operational simplicity: the trace of the scenario
before the failing one is often as useful as the failing scenario's
own trace (persist-read failures are frequently caused by
persist-write's IDB state), and always-on preserves that context for
free. Failure-only would need extra plumbing to keep it.

## Artifact packaging

The existing artifact `m24-${{ matrix.browser }}-logs` uploads the
whole `$LOG_DIR`. That directory now contains `smoke.log` (unchanged),
the `playwright-install-*.log` transcripts (unchanged), and the four
new `trace-<browser>-<scenario>.zip` files. No new upload block is
needed and there is no second artifact to download — one click on the
matrix cell's failed run pulls everything.

A per-browser artifact name (rather than one combined `traces`
artifact) is enforced by the workflow shape: each matrix cell is its
own job and `actions/upload-artifact@v4` requires unique names per
job. The result is one artifact per failing browser, cleanly scoped.

## Using the traces

1. Open the failing GitHub Actions run.
2. Scroll to **Artifacts** at the top of the run summary.
3. Download `m24-<browser>-logs.zip`.
4. Extract; you'll get `smoke.log` plus one `trace-<browser>-<scenario>.zip`
   per scenario that ran.
5. Open the trace zip **without extracting it** at either:
   * https://trace.playwright.dev/ — drag-and-drop the zip.
   * Local: `npx playwright show-trace trace-<browser>-<scenario>.zip`
     from a Node checkout with `@playwright/test` installed.

The viewer shows:

* **Timeline** — every `page.goto`, `waitForFunction`, and page network
  event with millisecond timestamps.
* **Screenshots** — filmstrip of the page at every action. `M26_TRACE`
  enables `screenshots: true` explicitly.
* **DOM snapshots** — click any action in the timeline to see the
  actual DOM at that instant, including the `<pre id="result">` and
  `<pre id="log">` panes.
* **Network** — every request/response the page issued (mostly
  harness-local, but useful to spot a hung `fetch` of the wrapper JS).
* **Sources** — the harness JS with a highlight of the exact line
  running at each action. `M26_TRACE` sets `sources: true`.

## Cross-browser notes

Playwright tracing is supported uniformly across all three engines on
its Linux builds and this repo's macOS dev laptops. Local run with
`M26_TRACE=on` on macOS produced valid zips for chromium, firefox, and
webkit — no per-engine friction. The M26 task hint flagged WebKit
tracing "may have known issue with data URIs" as a possible
restriction; the harness serves everything over `http://127.0.0.1`,
not data URIs, so the concern does not apply here. No per-browser
override is needed.

## Verification

* `actionlint .github/workflows/cross-browser.yml` — no findings.
* Local unmodified baseline (`M26_TRACE` unset):
  * `scripts/m24-cross-browser-e2e.sh` — 12/12 pass, no trace files
    written, no wrapper output changes beyond the new one-liner
    `[m24-e2e] trace: off (dir=...)`.
  * `scripts/m23-browser-smoke-e2e.sh` — 4/4 pass, "OK: all 4
    scenarios passed" line preserved.
  * `scripts/m11-cross-session-e2e.sh` — preflight bails at "patch
    0022 not applied", matching this worktree's uninitialised
    `upstream/zenoh` (identical to the M25 landing note).
* Local trace baseline (`M26_TRACE=on`):
  * All three browsers, 12/12 pass, 12 trace zips produced. Total
    payload ~1 MB across all engines.
  * One zip spot-checked via `unzip -l`: contains `trace.trace`,
    `trace.network`, `trace.stacks`, JPEG frames under `resources/`,
    and an HTML DOM snapshot. Valid Playwright trace format.
* Failure smoke: forced timeout with `M23_BROWSER_TIMEOUT_MS=1`. All
  four scenarios timed out as expected AND all four trace zips were
  written — the `finally` block in the driver's scenario loop is
  correctly wrapping `stopChunk`.

## M27 follow-up

**Video capture opt-in.** Trace zips include a JPEG filmstrip
sampled at Playwright's default cadence (a couple frames per second).
For a "harness is doing something visually weird" bug — say, the
result element appears but paints as blank because a CSS bug hides
it — a proper WebM video via `recordVideo: { dir }` on
`newContext` would show it at real time. Cost is meaningful (~1-3 MB
per scenario × 4 scenarios × 3 browsers = ~30 MB per failed run) so
gate behind `M27_VIDEO=on` and only enable it in CI on the retry of
a workflow_dispatch re-run, not on every push. Estimated effort:
half a day; deferred until a bug appears whose diagnosis actually
needs it.
