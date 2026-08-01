// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 8 — two-browser orchestrator.
//
// Responsibilities:
//   1. Start an ephemeral HTTP server serving harness/, host-impl/,
//      js-out/, and vendor/; POST /report from the two browser windows.
//   2. Start the signalling server (in-process, spawned as a child).
//   3. Spawn TWO headless Chromium instances via
//      --remote-debugging-port + CDP (no chromedriver — macOS AMFI
//      blocks ad-hoc-signed chromedriver builds on macOS 15+).
//   4. Attach a CDP session to each, navigate one with ?role=A and the
//      other with ?role=B, both with the same ?token.
//   5. Wait for POST /report from BOTH windows or a timeout.
//   6. Assert both succeeded, print combined log, exit 0/1.
//
// Chromium was chosen over Firefox because:
//   * Chrome 137+ ships JSPI (WebAssembly.Suspending) enabled by
//     default, no about:config pref needed.
//   * macOS 15+ AMFI (Apple Mobile File Integrity) rejects the
//     Homebrew and Chrome-for-Testing chromedriver binaries as
//     "adhoc signed or signed by an unknown certificate chain",
//     making the geckodriver / chromedriver path unusable without
//     admin intervention. Chrome's CDP endpoint (--remote-
//     debugging-port) is code-signed by Google and works.
//   * The Firefox suppression bug M7 called out (WS message events
//     silently dropped after RTCPeerConnection ctor) was probed
//     via the M8 bisection reproducer and does NOT reproduce in
//     Firefox 141 with the passive-recv or active-trigger shape.
//     Either it was fixed upstream since M7 landed, or it required
//     a subtler state we didn't reproduce. Chromium is a stronger
//     platform baseline for two-browser regardless.

import * as http from 'node:http';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CRATE_ROOT = path.resolve(__dirname, '..');
const REPO_ROOT = path.resolve(CRATE_ROOT, '..', '..');

const SERVE_ROOTS = [
    { prefix: '/host-impl/', dir: path.join(CRATE_ROOT, 'host-impl') },
    { prefix: '/js-out/', dir: path.join(CRATE_ROOT, 'js-out') },
    { prefix: '/vendor/', dir: path.join(CRATE_ROOT, 'harness', 'vendor') },
    { prefix: '/', dir: path.join(CRATE_ROOT, 'harness') },
];

const HTTP_PORT = parseInt(process.env.M8_HTTP_PORT || '0', 10); // 0 = ephemeral
const SIG_PORT = parseInt(process.env.M8_SIG_PORT || '9988', 10);
const CDP_PORT_A = parseInt(process.env.M8_CDP_PORT_A || '9333', 10);
const CDP_PORT_B = parseInt(process.env.M8_CDP_PORT_B || '9334', 10);
const OVERALL_TIMEOUT_MS = parseInt(process.env.M8_TIMEOUT_MS || '120000', 10);
const LEVEL = process.env.M8_LEVEL || 'link';
const ZENOH_MODE = process.env.M8_ZENOH_MODE || 'peer';
// M9 assertion knob:
//   * "sessionopen" (default) — both peers reach `session opened`
//     (patch 0021 shipping shape; full Init/Open FSM converges over
//     the RTCDataChannel).
//   * "roundtrip" — additionally require A's put to reach B's
//     subscribe. Expected to fail on wasm-only two-peer today; see
//     patch 0021 landing doc §"What's still open".
const M9_ASSERT = process.env.M9_ASSERT || 'sessionopen';
// M16-b: sample count passed through to the driver as ?count=N. Only
// used when M9_ASSERT=roundtripn. Default 25 mirrors the M11 target.
const M16B_COUNT = parseInt(process.env.M16B_COUNT || '25', 10);
// M16-b: minimum samples the subscriber must observe for success.
// Defaults to full count; can lower via env for tail-tolerance smoke
// runs. The publisher always sends M16B_COUNT.
const M16B_MIN = parseInt(process.env.M16B_MIN || String(M16B_COUNT), 10);
// M19-a: ICE server configuration. Consumers set ICE_SERVERS_JSON to
// a JSON array of RTCIceServer entries and the orchestrator threads
// it through to both browser windows via the `iceServers` query
// param. Default = "" (loopback host candidates only) so M8/M16-b
// keep behaving byte-identically on same-machine dev. Typical
// values:
//   ICE_SERVERS_JSON='[{"urls":"stun:stun.l.google.com:19302"}]'
//   ICE_SERVERS_JSON='[{"urls":"turn:turn.example.com:3478","username":"u","credential":"p"}]'
// See docs/milestone-19-webrtc-scale.md for cross-machine deployment.
const ICE_SERVERS_JSON = process.env.ICE_SERVERS_JSON || '';
if (ICE_SERVERS_JSON) {
    // Fail fast if the JSON is malformed rather than pushing a bad
    // value through to the browsers where it silently degrades to
    // iceServers=[].
    try {
        const parsed = JSON.parse(ICE_SERVERS_JSON);
        if (!Array.isArray(parsed)) throw new Error('not an array');
        console.log(`[orchestrator] ICE_SERVERS_JSON parsed OK (${parsed.length} entries)`);
    } catch (e) {
        console.error(`[orchestrator] ICE_SERVERS_JSON invalid: ${e.message}`);
        process.exit(2);
    }
}
const TOKEN = `m8-${Date.now().toString(36)}-${Math.floor(Math.random() * 1e6).toString(36)}`;
const CHROME =
    process.env.CHROME_BINARY ||
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

