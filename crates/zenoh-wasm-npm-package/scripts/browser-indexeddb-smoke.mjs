// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 23 — Playwright driver for the real-browser
// `IndexedDBReplayStorage` smoke.
// Milestone 24 — cross-browser: iterate the smoke across chromium,
// firefox, and webkit via the `M24_BROWSERS` env knob.
// Milestone 26 — optional Playwright trace uploads: `M26_TRACE=on`
// records screenshots + DOM snapshots + sources per scenario into
// `trace-<browser>-<scenario>.zip` under `M26_TRACE_DIR`. The zips
// open at https://trace.playwright.dev/ (or via
// `npx playwright show-trace <file>`) and let a debugger step through
// every action the harness took, which the plain `smoke.log`
// transcript cannot show.
// Milestone 27 — optional WebM video capture: `M27_VIDEO=on` opens
// each scenario in a fresh `Page` (Playwright records one video per
// Page) inside the same `BrowserContext` (so IDB origin scope is
// preserved for the persist-write / persist-read pair). Files land in
// `M27_VIDEO_DIR` as `video-<browser>-<scenario>.webm`. Gated behind an
// opt-in workflow_dispatch input in CI — see docs/milestone-27.
// Milestone 28 — driver-side rolling buffer. `M27_VIDEO=on` now records
// every scenario as before but only writes a friendly-named `.webm`
// artifact when the scenario FAILS. Passing scenarios call
// `Video.delete()` immediately after `page.close()`, so a green re-run
// with video ON produces zero artifact bytes. See
// docs/milestone-28-video-failonly.md for the semantic change on the
// `M27_VIDEO` knob.
//
// Runs each scenario from `examples/browser-indexeddb-harness.html`
// under one or more browser engines, waits for the JSON `#result`
// element to populate, and asserts `status === "ok"`. Prints per-browser
// per-scenario pass/fail and exits 0 when EVERY browser passes EVERY
// scenario.
//
// Scenarios (executed in order per browser; the persist pair shares an
// IDB name so `persist-read` must run after `persist-write` on the SAME
// context — Playwright's `browser.newContext()` gives us one origin
// scope per browser run):
//
//   1. roundtrip-cap    — 100 saves + cap enforcement + drain.
//   2. persist-write    — 50 saves, close storage.
//   3. persist-read     — reopen, verify size=50 across navigation.
//   4. ttl              — 20 saves with ttlMs=100, verify reclaim.
//
// The persist pair depends on IndexedDB surviving across pages within a
// single Playwright browser context. Chromium, Firefox, and WebKit all
// keep IDB on the origin across pages sharing that context (M23-M26 used
// one page + `page.goto`; M27 gives each scenario its own page for
// per-scenario video capture — the same origin scope holds). Cross-
// browser runs use a fresh context per browser so persist state does
// not leak.
//
// Local static server: Node's stdlib http, docroot = package root.
// Chosen over an external dep to keep the smoke self-contained
// (matches `scripts/m18-static-server.mjs`).
//
// Env:
//   M23_BROWSER_TIMEOUT_MS  — per-scenario wait (default 15000)
//   M23_HEADLESS            — "0" to see the browser (dev only; default 1)
//   M23_RUN_ID              — override run identifier (default: pid+ts)
//   M23_PORT                — force server port (default: random)
//   M23_KEEP_LOGS           — "1" to print per-scenario logs even on pass
//   M24_BROWSERS            — comma-separated engines to run: any
//                             non-empty subset of `chromium,firefox,webkit`
//                             (default `chromium`). Repeats are ignored;
//                             unknown names abort with exit 2.
//   M26_TRACE               — "on" to record a Playwright trace per
//                             scenario (screenshots + snapshots + sources).
//                             Default off — backward-compatible with M23/M24.
//                             Trace zips open at trace.playwright.dev.
//   M26_TRACE_DIR           — where to write `trace-<browser>-<scenario>.zip`.
//                             Default: process cwd. In CI the shell wrapper
//                             sets this to the smoke `$LOG_DIR` so the
//                             existing `upload-artifact` step grabs traces
//                             alongside `smoke.log`.
//   M27_VIDEO               — "on" to capture a WebM video per scenario
//                             at 1280x720. Default off — M23/M24/M26
//                             callers see byte-identical behaviour when
//                             unset. Chromium is the primary target;
//                             Firefox/WebKit work but per-engine flakiness
//                             is documented in docs/milestone-27.
//                             M28 semantic change: only FAILED scenarios
//                             produce a `video-<browser>-<scenario>.webm`
//                             artifact. Passing scenarios record into a
//                             rolling buffer that gets deleted the moment
//                             the scenario returns `status: ok`. Video
//                             ON therefore costs ~0 bytes on green runs.
//   M27_VIDEO_DIR           — where to write `video-<browser>-<scenario>.webm`.
//                             Default: process cwd. In CI the shell wrapper
//                             sets this to `$LOG_DIR/videos/` so the
//                             workflow's dedicated video artifact step
//                             uploads only the .webm payload (kept
//                             separate from smaller trace zips).
//   PLAYWRIGHT_BROWSERS_PATH — respected by Playwright itself
//
// Usage:
//   node scripts/browser-indexeddb-smoke.mjs
//   M24_BROWSERS=chromium,firefox,webkit node scripts/browser-indexeddb-smoke.mjs
//   M26_TRACE=on M26_TRACE_DIR=/tmp/pw-traces node scripts/browser-indexeddb-smoke.mjs
//   M27_VIDEO=on M27_VIDEO_DIR=/tmp/pw-videos node scripts/browser-indexeddb-smoke.mjs

