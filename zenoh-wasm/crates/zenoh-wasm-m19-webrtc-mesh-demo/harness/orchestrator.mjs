// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — N-browser mesh orchestrator.
//
// Responsibilities:
//   1. Start an ephemeral HTTP server serving harness/, host-impl/,
//      and js-out/; POST /report from each browser window.
//   2. Start the M19 mesh signalling server (spawned as a child).
//   3. Spawn N headless Chromium instances via --remote-debugging-port
//      and CDP (no chromedriver — macOS AMFI blocker per M8).
//   4. Attach a CDP session to each; navigate each to
//      index.html?peerId=<id>&expectedPeers=<N-1>&token=<shared>.
//   5. Wait for POST /report from ALL N windows or a timeout.
//   6. Assert all succeeded, print combined log, exit 0/1.
//
// Environment (all optional):
//   * MESH_SIZE — number of peers (default 3).
//   * M19_HTTP_PORT — 0 = ephemeral.
//   * M19_SIG_PORT — default 9989 (avoids collision with M8's 9988).
//   * M19_CDP_PORT_BASE — default 9340; each peer uses BASE+i.
//   * M19_TIMEOUT_MS — overall timeout (default 180000).
//   * M19_COUNT — samples-per-peer (default 5).
//   * ICE_SERVERS_JSON — RTCIceServer JSON array; if set, overrides
//                        M39 auto-assembly. Default: unset, auto-
//                        assemble from M19_STUN_* + M19_TURN_* env
//                        vars (see harness/ice-config.mjs).
//   * M19_TURN_URLS      — CSV of TURN URLs (M39-nat-impl-phase2).
//   * M19_TURN_USERNAME  — TURN credential (paired with URLS).
//   * M19_TURN_CREDENTIAL— TURN credential (paired with URLS).
//   * M19_TURN_DISABLED  — set '1' to skip TURN entry entirely.
//   * M19_ICE_RELAY_ONLY — set '1' to force
//                          `iceTransportPolicy: 'relay'` on the
//                          browser RTCPeerConnection (M41-nat-turn-
//                          live). Filters out host+srflx candidates
//                          so ONLY TURN-allocated candidates are
//                          considered — proves the TURN path is on
//                          the wire.

import * as http from 'node:http';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
// M38-nat-impl-phase1 — Node.js STUN client for reflexive-address
// discovery. Runs once per orchestrator (see below for the shared-
// address rationale) and threads the result through to each browser
// via URL query params.
import { discoverPublicAddressFromEnv } from './stun-client.mjs';
// M39-nat-impl-phase2 — env-driven STUN + TURN iceServers assembly.
// `buildIceServers` reads M19_STUN_SERVERS / M19_TURN_URLS /
// M19_TURN_USERNAME / M19_TURN_CREDENTIAL (+ *_DISABLED kill-switches
// + the pre-M39 ICE_SERVERS_JSON override) and returns the
// RTCIceServer[] each browser hands to `new RTCPeerConnection`.
// `redactIceServers` scrubs any TURN credentials before logging.
import { buildIceServers, redactIceServers, stringifyRedacted, getIceTransportPolicy } from './ice-config.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CRATE_ROOT = path.resolve(__dirname, '..');
const M8_ROOT = path.resolve(CRATE_ROOT, '..', 'zenoh-wasm-m8-webrtc-two-browser-demo');

// We reuse M8's js-out (composed session-webrtc bundle + link-webrtc)
// since the wasm side is identical. The e2e script ensures the M8
// bundle is built before running us.
const SERVE_ROOTS = [
    { prefix: '/host-impl/', dir: path.join(CRATE_ROOT, 'host-impl') },
    { prefix: '/js-out/', dir: path.join(M8_ROOT, 'js-out') },
    { prefix: '/vendor/', dir: path.join(CRATE_ROOT, 'harness', 'vendor') },
    { prefix: '/', dir: path.join(CRATE_ROOT, 'harness') },
];

