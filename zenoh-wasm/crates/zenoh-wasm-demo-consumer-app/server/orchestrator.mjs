// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 9 — presence-app orchestrator.
//
// Turnkey: `node server/orchestrator.mjs` starts the whole stack
// (zenohd on ws/127.0.0.1:${WS_PORT}, N simulated publisher
// processes, and a static file server serving the browser page at
// http://127.0.0.1:${HTTP_PORT}/).
//
// Env vars:
//   ZENOHD_BIN     — path to zenohd (default:
//                    ../../upstream/zenoh/target/release/zenohd)
//   WS_PORT        — zenoh ws/ port (default 7453)
//   HTTP_PORT      — static-file port (default 8090)
//   USERS          — number of simulated users (default 4)
//   USER_NAMES     — comma-sep display-name overrides (default
//                    alice,bob,carol,dave,eve,frank,grace,heidi)
//   RATE_HZ        — heartbeat rate per user (default 1)
//   SKIP_ZENOHD    — if set, don't start zenohd (assume it's up)
//
// The static file server serves TWO mount points:
//   /                  → ./public/       (index.html, app.js)
//   /vendor/zenoh-wasm → ./node_modules/@tegmentum/zenoh-wasm/
//   /vendor/preview2-shim → ./node_modules/@bytecodealliance/preview2-shim/
//
// This lets the browser's importmap resolve `@tegmentum/zenoh-wasm`
// and `@bytecodealliance/preview2-shim/*` without a bundler.

import { spawn } from 'node:child_process';
import * as http from 'node:http';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const APP_ROOT = path.resolve(__dirname, '..');
const REPO_ROOT = path.resolve(APP_ROOT, '..', '..');

const ZENOHD_BIN = process.env.ZENOHD_BIN
    || path.join(REPO_ROOT, 'upstream/zenoh/target/release/zenohd');
const WS_PORT = parseInt(process.env.WS_PORT || '7453', 10);
const HTTP_PORT = parseInt(process.env.HTTP_PORT || '8090', 10);
const USERS = parseInt(process.env.USERS || '4', 10);
const DEFAULT_NAMES = ['alice', 'bob', 'carol', 'dave', 'eve', 'frank', 'grace', 'heidi'];
const USER_NAMES = (process.env.USER_NAMES
    ? process.env.USER_NAMES.split(',')
    : DEFAULT_NAMES).slice(0, USERS);
const RATE_HZ = Number(process.env.RATE_HZ || '1');
const SKIP_ZENOHD = !!process.env.SKIP_ZENOHD;
const WS_URL = `ws://127.0.0.1:${WS_PORT}/`;

const LOG_DIR = process.env.ORCH_LOG_DIR
    || fs.mkdtempSync(path.join(APP_ROOT, 'logs-'));
