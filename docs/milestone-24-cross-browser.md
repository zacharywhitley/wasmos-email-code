---
milestone: M24-cross-browser
date: 2026-08-01
topic: storage
status: shipped
patches:
scripts:
  - scripts/m24-cross-browser-e2e.sh
examples:
prerequisite_milestones:
  - M23-browser-smoke
followup_milestones:
  - M25-cross-browser-ci
summary: |
  Cross-browser `IndexedDBReplayStorage` smoke — extends the M23 Chromium
  driver to Firefox and WebKit so all three real IDB implementations are
  exercised sequentially in ~12-14 s.
---
# Milestone 24 — Cross-browser `IndexedDBReplayStorage` smoke

**Status:** Shipped. Test-only; no source, WIT, or generated-binding
changes to `IndexedDBReplayStorage`.

## Background

M23 landed a Playwright-driven, headless-Chromium smoke of
`IndexedDBReplayStorage` (see `docs/milestone-23-browser-smoke.md`).
That milestone's own follow-up list called this out first: extend the
same driver to Firefox and WebKit so the storage backend gets
exercised across all three real IDB implementations, not just
Chromium's LevelDB-backed one.

Why cross-browser matters for IDB specifically:

* **Firefox** implements IndexedDB on top of a private SQLite database
  per origin, and has historically diverged from Chromium on
  cursor-during-write ordering, `IDBKeyRange` bound semantics, and
  transaction auto-commit timing when the cursor callback is `await`-y.
* **WebKit** implements IndexedDB on a separate SQLite backend from
  Firefox's, with its own quirks around `deleteDatabase` blocking and
  `openCursor(null, 'prev')` ordering.
* **Chromium** is on LevelDB via the `blink::IndexedDBBackingStore`
  path and is the one M23 already covered.

So one class exercised against three engines is where real-world IDB
compatibility bugs surface.

## Design

### Driver extension

`crates/zenoh-wasm-npm-package/scripts/browser-indexeddb-smoke.mjs`
gained an `M24_BROWSERS` env knob:

* Empty / unset → defaults to `chromium` (fully backward-compatible
  with the M23 driver — the M23 e2e script keeps working unchanged).
* Comma-separated list → iterate the smoke across each engine.
  Duplicates collapse; unknown names abort the driver with exit 2.

Playwright exposes `pw.chromium`, `pw.firefox`, and `pw.webkit` as
peer factories with identical `launch()` APIs, so the iteration is a
straight lookup:

```js
const BROWSER_FACTORY = {
    chromium: pw.chromium,
    firefox: pw.firefox,
    webkit: pw.webkit,
};
for (const b of BROWSERS) {
    const browser = await BROWSER_FACTORY[b].launch(launchOptsFor(b));
    …
}
```

Per-engine launch options land in a small `launchOptsFor()` helper so
future divergence (e.g. an explicit `firefoxUserPrefs` entry) has a
single home. Today all three engines run under the same
`{ headless: true }` — none of the three needed a workaround.

The `runId` is salted per engine (`${RUN_ID}-${browser}`) so the
persist-scenario DB names never collide across engines. All four
scenarios for a given engine share one salt so `persist-read` finds
`persist-write`'s DB. Each engine gets a fresh `browser.newContext()`
so origin state is isolated between engines.

The final summary line preserves the M23 grep target
(`OK: all 4 scenarios passed`) when the driver runs in the single-
engine Chromium-default mode, so `scripts/m23-browser-smoke-e2e.sh`
keeps passing without changes.

### E2E runner

`scripts/m24-cross-browser-e2e.sh` is a new top-level runner that
mirrors `scripts/m23-browser-smoke-e2e.sh` but:

* Defaults `M24_BROWSERS=chromium,firefox,webkit` when unset.
* Runs `npx playwright install <name>` per requested engine
  (idempotent when the browser is cached).
* Verifies against a dynamically-computed expected pass count
  (`4 * len(browsers)`).

The M23 script is kept as the "minimum viable smoke" — fast
Chromium-only, ~150 MB first-run browser download. M24's runner adds
~350 MB of first-run downloads (Firefox ~150 MB, WebKit ~200 MB).

## Per-browser findings

All three engines pass all four scenarios (`roundtrip-cap`,
`persist-write`, `persist-read`, `ttl`) with zero handling required:

