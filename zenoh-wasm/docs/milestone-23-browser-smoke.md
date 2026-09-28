---
milestone: M23-browser-smoke
date: 2026-08-01
topic: storage
status: shipped
patches:
scripts:
  - scripts/m23-browser-smoke-e2e.sh
examples:
prerequisite_milestones:
  - M20-wrapper-polish-3
  - M21-verify
followup_milestones:
  - M24-cross-browser
  - M26-trace-uploads
summary: |
  Real-browser `IndexedDBReplayStorage` smoke — a Playwright
  headless-Chromium driver replaces the `fake-indexeddb` Node polyfill so
  the storage backend is exercised against a real IDB implementation on
  every run.
---
# Milestone 23 — Real-browser `IndexedDBReplayStorage` smoke

**Status:** Shipped. Test-only; no source, WIT, or generated-binding
changes.

## Background

`IndexedDBReplayStorage` (see
`crates/zenoh-wasm-npm-package/src/replay-storage-indexeddb.ts`)
shipped in M20-wrapper (commit `9c86189`). Its only cross-browser
exercise before this milestone was
`examples/indexeddb-storage-example.mjs`, which runs under Node via
the `fake-indexeddb` polyfill. `fake-indexeddb` is fine for
happy-path structural coverage, but does not observe:

* real Chrome/Firefox transaction lifecycle,
* async-iterator boundary behaviour (a real IDB transaction
  auto-commits when control returns to the event loop with no
  pending requests, so `for await …` across records has to be
  handled correctly),
* persistence across page navigations,
* origin-quota edge cases.

M21-verify punch-list item #7 called this out as an M22+ follow-up:
"Real-browser IndexedDBReplayStorage smoke — add a headless-Chrome
invocation of the harness so browser-native IDB gets exercised on
every run." This milestone lands that check.

## Design

### Harness page

`crates/zenoh-wasm-npm-package/examples/browser-indexeddb-harness.html`
is a single HTML file. Each scenario is one page navigation; the
scenario name arrives in `?scenario=<name>` and the harness
dispatches accordingly. The result is written to
`<pre id="result">` as a JSON envelope:

```json
{"status":"ok","scenario":"roundtrip-cap","runId":"...","details":{...},"log":"..."}
```

Scenarios:

| Scenario         | What it does |
| ---              | --- |
| `roundtrip-cap`  | Put 100 samples with `maxSamples=100`, verify `size==100`, drain via `loadSince(0n)`, then push a 101st to trigger cap eviction and verify oldest-seq is gone. |
| `persist-write`  | Under db name `m23-persist-<runId>`, put 50 samples and close the storage handle. Verify `size==50`. |
| `persist-read`   | Reopen the SAME db name (fresh page navigation), verify `size==50` and `latestSeq()==50n`. Proves IndexedDB persists across `page.goto`. |
| `ttl`            | Put 20 samples with `ttlMs=100`, sleep 200 ms real-time, verify `loadSince(0n)` returns 0 entries (read-side filter) AND that a subsequent write triggers reclaim-on-write leaving only the fresh record. |

### Driver

`crates/zenoh-wasm-npm-package/scripts/browser-indexeddb-smoke.mjs`:

* Starts a Node `http` server (docroot = the package root) so
  `../dist/replay-storage-indexeddb.js` resolves from the harness.
  Chose stdlib http over a dep for the same reason as
  `scripts/m18-static-server.mjs` — one fewer thing to install.
* Launches Playwright's headless Chromium.
* Navigates to each scenario URL in order, waits for `#result` to
  populate, parses the JSON envelope, asserts `status === 'ok'`.
* Prints a per-scenario table + overall `OK/FAIL` line.

### E2E entry point

`scripts/m23-browser-smoke-e2e.sh`:

* Preflight: Node ≥ 22, npm.
* Ensures `node_modules`, `@playwright/test`, and the wrapper `dist/`
  are present (installs / builds if not).
* Runs `npx playwright install chromium` (idempotent; skip via
  `M23_SKIP_PLAYWRIGHT_INSTALL=1` for container images that manage
  installs externally).
* Runs `browser-indexeddb-smoke.mjs`.
* Success line: `m23 browser smoke OK`.

## Design decisions

### Playwright over Puppeteer / geckodriver

The task brief suggested Playwright with Puppeteer as a fallback for
footprint. Playwright won for two reasons:

1. **Future extensibility.** Every follow-up (Firefox + WebKit
   coverage; multi-page WebRTC harnesses; PWA install/quota probes)
   is one `chromium` → `firefox` / `webkit` swap in Playwright's API,
   vs a full Puppeteer/geckodriver re-write.
2. **Existing browser cache.** The developer machine (and any CI
   worker that has ever run a Playwright test) already carries the
   ~150 MB Chromium download in `~/Library/Caches/ms-playwright/`.
   `npx playwright install chromium` is idempotent — it's a no-op
   when the browser is cached.

The rest of the tree still uses geckodriver + Firefox for JSPI-heavy
session round-trips (see `scripts/m5p5-browser-session-e2e.sh`,
`tests/orchestrator.mjs`). That path was chosen for JSPI-behind-a-pref
gating; Chrome's JSPI ships enabled by default in 137+ so Playwright
Chromium is fine going forward.

### Single-page navigation vs `window.location.reload()`

The task brief allowed either. Multi-`page.goto` was chosen because:

* Chromium keeps IndexedDB on the origin across `page.goto` within a
  single context — same guarantee as `location.reload()` for our
  purposes, and a lot easier to reason about in the driver.
* No need for the harness to self-reload with a URL toggle;
  scenario-per-navigation lets each scenario have a straight-line
  script.

If a future scenario really wants to test a hard `location.reload()`
(e.g. transaction-mid-flight resilience), it can be added as a
separate scenario without perturbing the existing four.

### No JSPI / no wasm flags

`IndexedDBReplayStorage` is pure JS — it wraps the browser's native
IndexedDB API and never touches WebAssembly. So none of the JSPI
prefs used by the M5-P5 browser session test
(`javascript.options.wasm_js_promise_integration`,
`javascript.options.wasm_experimental_features`) apply here.
Playwright's default Chromium args suffice.

## Verification

* First-run smoke: `node scripts/browser-indexeddb-smoke.mjs` from
  `crates/zenoh-wasm-npm-package` — `OK: all 4 scenarios passed`.
* Top-level driver: `scripts/m23-browser-smoke-e2e.sh` — same result
  with the preflight + install-check layer wrapping the smoke.
* Stability: 5 sequential runs of the smoke script, all pass.
* Baseline unaffected:
  * Node-side fake-indexeddb path
    (`examples/indexeddb-storage-example.mjs`) still returns
    `indexeddb-storage-example OK: scenarios=3`.
  * `dist/replay-storage-indexeddb.js` is unchanged; the M23 change
    is test-only.

### Timings (local; macOS Apple-Silicon Chromium)

| Scenario         | Wall time |
| ---              | --- |
| roundtrip-cap    | ~1.5 s |
| persist-write    | ~0.7 s |
| persist-read     | ~0.3 s |
| ttl              | ~0.5 s (dominated by 200 ms sleep) |
| Total (browser)  | ~3-4 s |
| Total (with `chromium.launch` + `chromium install` no-op) | ~5-7 s |

## CI notes

* `npm install --include=dev` inside the package brings in
  `@playwright/test`. The package itself does NOT re-export Playwright
  or force it on npm consumers — it's a devDep.
* Playwright's browser binaries live outside `node_modules`
  (`~/.cache/ms-playwright/` on Linux, `~/Library/Caches/ms-playwright/`
  on macOS). Cache that directory to skip the first-run download.
  `PLAYWRIGHT_BROWSERS_PATH` env var relocates it if needed.
* First-time `npx playwright install chromium` downloads ~150 MB.
  Set `M23_SKIP_PLAYWRIGHT_INSTALL=1` on a runner where a base image
  ships Chromium pre-installed.
* Runs entirely offline once the browser is cached — no external
  network required (`http://127.0.0.1:<random-port>` is served by
  the driver's own Node stdlib http instance).

## M24 follow-ups

Ordered from cheapest / clearest to structurally larger:

1. **Cross-browser: Firefox + WebKit.** The Playwright driver is one
   `chromium` → `firefox` / `webkit` swap away from also covering the
   other two engines. Firefox's IndexedDB implementation historically
   diverges on cursor-during-write ordering; WebKit's is on a separate
   backend (LevelDB → SQLite). Add a `M23_BROWSERS=chromium,firefox,webkit`
   env knob and iterate the smoke over each. First-run: ~450 MB of
   browsers cached.
