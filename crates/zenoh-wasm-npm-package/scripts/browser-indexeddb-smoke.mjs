// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 23 — Playwright driver for the real-browser
// `IndexedDBReplayStorage` smoke.
// Milestone 24 — cross-browser: iterate the smoke across chromium,
// firefox, and webkit via the `M24_BROWSERS` env knob.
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
// The persist pair depends on IndexedDB surviving `page.goto()` within a
// single Playwright browser context. Chromium, Firefox, and WebKit all
// keep IDB on the origin across in-context navigations. Cross-browser
// runs use a fresh context per browser so persist state does not leak.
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
//   PLAYWRIGHT_BROWSERS_PATH — respected by Playwright itself
//
// Usage:
//   node scripts/browser-indexeddb-smoke.mjs
//   M24_BROWSERS=chromium,firefox,webkit node scripts/browser-indexeddb-smoke.mjs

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
    const context = await browser.newContext();
    const page = await context.newPage();

    // Surface page console errors to Node stdout for diagnostics.
    page.on('pageerror', (err) => {
        console.error(`[m24-smoke] [${name}] pageerror: ${err && err.stack ? err.stack : err}`);
    });

    const perBrowser = [];
    try {
        for (const sc of SCENARIOS) {
            const url = `${baseUrl}/examples/browser-indexeddb-harness.html`
                + `?scenario=${encodeURIComponent(sc.name)}`
                + `&runId=${encodeURIComponent(runIdForBrowser)}`;
            console.log(`[m24-smoke] [${name}] --- scenario: ${sc.name} ---`);
            console.log(`[m24-smoke] [${name}] goto ${url}`);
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
                perBrowser.push({ browser: name, scenario: sc.name, status: 'timeout' });
                continue;
            }
            const text = await raw.jsonValue();
            let parsed;
            try {
                parsed = JSON.parse(text);
            } catch (e) {
                console.error(`[m24-smoke] [${name}] non-JSON #result on ${sc.name}: ${text.slice(0, 200)}…`);
                perBrowser.push({ browser: name, scenario: sc.name, status: 'malformed' });
                continue;
            }
            if (parsed.status === 'ok') {
                console.log(`[m24-smoke] [${name}]   OK   ${sc.name} details=${JSON.stringify(parsed.details)}`);
                if (KEEP_LOGS && parsed.log) {
                    console.log(`[m24-smoke] [${name}]   log:\n${parsed.log}`);
                }
                perBrowser.push({ browser: name, scenario: sc.name, status: 'ok', details: parsed.details });
            } else {
                console.error(`[m24-smoke] [${name}]   FAIL ${sc.name}: ${JSON.stringify(parsed.details)}`);
                if (parsed.log) console.error(`[m24-smoke] [${name}]   page log:\n${parsed.log}`);
                perBrowser.push({ browser: name, scenario: sc.name, status: 'fail', details: parsed.details });
            }
        }
    } finally {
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