import * as http from 'node:http';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PKG_ROOT = path.resolve(__dirname, '..');

const TIMEOUT_MS = parseInt(process.env.M23_BROWSER_TIMEOUT_MS || '15000', 10);
const HEADLESS = process.env.M23_HEADLESS !== '0';
const KEEP_LOGS = process.env.M23_KEEP_LOGS === '1';
const RUN_ID = process.env.M23_RUN_ID || `${process.pid}-${Date.now()}`;
const FORCE_PORT = parseInt(process.env.M23_PORT || '0', 10);

// M26 — per-scenario Playwright trace recording. Opt-in via
// `M26_TRACE=on` so M23/M24 callers see byte-identical behaviour when
// the knob is unset. `M26_TRACE_DIR` defaults to cwd (the package dir
// when driven by the shell wrapper); CI overrides it to `$LOG_DIR` so
// the existing artifact-upload step packages traces with `smoke.log`.
const TRACE_ON = (process.env.M26_TRACE || '').toLowerCase() === 'on';
const TRACE_DIR = TRACE_ON
    ? path.resolve(process.env.M26_TRACE_DIR || process.cwd())
    : null;

// M27 — per-scenario WebM video capture. Opt-in via `M27_VIDEO=on`.
// Playwright records ONE video per `Page`, so with video on the
// scenario loop below creates a fresh page per scenario (kept in the
// same `BrowserContext` so IDB origin scope survives the persist
// pair). Size default 1280x720 — 720p is enough to read the harness's
// log/result panes without blowing artifact quota (see docs/milestone-27
// for cost analysis).
//
// M28 — rolling-buffer / fail-only capture. Every scenario still
// records into the buffer directory, but pass/fail decides what
// happens next:
//   * PASS: `page.close()` finalizes the video, then `video.delete()`
//     removes it before the driver moves on. Zero bytes retained.
//   * FAIL: `page.close()` finalizes the video, then `video.saveAs()`
//     copies it out to `VIDEO_DIR/video-<browser>-<scenario>.webm`,
//     matching the friendly naming M26 traces use. `video.delete()`
//     then wipes the raw hash-named source from the buffer dir.
// The buffer directory itself is a hidden subdir under `VIDEO_DIR` so
// the two live on the same filesystem (rename/copy is cheap) and a
// stale buffer dir from an interrupted run is easy to spot.
const VIDEO_ON = (process.env.M27_VIDEO || '').toLowerCase() === 'on';
const VIDEO_DIR = VIDEO_ON
    ? path.resolve(process.env.M27_VIDEO_DIR || process.cwd())
    : null;
