// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 31-chord-multi-orch — TWO orchestrators against ONE
// shared signalling server, to break past the single-machine
// Chromium boot-contention ceiling M30 hit at N ≈ 30-40.
//
// Delta vs `orchestrator.mjs`:
//
//   * DOES NOT spawn a signalling server — expects one already
//     running (passed via --sig-url / M31_SIG_URL).
//   * Spawns a SHARD of the full mesh (peers[orchId * peersPerOrch
//     : (orchId+1) * peersPerOrch]) rather than every peer.
//   * Shares a TOKEN and the FULL peer roster across orchestrators
//     (via --token / M31_SHARED_TOKEN and --total-peers). Every
//     browser threads the full N-peer roster through as
//     ?allPeers=<csv> so Chord topology computes identically on
//     every peer regardless of which orchestrator spawned it.
//   * Waits only for /report POSTs from its OWN shard — the driving
//     script joins the exit codes of the two orchestrators.
//   * Uses its own CDP port range (base = M19_CDP_PORT_BASE +
//     orchId * peersPerOrch) so co-located orchestrators do not
//     collide.
//   * Uses its own ephemeral HTTP port (each orchestrator serves
//     the driver bundle to its own browsers; /report is served by
//     each orchestrator locally).
//
// # Why no Redis is required at this scale
//
// The M20 signalling server maintains a `Map<token, Map<peerId,
// Peer>>` in process memory. Two orchestrators pointing at the
// same signalling-server instance and using the same token land
// their peers in the same map — new joiners see every prior peer
// in `peers-list` and every prior peer gets a `peer-joined`.
// M20's Redis pub/sub is only needed when the signalling server
// itself is horizontally scaled across processes/machines; a
// single signalling server serving multiple orchestrators is a
// zero-additional-plumbing scenario.
//
// # CLI + env
//
// All knobs accept `--flag=value` OR the environment variable.
// CLI wins on conflict.
//
//   * --orch-id / M31_ORCH_ID              — 0 or 1 (required)
//   * --total-orchs / M31_TOTAL_ORCHS      — default 2
//   * --peers-per-orch / M31_PEERS_PER_ORCH — default 15
//   * --token / M31_SHARED_TOKEN            — required (shared)
//   * --sig-url / M31_SIG_URL               — default
//                                             ws://127.0.0.1:9989
//   * --peer-id-prefix / M31_PEER_ID_PREFIX — default 'p' (peers
//                                             named p1..pN)
//
// Plus every M19/M23/M26/M30 knob (MESH_TOPOLOGY, MESH_ZENOH_MODE,
// M19_SETTLE_MS, M19_COUNT, M19_TIMEOUT_MS, M19_CDP_PORT_BASE,
// M19_CHROME_SPAWN_STAGGER_MS, M19_NAV_STAGGER_MS,
// M19_CDP_WAIT_TIMEOUT_MS, ICE_SERVERS_JSON, CHROME_BINARY).
//
// M39-nat-impl-phase2: iceServers is auto-assembled via
// harness/ice-config.mjs from M19_STUN_* / M19_TURN_* env vars.
// ICE_SERVERS_JSON still wins as the pre-M39 escape hatch.

import * as http from 'node:http';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
// M39-nat-impl-phase2 — env-driven STUN + TURN assembly. See
// harness/ice-config.mjs for the full env-var contract.
import { buildIceServers, stringifyRedacted } from './ice-config.mjs';
// M39-orchestrator-nat — mirror of the M38 orchestrator.mjs
// integration: discover this machine's reflexive public address
// via STUN once at bootstrap, then thread it through every
// spawned peer's URL params so the sig-server records a per-peer
// publicAddress (see docs/milestone-38-nat-impl-phase1.md
// §"Followups"). Every browser on this host shares the same NAT
// boundary, so a single query per orchestrator suffices.
import { discoverPublicAddressFromEnv } from './stun-client.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CRATE_ROOT = path.resolve(__dirname, '..');
const M8_ROOT = path.resolve(CRATE_ROOT, '..', 'zenoh-wasm-m8-webrtc-two-browser-demo');

