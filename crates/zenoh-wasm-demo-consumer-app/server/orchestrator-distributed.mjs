// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 16-a — distributed demo orchestrator.
//
// Extends the M9 orchestrator with:
//   * publisher-distributed.mjs (sustained-throughput publishers).
//   * A churn plan: after CHURN_AT_MS, kill zenohd for CHURN_KILL_MS
//     then restart it. Publisher processes are expected to reconnect
//     via the wrapper's reconnect state machine (M8 + M15).
//   * Serves both index.html (M9 classic mode) and distributed.html
//     (M16-a) from /public so old and new demos coexist.
//
// Env vars beyond the M9 set:
//   M16A_DURATION_MS   — how long each publisher runs (default 65000)
//   M16A_RATE_HZ       — per-user heartbeat rate (default 8)
//   CHURN_AT_MS        — when to kill zenohd (default 25000; 0 = never)
//   CHURN_KILL_MS      — how long to leave zenohd down (default 2500)
//   ZENOHD_ARGS        — extra zenohd args (default empty)
//   NO_PUBLISHERS      — if set, don't spawn any publishers (browser
//                        alone; useful for baseline UI checks)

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
const WS_PORT = parseInt(process.env.WS_PORT || '7455', 10);
const HTTP_PORT = parseInt(process.env.HTTP_PORT || '8091', 10);
const USERS = parseInt(process.env.USERS || '3', 10);
const DEFAULT_NAMES = ['alice', 'bob', 'carol', 'dave', 'eve', 'frank', 'grace', 'heidi'];
const USER_NAMES = (process.env.USER_NAMES
    ? process.env.USER_NAMES.split(',')
    : DEFAULT_NAMES).slice(0, USERS);
const RATE_HZ = Number(process.env.M16A_RATE_HZ || process.env.RATE_HZ || '8');
const DURATION_MS = Number(process.env.M16A_DURATION_MS || '65000');
const CHURN_AT_MS = Number(process.env.CHURN_AT_MS || '25000');
const CHURN_KILL_MS = Number(process.env.CHURN_KILL_MS || '2500');
const NO_PUBLISHERS = !!process.env.NO_PUBLISHERS;
const SKIP_ZENOHD = !!process.env.SKIP_ZENOHD;
const WS_URL = `ws://127.0.0.1:${WS_PORT}/`;

const LOG_DIR = process.env.ORCH_LOG_DIR
    || fs.mkdtempSync(path.join(APP_ROOT, 'logs-'));