const MESH_SIZE = Math.max(2, parseInt(process.env.MESH_SIZE || '3', 10));
const HTTP_PORT = parseInt(process.env.M19_HTTP_PORT || '0', 10);
const SIG_PORT = parseInt(process.env.M19_SIG_PORT || '9989', 10);
const CDP_PORT_BASE = parseInt(process.env.M19_CDP_PORT_BASE || '9340', 10);
const OVERALL_TIMEOUT_MS = parseInt(process.env.M19_TIMEOUT_MS || '180000', 10);
const M19_COUNT = Math.max(1, parseInt(process.env.M19_COUNT || '5', 10));
// M30-chord-large — per-peer stagger between successive Chromium
// navigate() calls. Originally 500ms fixed; M29 retro flagged this
// as the top pre-run overhead source (10 × 500ms = 5s at N=10; 20 ×
// 500ms = 10s at N=20). M30 lowers the default to 200ms and makes
// it env-overridable. The stagger's purpose is to bound the number
// of concurrent join-time offers to the WS signalling server (see
// signalling-server.mjs — synchronous socket writes, no backpressure).
// Empirically at 200ms/peer up to N=20 the signalling server keeps
// up cleanly; drops manifest as `dc did not open` (currently zero
// in observed runs). Set to a larger value if signalling appears
// saturated on slower hardware.
const M19_NAV_STAGGER_MS = Math.max(
    0,
    parseInt(process.env.M19_NAV_STAGGER_MS || '200', 10),
);
// M30-chord-large — CDP port allocation guard. Historically the
// orchestrator assumed CDP_PORT_BASE + MESH_SIZE - 1 sits within the
// ephemeral safe range 9340..9399. At MESH_SIZE=20 with the default
// base 9340 that ceiling is 9359 (fine); at MESH_SIZE=60+ we would
// spill into 9400+. This check bails early with a clear message
// instead of failing mid-spawn with a bind conflict.
const CDP_PORT_MAX = CDP_PORT_BASE + MESH_SIZE - 1;
if (CDP_PORT_MAX > 9999) {
    console.error(
        `[orchestrator] CDP port range ${CDP_PORT_BASE}..${CDP_PORT_MAX} exceeds 9999 ceiling; ` +
        `raise M19_CDP_PORT_BASE or lower MESH_SIZE`,
    );
    process.exit(2);
}
// M28 — settle time (ms) after subscribe, before publish. Threaded
// to driver.js as ?settlems=. Router HAT's TreesComputationWorker
// runs on a 100ms delay + one-tick queue and needs more convergence
// time under Chord's sparse graph than peer HAT's single-hop
// declaration propagation. Default 2000 preserves existing baselines
// unchanged; the M28-chord-verify runs bump this to 10000+ to
// diagnose whether router-HAT convergence is the ceiling.
const M19_SETTLE_MS = Math.max(500, parseInt(process.env.M19_SETTLE_MS || '2000', 10));
// M33-mesh-scale — HOLD_AFTER_DONE_MS threaded through to driver.js
// as ?holdAfterDoneMs=. See driver.js for the design; scripts/m33-*.sh
// use the M19_HOLD_AFTER_DONE_MS env var. Default 30000 (30s); the
// grace only fires for peers that reached distinct=EXPECTED, so it's
// safe to leave on for small-N baselines (they finish + hold + close
// with an extra 30s of wall-clock).
const M19_HOLD_AFTER_DONE_MS = Math.max(0, parseInt(process.env.M19_HOLD_AFTER_DONE_MS || '30000', 10));
// M39-nat-impl-phase2 — auto-assemble iceServers from env (STUN +
// optional operator-provided TURN). `ICE_SERVERS_JSON` (pre-M39
// escape hatch) still wins the whole build if set. See
// harness/ice-config.mjs for the full precedence + env-var contract.
const ICE_SERVERS = buildIceServers(process.env, (msg) => console.log(`[orchestrator/ice] ${msg}`));
const ICE_SERVERS_JSON_STR = ICE_SERVERS.length > 0 ? JSON.stringify(ICE_SERVERS) : '';
// M41-nat-turn-live — `iceTransportPolicy` opt-in. Returns `'relay'`
// when `M19_ICE_RELAY_ONLY=1`; else undefined (WebRTC default `all`).
// Threaded through as `?iceTransportPolicy=relay` on the browser URL.
const ICE_TRANSPORT_POLICY = getIceTransportPolicy(process.env);
// M23-mesh — session-shape + topology knobs.
//   * MESH_MULTI_LINK — 1 (default) opens ONE session with N-1
//     ext/ links per browser (Item A / patch 0028). Set to 0 to
//     opt back to the pre-M23 per-pair-session shape (kept for
//     regression comparisons; M22 baseline was ~5/6, M23 single-
//     link is 5/5).
//   * MESH_TOPOLOGY=chord → each browser connects only to its
//     O(log N) Chord successors + reciprocal edges (Item B).
//     Requires MESH_MULTI_LINK=1 because chord relies on Zenoh
//     peer-mode forwarding across non-adjacent peers. Default
//     `full` is full-mesh.
const MESH_MULTI_LINK = process.env.MESH_MULTI_LINK !== '0';
const MESH_TOPOLOGY = (process.env.MESH_TOPOLOGY || 'full').toLowerCase();
if (MESH_TOPOLOGY === 'chord' && !MESH_MULTI_LINK) {
    console.error('[orchestrator] MESH_TOPOLOGY=chord requires MESH_MULTI_LINK=1');
    process.exit(2);
}
// M26 — router mode opt-in. Patch 0038 lands wasm `WhatAmI::Router`;
// setting MESH_ZENOH_MODE=router routes every browser's session
// through router HAT (`hat/router/`) instead of peer HAT
// (`hat/peer/`). Router HAT's linkstate Network trees give multi-hop
// forwarding across Chord's sparse-role topology, unblocking the
// `distinct=2/4 → 4/4` gap M25's diagnostic patch 0036 traced to
// peer HAT's two architectural single-hop gates. Default 'peer'
// preserves every existing baseline; router mode is opt-in until
// verification confirms parity across m19/m23-n5 baselines.
const MESH_ZENOH_MODE = (process.env.MESH_ZENOH_MODE || 'peer').toLowerCase();
if (!['peer', 'router'].includes(MESH_ZENOH_MODE)) {
    console.error(`[orchestrator] MESH_ZENOH_MODE must be 'peer' or 'router' (got '${MESH_ZENOH_MODE}')`);
    process.exit(2);
}
// M40-nat-impl-phase3 — ICE candidate trickling toggle. Threaded
// through as `?iceTrickleDisabled=` on the browser URL. Default
// (unset) enables trickling: the driver sends the SDP offer/answer
// immediately and streams per-candidate `ice-candidate` frames as
// gathering progresses, so the DC opens on the first viable candidate
// pair without waiting for the full gathering round to finish (~200-
// 500 ms savings on cross-NAT). Set `M19_ICE_TRICKLE_DISABLED=1` to
// flip to the pre-trickle A/B baseline (wait for gathering-complete
// before sending SDP; no `ice-candidate` frames).
const M19_ICE_TRICKLE_DISABLED = process.env.M19_ICE_TRICKLE_DISABLED === '1';
// M39-nat-impl-phase2 — surface the resolved iceServers shape once at
// boot so operators can eyeball STUN/TURN presence. TURN credentials
// are redacted; only entry counts + url shapes are printed.
console.log(`[orchestrator] iceServers=${stringifyRedacted(ICE_SERVERS)} (${ICE_SERVERS.length} entries)`);
// M41-nat-turn-live — surface the resolved iceTransportPolicy so an
// operator running with `M19_ICE_RELAY_ONLY=1` sees it in the boot
// banner (else absent — the browser gets no `iceTransportPolicy`
// param at all and falls through to the WebRTC default `all`).
if (ICE_TRANSPORT_POLICY) {
    console.log(`[orchestrator] iceTransportPolicy=${ICE_TRANSPORT_POLICY} (M19_ICE_RELAY_ONLY=1)`);
}
// M40-nat-impl-phase4 — kill-switch pass-through. When operator sets
// `M19_SDP_EXTENSIONS_DISABLED=1`, every browser peer receives
// `?sdpExtensionsDisabled=1` and skips ALL SDP munging (session-level
// trickle-ICE hint, m=application max-message-size, bandwidth hint).
// Useful for A/B comparison against browser-native SDP.
const SDP_EXTENSIONS_DISABLED = process.env.M19_SDP_EXTENSIONS_DISABLED === '1';
console.log(
    `[orchestrator] m40: sdp-extensions=${SDP_EXTENSIONS_DISABLED ? 'disabled (M19_SDP_EXTENSIONS_DISABLED=1)' : 'enabled'}`,
);
const TOKEN = `m19-${Date.now().toString(36)}-${Math.floor(Math.random() * 1e6).toString(36)}`;
const CHROME =
    process.env.CHROME_BINARY ||
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