const VIDEO_BUFFER_DIR = VIDEO_ON
    ? path.join(VIDEO_DIR, `.buffer-${process.pid}-${Date.now()}`)
    : null;
const VIDEO_SIZE = { width: 1280, height: 720 };

const SUPPORTED_BROWSERS = new Set(['chromium', 'firefox', 'webkit']);

function parseBrowsers(spec) {
    const raw = (spec || 'chromium').trim();
    if (!raw) return ['chromium'];
    const seen = new Set();
    const list = [];
    for (const name of raw.split(',').map((s) => s.trim()).filter(Boolean)) {
        if (!SUPPORTED_BROWSERS.has(name)) {
            throw new Error(
                `M24_BROWSERS: unknown engine "${name}" — expected any of chromium,firefox,webkit`,
            );
        }
        if (seen.has(name)) continue;
        seen.add(name);
        list.push(name);
    }
    return list.length ? list : ['chromium'];
}

let BROWSERS;
try {
    BROWSERS = parseBrowsers(process.env.M24_BROWSERS);
} catch (e) {
    console.error(`[m24-smoke] ${e.message}`);
    process.exit(2);
}

const SCENARIOS = [
    { name: 'roundtrip-cap' },
    { name: 'persist-write' },
    { name: 'persist-read' },
    { name: 'ttl' },
];

// ---- import Playwright lazily so we can print a helpful error -------
let pw;
try {
    pw = await import('@playwright/test');
} catch (e) {
    console.error('[m24-smoke] failed to import @playwright/test.');
    console.error('           run `npm install` inside crates/zenoh-wasm-npm-package,');
    console.error('           then `npx playwright install chromium firefox webkit`');
    console.error('           to fetch the browser binaries.');
    console.error(`           underlying error: ${e && e.message ? e.message : e}`);
    process.exit(2);
}

// Playwright browser factories keyed by engine name. Each exposes a
// uniform `.launch(opts)` — cross-browser iteration is just picking the
// right key.
const BROWSER_FACTORY = {
    chromium: pw.chromium,
    firefox: pw.firefox,
    webkit: pw.webkit,
};

// Firefox needs `dom.storage.default_quota` bumped-ish only for very
// large workloads; the harness stays well under quotas, so default prefs
// are fine. WebKit on macOS runs a bundled Safari Technology Preview
// binary and needs no extra flags for headless IDB. Kept as a per-engine
// launch-opts hook for future divergence.
function launchOptsFor(name) {
    const base = { headless: HEADLESS };
    switch (name) {
        case 'firefox':
            // firefoxUserPrefs left empty on purpose — the harness workload
            // (~200 records, small payloads) is well under any default IDB
            // quota. Add here if a future scenario needs to override
            // e.g. `dom.indexedDB.experimental` or storage prefs.
            return { ...base, firefoxUserPrefs: {} };
        case 'webkit':
            // WebKit's headless mode on macOS defaults to a real
            // (non-null-render) engine — same code paths as a Safari user
            // sees for `indexedDB`. No extra flags needed.
            return base;
        case 'chromium':
        default:
            return base;
    }
}

// ---- static file server ---------------------------------------------
function mimeOf(ext) {
    switch (ext) {
        case '.html': return 'text/html; charset=utf-8';
        case '.js':
        case '.mjs': return 'application/javascript; charset=utf-8';
        case '.wasm': return 'application/wasm';
        case '.json': return 'application/json; charset=utf-8';
        case '.map': return 'application/json; charset=utf-8';
        case '.css': return 'text/css; charset=utf-8';
        default: return 'application/octet-stream';
    }
}