const SERVE_ROOTS = [
    { prefix: '/host-impl/', dir: path.join(CRATE_ROOT, 'host-impl') },
    { prefix: '/js-out/', dir: path.join(M8_ROOT, 'js-out') },
    { prefix: '/vendor/', dir: path.join(CRATE_ROOT, 'harness', 'vendor') },
    { prefix: '/', dir: path.join(CRATE_ROOT, 'harness') },
];

// ---------------------------------------------------------------------
// CLI + env parsing.
// ---------------------------------------------------------------------
const cliArgs = new Map();
for (const raw of process.argv.slice(2)) {
    const m = raw.match(/^--([^=]+)=(.*)$/);
    if (m) cliArgs.set(m[1], m[2]);
    else if (raw.startsWith('--')) cliArgs.set(raw.slice(2), '1');
}
function pick(cliKey, envKey, defaultVal) {
    if (cliArgs.has(cliKey)) return cliArgs.get(cliKey);
    if (envKey && process.env[envKey] != null && process.env[envKey] !== '') {
        return process.env[envKey];
    }
    return defaultVal;
}

const ORCH_ID = parseInt(pick('orch-id', 'M31_ORCH_ID', ''), 10);
if (!Number.isFinite(ORCH_ID) || ORCH_ID < 0) {
    console.error('[multi-orch] --orch-id / M31_ORCH_ID required (0-based)');
    process.exit(2);
}
const TOTAL_ORCHS = Math.max(1, parseInt(pick('total-orchs', 'M31_TOTAL_ORCHS', '2'), 10));
if (ORCH_ID >= TOTAL_ORCHS) {
    console.error(`[multi-orch] orch-id (${ORCH_ID}) must be < total-orchs (${TOTAL_ORCHS})`);
    process.exit(2);
}
const PEERS_PER_ORCH = Math.max(1, parseInt(pick('peers-per-orch', 'M31_PEERS_PER_ORCH', '15'), 10));
const TOTAL_PEERS = TOTAL_ORCHS * PEERS_PER_ORCH;

const SHARED_TOKEN = pick('token', 'M31_SHARED_TOKEN', '');
if (!SHARED_TOKEN) {
    console.error('[multi-orch] --token / M31_SHARED_TOKEN required (must be identical across orchestrators)');
    process.exit(2);
}
const SIG_URL_RAW = pick('sig-url', 'M31_SIG_URL', 'ws://127.0.0.1:9989');
const PEER_ID_PREFIX = pick('peer-id-prefix', 'M31_PEER_ID_PREFIX', 'p');

const CDP_PORT_BASE_GLOBAL = parseInt(process.env.M19_CDP_PORT_BASE || '9340', 10);
const CDP_PORT_BASE = CDP_PORT_BASE_GLOBAL + ORCH_ID * PEERS_PER_ORCH;
const CDP_PORT_MAX = CDP_PORT_BASE + PEERS_PER_ORCH - 1;
if (CDP_PORT_MAX > 9999) {
    console.error(
        `[multi-orch] CDP port range ${CDP_PORT_BASE}..${CDP_PORT_MAX} exceeds 9999 ceiling; ` +
        `lower M19_CDP_PORT_BASE, PEERS_PER_ORCH, or TOTAL_ORCHS`,
    );
    process.exit(2);
}

const HTTP_PORT = parseInt(process.env.M19_HTTP_PORT || '0', 10);
const OVERALL_TIMEOUT_MS = parseInt(process.env.M19_TIMEOUT_MS || '600000', 10);
const M19_COUNT = Math.max(1, parseInt(process.env.M19_COUNT || '5', 10));
const M19_NAV_STAGGER_MS = Math.max(
    0,
    parseInt(process.env.M19_NAV_STAGGER_MS || '200', 10),
);
const M19_SETTLE_MS = Math.max(500, parseInt(process.env.M19_SETTLE_MS || '10000', 10));
// M33-mesh-scale — HOLD_AFTER_DONE_MS threaded through to driver.js
// as ?holdAfterDoneMs=. See driver.js for the design; scripts/m33-*.sh
// use the M19_HOLD_AFTER_DONE_MS env var. Default 30000 (30s).
const M19_HOLD_AFTER_DONE_MS = Math.max(0, parseInt(process.env.M19_HOLD_AFTER_DONE_MS || '30000', 10));
// M39-nat-impl-phase2 — auto-assemble iceServers from env (STUN +
// optional operator-provided TURN). `ICE_SERVERS_JSON` (pre-M39
// escape hatch) still wins the whole build if set. See
// harness/ice-config.mjs for the full precedence + env-var contract.
const ICE_SERVERS = buildIceServers(process.env, (msg) => console.log(`[multi-orch/ice] ${msg}`));
const ICE_SERVERS_JSON_STR = ICE_SERVERS.length > 0 ? JSON.stringify(ICE_SERVERS) : '';

