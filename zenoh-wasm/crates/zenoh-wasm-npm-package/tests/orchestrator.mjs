// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// M7 npm-package browser test orchestrator. Same shape as the M5P5
// orchestrator, but:
//   * Docroot is the package root (so /dist/, /runtime/, /node_modules/
//     all resolve as they would in a real consumer's bundler-less
//     browser setup).
//   * Driver page is tests/browser-test.html (loads via the package's
//     public API only — no reach into runtime/wasm or runtime/host-impl).
//   * Assumes geckodriver + zenohd are already up (env-configurable).

import * as http from 'node:http';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PKG_ROOT = path.resolve(__dirname, '..');

const GECKODRIVER_URL = process.env.GECKODRIVER_URL || 'http://127.0.0.1:4444';
const OVERALL_TIMEOUT_MS = parseInt(process.env.M7_TIMEOUT_MS || '60000', 10);
const ZENOH_WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7448/';

let reportResolve;
const reportPromise = new Promise((r) => (reportResolve = r));

function mimeOf(ext) {
    switch (ext) {
        case '.html': return 'text/html; charset=utf-8';
        case '.js':
        case '.mjs': return 'application/javascript; charset=utf-8';
        case '.wasm': return 'application/wasm';
        case '.json': return 'application/json; charset=utf-8';
        case '.map': return 'application/json; charset=utf-8';
        case '.ts': return 'text/plain; charset=utf-8';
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
    const rel = urlPath === '/' ? 'tests/browser-test.html' : urlPath.slice(1);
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
await new Promise((r) => httpServer.listen(0, '127.0.0.1', r));
const httpPort = httpServer.address().port;
const pageUrl = `http://127.0.0.1:${httpPort}/tests/browser-test.html?ws=${encodeURIComponent(ZENOH_WS_URL)}`;
console.log(`[orchestrator] http server listening; page URL: ${pageUrl}`);
console.log(`[orchestrator] zenoh ws url: ${ZENOH_WS_URL}`);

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
    const session = await wdPost('/session', {
        capabilities: {
            alwaysMatch: {
                'moz:firefoxOptions': {
                    args: ['-headless'],
                    prefs: {
                        'javascript.options.wasm_js_promise_integration': true,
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
    console.log('[orchestrator] navigated to browser-test.html');

    const timer = new Promise((_, reject) =>
        setTimeout(() => reject(new Error(`overall timeout after ${OVERALL_TIMEOUT_MS}ms`)), OVERALL_TIMEOUT_MS),
    );
    const report = await Promise.race([reportPromise, timer]);
    console.log(`[orchestrator] report received: status=${report.status}`);
    if (report.log) {
        console.log('--- browser log ---');
        console.log(report.log);
        console.log('--- end log ---');
    }
    if (report.status === 'ok') {
        console.log('npm package browser roundtrip OK');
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
        } catch (_) { /* ignore */ }
    }
} finally {
    if (sessionId) {
        try { await wdDelete(`/session/${sessionId}`); }
        catch (e) { console.error(`[orchestrator] session teardown warning: ${e}`); }
    }
    httpServer.close();
}