const server = http.createServer((req, res) => {
    if (req.method !== 'GET' && req.method !== 'HEAD') {
        res.writeHead(405).end();
        return;
    }
    const urlPath = new URL(req.url, 'http://x').pathname;
    const rel = urlPath === '/'
        ? 'examples/browser-indexeddb-harness.html'
        : urlPath.slice(1);
    const abs = path.join(PKG_ROOT, rel);
    if (!abs.startsWith(PKG_ROOT)) {
        res.writeHead(403).end();
        return;
    }
    fs.readFile(abs, (err, data) => {
        if (err) {
            res.writeHead(404).end(`not found: ${urlPath}`);
            return;
        }
        res.writeHead(200, { 'content-type': mimeOf(path.extname(abs)) }).end(data);
    });
});

await new Promise((r) => server.listen(FORCE_PORT, '127.0.0.1', r));
const port = server.address().port;
const baseUrl = `http://127.0.0.1:${port}`;
console.log(`[m24-smoke] static server on ${baseUrl} (docroot=${PKG_ROOT})`);
console.log(`[m24-smoke] runId=${RUN_ID} headless=${HEADLESS} timeout=${TIMEOUT_MS}ms`);
console.log(`[m24-smoke] browsers=${BROWSERS.join(',')}`);
if (TRACE_ON) {
    // Materialise the trace dir up front so a first-scenario failure
    // still produces a zip (stopChunk would otherwise error if the
    // parent dir vanished mid-run).
    fs.mkdirSync(TRACE_DIR, { recursive: true });
    console.log(`[m26-smoke] trace recording ON — dir=${TRACE_DIR}`);
} else {
    console.log('[m26-smoke] trace recording OFF (set M26_TRACE=on to enable)');
}
if (VIDEO_ON) {
    // Materialise both the destination dir (for failure artifacts) and
    // the hidden buffer subdir Playwright records into. Doing this here
    // means an mkdir failure surfaces before we bother launching a
    // browser.
    fs.mkdirSync(VIDEO_DIR, { recursive: true });
    fs.mkdirSync(VIDEO_BUFFER_DIR, { recursive: true });
    console.log(
        `[m28-smoke] video recording ON (fail-only) — dir=${VIDEO_DIR} `
            + `buffer=${VIDEO_BUFFER_DIR} (${VIDEO_SIZE.width}x${VIDEO_SIZE.height})`,
    );
} else {
    console.log('[m28-smoke] video recording OFF (set M27_VIDEO=on to enable)');
}

// ---- ensure the dist bundle is present ------------------------------
const distFile = path.join(PKG_ROOT, 'dist', 'replay-storage-indexeddb.js');
if (!fs.existsSync(distFile)) {
    console.error(`[m24-smoke] missing ${distFile} — run \`npm run build\` in the package dir first.`);
    server.close();
    process.exit(2);
}