const PEER_IDS = Array.from({ length: MESH_SIZE }, (_, i) => `p${i + 1}`);
const EXPECTED_PEERS = MESH_SIZE - 1;

console.log(`[orchestrator] mesh size=${MESH_SIZE} peers=${PEER_IDS.join(',')}`);

// ---------------------------------------------------------------------
// (1) Static HTTP server + /report collector.
// ---------------------------------------------------------------------
const reports = new Map(); // peerId → payload
let reportsResolve;
const allReportsP = new Promise((r) => (reportsResolve = r));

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
            catch (e) { payload = { peerId: '?', status: 'fail', detail: `bad JSON: ${e}` }; }
            reports.set(payload.peerId || '?', payload);
            res.writeHead(204).end();
            if (reports.size >= MESH_SIZE) reportsResolve();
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
await new Promise((r) => httpServer.listen(HTTP_PORT, '127.0.0.1', r));
const httpPort = httpServer.address().port;
const pageBase = `http://127.0.0.1:${httpPort}/index.html`;
console.log(`[orchestrator] http port ${httpPort}`);
console.log(`[orchestrator] token ${TOKEN}`);

// ---------------------------------------------------------------------
// (2) Signalling server.
//
// M32-sigport-fix — we spawn the sig-server with SIG_STRICT_PORT=1 and
// a shared SIG_SOCK_DIR (defaults to $TMPDIR), so the sig-server
// writes a pidfile that names ITS pid. After waitForSig() reports the
// URL is reachable, we cross-check the pidfile PID against
// `sigServer.pid`. If they disagree, another sig-server is answering
// on our port (a leaked sibling from a prior/parallel test run) and
// we abort loudly rather than silently joining a foreign server —
// the exact failure mode M31 observed and this milestone addresses.
// ---------------------------------------------------------------------
const SIG_SOCK_DIR = process.env.SIG_SOCK_DIR || os.tmpdir();
const SIG_PIDFILE = path.join(SIG_SOCK_DIR, `zenoh-wasm-sig-server-${SIG_PORT}.pid`);
const sigServer = spawn(process.execPath, [path.join(CRATE_ROOT, 'harness', 'signalling-server.mjs')], {
    env: {
        ...process.env,
        SIG_PORT: String(SIG_PORT),
        SIG_STRICT_PORT: process.env.SIG_STRICT_PORT ?? '1',
        SIG_SOCK_DIR,
        SIG_VERBOSE: '0',
    },
    stdio: ['ignore', 'pipe', 'pipe'],
});
sigServer.stdout.on('data', (d) => process.stdout.write(`[sig] ${d}`));
sigServer.stderr.on('data', (d) => process.stderr.write(`[sig!] ${d}`));
let sigServerExit = null;
sigServer.on('exit', (code, signal) => {
    sigServerExit = { code, signal };
});