const MESH_MULTI_LINK = process.env.MESH_MULTI_LINK !== '0';
const MESH_TOPOLOGY = (process.env.MESH_TOPOLOGY || 'chord').toLowerCase();
if (MESH_TOPOLOGY === 'chord' && !MESH_MULTI_LINK) {
    console.error('[multi-orch] MESH_TOPOLOGY=chord requires MESH_MULTI_LINK=1');
    process.exit(2);
}
const MESH_ZENOH_MODE = (process.env.MESH_ZENOH_MODE || 'router').toLowerCase();
if (!['peer', 'router'].includes(MESH_ZENOH_MODE)) {
    console.error(`[multi-orch] MESH_ZENOH_MODE must be 'peer' or 'router' (got '${MESH_ZENOH_MODE}')`);
    process.exit(2);
}
// M40-nat-impl-phase3 — ICE candidate trickling toggle (see
// harness/orchestrator.mjs for the full contract). Threaded through
// to driver.js as `?iceTrickleDisabled=1` when the env var is `1`;
// absent otherwise so pre-M40 driver builds ignore the parameter.
const M19_ICE_TRICKLE_DISABLED = process.env.M19_ICE_TRICKLE_DISABLED === '1';
// M39-nat-impl-phase2 — surface the resolved iceServers shape once at
// boot. TURN credentials are redacted; only entry counts + url shapes.
console.log(`[multi-orch] iceServers=${stringifyRedacted(ICE_SERVERS)} (${ICE_SERVERS.length} entries)`);

const CHROME =
    process.env.CHROME_BINARY ||
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

// Full N-peer roster (identical across orchestrators). Each
// orchestrator owns a contiguous slice.
const ALL_PEER_IDS = Array.from({ length: TOTAL_PEERS }, (_, i) => `${PEER_ID_PREFIX}${i + 1}`);
const MY_PEER_IDS = ALL_PEER_IDS.slice(
    ORCH_ID * PEERS_PER_ORCH,
    (ORCH_ID + 1) * PEERS_PER_ORCH,
);
const EXPECTED_PEERS = TOTAL_PEERS - 1;

console.log(`[multi-orch/${ORCH_ID}] orch-id=${ORCH_ID}/${TOTAL_ORCHS} peers-per-orch=${PEERS_PER_ORCH} total-peers=${TOTAL_PEERS}`);
console.log(`[multi-orch/${ORCH_ID}] my peers: ${MY_PEER_IDS.join(',')}`);
console.log(`[multi-orch/${ORCH_ID}] all peers: ${ALL_PEER_IDS.join(',')}`);
console.log(`[multi-orch/${ORCH_ID}] token: ${SHARED_TOKEN}`);
console.log(`[multi-orch/${ORCH_ID}] sig-url: ${SIG_URL_RAW}`);
console.log(`[multi-orch/${ORCH_ID}] CDP ports: ${CDP_PORT_BASE}..${CDP_PORT_MAX}`);
console.log(`[multi-orch/${ORCH_ID}] topology=${MESH_TOPOLOGY} zenoh-mode=${MESH_ZENOH_MODE} settle=${M19_SETTLE_MS}ms hold-after-done=${M19_HOLD_AFTER_DONE_MS}ms`);

