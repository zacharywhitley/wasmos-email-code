---
milestone: M25-cross-browser-ci
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M24-cross-browser
followup_milestones:
  - M26-trace-uploads
summary: |
  Cross-browser IndexedDB smoke matrix in CI — wires the M24 sequential
  ~12-14 s driver into a GitHub Actions fan-out matrix
  (chromium|firefox|webkit) that colors PR checks per engine.
---
# Milestone 25 — Cross-browser IndexedDB smoke matrix in CI

**Status:** Shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

## Background

M24 landed a cross-browser `IndexedDBReplayStorage` smoke driver
(`scripts/m24-cross-browser-e2e.sh`) that runs the four M23 scenarios
against Chromium, Firefox, and WebKit sequentially in ~12-14 s on a
warm laptop. The M24 landing doc closed with an explicit follow-up:

> Wire cross-browser matrix into CI as a fan-out job
> (`M24_BROWSERS=chromium|firefox|webkit` per matrix cell) —
> parallelizes today's 12-14 s sequential total to ~4 s each
> and colors PR checks per engine.

This milestone is that wiring.

## CI system

The repo already runs GitHub Actions (see `.github/workflows/ci.yml`
and `.github/workflows/publish.yml`). No other CI configuration exists
in-tree (no `.gitlab-ci.yml`, `Jenkinsfile`, `circle.yml`, or Azure
pipeline). This milestone extends the GitHub Actions setup by adding
a third top-level workflow, `.github/workflows/cross-browser.yml`.

Why a separate workflow rather than extending `ci.yml`:

* `ci.yml` gates merges on the Rust build + M7 npm-package Node
  round-trip. Adding a browser storage matrix under that job would
  conflate "did the merge gate pass?" with "did the storage smoke
  pass on every engine?".
* Splitting keeps the required-check picker in branch-protection
  settings independent: a maintainer can require the cross-browser
  summary as its own gate or leave it advisory during rollout without
  touching the existing `package` / `e2e-node` gates.
* The matrix job installs Playwright browsers, which `ci.yml`
  otherwise doesn't need. Keeping that install cost out of the merge
  gate avoids re-downloading ~200 MB whenever an unrelated `ci.yml`
  step invalidates its cache.

## Matrix shape

Three parallel cells:

| Cell | Browser  | Runner        | Cache path                     |
| ---- | -------- | ------------- | ------------------------------ |
| 1    | chromium | ubuntu-latest | `~/.cache/ms-playwright`       |
| 2    | firefox  | ubuntu-latest | `~/.cache/ms-playwright`       |
| 3    | webkit   | ubuntu-latest | `~/.cache/ms-playwright`       |

All three engines run on `ubuntu-latest`. The task hint offered
`macos-latest` for WebKit as a fallback for the Playwright-linux
WebKit build being flaky. That's no longer accurate — Playwright
ships a supported Linux WebKit binary and their own CI runs it there
routinely. `--with-deps` on the install step pulls the GStreamer,
libwoff, and libharfbuzz-icu packages WebKit-linux needs. Moving
WebKit to `macos-latest` would 10x its per-minute cost with no
signal gain unless a future divergence traces to a Safari-only
WebCore path.

Matrix is declared as `include:`-style rather than the shorthand
`browser: [chromium, firefox, webkit]` so the OS-per-browser mapping
is explicit at the definition site — anyone reading the workflow can
see the browser/runner pairing without cross-referencing `runs-on`.

## Cache strategy

`actions/cache@v4` caches `~/.cache/ms-playwright/` per matrix cell.
Cache key:

    playwright-<runner-os>-<browser>-<lockfile-hash>

with restore-keys walking back to the newest lockfile-hash for the
same runner-os + browser pair. Rationale:

* `<browser>` in the key: keeps each cell's cache independent so an
  upgrade of one engine doesn't invalidate the other two. Also
  bounds each cell's cache size to a single engine (~150-200 MB)
  instead of the full ~500 MB combined.
* `<lockfile-hash>` in the key: `@playwright/test` pins its browser
  revisions to the Playwright JS package version. When
  `package-lock.json` changes the Playwright version, the pinned
  browser revision moves too — a stale cache would then hold a
  binary Playwright refuses to launch. Hashing the lockfile busts
  the cache transparently.
* `restore-keys` fallback: on a lockfile-only churn where the
  Playwright package didn't actually move (added an unrelated
  devDep, say), the restore-key still matches the prior cache and
  the subsequent `npx playwright install` short-circuits the
  download.

The e2e script's own idempotent `npx playwright install <name>` is
skipped in CI (`M24_SKIP_PLAYWRIGHT_INSTALL=1`) — the workflow's
install step already ran it under the cache. This saves one extra
network round-trip per cell.

## Install step details

    npx playwright install --with-deps ${{ matrix.browser }}

Only the matrix cell's browser is installed. WebKit-linux needs
`--with-deps` for GStreamer + libwoff2 + libharfbuzz-icu; Chromium
and Firefox on Ubuntu need very little but `--with-deps` costs
essentially nothing when the OS packages are already in the runner
image, so it runs unconditionally for uniformity.

## Timeouts

Per-cell timeout: 10 minutes. Individual scenarios complete in <15 s
(the M23_BROWSER_TIMEOUT_MS default); the extra budget covers
`apt-get install` jitter, tsc build, and first-run browser download
on a cold cache. A cell that actually hits the 10 min bound is a
real regression, not a timeout to bump.

## Summary gate

A trailing `cross-browser-summary` job depends on the matrix and
fails the workflow if any cell's `result` is not `success`. This
gives branch protection a single required check to gate merges on,
rather than requiring three separate matrix-cell checks in the
settings UI. `fail-fast: false` on the matrix ensures every engine
runs to completion even after another fails, so a per-engine bug
report has all three logs available.

## Verification

* `actionlint .github/workflows/cross-browser.yml` — no findings.
* Local sanity: `scripts/m24-cross-browser-e2e.sh` run three times
  sequentially — 3/3 green (12/12 each), no flake observed. Same
  laptop-warm ~12-14 s wall-clock M24 reported.
* Baseline: `scripts/m11-cross-session-e2e.sh` unchanged — CI-only
  change with zero overlap on m11's publisher/subscriber JS paths
  (this worktree does not have `upstream/zenoh` initialized so m11's
  preflight bails before running, matching the M24 landing note).
* Existing `ci.yml` and `publish.yml` untouched — new workflow file
  is additive.

## M26 follow-up

**Per-browser trace uploads on failure.** Today's `upload-artifact`
step grabs the `/tmp/m24-cross-browser-<rand>/smoke.log` transcript,
which is enough to see which scenario failed and the last few lines
of harness output. A per-scenario Playwright trace (`--trace on`,
uploaded as `trace.zip`) would let a debugger open
`trace.playwright.dev` and step through the actual page interaction
that broke. The M24 driver would need a `--trace` opt-in and the
workflow a conditional artifact upload of `trace-*.zip` next to the
smoke log. Estimated effort: half a day; deferred until the first
real per-engine regression makes the transcript insufficient.