async function waitForSig() {
    for (let i = 0; i < 100; i++) {
        // If the child sig-server has exited before we saw it ready,
        // abort now — otherwise waitForSig might succeed against a
        // FOREIGN sig-server that already owned the port (the exact
        // silent-join failure M32-sigport-fix eliminates).
        if (sigServerExit) {
            throw new Error(
                `signalling server child exited before ready `
                + `(code=${sigServerExit.code} signal=${sigServerExit.signal}) `
                + `— check log tail above; another sig-server may own port ${SIG_PORT}`,
            );
        }
        try {
            const r = await fetch(`http://127.0.0.1:${SIG_PORT}/`);
            if (r.ok) { console.log('[orchestrator] signalling server ready'); return; }
        } catch (_) {}
        await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error(`signalling server did not come up on port ${SIG_PORT}`);
}
await waitForSig();

// M32-sigport-fix — verify the sig-server responding on SIG_PORT is
// actually the child we spawned. If a sibling test's leaked sig-server
// still owns the port, its pidfile PID won't match ours (or, for
// leaks from pre-M32 sig-servers, the pidfile will be absent).
function verifySigOwnership() {
    if ((process.env.SIG_STRICT_PORT ?? '1') === '0') return;
    let ownerRaw;
    try { ownerRaw = fs.readFileSync(SIG_PIDFILE, 'utf-8').trim(); }
    catch (e) {
        throw new Error(
            `sig-server pidfile missing at ${SIG_PIDFILE}: ${e.message}. `
            + `A foreign sig-server (from a leaked sibling run) may own port ${SIG_PORT}.`,
        );
    }
    const owner = parseInt(ownerRaw, 10);
    if (owner !== sigServer.pid) {
        throw new Error(
            `sig-server pidfile owner PID ${owner} != spawned child PID ${sigServer.pid}. `
            + `Another sig-server is bound to port ${SIG_PORT}.`,
        );
    }
    console.log(`[orchestrator] sig-server pidfile owner verified (pid=${sigServer.pid})`);
}
verifySigOwnership();

// ---------------------------------------------------------------------
// (3) Zero-dep CDP client (same as M8).
// ---------------------------------------------------------------------
class Cdp {
    constructor(wsUrl) {
        this.socket = new globalThis.WebSocket(wsUrl);
        this._nextId = 1;
        this._pending = new Map();
        this._openP = new Promise((resolve, reject) => {
            this.socket.addEventListener('open', () => resolve(), { once: true });
            this.socket.addEventListener('error', () => reject(new Error('cdp WS err')), { once: true });
        });
        this.socket.addEventListener('message', (evt) => {
            let msg;
            try { msg = JSON.parse(evt.data); } catch (_) { return; }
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

// M30-chord-large — CDP wait timeout scales with MESH_SIZE. At N=20
// the second N=20 run of M30 hit a `Chrome CDP did not come up in
// 15000ms` when 20 Chrome processes contended for CPU/disk during
// simultaneous boot. Baseline 15s + 500ms/peer past N=10 tracks the
// observed 20–25s worst-case boot when the machine is warm but under
// load. Env override for slower CI hardware.
const CDP_WAIT_TIMEOUT_MS = Math.max(
    5000,
    parseInt(process.env.M19_CDP_WAIT_TIMEOUT_MS
        || String(15000 + Math.max(0, MESH_SIZE - 10) * 500), 10),
);

async function waitForCdp(port, timeoutMs = CDP_WAIT_TIMEOUT_MS) {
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
// (4) Launch N Chrome instances.
// ---------------------------------------------------------------------
const spawnedChrome = [];
function chromeSpawn(peerId, cdpPort) {
    const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), `m19-chrome-${peerId}-`));
    const args = [
        '--headless=new',
        '--disable-gpu',
        '--disable-dev-shm-usage',
        '--no-sandbox',
        '--no-first-run',
        '--no-default-browser-check',
        // M33-mesh-scale: block Chrome background updater from
        // spawning helper processes mid-run (see multi-machine-
        // orchestrator.mjs chromeSpawn for the full rationale).
        '--disable-background-networking',
        '--disable-component-update',
        `--user-data-dir=${userDataDir}`,
        `--remote-debugging-port=${cdpPort}`,
        '--force-webrtc-ip-handling-policy=default_public_interface_only',
        'about:blank',
    ];
    console.log(`[chrome-${peerId}] spawn on CDP port ${cdpPort}, user-data-dir=${userDataDir}`);
    const proc = spawn(CHROME, args, { stdio: ['ignore', 'pipe', 'pipe'] });
    proc.stdout.on('data', (d) => process.stdout.write(`[chrome-${peerId}] ${d}`));
    proc.stderr.on('data', (d) => process.stderr.write(`[chrome-${peerId}!] ${d}`));
    spawnedChrome.push({ peerId, proc, userDataDir });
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

// Spawn all N Chromes. M30-chord-large — small inter-spawn stagger
// (env `M19_CHROME_SPAWN_STAGGER_MS`, default 50ms) reduces the
// thundering-herd problem when 20 Chrome processes contend for
// CPU/disk while initializing (observed at N=20: CDP port bind
// exceeded the 15s waitForCdp timeout when spawning all-at-once).
// 50ms × N=20 = 1s total added wall clock, tiny relative to the
// 25+s Chrome boot itself, and it eliminates the boot-time races.
const CHROME_SPAWN_STAGGER_MS = Math.max(
    0,
    parseInt(process.env.M19_CHROME_SPAWN_STAGGER_MS || '50', 10),
);
const cdps = new Map(); // peerId → { proc, cdp, port }
for (let i = 0; i < MESH_SIZE; i++) {
    const port = CDP_PORT_BASE + i;
    chromeSpawn(PEER_IDS[i], port);
    cdps.set(PEER_IDS[i], { port });
    if (CHROME_SPAWN_STAGGER_MS > 0 && i < MESH_SIZE - 1) {
        await new Promise((r) => setTimeout(r, CHROME_SPAWN_STAGGER_MS));
    }
}

// M31-chord-n30 — CDP attach stagger. At N=30 on a single machine
// with load avg 60+ during Chromium boot, issuing `Target.createTarget`
// / `Target.attachToTarget` / `Runtime.enable` / `Page.enable` on 30
// CDP WebSockets concurrently reliably hangs (Chrome takes minutes to
// respond, or drops the response). Small pacing between attach starts
// keeps the aggregate CDP-command rate below Chrome's per-process
// scheduler starvation threshold. Default 0 preserves M30 behaviour;
// M31 recommends 100ms at N>=25.
const CDP_ATTACH_STAGGER_MS = Math.max(
    0,
    parseInt(process.env.M19_CDP_ATTACH_STAGGER_MS || '0', 10),
);
// M31 — per-attach timeout so a stuck peer surfaces as a bounded
// failure instead of an indefinite hang. Default is generous enough
// (scales with N) that healthy N<=20 runs never see it; at N>=25 the
// user gets a clear "peer pX CDP attach timed out" instead of a wedge.
const CDP_ATTACH_TIMEOUT_MS = Math.max(
    5000,
    parseInt(process.env.M19_CDP_ATTACH_TIMEOUT_MS
        || String(30000 + Math.max(0, MESH_SIZE - 20) * 1000), 10),
);

async function withTimeout(promise, ms, label) {
    let t;
    const timeout = new Promise((_, reject) => {
        t = setTimeout(() => reject(new Error(`${label} timed out after ${ms}ms`)), ms);
    });
    try {
        return await Promise.race([promise, timeout]);
    } finally {
        clearTimeout(t);
    }
}

// Kick off CDP attach for each peer with an optional inter-attach
// stagger. Each attach still runs in parallel — the stagger only
// throttles the *start* of successive attaches so 30 CDP command
// bursts don't hit Chrome all at once. Attach failures include the
// peerId so the operator can pinpoint the wedged Chromium.
const attachPromises = [];
for (let i = 0; i < PEER_IDS.length; i++) {
    const peerId = PEER_IDS[i];
    const entry = cdps.get(peerId);
    attachPromises.push((async () => {
        const v = await waitForCdp(entry.port);
        console.log(`[orchestrator] Chrome ${peerId} up: ${v.Browser}`);
        const cdp = new Cdp(v.webSocketDebuggerUrl);
        await withTimeout(cdp.open(), CDP_ATTACH_TIMEOUT_MS, `cdp[${peerId}] open`);
        await withTimeout(cdp.attachNewPage('about:blank'), CDP_ATTACH_TIMEOUT_MS, `cdp[${peerId}] attach`);
        entry.cdp = cdp;
        console.log(`[orchestrator] Chrome ${peerId} attached`);
    })());
    if (CDP_ATTACH_STAGGER_MS > 0 && i < PEER_IDS.length - 1) {
        await new Promise((r) => setTimeout(r, CDP_ATTACH_STAGGER_MS));
    }
}
await Promise.all(attachPromises);

// ---------------------------------------------------------------------
// M38-nat-impl-phase1 — STUN discovery of the orchestrator machine's
// reflexive (public) address. Runs ONCE per orchestrator because every
// browser peer we launch shares the same NAT boundary (they're all
// tunnelled through the same public IP:port when the machine sits
// behind a router). We only pass the HOST portion downstream; the port
// is a UDP-flow-specific mapping and doesn't apply to the per-peer WS
// / DC flows the browsers will initiate. That's OK — the field's role
// in Phase 1 is to advertise "this peer is behind THIS public IP",
// which is enough for downstream code to distinguish same-LAN pairs
// from cross-NAT pairs.
//
// Failures (network unreachable, DNS failure, all servers timed out,
// M19_STUN_DISABLED=1) return null and every peer registers with
// publicAddress omitted — same-machine + LAN modes work identically.
//
// Env knobs consumed by discoverPublicAddressFromEnv:
//   * M19_STUN_SERVERS   — CSV of `host:port` (default
//                          `stun.l.google.com:19302`)
//   * M19_STUN_TIMEOUT_MS — per-server timeout (default 3000)
//   * M19_STUN_DISABLED   — set to '1' to opt out
// ---------------------------------------------------------------------
let publicAddress = null;
try {
    publicAddress = await discoverPublicAddressFromEnv(
        process.env,
        (msg) => console.log(`[orchestrator/stun] ${msg}`),
    );
} catch (e) {
    // discoverPublicAddressFromEnv never throws in practice; belt-
    // and-suspenders so an unexpected library bug can't take the
    // orchestrator down.
    console.log(`[orchestrator/stun] unexpected error ${e.message}; proceeding LAN-only`);
    publicAddress = null;
}
if (publicAddress) {
    console.log(`[orchestrator] m38: reflexive address ${publicAddress.host}:${publicAddress.port} (via ${publicAddress.serverUsed})`);
} else {
    console.log(`[orchestrator] m38: no reflexive address discovered — peers register LAN-only`);
}

const sigUrl = `ws://127.0.0.1:${SIG_PORT}`;
// M39-nat-impl-phase2 — thread the (auto-assembled or ICE_SERVERS_JSON-
// overridden) list to every browser as `?iceServers=<JSON>`. Empty
// array means no query param (driver.js defaults to `[]` — host-only
// candidates, same as the pre-M19 baseline). Note: real TURN
// credentials, if configured, do land in the URL — this is required
// so the browser can hand them to `RTCPeerConnection` for TURN
// authentication (WebRTC's ICE machinery handles the actual STUN /
// TURN protocol). Only the orchestrator's OWN log output redacts.
const iceServersQ = ICE_SERVERS_JSON_STR ? `&iceServers=${encodeURIComponent(ICE_SERVERS_JSON_STR)}` : '';
// M38-nat-impl-phase1 — thread the discovered publicHost/publicPort
// into each browser's URL. Omitted when discovery returned null so
// the driver's URL-param parser cleanly falls through to
// publicAddress=null (byte-identical behaviour to the pre-M38 flow
// for any peer whose orchestrator opted out of STUN).
const publicAddressQ = publicAddress
    ? `&publicHost=${encodeURIComponent(publicAddress.host)}&publicPort=${publicAddress.port}`
    : '';
// M23-mesh: thread the session-shape + topology + roster through the URL.
// The full peer roster lets driver.js compute the Chord topology
// symmetrically on every peer without needing a coordination round-trip.
const multiLinkQ = `&multiLink=${MESH_MULTI_LINK ? '1' : '0'}`;
const topologyQ = `&topology=${encodeURIComponent(MESH_TOPOLOGY)}`;
const allPeersQ = `&allPeers=${encodeURIComponent(PEER_IDS.join(','))}`;
// M26 — thread the zenoh mode into the driver URL. `mode=` is the
// URL knob the driver already reads (`driver.js` line ~67); the
// orchestrator's env var (MESH_ZENOH_MODE) is the batch-level knob
// so scripts/m26-chord-router-e2e.sh can flip it for the whole mesh
// run without editing per-browser URLs.
const modeQ = `&mode=${encodeURIComponent(MESH_ZENOH_MODE)}`;
const settleQ = `&settlems=${M19_SETTLE_MS}`;
const holdQ = `&holdAfterDoneMs=${M19_HOLD_AFTER_DONE_MS}`;
// M40-nat-impl-phase3 — thread the trickle-disabled kill-switch into
// each browser URL. Absent when trickling is enabled (default) so
// pre-M40 driver builds ignore the parameter silently.
const iceTrickleQ = M19_ICE_TRICKLE_DISABLED ? `&iceTrickleDisabled=1` : '';
// M40-nat-impl-phase4 — kill-switch URL param. Absent (or 0) means
// the driver runs the SDP munger; `1` means every SDP passes through
// verbatim (browser-native). Absence is byte-identical to pre-M40
// URL shape — pre-M40 drivers ignore the unknown param silently.
const sdpExtensionsQ = SDP_EXTENSIONS_DISABLED ? '&sdpExtensionsDisabled=1' : '';
// M41-nat-turn-live — thread `iceTransportPolicy` through when the
// operator opted into relay-only mode. Absent when undefined so
// pre-M41 driver builds ignore the parameter silently (pre-M41
// drivers also treat the absent param as `all`, so this is byte-
// additive across the URL wire).
const iceTransportPolicyQ = ICE_TRANSPORT_POLICY
    ? `&iceTransportPolicy=${encodeURIComponent(ICE_TRANSPORT_POLICY)}`
    : '';
const commonQ = `token=${encodeURIComponent(TOKEN)}&sig=${encodeURIComponent(sigUrl)}&expectedPeers=${EXPECTED_PEERS}&count=${M19_COUNT}${iceServersQ}${multiLinkQ}${topologyQ}${allPeersQ}${modeQ}${settleQ}${holdQ}${publicAddressQ}${iceTrickleQ}${sdpExtensionsQ}${iceTransportPolicyQ}`;
console.log(`[orchestrator] session-shape ${MESH_MULTI_LINK ? 'single-link (Item A)' : 'per-pair (legacy)'} | topology ${MESH_TOPOLOGY} | zenoh-mode ${MESH_ZENOH_MODE}`);

// Navigate all peers. Peers are naturally staggered by the CDP wait
// above; peer p1 lands first, then p2, then p3 — so the "peers-list"
// arriving at p2 already contains p1, and p3's list contains p1 and
// p2. No explicit sleep needed; the mesh-formation logic in driver.js
// handles arbitrary arrival order.
for (const peerId of PEER_IDS) {
    const url = `${pageBase}?peerId=${encodeURIComponent(peerId)}&${commonQ}`;
    await cdps.get(peerId).cdp.navigate(url);
    console.log(`[orchestrator] ${peerId} -> ${url}`);
    // M30-chord-large — configurable stagger (default 200ms; env
    // `M19_NAV_STAGGER_MS`). Bounds the number of concurrent join-
    // time offers on the WS signalling server. At N=20 the previous
    // fixed 500ms/peer added 10s of pre-run wall clock; 200ms cuts
    // that to 4s while preserving deterministic joiner ordering.
    if (M19_NAV_STAGGER_MS > 0) {
        await new Promise((r) => setTimeout(r, M19_NAV_STAGGER_MS));
    }
}

// ---------------------------------------------------------------------
// (5) Wait for all /report POSTs (or timeout).
// ---------------------------------------------------------------------
const timer = new Promise((_, reject) =>
    setTimeout(() => reject(new Error(`overall timeout after ${OVERALL_TIMEOUT_MS}ms`)), OVERALL_TIMEOUT_MS),
);
const poll = setInterval(async () => {
    for (const peerId of PEER_IDS) {
        const entry = cdps.get(peerId);
        try {
            const last = await entry.cdp.evaluate(
                '(document.getElementById("log")?.textContent || "").split("\\n").filter(Boolean).slice(-3).join("\\n") || "(empty)"'
            );
            console.log(`[poll/${peerId}]\n${last}`);
        } catch (e) {
            console.log(`[poll/${peerId}] err ${e.message}`);
        }
    }
}, 10000);

try {
    await Promise.race([allReportsP, timer]);
} finally {
    clearInterval(poll);
}

let rc = 0;
for (const peerId of PEER_IDS) {
    const r = reports.get(peerId);
    console.log(`--- ${peerId} log ---`);
    console.log(r?.log || '(missing)');
    if (!r || r.status !== 'ok') {
        console.error(`FAIL ${peerId}: ${r?.detail || '(no report)'}`);
        rc = 1;
    }
}

if (rc !== 0) {
    for (const peerId of PEER_IDS) {
        const entry = cdps.get(peerId);
        try {
            const errs = await entry.cdp.evaluate(
                '(window.__errors || []).join("\\n---\\n") || "(no captured errors)"'
            );
            console.error(`[page-errors/${peerId}]\n${errs}`);
        } catch (_) {}
    }
}

for (const peerId of PEER_IDS) {
    try { await cdps.get(peerId).cdp.closeTarget(); } catch (_) {}
    cdps.get(peerId).cdp.close();
}
cleanup();

if (rc === 0) {
    // Extract per-peer M19_RESULT lines and count how many peers saw
    // >= EXPECTED_PEERS distinct sources.
    let allGood = true;
    let observedTotal = 0;
    for (const peerId of PEER_IDS) {
        const log = (reports.get(peerId) || {}).log || '';
        const m = log.match(/M19_RESULT peer=(\S+) observed_peers=(\d+) expected_peers=(\d+) total=(\d+) distinct=\[([^\]]*)\] dt=(\d+)ms/);
        if (!m) {
            console.log(`FAIL: peer ${peerId} did not emit M19_RESULT`);
            allGood = false;
            continue;
        }
        const observed = parseInt(m[2], 10);
        const expected = parseInt(m[3], 10);
        observedTotal += observed;
        if (observed < expected) {
            console.log(`FAIL: peer ${peerId} observed ${observed}/${expected} distinct peers`);
            allGood = false;
        }
    }
    if (allGood) {
        console.log(`mesh session roundtrip OK: ${MESH_SIZE} browsers, each received samples from ${EXPECTED_PEERS} peers`);
        console.log(`webrtc mesh session roundtrip OK (${MESH_SIZE} browsers, ${observedTotal} distinct-source observations)`);
    } else {
        rc = 1;
    }
}

// ---------------------------------------------------------------------
// M41-nat-latency-instrument — per-run latency summary. Iterates
// every peer's report, collects each pair's `gatherStart` /
// `dataChannelOpen` timing, computes the per-pair `dcOpen -
// gatherStart` delta (the "handshake completion" latency), and prints
// p50/p90/p99 across all pairs on this run.
//
// The line is printed unconditionally (even when rc != 0) so
// diagnostic runs that hit a partial-mesh failure still surface
// whatever timing data made it to the /report POST. A wrapper script
// (scripts/m41-nat-latency-instrument.sh) runs the mesh twice
// (trickle-on / trickle-off) and diffs the p50/p90/p99 lines.
//
// Line shape (grep-target for the wrapper script):
//   [orchestrator] latency: p50=Xms p90=Yms p99=Zms delta-to-dc-open (from N pair(s), trickle=<on|off|mixed>)
//
// `trickle=mixed` shouldn't happen in a single run (the flag is a
// process-wide env var), but the aggregator surfaces it if it ever
// does so a mis-configured run is obvious in the log.
function percentile(sortedNums, p) {
    if (sortedNums.length === 0) return null;
    if (sortedNums.length === 1) return sortedNums[0];
    // Linear-interpolation percentile (matches numpy `linear` /
    // Python's statistics.quantiles default). p in [0, 1].
    const idx = p * (sortedNums.length - 1);
    const lo = Math.floor(idx);
    const hi = Math.ceil(idx);
    if (lo === hi) return sortedNums[lo];
    const frac = idx - lo;
    return sortedNums[lo] * (1 - frac) + sortedNums[hi] * frac;
}

{
    const deltas = [];
    const trickleFlags = new Set();
    for (const peerId of PEER_IDS) {
        const r = reports.get(peerId);
        if (!r || !r.pairTimings) continue;
        if (typeof r.iceTrickleDisabled === 'boolean') {
            trickleFlags.add(r.iceTrickleDisabled ? 'off' : 'on');
        }
        for (const [, t] of Object.entries(r.pairTimings)) {
            if (t && t.gatherStart != null && t.dataChannelOpen != null) {
                deltas.push(t.dataChannelOpen - t.gatherStart);
            }
        }
    }
    if (deltas.length > 0) {
        deltas.sort((a, b) => a - b);
        const p50 = percentile(deltas, 0.50);
        const p90 = percentile(deltas, 0.90);
        const p99 = percentile(deltas, 0.99);
        const trickleLabel = trickleFlags.size === 1
            ? [...trickleFlags][0]
            : (trickleFlags.size > 1 ? 'mixed' : 'unknown');
        console.log(
            `[orchestrator] latency: p50=${p50.toFixed(0)}ms ` +
            `p90=${p90.toFixed(0)}ms p99=${p99.toFixed(0)}ms ` +
            `delta-to-dc-open (from ${deltas.length} pair(s), trickle=${trickleLabel})`,
        );
    } else {
        console.log(
            `[orchestrator] latency: no per-pair timings captured ` +
            `(pre-M41 driver? partial mesh failure before dc-open?)`,
        );
    }
}

// ---------------------------------------------------------------------
// M42-nat-live-browser — per-run selected-candidate-pair classification
// summary. Iterates every peer's report, tallies the local/remote
// candidateType for every pair's selected-pair, and prints a compact
// pair-type histogram + a sample-line per unique classification for
// operator inspection (already redacted in the driver; the orchestrator
// echoes verbatim). All IPs in the driver payload are placeholders
// (`<PUBLIC-IPv4>` / `<RELAY-IPv4>`) — redaction is at the source, not
// here.
//
// Line shape:
//   [orchestrator] ice-stats: relay=A srflx=B host=C prflx=D other=E
//                             from N pair(s) (relayPolicy=<all|relay>)
//
// A relay-only run (M19_ICE_RELAY_ONLY=1) should yield relay=N with
// all other counters at zero — that IS the M42 browser-side proof of
// TURN on the wire.
{
    const localTypeCounts = { host: 0, srflx: 0, prflx: 0, relay: 0, other: 0, missing: 0 };
    const remoteTypeCounts = { host: 0, srflx: 0, prflx: 0, relay: 0, other: 0, missing: 0 };
    const sampleLines = [];
    let totalPairs = 0;
    for (const peerId of PEER_IDS) {
        const r = reports.get(peerId);
        if (!r || !r.pairIceStats) continue;
        for (const [remoteId, s] of Object.entries(r.pairIceStats)) {
            if (!s || !s.captured) continue;
            totalPairs++;
            const bump = (bucket, val) => {
                if (!val) { bucket.missing++; return; }
                if (bucket[val] !== undefined) bucket[val]++;
                else bucket.other++;
            };
            bump(localTypeCounts, s.localCandidateType);
            bump(remoteTypeCounts, s.remoteCandidateType);
            if (sampleLines.length < 4) {
                sampleLines.push(
                    `[orchestrator] ice-stats sample: peer=${peerId} pair=${remoteId} ` +
                    `local=${s.localCandidateType}@${s.localIpRedacted}:${s.portRedacted} ` +
                    `remote=${s.remoteCandidateType}@${s.remoteIpRedacted}:${s.portRedacted} ` +
                    `relayProtocol=${s.relayProtocol} url=${s.url} nominated=${s.nominated}`,
                );
            }
        }
    }
    if (totalPairs > 0) {
        const fmtCounts = (b) => `host=${b.host} srflx=${b.srflx} prflx=${b.prflx} relay=${b.relay} other=${b.other} missing=${b.missing}`;
        const relayPolicy = ICE_TRANSPORT_POLICY || 'all';
        console.log(
            `[orchestrator] ice-stats: local[${fmtCounts(localTypeCounts)}] ` +
            `remote[${fmtCounts(remoteTypeCounts)}] ` +
            `from ${totalPairs} pair(s) (iceTransportPolicy=${relayPolicy})`,
        );
        for (const line of sampleLines) console.log(line);
        // M42-nat-live-browser — RELAY-ONLY ASSERTION. When
        // iceTransportPolicy=relay is set every selected pair MUST
        // have both local and remote candidateType='relay'. Anything
        // else is a policy leak (a browser bug or a misconfigured
        // driver). Fail the run so the assertion is CI-observable.
        if (relayPolicy === 'relay') {
            const nonRelay = totalPairs - Math.min(localTypeCounts.relay, remoteTypeCounts.relay);
            if (localTypeCounts.relay !== totalPairs ||
                remoteTypeCounts.relay !== totalPairs) {
                console.error(
                    `[orchestrator] ice-stats: RELAY-ONLY POLICY VIOLATED — ` +
                    `${nonRelay} pair(s) did NOT select a relay/relay pair`,
                );
                rc = 1;
            } else {
                console.log(
                    `[orchestrator] ice-stats: relay-only assertion PASS ` +
                    `(all ${totalPairs} pair(s) selected relay/relay)`,
                );
            }
        }
    } else {
        console.log(
            `[orchestrator] ice-stats: no per-pair getStats() captured ` +
            `(pre-M42 driver? partial mesh failure before dc-open?)`,
        );
    }
}

process.exit(rc);
