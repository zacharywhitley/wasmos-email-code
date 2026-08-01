// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 23 — Playwright driver for the real-browser
// `IndexedDBReplayStorage` smoke.
//
// Runs each scenario from `examples/browser-indexeddb-harness.html`
// under headless Chromium, waits for the JSON `#result` element to
// populate, and asserts `status === "ok"`. Prints per-scenario
// pass/fail and exits 0 when all four scenarios pass.
//
// Scenarios (executed in order; the persist pair shares an IDB name
// so `persist-read` must run after `persist-write` on the SAME context):
//
//   1. roundtrip-cap    — 100 saves + cap enforcement + drain.
//   2. persist-write    — 50 saves, close storage.
//   3. persist-read     — reopen, verify size=50 across navigation.
//   4. ttl              — 20 saves with ttlMs=100, verify reclaim.
//
// The persist pair depends on IndexedDB surviving `page.goto()`
// within a single Playwright browser context — Chromium honours the
// origin's IDB across navigations in the same context, so a fresh
// `newContext()` per driver run is enough. If a future maintainer
// needs cross-context persistence (e.g. profile reboots), swap
// `browser.newContext()` for `browser.launchPersistentContext(...)`.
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
//   PLAYWRIGHT_BROWSERS_PATH — respected by Playwright itself
//
// Usage:
//   node scripts/browser-indexeddb-smoke.mjs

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

const SCENARIOS = [
    { name: 'roundtrip-cap' },
    { name: 'persist-write' },
    { name: 'persist-read' },
    { name: 'ttl' },
];

// ---- import Playwright lazily so we can print a helpful error -------
let chromium;
try {
    const pw = await import('@playwright/test');
    chromium = pw.chromium;
} catch (e) {
    console.error('[m23-smoke] failed to import @playwright/test.');
    console.error('           run `npm install` inside crates/zenoh-wasm-npm-package,');
    console.error('           then `npx playwright install chromium` to fetch the browser.');
    console.error(`           underlying error: ${e && e.message ? e.message : e}`);
    process.exit(2);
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
console.log(`[m23-smoke] static server on ${baseUrl} (docroot=${PKG_ROOT})`);
console.log(`[m23-smoke] runId=${RUN_ID} headless=${HEADLESS} timeout=${TIMEOUT_MS}ms`);

// ---- ensure the dist bundle is present ------------------------------
const distFile = path.join(PKG_ROOT, 'dist', 'replay-storage-indexeddb.js');
if (!fs.existsSync(distFile)) {
    console.error(`[m23-smoke] missing ${distFile} — run \`npm run build\` in the package dir first.`);
    server.close();
    process.exit(2);
}

// ---- launch browser --------------------------------------------------
let browser;
try {
    browser = await chromium.launch({ headless: HEADLESS });
} catch (e) {
    console.error(`[m23-smoke] chromium.launch failed: ${e && e.message ? e.message : e}`);
    console.error('           if you see "browser was not found" run: npx playwright install chromium');
    server.close();
    process.exit(2);
}
const context = await browser.newContext();
const page = await context.newPage();

// Surface page console errors to Node stdout for diagnostics.
page.on('pageerror', (err) => {
    console.error(`[m23-smoke] pageerror: ${err && err.stack ? err.stack : err}`);
});

// ---- run scenarios ---------------------------------------------------
const results = [];
let allOk = true;
try {
    for (const sc of SCENARIOS) {
        const url = `${baseUrl}/examples/browser-indexeddb-harness.html`
            + `?scenario=${encodeURIComponent(sc.name)}`
            + `&runId=${encodeURIComponent(RUN_ID)}`;
        console.log(`[m23-smoke] --- scenario: ${sc.name} ---`);
        console.log(`[m23-smoke] goto ${url}`);
        await page.goto(url, { waitUntil: 'domcontentloaded' });
        // Wait for the harness to fill in #result with non-empty text.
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
            console.error(`[m23-smoke] TIMEOUT waiting for #result on ${sc.name}: ${e.message}`);
            // Best-effort log dump.
            const pageLog = await page
                .locator('#log')
                .textContent()
                .catch(() => '(no log)');
            console.error(`[m23-smoke] page log:\n${pageLog}`);
            results.push({ scenario: sc.name, status: 'timeout' });
            allOk = false;
            continue;
        }
        const text = await raw.jsonValue();
        let parsed;
        try {
            parsed = JSON.parse(text);
        } catch (e) {
            console.error(`[m23-smoke] non-JSON #result on ${sc.name}: ${text.slice(0, 200)}…`);
            results.push({ scenario: sc.name, status: 'malformed' });
            allOk = false;
            continue;
        }
        if (parsed.status === 'ok') {
            console.log(`[m23-smoke]   OK   ${sc.name} details=${JSON.stringify(parsed.details)}`);
            if (KEEP_LOGS && parsed.log) {
                console.log(`[m23-smoke]   log:\n${parsed.log}`);
            }
            results.push({ scenario: sc.name, status: 'ok', details: parsed.details });
        } else {
            console.error(`[m23-smoke]   FAIL ${sc.name}: ${JSON.stringify(parsed.details)}`);
            if (parsed.log) console.error(`[m23-smoke]   page log:\n${parsed.log}`);
            results.push({ scenario: sc.name, status: 'fail', details: parsed.details });
            allOk = false;
        }
    }
} finally {
    await context.close().catch(() => {});
    await browser.close().catch(() => {});
    server.close();
}

// ---- summary --------------------------------------------------------
console.log('');
console.log('[m23-smoke] SUMMARY');
for (const r of results) {
    console.log(`[m23-smoke]   ${r.status.padEnd(8)} ${r.scenario}`);
}
if (allOk && results.length === SCENARIOS.length) {
    console.log(`[m23-smoke] OK: all ${SCENARIOS.length} scenarios passed`);
    process.exit(0);
} else {
    console.error(`[m23-smoke] FAIL: ${results.filter((r) => r.status !== 'ok').length}/${SCENARIOS.length} scenarios not-ok`);
    process.exit(1);
}