// ---------------------------------------------------------------------
// M39-orchestrator-nat — STUN reflexive-address discovery. Runs
// ONCE per orchestrator (every browser it spawns shares the same NAT
// boundary); the discovered publicHost/publicPort are threaded into
// each browser's URL below and land as a per-peer publicAddress in
// the sig-server roster. Failure (network unreachable, all STUN
// servers timed out, M19_STUN_DISABLED=1) returns null and every
// peer registers with publicAddress omitted — byte-identical to the
// pre-M38 flow for LAN-only runs. See orchestrator.mjs for the
// original M38 implementation this mirrors, and
// docs/milestone-38-nat-impl-phase1.md for the env-var contract
// (M19_STUN_SERVERS / M19_STUN_TIMEOUT_MS / M19_STUN_DISABLED).
// ---------------------------------------------------------------------
let publicAddress = null;
try {
    publicAddress = await discoverPublicAddressFromEnv(
        process.env,
        (msg) => console.log(`[multi-orch/${ORCH_ID}/stun] ${msg}`),
    );
} catch (e) {
    console.log(`[multi-orch/${ORCH_ID}/stun] unexpected error ${e.message}; proceeding LAN-only`);
    publicAddress = null;
}
if (publicAddress) {
    console.log(`[multi-orch/${ORCH_ID}] m39: reflexive address ${publicAddress.host}:${publicAddress.port} (via ${publicAddress.serverUsed})`);
} else {
    console.log(`[multi-orch/${ORCH_ID}] m39: no reflexive address discovered — peers register LAN-only`);
}

// ---------------------------------------------------------------------
// (1) Static HTTP server + /report collector — MY shard only.
// ---------------------------------------------------------------------
const reports = new Map(); // peerId → payload (payload.ts is receive time)
let reportsResolve;
const allReportsP = new Promise((r) => (reportsResolve = r));

// ---------------------------------------------------------------------
// M32-observability — top-level unhandled-rejection hook. See the
// M31 landing doc §"Coordination challenges hit — (5)": if the
// reports promise never resolves and the OVERALL_TIMEOUT_MS timer
// fires first, the top-level `await Promise.race([allReportsP,
// timer])` rejects and the process exits with a stack trace only.
// That's insufficient for diagnosing intermittent flakes — we want
// to know how many /report POSTs made it in, which peer(s) we're
// waiting on, and (for latency-related flakes) when each report
// arrived. This handler dumps that state to stderr before the
// process dies.
// ---------------------------------------------------------------------
installUnhandledRejectionHook(`multi-orch/${ORCH_ID}`, () => ({
    reports,
    myPeerIds: MY_PEER_IDS,
}));

function installUnhandledRejectionHook(label, snapshot) {
    process.on('unhandledRejection', (reason, _promise) => {
        console.error(`[${label}] UNHANDLED REJECTION`);
        console.error('reason:', reason?.stack ?? reason);
        let s;
        try { s = snapshot(); } catch (_) { s = {}; }
        const rep = s.reports;
        const ids = s.myPeerIds;
        console.error('reports collected:', rep?.size ?? 'undefined');
        console.error('MY_PEER_IDS:', ids?.join(',') ?? 'undefined');
        if (rep && rep.size) {
            for (const [peer, data] of rep) {
                console.error(`  peer=${peer} received_at=${data?.ts ?? 'null'} status=${data?.status ?? 'null'}`);
            }
        }
        if (ids && rep) {
            const missing = ids.filter((p) => !rep.has(p));
            if (missing.length) {
                console.error(`  missing /report from: ${missing.join(',')}`);
            }
        }
    });
}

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
            // M32-observability — stamp receive time so the
            // unhandled-rejection hook can print per-peer /report
            // timing on intermittent flakes.
            payload.ts = Date.now();
            reports.set(payload.peerId || '?', payload);
            res.writeHead(204).end();
            if (reports.size >= MY_PEER_IDS.length) reportsResolve();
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
console.log(`[multi-orch/${ORCH_ID}] http port ${httpPort}`);

// ---------------------------------------------------------------------
// (2) Verify the shared signalling server is reachable.
// ---------------------------------------------------------------------
async function waitForSig(sigUrl) {
    // sigUrl is a ws:// URL; probe the corresponding http:// root.
    const u = new URL(sigUrl.replace(/^ws/, 'http'));
    const probeUrl = `http://${u.hostname}:${u.port || 9989}/`;
    for (let i = 0; i < 200; i++) {
        try {
            const r = await fetch(probeUrl);
            if (r.ok) {
                console.log(`[multi-orch/${ORCH_ID}] shared signalling server ready at ${probeUrl}`);
                return;
            }
        } catch (_) {}
        await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error(`[multi-orch/${ORCH_ID}] shared signalling server not reachable at ${probeUrl}`);
}
await waitForSig(SIG_URL_RAW);

// ---------------------------------------------------------------------
// (3) Zero-dep CDP client (verbatim from orchestrator.mjs).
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

// M30-chord-large — CDP wait timeout scales with the TOTAL mesh
// size (not this shard's size) — Chrome boot contention across
// two orchestrators on the same machine still competes for CPU/disk
// even though each orchestrator's spawn stagger is independent.
const CDP_WAIT_TIMEOUT_MS = Math.max(
    5000,
    parseInt(process.env.M19_CDP_WAIT_TIMEOUT_MS
        || String(15000 + Math.max(0, TOTAL_PEERS - 10) * 500), 10),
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
// (4) Launch this orchestrator's shard of Chromes.
// ---------------------------------------------------------------------
const spawnedChrome = [];
function chromeSpawn(peerId, cdpPort) {
    const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), `m31-chrome-${peerId}-`));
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