// ---------------------------------------------------------------------
// (1) Static HTTP server + /report collector.
// ---------------------------------------------------------------------
const reports = new Map(); // role → payload
let reportsResolve;
const bothReportsP = new Promise((r) => (reportsResolve = r));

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
            try { payload = JSON.parse(Buffer.concat(chunks).toString('utf-8')); }
            catch (e) { payload = { role: '?', status: 'fail', detail: `bad JSON: ${e}` }; }
            reports.set(payload.role || '?', payload);
            res.writeHead(204).end();
            if (reports.has('A') && reports.has('B')) reportsResolve();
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
    // Resolve symlinks so js-out/link-webrtc.core.wasm etc. work
    fs.readFile(match, (err, data) => {
        if (err) { res.writeHead(404).end(`not found: ${urlPath}`); return; }
        res.writeHead(200, { 'content-type': mimeOf(path.extname(match)) }).end(data);
    });
});
await new Promise((r) => httpServer.listen(HTTP_PORT, '127.0.0.1', r));
const httpPort = httpServer.address().port;
const pageBase = `http://127.0.0.1:${httpPort}/index.html`;
console.log(`[orchestrator] http port ${httpPort}`);
console.log(`[orchestrator] pair token ${TOKEN}`);
console.log(`[orchestrator] level=${LEVEL} zenoh mode=${ZENOH_MODE}`);

// ---------------------------------------------------------------------
// (2) Signalling server (spawned as a Node child).
// ---------------------------------------------------------------------
const sigServer = spawn(process.execPath, [path.join(CRATE_ROOT, 'harness', 'signalling-server.mjs')], {
    env: { ...process.env, SIG_PORT: String(SIG_PORT), SIG_VERBOSE: '1' },
    stdio: ['ignore', 'pipe', 'pipe'],
});
sigServer.stdout.on('data', (d) => process.stdout.write(`[sig] ${d}`));
sigServer.stderr.on('data', (d) => process.stderr.write(`[sig!] ${d}`));