// ---- per-browser driver ---------------------------------------------
async function runBrowser(name) {
    // Each browser gets its own runId salt so persist-scenario db names
    // do not collide across engines (they would each open a fresh
    // context, but sharing a db name across engines is confusing when
    // debugging a failure). All four scenarios for one engine still
    // share the same salt so persist-read finds persist-write's DB.
    const runIdForBrowser = `${RUN_ID}-${name}`;
    const factory = BROWSER_FACTORY[name];
    const opts = launchOptsFor(name);
    console.log('');
    console.log(`[m24-smoke] ============================================`);
    console.log(`[m24-smoke]  BROWSER: ${name}  (runId=${runIdForBrowser})`);
    console.log(`[m24-smoke] ============================================`);

    let browser;
    try {
        browser = await factory.launch(opts);
    } catch (e) {
        console.error(`[m24-smoke] ${name}.launch failed: ${e && e.message ? e.message : e}`);
        console.error(`           if you see "browser was not found" run: npx playwright install ${name}`);
        return SCENARIOS.map((s) => ({
            browser: name,
            scenario: s.name,
            status: 'launch-fail',
            details: { error: String(e && e.message ? e.message : e) },
        }));
    }
    // M27/M28 — attach recordVideo to the context so every page created
    // inside it gets a video. M28 sends videos into the rolling buffer
    // subdir; pass/fail decides whether each per-scenario Video is
    // `saveAs`d out to VIDEO_DIR (fail) or `delete`d (pass) once the
    // page closes. No post-run rename pass is needed anymore — saveAs
    // writes straight to the friendly-named destination.
    const contextOptions = {};
    if (VIDEO_ON) {
        contextOptions.recordVideo = { dir: VIDEO_BUFFER_DIR, size: VIDEO_SIZE };
    }
    const context = await browser.newContext(contextOptions);

    // M26 — start a single tracing session per context, then carve it
    // into per-scenario chunks via startChunk/stopChunk. This mirrors
    // the recipe Playwright's own docs recommend for "one zip per
    // logical step" and keeps trace files bounded (a single big trace
    // over four scenarios is harder to navigate at trace.playwright.dev
    // and would also drag persist-write's timeline through persist-read
    // even when only one scenario broke).
    if (TRACE_ON) {
        try {
            await context.tracing.start({
                screenshots: true,
                snapshots: true,
                sources: true,
            });
        } catch (e) {
            // Non-fatal — a browser that refuses to trace should not
            // fail the smoke; the transcript is still produced.
            console.error(
                `[m26-smoke] [${name}] tracing.start failed (continuing without traces): `
                    + `${e && e.message ? e.message : e}`,
            );
        }
    }

    const perBrowser = [];
    try {
        for (const sc of SCENARIOS) {
            const url = `${baseUrl}/examples/browser-indexeddb-harness.html`
                + `?scenario=${encodeURIComponent(sc.name)}`
                + `&runId=${encodeURIComponent(runIdForBrowser)}`;
            console.log(`[m24-smoke] [${name}] --- scenario: ${sc.name} ---`);
            console.log(`[m24-smoke] [${name}] goto ${url}`);

            // M27 — one page per scenario. Playwright records one video
            // per Page, so this is the split that lets us name a video
            // after the scenario it captured. Same context = same IDB
            // origin scope, which is what makes persist-write /
            // persist-read still see each other's data.
            const page = await context.newPage();
            // Surface page console errors to Node stdout for diagnostics.
            page.on('pageerror', (err) => {
                console.error(
                    `[m24-smoke] [${name}] pageerror: `
                        + `${err && err.stack ? err.stack : err}`,
                );
            });

            // Grab the video handle up-front — `page.video()` returns
            // the future video reference. M28 uses it after page.close()
            // to either saveAs (fail) or delete (pass) the recording;
            // both methods wait internally for the page's video to
            // finalise, so no `context.close()` sync point is needed.
            const scenarioVideo = VIDEO_ON ? page.video() : null;

            // Per-scenario trace chunk — one zip covers one scenario's
            // goto + waitForFunction, so the artifact name mirrors the
            // scenario that failed.
            if (TRACE_ON) {
                await context.tracing
                    .startChunk({ title: `${name}:${sc.name}` })
                    .catch((e) => {
                        console.error(
                            `[m26-smoke] [${name}] startChunk(${sc.name}) failed: `
                                + `${e && e.message ? e.message : e}`,
                        );
                    });
            }

            let scenarioStatus;
            let scenarioDetails;
            try {
                await page.goto(url, { waitUntil: 'domcontentloaded' });
                let raw;
                try {
                    raw = await page.waitForFunction(
                        () => {
                            const el = document.getElementById('result');
                            return el && el.textContent && el.textContent.length > 0
                                ? el.textContent
                                : null;
                        },
                        undefined,
                        { timeout: TIMEOUT_MS, polling: 100 },
                    );
                } catch (e) {
                    console.error(`[m24-smoke] [${name}] TIMEOUT waiting for #result on ${sc.name}: ${e.message}`);
                    const pageLog = await page
                        .locator('#log')
                        .textContent()
                        .catch(() => '(no log)');
                    console.error(`[m24-smoke] [${name}] page log:\n${pageLog}`);
                    scenarioStatus = 'timeout';
                    perBrowser.push({ browser: name, scenario: sc.name, status: 'timeout' });
                    continue;
                }
                const text = await raw.jsonValue();
                let parsed;
                try {
                    parsed = JSON.parse(text);
                } catch (e) {
                    console.error(`[m24-smoke] [${name}] non-JSON #result on ${sc.name}: ${text.slice(0, 200)}…`);
                    scenarioStatus = 'malformed';
                    perBrowser.push({ browser: name, scenario: sc.name, status: 'malformed' });
                    continue;
                }
                if (parsed.status === 'ok') {
                    console.log(`[m24-smoke] [${name}]   OK   ${sc.name} details=${JSON.stringify(parsed.details)}`);
                    if (KEEP_LOGS && parsed.log) {
                        console.log(`[m24-smoke] [${name}]   log:\n${parsed.log}`);
                    }
                    scenarioStatus = 'ok';
                    scenarioDetails = parsed.details;
                    perBrowser.push({ browser: name, scenario: sc.name, status: 'ok', details: parsed.details });
                } else {
                    console.error(`[m24-smoke] [${name}]   FAIL ${sc.name}: ${JSON.stringify(parsed.details)}`);
                    if (parsed.log) console.error(`[m24-smoke] [${name}]   page log:\n${parsed.log}`);
                    scenarioStatus = 'fail';
                    scenarioDetails = parsed.details;
                    perBrowser.push({ browser: name, scenario: sc.name, status: 'fail', details: parsed.details });
                }
            } finally {
                // Always try to flush the chunk — a trace of the failing
                // scenario is exactly what the milestone exists to
                // preserve. Absorb write errors so they don't mask the
                // scenario's own status.
                if (TRACE_ON) {
                    const tracePath = path.join(
                        TRACE_DIR,
                        `trace-${name}-${sc.name}.zip`,
                    );
                    await context.tracing
                        .stopChunk({ path: tracePath })
                        .then(() => {
                            console.log(
                                `[m26-smoke] [${name}]   trace: ${tracePath} `
                                    + `(status=${scenarioStatus || 'unknown'})`,
                            );
                        })
                        .catch((e) => {
                            console.error(
                                `[m26-smoke] [${name}] stopChunk(${sc.name}) failed: `
                                    + `${e && e.message ? e.message : e}`,
                            );
                        });
                }
                // Close the per-scenario page so the next scenario gets
                // a fresh one. Absorb close errors — a failing scenario
                // is the interesting signal, not the close.
                await page.close().catch(() => {});

                // M28 — rolling-buffer decision. `page.close()` above
                // finalizes the recording; Video.saveAs / Video.delete
                // both wait internally for finalisation, so no explicit
                // sync is needed. A missing video handle (e.g. VIDEO_ON
                // false, or a browser that refused to attach one) skips
                // this block entirely.
                if (VIDEO_ON && scenarioVideo) {
                    if (scenarioStatus === 'ok') {
                        // Pass — discard the recording.
                        await scenarioVideo.delete().catch((e) => {
                            console.error(
                                `[m28-smoke] [${name}] video.delete(${sc.name}) failed `
                                    + `(non-fatal): ${e && e.message ? e.message : e}`,
                            );
                        });
                    } else {
                        // Fail — save to the friendly artifact path.
                        const dest = path.join(
                            VIDEO_DIR,
                            `video-${name}-${sc.name}.webm`,
                        );
                        try {
                            await scenarioVideo.saveAs(dest);
                            console.log(
                                `[m28-smoke] [${name}]   video (fail): ${dest}`,
                            );
                        } catch (e) {
                            console.error(
                                `[m28-smoke] [${name}] video.saveAs(${sc.name}) failed `
                                    + `(non-fatal): ${e && e.message ? e.message : e}`,
                            );
                        }
                        // Delete the buffer-dir source now that a copy
                        // lives at the destination — keeps the buffer
                        // dir clean and matches the pass-path bookkeeping.
                        await scenarioVideo.delete().catch(() => {});
                    }
                }
            }
            void scenarioDetails; // keep the finally-scope var alive for clarity
        }
    } finally {
        if (TRACE_ON) {
            await context.tracing.stop().catch(() => {});
        }
        // context.close() finalises anything the per-scenario page.close
        // didn't (e.g. a mid-run exception between page creation and
        // scenario cleanup). Any orphaned video files land in the
        // buffer subdir and get removed by the top-level cleanup at
        // the end of the run — never leaked into VIDEO_DIR itself.
        await context.close().catch(() => {});
        await browser.close().catch(() => {});
    }
    return perBrowser;
}