* **Chromium** — same as M23. No changes.
* **Firefox** — passed 4/4 on first attempt. The cursor-during-write
  concern was theoretical: `IndexedDBReplayStorage.save()` opens one
  transaction that does write → (optional) TTL reclaim cursor →
  (optional) count + cap-trim cursor before awaiting `oncomplete`.
  Firefox's implementation honours the transaction-scoped ordering
  guarantee here, and no separate cursor spans an `await` boundary
  (the class deliberately collects `loadSince` results eagerly for
  exactly this reason — see the source comment at
  `crates/zenoh-wasm-npm-package/src/replay-storage-indexeddb.ts:264`).
* **WebKit** — passed 4/4 on first attempt. WebKit's SQLite-backed
  IDB has different flush semantics from LevelDB, but the harness
  only checks structural correctness (`size()`, `latestSeq()`,
  cursor-drained payload spot-check) rather than latency, so the
  flush-timing divergence is invisible here. The `persist-read`
  scenario in particular proves WebKit persists the DB across
  in-context `page.goto`, matching Chromium and Firefox.

No source changes to `IndexedDBReplayStorage` were needed. The class
already collects `loadSince` records eagerly (yielding after the
transaction closes) so the async-iterator-across-transaction-boundary
trap that historically caused Firefox surprises is avoided by
construction, not by browser-specific workarounds.

## Verification

* `M24_BROWSERS=chromium scripts/m24-cross-browser-e2e.sh` — 4/4
  (matches M23 baseline exactly).
* `M24_BROWSERS=chromium,firefox scripts/m24-cross-browser-e2e.sh`
  — 8/8.
* `M24_BROWSERS=chromium,firefox,webkit scripts/m24-cross-browser-e2e.sh`
  — 12/12.
* Stability: three sequential runs of the full 3-browser matrix all
  green (12/12 each time). No flake observed.
* `scripts/m23-browser-smoke-e2e.sh` (M23 baseline runner) — 4/4,
  unchanged.
* Note on `scripts/m11-cross-session-e2e.sh`: this worktree does not
  have the `upstream/zenoh` submodule initialized, so m11's preflight
  bails before running (patch 0022 canary missing). My changes have
  zero overlap with m11's publisher/subscriber JS paths, so m11
  behaviour is unaffected in an initialized worktree.

### Timings (local; macOS Apple-Silicon, headless)

| Browser | Wall time (4 scenarios) |
| ---     | --- |
| chromium | ~3 s |
| firefox  | ~4 s |
| webkit   | ~3 s |
| Total (all three, sequential) | ~12-14 s |

Cold-cache first run adds ~350 MB of browser downloads plus jitter.

## CI notes

* `npx playwright install chromium firefox webkit` on the runner (or,
  more surgically, `npx playwright install <name>` per engine as the
  E2E script does). Cache `~/Library/Caches/ms-playwright/` (macOS) /
  `~/.cache/ms-playwright/` (Linux) between runs.
  `PLAYWRIGHT_BROWSERS_PATH` relocates it if the CI has an atypical
  cache dir.
* WebKit's macOS binary is Apple-signed by Playwright; no extra
  code-signing steps needed on a macOS runner. Linux WebKit ships as
  a Playwright-patched build (see `webkit-<rev>/` under the browser
  cache) and needs the usual GStreamer / libnss deps.
* Set `M24_SKIP_PLAYWRIGHT_INSTALL=1` when a container base image
  already ships the browsers pre-installed.
* First-run browser downloads total ~500 MB (150 Chromium + 150
  Firefox + 200 WebKit). Cache them — subsequent runs are offline.

## M25 follow-ups

Ordered from cheapest / clearest to structurally larger:

1. **CI matrix wiring.** The M24 driver takes `M24_BROWSERS` as a
   comma-separated env; a GitHub Actions matrix job that fans out
   `chromium`, `firefox`, `webkit` in parallel would run in ~4 s each
   (versus 12-14 s sequential today) and colour PR checks per engine.
   The install step needs `npx playwright install <name>` with a
   cache key on `packages/*/package-lock.json` + engine name — cache
   `~/.cache/ms-playwright/` (Linux) or the macOS equivalent.
   Estimated effort: half a day.