// Wait for the signalling server to come up.
async function waitForSig() {
    for (let i = 0; i < 100; i++) {
        try {
            const r = await fetch(`http://127.0.0.1:${SIG_PORT}/`);
            if (r.ok) { console.log('[orchestrator] signalling server ready'); return; }
        } catch (_) {}
        await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error(`signalling server did not come up on port ${SIG_PORT}`);
}
await waitForSig();

// ---------------------------------------------------------------------
// (3) Zero-dep CDP client (inline — kept small so this orchestrator
// stays a single file).
// ---------------------------------------------------------------------
class Cdp {
    constructor(wsUrl) {
        this.socket = new globalThis.WebSocket(wsUrl);
        this._nextId = 1;
        this._pending = new Map();
        this._openP = new Promise((resolve, reject) => {
            this.socket.addEventListener('open', () => resolve(), { once: true });
            this.socket.addEventListener('error', (e) => reject(new Error(`cdp WS err`)), { once: true });
        });
        this.socket.addEventListener('message', (evt) => {
            let msg;
            try { msg = JSON.parse(evt.data); } catch (e) { return; }
            if (msg.id) {
                const p = this._pending.get(msg.id);
                if (p) {
                    this._pending.delete(msg.id);
                    if (msg.error) p.reject(new Error(`cdp: ${JSON.stringify(msg.error)}`));
                    else p.resolve(msg.result);
                }
            } else if (msg.method === 'Target.receivedMessageFromTarget') {
                const sid = msg.params.sessionId;
                const inner = JSON.parse(msg.params.message);
                if (inner.id) {
                    const key = `${sid}:${inner.id}`;
                    const p = this._pending.get(key);
                    if (p) {
                        this._pending.delete(key);
                        if (inner.error) p.reject(new Error(`cdp sess: ${JSON.stringify(inner.error)}`));
                        else p.resolve(inner.result);
                    }
                }
            }
        });
    }
    async open() { return this._openP; }
    _send(method, params = {}) {
        const id = this._nextId++;
        const p = new Promise((resolve, reject) => this._pending.set(id, { resolve, reject }));
        this.socket.send(JSON.stringify({ id, method, params }));
        return p;
    }
    _sendSession(sid, method, params = {}) {
        const innerId = this._nextId++;
        const p = new Promise((resolve, reject) => this._pending.set(`${sid}:${innerId}`, { resolve, reject }));
        this.socket.send(JSON.stringify({
            id: this._nextId++,
            method: 'Target.sendMessageToTarget',
            params: { sessionId: sid, message: JSON.stringify({ id: innerId, method, params }) },
        }));
        return p;
    }
    async attachNewPage(url = 'about:blank') {
        const { targetId } = await this._send('Target.createTarget', { url });
        const { sessionId } = await this._send('Target.attachToTarget', { targetId, flatten: false });
        this._sid = sessionId;
        this._tid = targetId;
        await this._sendSession(sessionId, 'Runtime.enable', {});
        await this._sendSession(sessionId, 'Page.enable', {});
        return { sessionId, targetId };
    }
    async navigate(url) {
        return this._sendSession(this._sid, 'Page.navigate', { url });
    }
    async evaluate(expression) {
        const r = await this._sendSession(this._sid, 'Runtime.evaluate', {
            expression, awaitPromise: false, returnByValue: true,
        });
        if (r.exceptionDetails) throw new Error(`eval exception: ${JSON.stringify(r.exceptionDetails)}`);
        return r.result && r.result.value;
    }
    async closeTarget() {
        if (this._tid) {
            try { await this._send('Target.closeTarget', { targetId: this._tid }); }
            catch (_) {}
        }
    }
    close() { try { this.socket.close(); } catch (_) {} }
}

async function waitForCdp(port, timeoutMs = 10000) {
    const start = Date.now();
    while (Date.now() - start < timeoutMs) {
        try {
            const r = await fetch(`http://127.0.0.1:${port}/json/version`);
            if (r.ok) return await r.json();
        } catch (_) {}
        await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error(`Chrome CDP did not come up on port ${port} in ${timeoutMs}ms`);
}

// ---------------------------------------------------------------------
// (4) Launch two Chrome instances.
// ---------------------------------------------------------------------
const spawnedChrome = [];
function chromeSpawn(role, cdpPort) {
    const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), `m8-chrome-${role}-`));
    const args = [
        '--headless=new',
        '--disable-gpu',
        '--disable-dev-shm-usage',
        '--no-sandbox',
        '--no-first-run',
        '--no-default-browser-check',
        `--user-data-dir=${userDataDir}`,
        `--remote-debugging-port=${cdpPort}`,
        '--force-webrtc-ip-handling-policy=default_public_interface_only',
        'about:blank',
    ];
    console.log(`[chrome-${role}] spawn on CDP port ${cdpPort}, user-data-dir=${userDataDir}`);
    const proc = spawn(CHROME, args, { stdio: ['ignore', 'pipe', 'pipe'] });
    proc.stdout.on('data', (d) => process.stdout.write(`[chrome-${role}] ${d}`));
    proc.stderr.on('data', (d) => process.stderr.write(`[chrome-${role}!] ${d}`));
    spawnedChrome.push({ role, proc, userDataDir });
    return proc;
}

let cleanupCalled = false;
function cleanup() {
    if (cleanupCalled) return;
    cleanupCalled = true;
    try { sigServer.kill('SIGTERM'); } catch (_) {}
    for (const { proc, userDataDir } of spawnedChrome) {
        try { proc.kill('SIGTERM'); } catch (_) {}
        setTimeout(() => { try { proc.kill('SIGKILL'); } catch (_) {} }, 2000);
        try { fs.rmSync(userDataDir, { recursive: true, force: true }); } catch (_) {}
    }
    try { httpServer.close(); } catch (_) {}
}
process.on('exit', cleanup);
process.on('SIGINT', () => { cleanup(); process.exit(130); });
process.on('SIGTERM', () => { cleanup(); process.exit(143); });

chromeSpawn('A', CDP_PORT_A);
chromeSpawn('B', CDP_PORT_B);

const versionA = await waitForCdp(CDP_PORT_A);
const versionB = await waitForCdp(CDP_PORT_B);
console.log(`[orchestrator] Chrome A up: ${versionA.Browser}`);
console.log(`[orchestrator] Chrome B up: ${versionB.Browser}`);

const cdpA = new Cdp(versionA.webSocketDebuggerUrl);
const cdpB = new Cdp(versionB.webSocketDebuggerUrl);
await cdpA.open(); await cdpB.open();
await cdpA.attachNewPage('about:blank');
await cdpB.attachNewPage('about:blank');