// ---- iterate browsers -----------------------------------------------
const allResults = [];
let allOk = true;
try {
    for (const b of BROWSERS) {
        const rs = await runBrowser(b);
        allResults.push(...rs);
        for (const r of rs) {
            if (r.status !== 'ok') allOk = false;
        }
    }
} finally {
    server.close();
    // M28 — sweep the rolling-buffer subdir. On a clean run this is
    // already empty (every scenario called delete() or saveAs+delete),
    // but a mid-scenario crash between newPage() and the pass/fail
    // decision can leave orphan hash-named .webm files behind. Force
    // remove so a stale buffer doesn't accumulate across CI runs.
    if (VIDEO_ON && VIDEO_BUFFER_DIR) {
        await fs.promises
            .rm(VIDEO_BUFFER_DIR, { recursive: true, force: true })
            .catch((e) => {
                console.error(
                    `[m28-smoke] buffer cleanup failed (non-fatal): `
                        + `${e && e.message ? e.message : e}`,
                );
            });
    }
}

// ---- summary --------------------------------------------------------
console.log('');
console.log('[m24-smoke] ============================================');
console.log('[m24-smoke]  SUMMARY');
console.log('[m24-smoke] ============================================');
for (const b of BROWSERS) {
    const rs = allResults.filter((r) => r.browser === b);
    const okCount = rs.filter((r) => r.status === 'ok').length;
    console.log(`[m24-smoke]  ${b}: ${okCount}/${SCENARIOS.length} passed`);
    for (const r of rs) {
        console.log(`[m24-smoke]    ${r.status.padEnd(11)} ${r.scenario}`);
    }
}
const totalOk = allResults.filter((r) => r.status === 'ok').length;
const totalExpected = BROWSERS.length * SCENARIOS.length;
console.log('');
if (allOk && allResults.length === totalExpected) {
    // Preserve the M23 success line format when running single-browser
    // Chromium, so `scripts/m23-browser-smoke-e2e.sh`'s grep still
    // matches (its assertion: `grep -q "OK: all 4 scenarios passed"`).
    if (BROWSERS.length === 1 && BROWSERS[0] === 'chromium') {
        console.log(`[m23-smoke] OK: all ${SCENARIOS.length} scenarios passed`);
    }
    console.log(`[m24-smoke] OK: all ${totalOk}/${totalExpected} scenarios passed across ${BROWSERS.length} browser(s)`);
    process.exit(0);
} else {
    const bad = allResults.filter((r) => r.status !== 'ok').length;
    console.error(`[m24-smoke] FAIL: ${bad}/${totalExpected} scenarios not-ok across ${BROWSERS.length} browser(s)`);
    process.exit(1);
}