const CHROME_SPAWN_STAGGER_MS = Math.max(
    0,
    parseInt(process.env.M19_CHROME_SPAWN_STAGGER_MS || '50', 10),
);
// M31 — additional per-orchestrator boot offset so two co-located
// orchestrators don't fire their whole spawn burst at the same
// instant. Orch 1 waits `orchId * PEERS_PER_ORCH *
// CHROME_SPAWN_STAGGER_MS` ms before launching its shard. At
// PEERS_PER_ORCH=15 that's ~750ms — small vs. total Chrome boot,
// enough to phase-shift the two orchestrators' boot bursts.
const ORCH_BOOT_OFFSET_MS = ORCH_ID * PEERS_PER_ORCH * CHROME_SPAWN_STAGGER_MS;
if (ORCH_BOOT_OFFSET_MS > 0) {
    console.log(`[multi-orch/${ORCH_ID}] boot offset ${ORCH_BOOT_OFFSET_MS}ms (phase-shift vs. orch 0)`);
    await new Promise((r) => setTimeout(r, ORCH_BOOT_OFFSET_MS));
}

const cdps = new Map(); // peerId → { cdp, port }
for (let i = 0; i < MY_PEER_IDS.length; i++) {
    const port = CDP_PORT_BASE + i;
    chromeSpawn(MY_PEER_IDS[i], port);
    cdps.set(MY_PEER_IDS[i], { port });
    if (CHROME_SPAWN_STAGGER_MS > 0 && i < MY_PEER_IDS.length - 1) {
        await new Promise((r) => setTimeout(r, CHROME_SPAWN_STAGGER_MS));
    }
}

// Wait for all CDP endpoints (my shard) in parallel.
await Promise.all(MY_PEER_IDS.map(async (peerId) => {
    const entry = cdps.get(peerId);
    const v = await waitForCdp(entry.port);
    console.log(`[multi-orch/${ORCH_ID}] Chrome ${peerId} up: ${v.Browser}`);
    const cdp = new Cdp(v.webSocketDebuggerUrl);
    await cdp.open();
    await cdp.attachNewPage('about:blank');
    entry.cdp = cdp;
}));

// Build the per-peer URL. `allPeers` is the FULL roster (both
// shards) so every peer computes the same Chord topology and
// initiates offers to peers in the OTHER shard the same way it
// does to peers in its own shard.
// M39-nat-impl-phase2 — thread the (auto-assembled or ICE_SERVERS_JSON-
// overridden) list to every browser as `?iceServers=<JSON>`. Real TURN
// credentials, if configured, do land in the URL because the browser
// hands them to `RTCPeerConnection` for TURN authentication.
const iceServersQ = ICE_SERVERS_JSON_STR ? `&iceServers=${encodeURIComponent(ICE_SERVERS_JSON_STR)}` : '';
const multiLinkQ = `&multiLink=${MESH_MULTI_LINK ? '1' : '0'}`;
const topologyQ = `&topology=${encodeURIComponent(MESH_TOPOLOGY)}`;
const allPeersQ = `&allPeers=${encodeURIComponent(ALL_PEER_IDS.join(','))}`;
const modeQ = `&mode=${encodeURIComponent(MESH_ZENOH_MODE)}`;
const settleQ = `&settlems=${M19_SETTLE_MS}`;
const holdQ = `&holdAfterDoneMs=${M19_HOLD_AFTER_DONE_MS}`;
// M39-orchestrator-nat — publicHost/publicPort omitted when STUN
// discovery returned null so the driver's URL-param parser cleanly
// falls through to publicAddress=null (byte-identical to pre-M38).
const publicAddressQ = publicAddress
    ? `&publicHost=${encodeURIComponent(publicAddress.host)}&publicPort=${publicAddress.port}`
    : '';
