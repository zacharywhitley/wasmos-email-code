// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 5 — turnkey harness orchestrator.
//
// Responsibilities:
//   1. Start an ephemeral HTTP server serving harness/, host-impl/,
//      and js-out/ and accepting POST /report from driver.js.
//   2. Assume geckodriver is already running on GECKODRIVER_URL
//      (default http://127.0.0.1:4444), started by the outer bash
//      reproducer.
//   3. Assume zenohd is already listening on ZENOH_WS_URL (default
//      ws://127.0.0.1:7448/), started by the outer bash reproducer.
//   4. W3C-WebDriver-create a Firefox headless session with JSPI
//      enabled via `moz:firefoxOptions.prefs`. JSPI is the escape
//      hatch Phase 4 forewarning (c) called out — the ws-browser
//      link component's `recv()` is a sync WIT import returning
//      option::none for would-block, and upstream Zenoh's
//      Init/Open FSM treats that as a transport failure. Under JSPI
//      the JSPI-aware host-impl (../host-impl/websocket.js) returns
//      a Promise from `recv()`, jco's --async-mode jspi transpile
//      wraps it in WebAssembly.Suspending, and the guest sees the
//      resolved bytes with no would-block leak.
//   5. Navigate the browser session to the harness page with
//      ?ws=<ZENOH_WS_URL>.
//   6. Wait for POST /report or a timeout, exit 0/1 accordingly.
//   7. Clean up: WebDriver session teardown, HTTP server close.
//
// This differs from Phase 2b-ws's orchestrator in TWO ways:
//   * No ws echo server — zenohd is the peer.
//   * Firefox JSPI pref enabled via moz:firefoxOptions.prefs so
//     WebAssembly.Suspending is defined at page load. Without this,
//     the transpiled shim fails at module load time.
//
// Dependency-light: no npm deps required, only Node.js built-ins.

import * as http from 'node:http';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CRATE_ROOT = path.resolve(__dirname, '..');
const SERVE_ROOTS = [
    { prefix: '/host-impl/', dir: path.join(CRATE_ROOT, 'host-impl') },
    { prefix: '/js-out/', dir: path.join(CRATE_ROOT, 'js-out') },
    { prefix: '/', dir: path.join(CRATE_ROOT, 'harness') },
];

const GECKODRIVER_URL = process.env.GECKODRIVER_URL || 'http://127.0.0.1:4444';
const OVERALL_TIMEOUT_MS = parseInt(process.env.M5P5_TIMEOUT_MS || '60000', 10);
const ZENOH_WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7448/';

// ---------------------------------------------------------------------
// (1) HTTP server with static files + POST /report
// ---------------------------------------------------------------------
let reportResolve;
const reportPromise = new Promise((r) => (reportResolve = r));

function mimeOf(ext) {
    switch (ext) {
        case '.html': return 'text/html; charset=utf-8';
        case '.js':
        case '.mjs': return 'application/javascript; charset=utf-8';
        case '.wasm': return 'application/wasm';
        case '.json': return 'application/json; charset=utf-8';
        default: return 'application/octet-stream';
    }
}

const httpServer = http.createServer((req, res) => {
    if (req.method === 'POST' && req.url === '/report') {
        const chunks = [];
        req.on('data', (c) => chunks.push(c));
        req.on('end', () => {
            let payload;
            try {
                payload = JSON.parse(Buffer.concat(chunks).toString('utf-8'));
            } catch (e) {
                payload = { status: 'fail', detail: `bad JSON: ${e}`, log: '' };
            }
            res.writeHead(204).end();
            reportResolve(payload);
        });
        return;
    }
    if (req.method !== 'GET') {
        res.writeHead(405).end();
        return;
    }
    const urlPath = new URL(req.url, 'http://x').pathname;
    let match = null;
    for (const root of SERVE_ROOTS) {
        if (urlPath.startsWith(root.prefix)) {
            const rel = urlPath.slice(root.prefix.length) || 'index.html';
            match = path.join(root.dir, rel);
            if (!match.startsWith(root.dir)) match = null;
            else break;
        }
    }
    if (!match) {
        res.writeHead(404).end();
        return;
    }
    fs.readFile(match, (err, data) => {
        if (err) {
            res.writeHead(404).end(`not found: ${urlPath}`);
            return;
        }
        res.writeHead(200, { 'content-type': mimeOf(path.extname(match)) }).end(data);
    });
});
await new Promise((r) => httpServer.listen(0, '127.0.0.1', r));
const httpPort = httpServer.address().port;
const pageUrl = `http://127.0.0.1:${httpPort}/index.html?ws=${encodeURIComponent(ZENOH_WS_URL)}`;
console.log(`[orchestrator] http server listening; page URL: ${pageUrl}`);
console.log(`[orchestrator] zenoh ws url: ${ZENOH_WS_URL}`);