fs.mkdirSync(LOG_DIR, { recursive: true });

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] dorch ${msg}`);
}

log(`app root:      ${APP_ROOT}`);
log(`zenohd:        ${ZENOHD_BIN}`);
log(`ws port:       ${WS_PORT} (${WS_URL})`);
log(`http port:     ${HTTP_PORT}`);
log(`users:         ${USERS} (${USER_NAMES.join(', ')})`);
log(`rate:          ${RATE_HZ} Hz per user`);
log(`duration:      ${DURATION_MS} ms per publisher`);
log(`churn at ms:   ${CHURN_AT_MS} (kill ${CHURN_KILL_MS} ms)`);
log(`log dir:       ${LOG_DIR}`);

// ---- zenohd ---------------------------------------------------------
let zenohdProc = null;
let zenohdGen = 0;

async function startZenohd() {
    if (SKIP_ZENOHD) {
        log('SKIP_ZENOHD set — assuming zenohd already up');
        return;
    }
    if (!fs.existsSync(ZENOHD_BIN)) {
        throw new Error(`zenohd not found at ${ZENOHD_BIN}. Build with:\n`
            + `  cargo build --release --package zenohd --manifest-path ${REPO_ROOT}/upstream/zenoh/Cargo.toml`);
    }
    zenohdGen++;
    const zenohdLog = path.join(LOG_DIR, `zenohd-gen${zenohdGen}.log`);
    const out = fs.openSync(zenohdLog, 'w');
    log(`spawning zenohd gen${zenohdGen} (log=${zenohdLog})`);
    const extraArgs = (process.env.ZENOHD_ARGS || '').split(/\s+/).filter(Boolean);
    zenohdProc = spawn(ZENOHD_BIN, [
        '--no-multicast-scouting',
        '-l', `ws/127.0.0.1:${WS_PORT}`,
        ...extraArgs,
    ], {
        env: { ...process.env, RUST_LOG: process.env.RUST_LOG || 'info' },
        stdio: ['ignore', out, out],
    });
    const myGen = zenohdGen;
    zenohdProc.on('exit', (code, signal) => {
        log(`zenohd gen${myGen} exited code=${code} signal=${signal}`);
        if (zenohdGen === myGen) zenohdProc = null;
    });
    const deadline = Date.now() + 15000;
    while (Date.now() < deadline) {
        try {
            const buf = fs.readFileSync(zenohdLog, 'utf-8');
            if (buf.includes('Zenoh can be reached at')) {
                log(`zenohd gen${myGen} ready`);
                return;
            }
        } catch { /* not yet */ }
        await new Promise((r) => setTimeout(r, 200));
    }
    throw new Error('zenohd did not report readiness within 15 s');
}

async function stopZenohd(reason) {
    if (!zenohdProc) { log(`stopZenohd (${reason}): already down`); return; }
    const p = zenohdProc;
    zenohdProc = null;
    log(`stopZenohd (${reason}) — SIGTERM`);
    try { p.kill('SIGTERM'); } catch { /* ignore */ }
    for (let i = 0; i < 40; i++) {
        if (p.killed || p.exitCode !== null) break;
        await new Promise((r) => setTimeout(r, 50));
    }
    if (p.exitCode === null) {
        try { p.kill('SIGKILL'); } catch { /* ignore */ }
    }
}

// ---- publishers -----------------------------------------------------
const publishers = [];
function startPublisher(userId, displayName) {
    const pubLog = path.join(LOG_DIR, `dpub-${userId}.log`);
    const out = fs.openSync(pubLog, 'w');
    log(`spawning publisher ${userId} → ${pubLog}`);
    const proc = spawn(process.execPath, [
        path.join(APP_ROOT, 'server', 'publisher-distributed.mjs'),
        '--user', userId,
        '--display-name', displayName,
        '--router', WS_URL,
        '--rate', String(RATE_HZ),
        '--duration-ms', String(DURATION_MS),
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
    if (NO_PUBLISHERS) { log('NO_PUBLISHERS — skipping'); return; }
    for (let i = 0; i < USERS; i++) {
        const name = USER_NAMES[i] || `user${i}`;
        startPublisher(name, name.charAt(0).toUpperCase() + name.slice(1));
    }
}

// ---- churn ----------------------------------------------------------
async function scheduleChurn() {
    if (CHURN_AT_MS <= 0 || CHURN_KILL_MS <= 0) {
        log('churn disabled');
        return;
    }
    setTimeout(async () => {
        log(`CHURN: killing zenohd for ${CHURN_KILL_MS} ms`);
        await stopZenohd('churn');
        await new Promise((r) => setTimeout(r, CHURN_KILL_MS));
        try {
            await startZenohd();
            log('CHURN: zenohd restarted');
        } catch (e) {
            log(`CHURN: restart FAILED — ${e && e.message ? e.message : e}`);
        }
    }, CHURN_AT_MS);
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
        try { proc.kill('SIGTERM'); log(`  → SIGTERM publisher ${userId}`); }
        catch { /* ignore */ }
    }
    await new Promise((r) => setTimeout(r, 500));
    for (const { proc } of publishers) {
        try { if (proc.exitCode === null) proc.kill('SIGKILL'); } catch { /* ignore */ }
    }
    await stopZenohd('shutdown');
    await new Promise((r) => setTimeout(r, 200));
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
    await scheduleChurn();
    await new Promise((resolve, reject) => {
        httpServer.on('error', reject);
        httpServer.listen(HTTP_PORT, '127.0.0.1', resolve);
    });
    log(`static server up: http://127.0.0.1:${HTTP_PORT}/`);
    log(`open browser at:  http://127.0.0.1:${HTTP_PORT}/distributed.html?ws=${encodeURIComponent(WS_URL)}`);
    log('Ctrl-C to shut down');
} catch (e) {
    console.error('orchestrator FATAL:', e && e.stack ? e.stack : e);
    void shutdown('fatal', 1);
}