// M40-nat-impl-phase3 — thread the trickle-disabled kill-switch.
const iceTrickleQ = M19_ICE_TRICKLE_DISABLED ? `&iceTrickleDisabled=1` : '';
const commonQ = `token=${encodeURIComponent(SHARED_TOKEN)}&sig=${encodeURIComponent(SIG_URL_RAW)}&expectedPeers=${EXPECTED_PEERS}&count=${M19_COUNT}${iceServersQ}${multiLinkQ}${topologyQ}${allPeersQ}${modeQ}${settleQ}${holdQ}${publicAddressQ}${iceTrickleQ}`;
console.log(`[multi-orch/${ORCH_ID}] session-shape ${MESH_MULTI_LINK ? 'single-link (Item A)' : 'per-pair (legacy)'} | topology ${MESH_TOPOLOGY} | zenoh-mode ${MESH_ZENOH_MODE}`);

// Navigate my shard's peers.
for (const peerId of MY_PEER_IDS) {
    const url = `${pageBase}?peerId=${encodeURIComponent(peerId)}&${commonQ}`;
    await cdps.get(peerId).cdp.navigate(url);
    console.log(`[multi-orch/${ORCH_ID}] ${peerId} -> ${url}`);
    if (M19_NAV_STAGGER_MS > 0) {
        await new Promise((r) => setTimeout(r, M19_NAV_STAGGER_MS));
    }
}

// ---------------------------------------------------------------------
// (5) Wait for /report POSTs from THIS shard (or timeout).
// ---------------------------------------------------------------------
const timer = new Promise((_, reject) =>
    setTimeout(() => reject(new Error(`overall timeout after ${OVERALL_TIMEOUT_MS}ms`)), OVERALL_TIMEOUT_MS),
);
const poll = setInterval(async () => {
    for (const peerId of MY_PEER_IDS) {
        const entry = cdps.get(peerId);
        try {
            const last = await entry.cdp.evaluate(
                '(document.getElementById("log")?.textContent || "").split("\\n").filter(Boolean).slice(-3).join("\\n") || "(empty)"'
            );
            console.log(`[poll/${ORCH_ID}/${peerId}]\n${last}`);
        } catch (e) {
            console.log(`[poll/${ORCH_ID}/${peerId}] err ${e.message}`);
        }
    }
}, 15000);

try {
    await Promise.race([allReportsP, timer]);
} finally {
    clearInterval(poll);
}

let rc = 0;
for (const peerId of MY_PEER_IDS) {
    const r = reports.get(peerId);
    console.log(`--- ${peerId} log ---`);
    console.log(r?.log || '(missing)');
    if (!r || r.status !== 'ok') {
        console.error(`FAIL ${peerId}: ${r?.detail || '(no report)'}`);
        rc = 1;
    }
}

if (rc !== 0) {
    for (const peerId of MY_PEER_IDS) {
        const entry = cdps.get(peerId);
        try {
            const errs = await entry.cdp.evaluate(
                '(window.__errors || []).join("\\n---\\n") || "(no captured errors)"'
            );
            console.error(`[page-errors/${ORCH_ID}/${peerId}]\n${errs}`);
        } catch (_) {}
    }
}

for (const peerId of MY_PEER_IDS) {
    try { await cdps.get(peerId).cdp.closeTarget(); } catch (_) {}
    cdps.get(peerId).cdp.close();
}
cleanup();

if (rc === 0) {
    // Verify each of my peers observed the full N-1 distinct sources.
    let allGood = true;
    let observedTotal = 0;
    for (const peerId of MY_PEER_IDS) {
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
        console.log(`[multi-orch/${ORCH_ID}] shard OK: ${MY_PEER_IDS.length} browsers, each observed ${EXPECTED_PEERS} distinct peers`);
        console.log(`multi-orch shard ${ORCH_ID}/${TOTAL_ORCHS} roundtrip OK (${MY_PEER_IDS.length} browsers, ${observedTotal} distinct-source observations)`);
    } else {
        rc = 1;
    }
}
process.exit(rc);
