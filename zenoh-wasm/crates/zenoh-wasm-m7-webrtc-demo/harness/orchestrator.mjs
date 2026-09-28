// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 7 — turnkey harness orchestrator for the WebRTC link
// round-trip.
//
// # One-browser design
//
// Both peers of the WebRTC pairing run in ONE Firefox headless
// instance (see harness/driver.js §"Two peers, one browser" and
// docs/milestone-7-webrtc-transport.md §retro). The original two-
// browser design used a Node WebSocket signalling server to pair
// peers across separate Firefox processes; that setup hit a Firefox-
// headless quirk where role B's WebSocket message events silently
// stopped firing after RTCPeerConnection construction. The one-
// browser variant sidesteps the signalling channel entirely — SDP
// offer/answer + ICE candidates cross via direct JS calls between
// two RTCPeerConnection objects in the same window.
//
// Responsibilities:
//   1. Start an ephemeral HTTP server serving harness/, host-impl/,
//      js-out/, vendor/, and accepting POST /report from driver.js.
//   2. Assume geckodriver is already running on GECKODRIVER_URL
//      (default http://127.0.0.1:4444), started by the outer bash
//      reproducer.
//   3. W3C-WebDriver-create a Firefox headless session with JSPI
//      enabled via `moz:firefoxOptions.prefs`.
//   4. Navigate the browser to the harness page with ?token=<t>.
//   5. Wait for POST /report or a timeout, exit 0/1 accordingly.
//   6. Clean up: WebDriver session teardown, HTTP server close.

import * as http from 'node:http';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CRATE_ROOT = path.resolve(__dirname, '..');
const SERVE_ROOTS = [
    { prefix: '/host-impl/', dir: path.join(CRATE_ROOT, 'host-impl') },
    { prefix: '/js-out/', dir: path.join(CRATE_ROOT, 'js-out') },
    { prefix: '/vendor/', dir: path.join(CRATE_ROOT, 'harness', 'vendor') },
    { prefix: '/', dir: path.join(CRATE_ROOT, 'harness') },
];

const GECKODRIVER_URL = process.env.GECKODRIVER_URL || 'http://127.0.0.1:4444';
const OVERALL_TIMEOUT_MS = parseInt(process.env.M7_TIMEOUT_MS || '60000', 10);
const PAIR_TOKEN = `m7-${Date.now().toString(36)}-${Math.floor(Math.random() * 1e6).toString(36)}`;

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
    if (req.method !== 'GET') { res.writeHead(405).end(); return; }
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
    if (!match) { res.writeHead(404).end(`not found: ${urlPath}`); return; }
    fs.readFile(match, (err, data) => {
        if (err) { res.writeHead(404).end(`not found: ${urlPath}`); return; }
        res.writeHead(200, { 'content-type': mimeOf(path.extname(match)) }).end(data);
    });
});
await new Promise((r) => httpServer.listen(0, '127.0.0.1', r));
const httpPort = httpServer.address().port;
const pageUrl = `http://127.0.0.1:${httpPort}/index.html?token=${encodeURIComponent(PAIR_TOKEN)}`;
console.log(`[orchestrator] http server listening; page URL: ${pageUrl}`);
console.log(`[orchestrator] pair token: ${PAIR_TOKEN}`);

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

const FF_CAPS = {
    capabilities: {
        alwaysMatch: {
            'moz:firefoxOptions': {
                args: ['-headless'],
                prefs: {
                    // JSPI — required for the JSPI-aware host-impl's
                    // Promise-returning recv() to link with the
                    // transpiled bundle's WebAssembly.Suspending.
                    'javascript.options.wasm_js_promise_integration': true,
                    'javascript.options.wasm_experimental_features': true,
                    // WebRTC — default-on in Firefox but explicitly
                    // asserted here so a locked-down profile doesn't
                    // silently disable it.
                    'media.peerconnection.enabled': true,
                    'media.peerconnection.ice.no_host': false,
                    'media.peerconnection.identity.enabled': true,
                    'network.proxy.type': 0,
                },
            },
            acceptInsecureCerts: true,
        },
    },
};

let sessionId = null;
try {
    const session = await wdPost('/session', FF_CAPS);
    sessionId = session.sessionId;
    console.log(`[orchestrator] webdriver session ${sessionId} created`);

    await wdPost(`/session/${sessionId}/url`, { url: pageUrl });
    console.log('[orchestrator] navigated to harness page');

    const timer = new Promise((_, reject) =>
        setTimeout(() => reject(new Error(`overall timeout after ${OVERALL_TIMEOUT_MS}ms`)), OVERALL_TIMEOUT_MS),
    );

    // Periodic driver-log poller. Snapshots <pre id="log"> every 5s
    // until the report arrives or timeout. Useful when the driver
    // hangs mid-pairing or mid-round-trip.
    const pollInterval = setInterval(async () => {
        try {
            const logText = await wdPost(`/session/${sessionId}/execute/sync`, {
                script: 'return document.getElementById("log")?.textContent || ""',
                args: [],
            });
            const lastLine = (logText || '').split('\n').filter(Boolean).slice(-1)[0] || '(empty)';
            console.log(`[orch/poll] last: ${lastLine}`);
        } catch (e) {
            console.log(`[orch/poll] poll failed: ${e.message || e}`);
        }
    }, 5000);

    let report;
    try {
        report = await Promise.race([reportPromise, timer]);
    } finally {
        clearInterval(pollInterval);
    }

    if (report.log) {
        console.log('--- driver.js log ---');
        console.log(report.log);
        console.log('--- end log ---');
    }
    if (report.status === 'ok') {
        console.log('webrtc link roundtrip OK');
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
                script: 'return document.getElementById("log")?.textContent || "(no log)"',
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