fs.mkdirSync(LOG_DIR, { recursive: true });

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] orch ${msg}`);
}

log(`app root:   ${APP_ROOT}`);
log(`zenohd:     ${ZENOHD_BIN}`);
log(`ws port:    ${WS_PORT} (${WS_URL})`);
log(`http port:  ${HTTP_PORT}`);
log(`users:      ${USERS} (${USER_NAMES.join(', ')})`);
log(`rate:       ${RATE_HZ} Hz`);
log(`log dir:    ${LOG_DIR}`);

// ---- zenohd ---------------------------------------------------------
let zenohdProc = null;
async function startZenohd() {
    if (SKIP_ZENOHD) {
        log('SKIP_ZENOHD set — assuming zenohd already up');
        return;
    }
    if (!fs.existsSync(ZENOHD_BIN)) {
        throw new Error(`zenohd not found at ${ZENOHD_BIN}; build with:
  cargo build --release --package zenohd --manifest-path ${REPO_ROOT}/upstream/zenoh/Cargo.toml`);
    }
    const zenohdLog = path.join(LOG_DIR, 'zenohd.log');
    const out = fs.openSync(zenohdLog, 'w');
    log(`spawning zenohd (log=${zenohdLog})`);
    zenohdProc = spawn(ZENOHD_BIN, [
        '--no-multicast-scouting',
        '-l', `ws/127.0.0.1:${WS_PORT}`,
    ], {
        env: { ...process.env, RUST_LOG: process.env.RUST_LOG || 'info' },
        stdio: ['ignore', out, out],
    });
    zenohdProc.on('exit', (code, signal) => {
        log(`zenohd exited code=${code} signal=${signal}`);
        zenohdProc = null;
    });
    // Wait for readiness by tailing the log.
    const deadline = Date.now() + 15000;
    while (Date.now() < deadline) {
        try {
            const buf = fs.readFileSync(zenohdLog, 'utf-8');
            if (buf.includes('Zenoh can be reached at')) {
                log('zenohd ready');
                return;
            }
        } catch { /* file may not exist yet */ }
        await new Promise((r) => setTimeout(r, 200));
    }
    throw new Error('zenohd did not report readiness within 15 s');
}

// ---- publishers -----------------------------------------------------
const publishers = [];
function startPublisher(userId, displayName) {
    const pubLog = path.join(LOG_DIR, `pub-${userId}.log`);
    const out = fs.openSync(pubLog, 'w');
    log(`spawning publisher ${userId} → ${pubLog}`);
    const proc = spawn(process.execPath, [
        path.join(APP_ROOT, 'server', 'publisher.mjs'),
        '--user', userId,
        '--display-name', displayName,
        '--router', WS_URL,
        '--rate', String(RATE_HZ),
    ], {
        cwd: APP_ROOT,
        env: { ...process.env },
        stdio: ['ignore', out, out],
    });
    proc.on('exit', (code, signal) => {
        log(`publisher ${userId} exited code=${code} signal=${signal}`);
    });
    publishers.push({ userId, proc });
}

function startPublishers() {
    for (let i = 0; i < USERS; i++) {
        const name = USER_NAMES[i] || `user${i}`;
        startPublisher(name, name.charAt(0).toUpperCase() + name.slice(1));
    }
}

// ---- static server --------------------------------------------------
function mimeOf(ext) {
    switch (ext) {
        case '.html': return 'text/html; charset=utf-8';
        case '.js':
        case '.mjs': return 'application/javascript; charset=utf-8';
        case '.wasm': return 'application/wasm';
        case '.json': return 'application/json; charset=utf-8';
        case '.css': return 'text/css; charset=utf-8';
        case '.svg': return 'image/svg+xml';
        default: return 'application/octet-stream';
    }
}

function resolveUrl(urlPath) {
    if (urlPath === '/' || urlPath === '') return path.join(APP_ROOT, 'public', 'index.html');
    if (urlPath.startsWith('/vendor/zenoh-wasm/')) {
        return path.join(APP_ROOT, 'node_modules', '@tegmentum', 'zenoh-wasm',
            urlPath.slice('/vendor/zenoh-wasm/'.length));
    }
    if (urlPath.startsWith('/vendor/preview2-shim/')) {
        // FRICTION: `file:` installs of a workspace-local wrapper do
        // NOT hoist the wrapper's transitive deps to the top-level
        // node_modules; they live under the wrapper's OWN
        // node_modules. A regular `npm install @scope/foo` from a
        // registry WOULD hoist. Two possible paths — try both, use
        // whichever exists.
        const hoistedRoot = path.join(APP_ROOT, 'node_modules',
            '@bytecodealliance', 'preview2-shim');
        const nestedRoot = path.join(APP_ROOT, 'node_modules',
            '@tegmentum', 'zenoh-wasm', 'node_modules',
            '@bytecodealliance', 'preview2-shim');
        const rel = urlPath.slice('/vendor/preview2-shim/'.length);
        return fs.existsSync(hoistedRoot)
            ? path.join(hoistedRoot, rel)
            : path.join(nestedRoot, rel);
    }
    if (urlPath.startsWith('/vendor/')) return null;
    return path.join(APP_ROOT, 'public', urlPath.replace(/^\//, ''));
}

const httpServer = http.createServer((req, res) => {
    if (req.method !== 'GET' && req.method !== 'HEAD') {
        res.writeHead(405).end();
        return;
    }
    const urlPath = new URL(req.url, 'http://x').pathname;
    // Health probe used by the e2e script.
    if (urlPath === '/healthz') {
        res.writeHead(200, { 'content-type': 'text/plain' }).end('ok');
        return;
    }
    const abs = resolveUrl(urlPath);
    if (!abs) { res.writeHead(404).end(`not found: ${urlPath}`); return; }
    fs.readFile(abs, (err, data) => {
        if (err) { res.writeHead(404).end(`not found: ${urlPath}`); return; }
        res.writeHead(200, {
            'content-type': mimeOf(path.extname(abs)),
            'cache-control': 'no-store',
        }).end(data);
    });
});

// ---- shutdown -------------------------------------------------------
let shuttingDown = false;
async function shutdown(signal, exitCode = 0) {
    if (shuttingDown) return;
    shuttingDown = true;
    log(`shutdown (signal=${signal})`);
    for (const { userId, proc } of publishers) {
        try {
            log(`  → SIGTERM publisher ${userId}`);
            proc.kill('SIGTERM');
        } catch { /* ignore */ }
    }
    // Give publishers a moment to publish "offline" + closeAsync.
    await new Promise((r) => setTimeout(r, 500));
    for (const { proc } of publishers) {
        try { if (!proc.killed) proc.kill('SIGKILL'); } catch { /* ignore */ }
    }
    if (zenohdProc) {
        try { zenohdProc.kill('SIGTERM'); } catch { /* ignore */ }
    }
    await new Promise((r) => setTimeout(r, 300));
    httpServer.close();
    log(`logs preserved: ${LOG_DIR}`);
    process.exit(exitCode);
}

process.on('SIGINT', () => { void shutdown('SIGINT'); });
process.on('SIGTERM', () => { void shutdown('SIGTERM'); });
process.on('uncaughtException', (e) => {
    console.error('uncaughtException:', e);
    void shutdown('uncaught', 1);
});

// ---- main -----------------------------------------------------------
try {
    await startZenohd();
    startPublishers();
    await new Promise((resolve, reject) => {
        httpServer.on('error', reject);
        httpServer.listen(HTTP_PORT, '127.0.0.1', resolve);
    });
    log(`static server up: http://127.0.0.1:${HTTP_PORT}/`);
    log(`open your browser at: http://127.0.0.1:${HTTP_PORT}/?ws=${encodeURIComponent(WS_URL)}`);
    log('Ctrl-C to shut down');
    // Keep process alive until a signal.
} catch (e) {
    console.error('orchestrator FATAL:', e && e.stack ? e.stack : e);
    void shutdown('fatal', 1);
}