// ---------------------------------------------------------------------
// (2) WebDriver session against geckodriver
// ---------------------------------------------------------------------
async function wdPost(p, body) {
    const r = await fetch(`${GECKODRIVER_URL}${p}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(body),
    });
    const j = await r.json();
    if (j.value && j.value.error) {
        throw new Error(`webdriver POST ${p} failed: ${JSON.stringify(j.value)}`);
    }
    return j.value;
}
async function wdDelete(p) {
    const r = await fetch(`${GECKODRIVER_URL}${p}`, { method: 'DELETE' });
    return (await r.json()).value;
}

let sessionId = null;
try {
    // Enable JSPI in Firefox via moz:firefoxOptions.prefs. The exact
    // pref name on Firefox Nightly / recent stable is
    // `javascript.options.wasm_js_promise_integration`. Setting it
    // through the WebDriver caps means the launched Firefox process
    // has it flipped at startup — no `about:config` dance needed.
    const session = await wdPost('/session', {
        capabilities: {
            alwaysMatch: {
                'moz:firefoxOptions': {
                    args: ['-headless'],
                    prefs: {
                        'javascript.options.wasm_js_promise_integration': true,
                        // Also enable "experimental" wasm features gate,
                        // which JSPI historically lived behind in some
                        // Firefox builds. Cheap belt-and-braces.
                        'javascript.options.wasm_experimental_features': true,
                    },
                },
                acceptInsecureCerts: true,
            },
        },
    });
    sessionId = session.sessionId;
    console.log(`[orchestrator] webdriver session ${sessionId} created`);

    await wdPost(`/session/${sessionId}/url`, { url: pageUrl });
    console.log(`[orchestrator] navigated to harness page`);

    const timer = new Promise((_, reject) =>
        setTimeout(() => reject(new Error(`overall timeout after ${OVERALL_TIMEOUT_MS}ms`)), OVERALL_TIMEOUT_MS),
    );
    const report = await Promise.race([reportPromise, timer]);
    console.log(`[orchestrator] report received: status=${report.status}`);
    if (report.log) {
        console.log('--- driver.js log ---');
        console.log(report.log);
        console.log('--- end log ---');
    }
    if (report.status === 'ok') {
        console.log('session roundtrip OK');
        process.exitCode = 0;
    } else {
        console.error(`FAIL: ${report.detail}`);
        process.exitCode = 1;
    }
} catch (e) {
    console.error(`[orchestrator] fatal: ${e && e.stack ? e.stack : e}`);
    process.exitCode = 2;
    if (sessionId) {
        try {
            const logText = await wdPost(`/session/${sessionId}/execute/sync`, {
                script: 'return document.getElementById("log")?.textContent || "(no log element)"',
                args: [],
            });
            console.error(`[orchestrator] page log:\n${logText}`);
        } catch (_) {}
        try {
            const errText = await wdPost(`/session/${sessionId}/execute/sync`, {
                script: 'return (window.__errors || []).join("\\n---\\n") || "(no captured errors)"',
                args: [],
            });
            console.error(`[orchestrator] page errors:\n${errText}`);
        } catch (_) {}
    }
} finally {
    if (sessionId) {
        try { await wdDelete(`/session/${sessionId}`); }
        catch (e) { console.error(`[orchestrator] session teardown warning: ${e}`); }
    }
    httpServer.close();
}