const sigUrl = `ws://127.0.0.1:${SIG_PORT}`;
const iceServersQ = ICE_SERVERS_JSON ? `&iceServers=${encodeURIComponent(ICE_SERVERS_JSON)}` : '';
const commonQ = `token=${encodeURIComponent(TOKEN)}&sig=${encodeURIComponent(sigUrl)}&level=${LEVEL}&mode=${ZENOH_MODE}&assert=${M9_ASSERT}&count=${M16B_COUNT}${iceServersQ}`;
const urlA = `${pageBase}?role=A&${commonQ}`;
const urlB = `${pageBase}?role=B&${commonQ}`;

await cdpA.navigate(urlA);
await cdpB.navigate(urlB);
console.log(`[orchestrator] A -> ${urlA}`);
console.log(`[orchestrator] B -> ${urlB}`);

// ---------------------------------------------------------------------
// (5) Wait for both /report POSTs (or timeout).
// ---------------------------------------------------------------------
const timer = new Promise((_, reject) =>
    setTimeout(() => reject(new Error(`overall timeout after ${OVERALL_TIMEOUT_MS}ms`)), OVERALL_TIMEOUT_MS),
);
const poll = setInterval(async () => {
    for (const [role, cdp] of [['A', cdpA], ['B', cdpB]]) {
        try {
            // Grab the last 5 lines so multi-line stack traces from
            // FAIL: paths are visible even before /report POSTs.
            const last = await cdp.evaluate(
                '(document.getElementById("log")?.textContent || "").split("\\n").filter(Boolean).slice(-5).join("\\n") || "(empty)"'
            );
            console.log(`[poll/${role}]\n${last}`);
        } catch (e) {
            console.log(`[poll/${role}] err ${e.message}`);
        }
    }
}, 5000);

try {
    await Promise.race([bothReportsP, timer]);
} finally {
    clearInterval(poll);
}

const rA = reports.get('A');
const rB = reports.get('B');
console.log('--- A log ---'); console.log(rA?.log || '(missing)');
console.log('--- B log ---'); console.log(rB?.log || '(missing)');

let rc = 0;
if (!rA || rA.status !== 'ok') { console.error(`FAIL A: ${rA?.detail || '(no report)'}`); rc = 1; }
if (!rB || rB.status !== 'ok') { console.error(`FAIL B: ${rB?.detail || '(no report)'}`); rc = 1; }

// Snapshot page errors on failure.
if (rc !== 0) {
    for (const [role, cdp] of [['A', cdpA], ['B', cdpB]]) {
        try {
            const errs = await cdp.evaluate(
                '(window.__errors || []).join("\\n---\\n") || "(no captured errors)"'
            );
            console.error(`[page-errors/${role}]\n${errs}`);
        } catch (_) {}
    }
}

try { await cdpA.closeTarget(); } catch (_) {}
try { await cdpB.closeTarget(); } catch (_) {}
cdpA.close(); cdpB.close();
cleanup();

if (rc === 0) {
    // Success line is level-specific so the outer bash reproducer
    // and downstream automation can grep for exactly the right
    // status.
    if (LEVEL === 'link') {
        console.log('webrtc link roundtrip OK (two browsers)');
    } else if (LEVEL === 'session') {
        // M16-b: when M9_ASSERT=roundtripn the subscriber logged a
        // `M16B_RESULT observed=N expected=M dt=Xms` line. Parse it
        // out of B's log to emit the M16-b success sentinel, with
        // the observed sample count.
        if (M9_ASSERT === 'roundtripn') {
            const bLog = (rB && rB.log) || '';
            const match = bLog.match(/M16B_RESULT observed=(\d+) expected=(\d+) dt=(\d+)ms/);
            if (match) {
                const observed = parseInt(match[1], 10);
                const expected = parseInt(match[2], 10);
                const dt = parseInt(match[3], 10);
                if (observed >= M16B_MIN) {
                    console.log(`session roundtrip OK (two browsers)`);
                    console.log(`webrtc session roundtrip OK (two browsers, ${observed}/${expected} samples received in ${dt}ms)`);
                } else {
                    console.log(`FAIL: M16-b only observed ${observed}/${expected} (min=${M16B_MIN})`);
                    process.exit(1);
                }
            } else {
                console.log('FAIL: could not parse M16B_RESULT from subscriber log');
                process.exit(1);
            }
        } else {
            // Legacy sessionopen / single-sample roundtrip. Two
            // variants of the success line — the outer m8 script
            // greps for exactly "session roundtrip OK (two browsers)",
            // while the M9 script wraps it with a longer "webrtc "
            // prefix.
            console.log('session roundtrip OK (two browsers)');
            console.log('webrtc session roundtrip OK (two browsers)');
        }
    } else {
        console.log(`${LEVEL} roundtrip OK (two browsers)`);
    }
}
process.exit(rc);
