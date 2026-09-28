// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2b-ws — turnkey harness orchestrator.
//
// Responsibilities:
//   1. Start an ephemeral WebSocket echo server (`ws` npm package).
//   2. Start an ephemeral HTTP server that serves the harness/,
//      host-impl/, and js-out/ directories, and accepts a POST
//      /report from the driver.js page with the test outcome.
//   3. Launch geckodriver (assumed already running by the outer bash
//      script — this process just speaks W3C WebDriver JSON to the
//      supplied endpoint).
//   4. Navigate a Firefox headless session to
//      http://127.0.0.1:HTTP_PORT/index.html?ws=ws://127.0.0.1:WS_PORT/
//   5. Wait for the /report POST or a timeout, then exit 0 (ok) or 1
//      (fail).
//   6. Clean up: close the Firefox session, close the servers.
//
// Kept dependency-light: only `ws` (already the standard WS lib for
// Node.js) — everything else is built-in. WebDriver is JSON-over-HTTP
// so a tiny inline fetch-based client suffices.

import { WebSocketServer } from 'ws';
import * as http from 'node:http';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CRATE_ROOT = path.resolve(__dirname, '..');
// Directories the HTTP server serves out of. Order matters — first
// match wins for a given URL path. index.html sits under harness/.
// Sorted longest-prefix-first so `/host-impl/` beats `/` on match.
// The catch-all `/` sits at the tail so requests for
// `/host-impl/foo.js` and `/js-out/foo.js` are resolved against the
// per-directory roots before falling back to harness/.
const SERVE_ROOTS = [
    { prefix: '/host-impl/', dir: path.join(CRATE_ROOT, 'host-impl') },
    { prefix: '/js-out/', dir: path.join(CRATE_ROOT, 'js-out') },
    { prefix: '/', dir: path.join(CRATE_ROOT, 'harness') },
];

const GECKODRIVER_URL = process.env.GECKODRIVER_URL || 'http://127.0.0.1:4444';
const OVERALL_TIMEOUT_MS = parseInt(process.env.M5P2B_TIMEOUT_MS || '15000', 10);

// ---------------------------------------------------------------------
// (1) WebSocket echo server
// ---------------------------------------------------------------------
const wss = new WebSocketServer({ host: '127.0.0.1', port: 0 });
await new Promise((r) => wss.on('listening', r));
const wsPort = wss.address().port;
console.log(`[orchestrator] ws echo server listening on 127.0.0.1:${wsPort}`);
wss.on('connection', (ws) => {
    console.log('[orchestrator] ws: client connected');
    ws.on('message', (data, isBinary) => {
        // isBinary === true since the client forces ArrayBuffer.
        // Echo the exact bytes back.
        console.log(`[orchestrator] ws: echo ${data.length} bytes`);
        ws.send(data, { binary: true });
    });
    ws.on('close', () => console.log('[orchestrator] ws: client closed'));
    ws.on('error', (e) => console.log(`[orchestrator] ws: error ${e}`));
});

// ---------------------------------------------------------------------
// (2) HTTP server with static files + POST /report
// ---------------------------------------------------------------------
let reportResolve;
const reportPromise = new Promise((r) => (reportResolve = r));

function mimeOf(ext) {
    switch (ext) {
        case '.html':
            return 'text/html; charset=utf-8';
        case '.js':
        case '.mjs':
            return 'application/javascript; charset=utf-8';
        case '.wasm':
            return 'application/wasm';
        case '.json':
            return 'application/json; charset=utf-8';
        default:
            return 'application/octet-stream';
    }
}

const httpServer = http.createServer((req, res) => {
    // POST /report — driver.js posts the round-trip outcome here.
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
    // Static file serving.
    if (req.method !== 'GET') {
        res.writeHead(405).end();
        return;
    }
    const urlPath = new URL(req.url, 'http://x').pathname;
    let match = null;
    for (const root of SERVE_ROOTS) {
        if (urlPath.startsWith(root.prefix)) {
            // Everything after the prefix is the subpath into that dir.
            const rel = urlPath.slice(root.prefix.length) || 'index.html';
            match = path.join(root.dir, rel);
            // Prevent directory-escape via ../../..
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
const pageUrl = `http://127.0.0.1:${httpPort}/index.html?ws=${encodeURIComponent(
    `ws://127.0.0.1:${wsPort}/`,
)}`;
console.log(`[orchestrator] http server listening; page URL: ${pageUrl}`);

// ---------------------------------------------------------------------
// (3) & (4) WebDriver session against geckodriver
// ---------------------------------------------------------------------
// Minimal W3C-shaped fetch-based client. Only the four verbs we need:
// NewSession, NavigateTo, DeleteSession, plus a helper to POST/GET a
// path under /session/<id>.
async function wdPost(path, body) {
    const r = await fetch(`${GECKODRIVER_URL}${path}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(body),
    });
    const j = await r.json();
    if (j.value && j.value.error) {
        throw new Error(`webdriver POST ${path} failed: ${JSON.stringify(j.value)}`);
    }
    return j.value;
}
async function wdDelete(path) {
    const r = await fetch(`${GECKODRIVER_URL}${path}`, { method: 'DELETE' });
    return (await r.json()).value;
}

let sessionId = null;
try {
    // Create a Firefox headless session. moz:firefoxOptions.args ->
    // headless mode. The W3C session-body shape has settled since Firefox
    // ~63 — this is what geckodriver 0.30+ accepts.
    const session = await wdPost('/session', {
        capabilities: {
            alwaysMatch: {
                'moz:firefoxOptions': { args: ['-headless'] },
                acceptInsecureCerts: true,
            },
        },
    });
    sessionId = session.sessionId;
    console.log(`[orchestrator] webdriver session ${sessionId} created`);

    // Navigate to the harness page.
    await wdPost(`/session/${sessionId}/url`, { url: pageUrl });
    console.log(`[orchestrator] navigated to harness page`);

    // Wait for either the /report POST or the overall timeout.
    const timer = new Promise((_, reject) =>
        setTimeout(() => reject(new Error('overall timeout')), OVERALL_TIMEOUT_MS),
    );
    const report = await Promise.race([reportPromise, timer]);
    console.log(`[orchestrator] report received: status=${report.status}`);
    if (report.log) {
        console.log('--- driver.js log ---');
        console.log(report.log);
        console.log('--- end log ---');
    }
    if (report.status === 'ok') {
        console.log('ws-browser link roundtrip OK');
        process.exitCode = 0;
    } else {
        console.error(`FAIL: ${report.detail}`);
        process.exitCode = 1;
    }
} catch (e) {
    console.error(`[orchestrator] fatal: ${e && e.stack ? e.stack : e}`);
    process.exitCode = 2;
    // If we have a live session, snapshot the page's log element and
    // console output so a timeout-shaped failure is diagnosable.
    if (sessionId) {
        try {
            const title = await wdPost(`/session/${sessionId}/execute/sync`, {
                script: 'return document.title',
                args: [],
            });
            console.error(`[orchestrator] page title: ${title}`);
        } catch (_) {}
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
    // Cleanup order: WebDriver session first (else geckodriver holds
    // the Firefox process open), then the local servers.
    if (sessionId) {
        try {
            await wdDelete(`/session/${sessionId}`);
        } catch (e) {
            console.error(`[orchestrator] session teardown warning: ${e}`);
        }
    }
    httpServer.close();
    wss.close();
}
