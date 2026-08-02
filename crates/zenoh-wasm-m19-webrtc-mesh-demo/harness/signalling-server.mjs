// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — N-browser WebRTC mesh signalling server.
// Milestone 20 (item 8) — three production hardening modes, all
// opt-in via env vars; the M19 baseline (no auth, ws://, single
// instance) is preserved verbatim when no env vars are set.
//
// Extends the M8 two-peer signalling server (see
// crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/signalling-server.mjs)
// from a strict two-peer pair-per-token model to an N-peer group-per-
// token model.
//
// # Protocol (M19)
//
// Peers open a WebSocket to  ws://<host>:<port>/mesh/<token>?peerId=<id>
// where <id> is the peer's self-chosen identifier (uuid-shaped or
// role-name; the server treats it as an opaque string). The server
// maintains a Map<token, Map<peerId, Peer>> of active peers per token
// and never gates on group size — the topology is dynamic.
//
// When a NEW peer joins:
//   * Server sends the new peer:  { type: 'peers-list', peers: [<existingIds>] }
//   * Server sends each existing:  { type: 'peer-joined', peer: <newId> }
//
// From there peers exchange signalling frames PEER-TO-PEER (unicast):
//   { type: 'offer'|'answer'|'ice', to: <peerId>, from: <peerId>, payload: ... }
// The server routes on `to`; `from` is stamped by the server (not
// trusted from the sender) so a peer can't spoof another's identity.
//
// A leaving peer is announced to the rest:
//   { type: 'peer-left', peer: <peerId> }
//
// # Pairing initiator convention
//
// When a `peers-list` arrives, the new peer initiates offers to every
// listed existing peer (the new peer is always the offerer against
// the existing ones). This gives every pair a deterministic offer/
// answer direction with no tie-breaking round-trips. The joining
// peer sees existing peers before existing peers see it (`peers-list`
// is sent before the `peer-joined` broadcast), so the joiner has a
// window to prep its RTCPeerConnection map before the offers start
// flowing back through the peer's `datachannel` event.
//
// Actually — clarification for readers: with the "new-peer offers to
// existing peers" convention, existing peers don't need to call
// createOffer. They receive an offer via their signalling connection,
// call setRemoteDescription, then createAnswer. Same shape as M8's
// A→B flow, but scaled to N-1 pairings for each existing peer.
//
// # Isolation
//
// Tokens partition groups: two peers on different tokens never see
// each other. peerIds must be unique within a token (the server
// closes a joiner with `error: peerId already present in token`).
//
// # Backpressure
//
// None. This is a local dev signalling server for < 20 peers. All
// forwarding is synchronous socket writes with no queuing. If the
// server is CPU-bound (unlikely at this scale) frames may drop, and
// the resulting incomplete pairwise setups will surface as `dc did
// not open` on the sender side.
//
// # Framing
//
// Hand-rolled RFC6455 (same as M8's signalling server) — zero npm
// deps. Text frames only; binary frames are ignored.
//
// # M20 hardening (all opt-in, backward-compatible)
//
// * **JWT peer-ID auth** (env `SIG_JWT_SECRET`): if set, every WS
//   upgrade must present a valid HS256 JWT in the `token` query
//   param (`?peerId=<id>&token=<jwt>`). The JWT payload must include
//   `peerId` matching the URL `peerId`, and optionally `mesh`
//   matching the URL path's `<token>` (mesh token). Invalid or
//   expired JWTs get a 401 close. When SIG_JWT_SECRET is unset the
//   server accepts anyone (M19 baseline).
//
// * **wss:// transport** (env `SIG_TLS_KEY`, `SIG_TLS_CERT`): if
//   both are set, the server binds a `node:https` listener with TLS
//   and the WS upgrade rides `wss://`. Otherwise plain `ws://`.
//   `SIG_TLS_KEY` / `SIG_TLS_CERT` are FILE PATHS (PEM). Consumers
//   pass the paths in — the server opens+reads them once at
//   startup.
//
// * **Redis pub/sub for horizontal scaling** (env `REDIS_URL`): if
//   set, the server publishes every routing event to a Redis
//   channel (`sig:mesh:<token>`) and subscribes to the same channel
//   from other instances. Each server keeps its own local
//   `groups` map; peers connected to server A can receive frames
//   from peers on server B via the Redis fan-out. Implemented
//   inline via a minimal RESP client over a plain TCP socket
//   (zero-dep, ~150 LOC). Falls back to single-instance when
//   REDIS_URL is unset.
//
// # M40-nat-impl-phase3 — ICE candidate trickle frames
//
// Pre-M40 the driver sent a single `ice` frame per candidate (with a
// null-candidate marker for end-of-gathering). M40-nat-impl-phase3
// splits the schema into two explicit frame types:
//
//   { type: "ice-candidate", to, from,
//       candidate: { candidate, sdpMid, sdpMLineIndex, usernameFragment } }
//   { type: "ice-candidate-done", to, from }
//
// The server relays them exactly the same way it relays every other
// `msg.to`-routed frame: direct WS send when the destination peer is
// local to this sig-server instance, Redis PUBLISH (`sig:mesh:route:*`
// channel) when the destination lives on a peer sig-server instance.
// No caching — trickle candidates are ephemeral and late joiners
// don't need historical ones (they'll receive fresh candidates once
// their own RTCPeerConnection begins gathering against the new pair).
// The legacy `ice` frame is preserved for wire-compat with pre-M40
// drivers.

import * as http from 'node:http';
import * as https from 'node:https';
import * as fs from 'node:fs';
import * as net from 'node:net';
import * as os from 'node:os';
import * as path from 'node:path';
import * as crypto from 'node:crypto';

// M33-manifest — SIG_PORT=0 (or unset default '0' when
// SIG_EPHEMERAL_PORT=1) asks the kernel to assign an ephemeral port.
// The actual bound port is resolved from httpServer.address().port
// after listen() succeeds; the pidfile + manifest entry are then
// computed against the resolved port, not the requested one. Set
// SIG_PORT to a fixed nonzero value to retain M32-sigport-fix
// semantics verbatim.
const REQUESTED_PORT_STR = process.env.SIG_PORT ?? '9988';
const REQUESTED_PORT = parseInt(REQUESTED_PORT_STR, 10);
const EPHEMERAL_PORT = REQUESTED_PORT === 0
    || process.env.SIG_EPHEMERAL_PORT === '1';
const HOST = process.env.SIG_HOST || '127.0.0.1';
// M37-split-machine — the address peers use to reach this sig-server
// can differ from the interface it binds to. Cross-machine drivers
// often want to bind on 0.0.0.0 (accept from any interface) yet
// announce a specific routable address in the manifest so the peer
// on the other machine dials the right hostname/IP. Default is HOST
// (byte-identical M32/M33/M34 behaviour).
const ANNOUNCE_HOST = process.env.SIG_ANNOUNCE_HOST || HOST;
const VERBOSE = process.env.SIG_VERBOSE === '1';
// M32-sigport-fix — pidfile-based port ownership. On startup we
// write a pidfile at `<SIG_SOCK_DIR>/zenoh-wasm-sig-server-<port>.pid`
// and refuse to launch if that file already names a live PID. On
// EADDRINUSE we log loudly and exit non-zero instead of letting the
// unhandled listen 'error' event kill the process with a stack trace
// (which the M31 multi-orch scripts silently misinterpreted as a
// "sig-server already up" signal and joined the SIBLING test's
// signalling server, mixing peer traffic across unrelated runs).
//
// Opt out for legacy consumers by setting `SIG_STRICT_PORT=0`.
// Override the pidfile directory with `SIG_SOCK_DIR=<path>` (default
// os.tmpdir()); tests using per-run temp dirs can still land the
// pidfile in a shared location so cross-run collision detection works.
const STRICT_PORT = process.env.SIG_STRICT_PORT !== '0';
const SOCK_DIR = process.env.SIG_SOCK_DIR || os.tmpdir();
// PIDFILE and BOUND_PORT are populated after listen() succeeds so
// the ephemeral-port path (M33) resolves against the actual port.
let BOUND_PORT = EPHEMERAL_PORT ? 0 : REQUESTED_PORT;
let PIDFILE = EPHEMERAL_PORT
    ? null
    : path.join(SOCK_DIR, `zenoh-wasm-sig-server-${REQUESTED_PORT}.pid`);
// M33-manifest — per-shard sig-server manifest. Every sig-server
// appends its own entry into `<SIG_SOCK_DIR>/manifest.json` after
// bind (protected by a lock file so concurrent startups don't
// clobber each other), and removes its entry on clean shutdown.
// Drivers read this file to discover `<shardId> → ws://<host>:<port>`
// without needing to know the port assignments up front.
// SHARD_ID defaults to the SIG_INSTANCE_ID (which itself falls back
// to a random hex string) so unset-shard-id concurrent sig-servers
// still get distinct manifest keys.
const MANIFEST_PATH = path.join(SOCK_DIR, 'manifest.json');
const MANIFEST_LOCK = path.join(SOCK_DIR, 'manifest.json.lock');
const STARTED_AT = new Date().toISOString();
// M23-mesh (Item D) — peer-left debounce window. When a peer's WS
// closes, we don't broadcast `peer-left` immediately; instead we
// stash the peer in a per-token pending map and start a timer. If
// the same peerId reconnects within `PEER_LEFT_DEBOUNCE_MS`, we
// suppress the broadcast entirely (a transient signalling-WS blip
// or same-page reload shouldn't tear down the peer's mesh view
// of the peer). If the timer fires, the peer-left broadcast + roster
// publish happen as before. This is defence in depth — the M22
// driver-side peer-left guard already handles the case where a
// spurious peer-left arrives during setup — but shortening the
// mesh's exposure to WS-layer jitter is cheap. Set to 0 to disable
// (matches the pre-M23 behaviour); the default is 1500 ms which
// covers a full Chrome renderer WS reconnect on a warm cache.
const PEER_LEFT_DEBOUNCE_MS = Math.max(
    0,
    parseInt(process.env.SIG_PEER_LEFT_DEBOUNCE_MS || '1500', 10),
);

// M20 hardening knobs.
const JWT_SECRET = process.env.SIG_JWT_SECRET || '';
const TLS_KEY_PATH = process.env.SIG_TLS_KEY || '';
const TLS_CERT_PATH = process.env.SIG_TLS_CERT || '';
const REDIS_URL = process.env.REDIS_URL || '';
const INSTANCE_ID = process.env.SIG_INSTANCE_ID
    || crypto.randomBytes(6).toString('hex');
// M33-manifest — SHARD_ID must be resolved AFTER INSTANCE_ID so
// operators who set neither still get a unique per-instance shard
// key (the random INSTANCE_ID) in the manifest.
const SHARD_ID = process.env.SIG_SHARD_ID || `sig-${INSTANCE_ID}`;
// M34-redis-manifest — SIG_MANIFEST_REDIS_KEY is the run-scoped
// prefix under which this sig-server publishes its manifest entry
// into Redis. Full key layout: `manifest:<SIG_MANIFEST_REDIS_KEY>:
// <SHARD_ID>`. When unset the sig-server publishes ONLY to the
// filesystem manifest (M33 behaviour, byte-identical). When set but
// REDIS_URL is empty or unreachable, the sig-server logs a WARN and
// falls back to filesystem-only.
//
// Heartbeat cadence: 30 s. Every heartbeat re-runs SET with a
// 90 s TTL (3× heartbeat) so a sig-server that crashes stops
// refreshing and its entry expires cleanly on the driver side.
// Drivers enumerate the run with `SCAN cursor MATCH
// manifest:<key>:*` (M35-redis-scan; was `KEYS` at M34) then
// GET/MGET the individual entries. See `readManifestFromRedis`
// in `multi-machine-orchestrator.mjs` for the read side.
const MANIFEST_REDIS_KEY = process.env.SIG_MANIFEST_REDIS_KEY || '';
const MANIFEST_REDIS_HEARTBEAT_MS = Math.max(
    1000,
    parseInt(process.env.SIG_MANIFEST_REDIS_HEARTBEAT_MS || '30000', 10),
);
const MANIFEST_REDIS_TTL_S = Math.max(
    3,
    Math.floor((MANIFEST_REDIS_HEARTBEAT_MS * 3) / 1000),
);
function manifestRedisKeyFor(shardId) {
    return `manifest:${MANIFEST_REDIS_KEY}:${shardId}`;
}

const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';

function wsAccept(key) {
    return crypto.createHash('sha1').update(key + WS_GUID).digest('base64');
}

function encodeFrame(payload, opcode = 0x1) {
    const buf = Buffer.from(payload);
    const len = buf.length;
    const head = [];
    head.push(0x80 | opcode);
    if (len < 126) {
        head.push(len);
    } else if (len < 65536) {
        head.push(126, (len >> 8) & 0xff, len & 0xff);
    } else {
        head.push(127, 0, 0, 0, 0, (len >>> 24) & 0xff, (len >>> 16) & 0xff, (len >>> 8) & 0xff, len & 0xff);
    }
    return Buffer.concat([Buffer.from(head), buf]);
}

function decodeFrame(buf) {
    if (buf.length < 2) return null;
    const b0 = buf[0];
    const b1 = buf[1];
    const opcode = b0 & 0x0f;
    const masked = (b1 & 0x80) !== 0;
    let len = b1 & 0x7f;
    let off = 2;
    if (len === 126) {
        if (buf.length < 4) return null;
        len = buf.readUInt16BE(2);
        off = 4;
    } else if (len === 127) {
        if (buf.length < 10) return null;
        len = Number(buf.readBigUInt64BE(2));
        off = 10;
    }
    let maskKey;
    if (masked) {
        if (buf.length < off + 4) return null;
        maskKey = buf.subarray(off, off + 4);
        off += 4;
    }
    if (buf.length < off + len) return null;
    let payload = buf.subarray(off, off + len);
    if (masked) {
        const out = Buffer.alloc(len);
        for (let i = 0; i < len; i++) out[i] = payload[i] ^ maskKey[i % 4];
        payload = out;
    }
    return { opcode, payload, consumed: off + len };
}

// ---------------------------------------------------------------------
// M20 (item 8, part 1): HS256 JWT verify. Hand-rolled ~30 lines with
// crypto.timingSafeEqual to prevent signature-timing attacks. Only
// verifies (does not issue) — issuing is the caller-application's
// job (e.g. a login endpoint). Only supports HS256 with a shared
// secret; no key rotation, no RS256 (deployments needing those
// swap this out).
// ---------------------------------------------------------------------
function b64UrlDecode(s) {
    s = s.replace(/-/g, '+').replace(/_/g, '/');
    while (s.length % 4) s += '=';
    return Buffer.from(s, 'base64');
}

function verifyJwtHs256(token, secret) {
    if (!token) return { ok: false, reason: 'no token' };
    const parts = token.split('.');
    if (parts.length !== 3) return { ok: false, reason: 'malformed' };
    const [h, p, s] = parts;
    let hdr;
    try { hdr = JSON.parse(b64UrlDecode(h).toString('utf-8')); }
    catch (_e) { return { ok: false, reason: 'bad header' }; }
    if (hdr.alg !== 'HS256' || hdr.typ !== 'JWT') {
        return { ok: false, reason: 'unsupported alg/typ' };
    }
    const expected = crypto.createHmac('sha256', secret)
        .update(`${h}.${p}`)
        .digest();
    const got = b64UrlDecode(s);
    if (expected.length !== got.length ||
        !crypto.timingSafeEqual(expected, got)) {
        return { ok: false, reason: 'signature mismatch' };
    }
    let payload;
    try { payload = JSON.parse(b64UrlDecode(p).toString('utf-8')); }
    catch (_e) { return { ok: false, reason: 'bad payload' }; }
    if (payload.exp && typeof payload.exp === 'number') {
        if (Date.now() / 1000 > payload.exp) {
            return { ok: false, reason: 'expired' };
        }
    }
    return { ok: true, payload };
}

// ---------------------------------------------------------------------
// M20 (item 8, part 3): minimal RESP client for Redis pub/sub.
// Zero-dep (raw TCP + RESP encoding by hand). Only implements what
// this signalling server needs: PSUBSCRIBE + PUBLISH.
//
// Wire layout for horizontal scaling:
//   * Every instance subscribes to `sig:mesh:*` (pattern via
//     PSUBSCRIBE) so it sees ALL cross-instance routing frames.
//   * Every routing frame this instance receives from a local peer
//     is PUBLISHed to `sig:mesh:<token>` with a JSON body
//     `{ from: <peerId>, to: <peerId>, srcInstance: <id>, msg: {...} }`.
//   * The subscribe handler drops frames whose `srcInstance` equals
//     this instance's ID (avoids loopback).
//   * peers-list / peer-joined / peer-left across instances is
//     handled by publishing `roster` events; each instance updates
//     its cross-instance roster on receipt and includes it in the
//     `peers-list` snapshot to newly-joining peers.
//
// If Redis is unreachable the server logs a WARN and continues in
// single-instance mode.
//
// M32-multi-machine fix: RESP2 puts a connection into "subscribed
// state" after (P)SUBSCRIBE, and Redis then refuses non-pubsub
// commands on that same connection:
//   `ERR Can't execute 'publish': only (P|S)SUBSCRIBE / ... are
//    allowed in this context`.
// The pre-M32 code multiplexed PUBLISH and PSUBSCRIBE onto ONE
// socket, so every roster/route PUBLISH silently errored out and
// no cross-instance fan-out happened. Fixed here by holding TWO
// TCP sockets — one for PUBLISH (`_pubConn`), one for PSUBSCRIBE +
// pmessage receive (`_subConn`). Each connection has its own
// pending-reply queue and its own read buffer.
// ---------------------------------------------------------------------
function _encode(argv) {
    let s = `*${argv.length}\r\n`;
    for (const a of argv) {
        const b = Buffer.from(String(a), 'utf-8');
        s += `$${b.length}\r\n${b.toString('binary')}\r\n`;
    }
    return Buffer.from(s, 'binary');
}

function _parseOne(buf, off) {
    if (off >= buf.length) return null;
    const type = String.fromCharCode(buf[off]);
    const eol = buf.indexOf('\r\n', off + 1);
    if (eol < 0) return null;
    const line = buf.slice(off + 1, eol).toString('utf-8');
    if (type === '+' || type === '-') {
        return { value: line, next: eol + 2 };
    }
    if (type === ':') {
        return { value: parseInt(line, 10), next: eol + 2 };
    }
    if (type === '$') {
        const n = parseInt(line, 10);
        if (n < 0) return { value: null, next: eol + 2 };
        if (buf.length < eol + 2 + n + 2) return null;
        const val = buf.slice(eol + 2, eol + 2 + n).toString('utf-8');
        return { value: val, next: eol + 2 + n + 2 };
    }
    if (type === '*') {
        const n = parseInt(line, 10);
        if (n < 0) return { value: null, next: eol + 2 };
        let cursor = eol + 2;
        const items = [];
        for (let i = 0; i < n; i++) {
            const inner = _parseOne(buf, cursor);
            if (inner == null) return null;
            items.push(inner.value);
            cursor = inner.next;
        }
        return { value: items, next: cursor };
    }
    return null;
}

// One TCP connection with its own pending-reply queue and read
// buffer. Push-mode arrays (pmessage / subscribe / psubscribe) are
// forwarded to `onPush` instead of resolving a pending request.
class _RedisConn {
    constructor(host, port, pass, db, label) {
        this.host = host;
        this.port = port;
        this.pass = pass;
        this.db = db;
        this.label = label;
        this._sock = null;
        this._connected = false;
        this._buf = Buffer.alloc(0);
        this._pending = [];
        this._onPush = null;
    }
    setPushHandler(handler) { this._onPush = handler; }
    async connect() {
        return new Promise((resolve, reject) => {
            const sock = net.connect(this.port, this.host);
            sock.on('connect', async () => {
                this._sock = sock;
                this._connected = true;
                try {
                    if (this.pass) await this._sendRaw(['AUTH', this.pass]);
                    if (this.db) await this._sendRaw(['SELECT', String(this.db)]);
                    resolve();
                } catch (e) { reject(e); }
            });
            sock.on('error', (e) => {
                const wasConnecting = !this._sock;
                this._connected = false;
                if (wasConnecting) reject(e);
                else log(`redis[${this.label}] err: ${e.message}`);
            });
            sock.on('close', () => {
                this._connected = false;
                this._sock = null;
            });
            sock.on('data', (chunk) => this._onData(chunk));
        });
    }
    _sendRaw(argv) {
        return new Promise((resolve, reject) => {
            if (!this._sock) return reject(new Error(`redis[${this.label}] not connected`));
            this._pending.push({ resolve, reject });
            this._sock.write(_encode(argv));
        });
    }
    _onData(chunk) {
        this._buf = Buffer.concat([this._buf, chunk]);
        while (true) {
            const parsed = _parseOne(this._buf, 0);
            if (parsed == null) return;
            const { value, next } = parsed;
            this._buf = this._buf.subarray(next);
            // pmessage / message / subscribe-ack / psubscribe-ack are
            // push-mode frames from the subscribed connection. Route
            // them via onPush; only NON-push frames pop the pending
            // queue.
            if (Array.isArray(value) && typeof value[0] === 'string' && this._onPush) {
                const kind = value[0];
                if (kind === 'pmessage' || kind === 'message'
                    || kind === 'subscribe' || kind === 'psubscribe'
                    || kind === 'unsubscribe' || kind === 'punsubscribe') {
                    try { this._onPush(value); }
                    catch (e) { log(`redis[${this.label}] push-handler err: ${e.message}`); }
                    continue;
                }
            }
            const p = this._pending.shift();
            if (p) {
                if (typeof value === 'string' && value.startsWith && /^ERR /.test(value)) {
                    p.reject(new Error(value));
                } else {
                    p.resolve(value);
                }
            }
        }
    }
}

class RedisRespClient {
    constructor(url) {
        // parse redis://[:pass@]host[:port][/db]
        const u = new URL(url);
        this.host = u.hostname;
        this.port = parseInt(u.port || '6379', 10);
        this.pass = u.password ? decodeURIComponent(u.password) : '';
        this.db = u.pathname && u.pathname.length > 1
            ? parseInt(u.pathname.slice(1), 10)
            : 0;
        this._pubConn = new _RedisConn(this.host, this.port, this.pass, this.db, 'pub');
        this._subConn = new _RedisConn(this.host, this.port, this.pass, this.db, 'sub');
        // { patterns: [], handlers: [{patterns:Set, cb}] }
        this._msgHandlers = [];
        this._subscribeAcks = []; // pending psubscribe-ack resolvers
        this._subConn.setPushHandler((frame) => this._onSubPush(frame));
    }
    get _connected() {
        return this._pubConn._connected && this._subConn._connected;
    }
    async connect() {
        // Connect BOTH sockets. Fail fast if either fails.
        await this._pubConn.connect();
        await this._subConn.connect();
    }
    publish(channel, message) {
        if (!this._pubConn._connected) return Promise.resolve();
        return this._pubConn._sendRaw(['PUBLISH', channel, message]).catch((e) => {
            log(`redis publish err: ${e.message}`);
        });
    }
    // M34-redis-manifest — SET/DEL/GET/KEYS all ride the PUB
    // connection since they are non-subscribing commands. Redis
    // refuses arbitrary commands on a subscribed connection (see
    // M32-multi-machine fix headers on `_RedisConn`); the pub conn
    // is kept free of subscribed-state precisely so that manifest
    // writes and reads don't collide with the roster/route pub/sub
    // fan-out on the sub connection.
    set(key, value, expireSeconds) {
        if (!this._pubConn._connected) return Promise.resolve();
        const argv = ['SET', key, value];
        if (Number.isFinite(expireSeconds) && expireSeconds > 0) {
            argv.push('EX', String(Math.floor(expireSeconds)));
        }
        return this._pubConn._sendRaw(argv);
    }
    del(key) {
        if (!this._pubConn._connected) return Promise.resolve(0);
        return this._pubConn._sendRaw(['DEL', key]);
    }
    get(key) {
        if (!this._pubConn._connected) return Promise.resolve(null);
        return this._pubConn._sendRaw(['GET', key]);
    }
    keys(pattern) {
        if (!this._pubConn._connected) return Promise.resolve([]);
        return this._pubConn._sendRaw(['KEYS', pattern]);
    }
    // M35-redis-scan — non-blocking pattern enumeration via a
    // bounded `SCAN cursor MATCH pattern COUNT count` loop. Prefer
    // this over `keys(pattern)` in any code path that might point
    // at a shared multi-tenant Redis instance; `KEYS` blocks the
    // server on the full pattern scan. See
    // `redis-manifest.mjs::MiniRespConn.scanKeys` for the driver-
    // side twin. The sig-server currently has no internal caller
    // that walks a pattern (M34 only writes/refreshes a single
    // per-shard key), so this method is kept here for API
    // symmetry and for future manifest-adjacent read paths.
    async scanKeys(pattern, { count = 100, maxIter = 10 } = {}) {
        if (!this._pubConn._connected) return [];
        const seen = new Set();
        let cursor = '0';
        let iter = 0;
        do {
            const reply = await this._pubConn._sendRaw([
                'SCAN', cursor, 'MATCH', pattern, 'COUNT', String(count),
            ]);
            if (!Array.isArray(reply) || reply.length !== 2) {
                throw new Error(`scanKeys: malformed SCAN reply for pattern=${pattern}`);
            }
            const [nextCursor, batch] = reply;
            if (Array.isArray(batch)) {
                for (const k of batch) {
                    if (typeof k === 'string') seen.add(k);
                }
            }
            cursor = String(nextCursor);
            iter++;
            if (iter > maxIter && cursor !== '0') {
                throw new Error(
                    `scanKeys exceeded maxIter=${maxIter} for pattern=${pattern} `
                    + `(cursor=${cursor}, accumulated=${seen.size})`,
                );
            }
        } while (cursor !== '0');
        return [...seen];
    }
    mget(keys) {
        if (!this._pubConn._connected || !keys.length) return Promise.resolve([]);
        return this._pubConn._sendRaw(['MGET', ...keys]);
    }
    async psubscribe(pattern, handler) {
        this._msgHandlers.push({ pattern, handler });
        if (!this._subConn._connected) return;
        // PSUBSCRIBE responds with a push-mode 'psubscribe' ack that
        // is routed through `_onSubPush`. Queue the ack resolver
        // separately from the pending-reply queue so it's paired 1:1
        // with each PSUBSCRIBE we send.
        return new Promise((resolve, reject) => {
            this._subscribeAcks.push({ resolve, reject });
            try {
                this._subConn._sock.write(_encode(['PSUBSCRIBE', pattern]));
            } catch (e) { reject(e); }
        });
    }
    _onSubPush(frame) {
        // pmessage: ['pmessage', <pattern>, <channel>, <payload>]
        if (frame[0] === 'pmessage' && frame.length >= 4) {
            for (const h of this._msgHandlers) {
                try { h.handler(frame[2], frame[3]); }
                catch (e) { log(`redis handler err: ${e.message}`); }
            }
            return;
        }
        // subscribe/psubscribe/(p)unsubscribe acks: resolve one queued ack.
        if (frame[0] === 'psubscribe' || frame[0] === 'subscribe'
            || frame[0] === 'punsubscribe' || frame[0] === 'unsubscribe') {
            const p = this._subscribeAcks.shift();
            if (p) p.resolve(frame);
            return;
        }
    }
}

// token → Map<peerId, Peer>. Each Peer.socket is a LOCAL peer.
// Cross-instance peers are stored per-token in `remoteRoster` and
// are sent frames via Redis rather than direct socket writes.
const groups = new Map();

// M40-nat-impl-phase3 — process-wide trickle-frame counters exposed
// on `/status.iceTrickleStats`. `relayed` counts frames delivered
// locally (same-instance destination); `redis` counts frames that
// went out over the Redis pub/sub fan-out (cross-instance
// destination); `dropped` counts frames whose destination peer was
// unknown to this instance (typical during peer teardown).
const iceTrickleStats = {
    candidateRelayed: 0,
    candidateRedis: 0,
    candidateDropped: 0,
    doneRelayed: 0,
    doneRedis: 0,
    doneDropped: 0,
};
// token → Map<peerId, srcInstanceId>. Populated by Redis roster
// events; used when a local peer joins to include cross-instance
// peers in the `peers-list` snapshot.
const remoteRoster = new Map();

// M23-mesh (Item D) — pending peer-left debounce timers, keyed by
// `${token}:${peerId}`. When the peer's WS closes, we enter the
// peer into this map with the timer handle that will fire the
// broadcast + roster publish once `PEER_LEFT_DEBOUNCE_MS` elapses.
// A subsequent JOIN for the same (token, peerId) clears the timer
// and suppresses the broadcast entirely — the mesh view of that
// peer is preserved. See PEER_LEFT_DEBOUNCE_MS above.
const pendingPeerLeft = new Map();

function pendingKey(token, peerId) { return `${token}:${peerId}`; }

// Fire (or schedule) the peer-left announcement for a departing peer.
// When PEER_LEFT_DEBOUNCE_MS > 0 we run through the pending map so a
// reconnect can cancel the announcement; when it is 0 we behave like
// pre-M23 and broadcast immediately.
function announcePeerLeft(token, peerId) {
    const doAnnounce = () => {
        const group = groups.get(token);
        if (group) {
            for (const other of group.values()) {
                try { other.send({ type: 'peer-left', peer: peerId }); }
                catch (_) {}
            }
        }
        publishRoster(token, 'left', peerId);
        if (group && group.size === 0) {
            groups.delete(token);
            log(`group ${token} garbage-collected (empty)`);
        }
    };
    if (PEER_LEFT_DEBOUNCE_MS <= 0) {
        doAnnounce();
        return;
    }
    const key = pendingKey(token, peerId);
    // Cancel any earlier pending timer for the same key — the newer
    // close should be the authoritative one to debounce.
    const prev = pendingPeerLeft.get(key);
    if (prev) clearTimeout(prev.timer);
    const timer = setTimeout(() => {
        pendingPeerLeft.delete(key);
        doAnnounce();
        vlog(`peer-left debounce fired for ${key}`);
    }, PEER_LEFT_DEBOUNCE_MS);
    if (timer && typeof timer.unref === 'function') timer.unref();
    pendingPeerLeft.set(key, { timer });
    vlog(`peer-left debounce started for ${key} (${PEER_LEFT_DEBOUNCE_MS}ms)`);
}

// If the same (token, peerId) reconnects within the debounce window,
// cancel the pending announce so the peer's view of the mesh survives.
function cancelPendingPeerLeft(token, peerId) {
    const key = pendingKey(token, peerId);
    const pending = pendingPeerLeft.get(key);
    if (!pending) return false;
    clearTimeout(pending.timer);
    pendingPeerLeft.delete(key);
    vlog(`peer-left debounce cancelled for ${key} (peer reconnected)`);
    return true;
}

// ---------------------------------------------------------------------
// Redis pub/sub client wiring (M20 item 8, part 3).
// ---------------------------------------------------------------------
let redis = null;
const REDIS_ROUTE_CHANNEL_PREFIX = 'sig:mesh:route:';
const REDIS_ROSTER_CHANNEL_PREFIX = 'sig:mesh:roster:';
const REDIS_ROUTE_PATTERN = 'sig:mesh:route:*';
const REDIS_ROSTER_PATTERN = 'sig:mesh:roster:*';

async function initRedis() {
    if (!REDIS_URL) return;
    try {
        redis = new RedisRespClient(REDIS_URL);
        await redis.connect();
        await redis.psubscribe(REDIS_ROUTE_PATTERN, onRedisRoute);
        await redis.psubscribe(REDIS_ROSTER_PATTERN, onRedisRoster);
        log(`redis connected: ${REDIS_URL} instance=${INSTANCE_ID}`);
    } catch (e) {
        log(`redis unreachable (${e.message}); running single-instance`);
        redis = null;
    }
}

function onRedisRoute(channel, payload) {
    // channel = "sig:mesh:route:<token>"; payload = JSON
    // {from,to,srcInstance,msg}. If srcInstance == our instance, drop
    // (this is our own publish looping back).
    const token = channel.slice(REDIS_ROUTE_CHANNEL_PREFIX.length);
    let frame;
    try { frame = JSON.parse(payload); } catch (_e) { return; }
    if (frame.srcInstance === INSTANCE_ID) return;
    const group = groups.get(token);
    if (!group) return;
    const dst = group.get(frame.to);
    if (!dst) return;
    // Overwrite `from` before local delivery (defence-in-depth: the
    // publishing instance already stamped it, but we don't trust
    // cross-instance frames without re-verification).
    frame.msg.from = frame.from;
    dst.send(frame.msg);
    vlog(`redis-route ${token} ${frame.from}@${frame.srcInstance} -> ${frame.to} type=${frame.msg.type}`);
}

function onRedisRoster(channel, payload) {
    // channel = "sig:mesh:roster:<token>"; payload =
    // { event: 'joined'|'left', peerId, srcInstance, publicAddress? }.
    // M38-nat-impl-phase1 — publicAddress is optional in the payload;
    // pre-M38 sig-servers publish without it and we treat those
    // remote peers as having a null public address (LAN-only /
    // unknown). Post-M38, joined events carry the peer's reflexive
    // address so cross-instance drivers can see it too.
    const token = channel.slice(REDIS_ROSTER_CHANNEL_PREFIX.length);
    let ev;
    try { ev = JSON.parse(payload); } catch (_e) { return; }
    if (ev.srcInstance === INSTANCE_ID) return;
    if (!remoteRoster.has(token)) remoteRoster.set(token, new Map());
    const rr = remoteRoster.get(token);
    if (ev.event === 'joined') {
        // Store as { srcInstance, publicAddress } — earlier M20 code
        // stored just the srcInstance string; M38 upgrades the value
        // shape to an object. Readers upgrade their unpacking
        // simultaneously (see the join-time publicAddresses build
        // in the WS upgrade handler).
        rr.set(ev.peerId, {
            srcInstance: ev.srcInstance,
            publicAddress: ev.publicAddress || null,
        });
        // Broadcast a peer-joined to all LOCAL peers in this token,
        // carrying the remote peer's reflexive address so drivers
        // record it identically to a same-instance peer-joined.
        const group = groups.get(token);
        if (group) {
            for (const p of group.values()) {
                p.send({
                    type: 'peer-joined',
                    peer: ev.peerId,
                    publicAddress: ev.publicAddress || null,
                });
            }
        }
        vlog(`redis-roster ${token} joined ${ev.peerId}@${ev.srcInstance} public=${ev.publicAddress ? ev.publicAddress.host + ':' + ev.publicAddress.port : 'none'}`);
    } else if (ev.event === 'left') {
        rr.delete(ev.peerId);
        if (rr.size === 0) remoteRoster.delete(token);
        const group = groups.get(token);
        if (group) {
            for (const p of group.values()) {
                p.send({ type: 'peer-left', peer: ev.peerId });
            }
        }
        vlog(`redis-roster ${token} left ${ev.peerId}@${ev.srcInstance}`);
    }
}

function publishRoute(token, from, to, msg) {
    if (!redis) return;
    redis.publish(
        REDIS_ROUTE_CHANNEL_PREFIX + token,
        JSON.stringify({ from, to, srcInstance: INSTANCE_ID, msg }),
    );
}

function publishRoster(token, event, peerId, publicAddress = null) {
    if (!redis) return;
    // M38-nat-impl-phase1 — `publicAddress` is threaded through the
    // Redis roster event so remote sig-server instances can populate
    // their remoteRoster entries with the peer's reflexive address.
    // Pre-M38 payloads (no publicAddress field) parse cleanly on the
    // receiver — `ev.publicAddress` is simply undefined and stored
    // as null.
    redis.publish(
        REDIS_ROSTER_CHANNEL_PREFIX + token,
        JSON.stringify({ event, peerId, srcInstance: INSTANCE_ID, publicAddress }),
    );
}

// ---------------------------------------------------------------------

function log(...a) {
    console.log('[sig]', ...a);
}
function vlog(...a) {
    if (VERBOSE) console.log('[sig/v]', ...a);
}

class Peer {
    constructor(socket, token, peerId, publicAddress = null) {
        this.socket = socket;
        this.token = token;
        this.peerId = peerId;
        // M38-nat-impl-phase1 — reflexive (server-reflexive)
        // IP:port for this peer as discovered by its own STUN client
        // pre-registration. May be null when the peer is on LAN with
        // no public NAT boundary, when STUN was disabled
        // (M19_STUN_DISABLED=1), or when every configured STUN server
        // was unreachable. Passed by the client in the WS upgrade
        // URL query params `publicHost=<host>&publicPort=<port>`.
        //
        // Downstream: this field is included in the `peers-list`
        // frame the sig-server sends on join (under
        // `publicAddresses[<peerId>]`) and in the `peer-joined`
        // broadcast (under `publicAddress`). Cross-instance peers
        // via Redis roster carry the same field in the Redis
        // roster payload so drivers see remote peers' public
        // addresses regardless of which sig-server instance owns
        // the peer.
        this.publicAddress = publicAddress;
        this.buf = Buffer.alloc(0);
        this.alive = true;
    }
    send(obj) {
        if (!this.alive) return;
        try {
            this.socket.write(encodeFrame(JSON.stringify(obj), 0x1));
        } catch (e) {
            log(`send err (${this.token}:${this.peerId}): ${e.message}`);
        }
    }
    close() {
        if (!this.alive) return;
        this.alive = false;
        try { this.socket.end(); } catch (_) {}
    }
}

// ---------------------------------------------------------------------
// M20 (item 8, part 2): TLS transport. If both SIG_TLS_KEY and
// SIG_TLS_CERT are present as file paths, bind an https server;
// otherwise fall back to plain http.
// ---------------------------------------------------------------------
function makeHttpServer(requestHandler) {
    if (TLS_KEY_PATH && TLS_CERT_PATH) {
        try {
            const key = fs.readFileSync(TLS_KEY_PATH);
            const cert = fs.readFileSync(TLS_CERT_PATH);
            log(`TLS enabled: key=${TLS_KEY_PATH} cert=${TLS_CERT_PATH}`);
            return https.createServer({ key, cert }, requestHandler);
        } catch (e) {
            log(`TLS init failed (${e.message}); falling back to ws://`);
        }
    }
    return http.createServer(requestHandler);
}

function currentPeerCount() {
    let n = 0;
    for (const [, peers] of groups) n += peers.size;
    return n;
}

// M33-manifest — /status returns machine-readable JSON so any HTTP
// client can discover ownership + shard metadata (shardId, pid,
// pidfilePath, wsUrl) without needing to know the SOCK_DIR
// convention. `peerCount` is the local live-peer sum across all
// tokens (cross-instance peers via Redis roster are NOT included —
// this endpoint reports THIS sig-server's local ownership only).
const httpServer = makeHttpServer((req, res) => {
    if (req.method === 'GET' && req.url === '/status') {
        // M38-nat-impl-phase1 — /status surfaces the per-peer
        // publicAddress under `roster.<token>.<peerId>.publicAddress`.
        // Consumers (assertion scripts, ops dashboards) can query
        // this endpoint to verify STUN discovery worked without
        // needing to eavesdrop on the WS protocol.
        const roster = {};
        for (const [token, peers] of groups) {
            roster[token] = {};
            for (const [pid, peer] of peers) {
                roster[token][pid] = {
                    publicAddress: peer.publicAddress || null,
                };
            }
        }
        const body = {
            shardId: SHARD_ID,
            host: ANNOUNCE_HOST,
            bindHost: HOST,
            port: BOUND_PORT,
            pid: process.pid,
            pidfilePath: STRICT_PORT ? PIDFILE : null,
            wsUrl: `${(TLS_KEY_PATH && TLS_CERT_PATH) ? 'wss' : 'ws'}://${ANNOUNCE_HOST}:${BOUND_PORT}`,
            startedAt: STARTED_AT,
            instance: INSTANCE_ID,
            peerCount: currentPeerCount(),
            tls: !!(TLS_KEY_PATH && TLS_CERT_PATH),
            jwt: !!JWT_SECRET,
            redis: !!redis,
            roster,
            // M40-nat-impl-phase3 — process-wide ICE-trickle
            // observability. Non-zero counts are proof that
            // ice-candidate / ice-candidate-done frames actually
            // reached this instance and got routed.
            iceTrickleStats: { ...iceTrickleStats },
        };
        res.writeHead(200, { 'content-type': 'application/json' })
            .end(JSON.stringify(body));
        return;
    }
    if (req.method === 'GET' && req.url === '/') {
        const status = [];
        for (const [token, peers] of groups) {
            status.push(`${token}: ${[...peers.keys()].join(', ') || '(empty)'}`);
        }
        const meta = [
            `instance ${INSTANCE_ID}`,
            `shard ${SHARD_ID}`,
            `port ${BOUND_PORT}`,
            `tls ${TLS_KEY_PATH && TLS_CERT_PATH ? 'on' : 'off'}`,
            `jwt ${JWT_SECRET ? 'required' : 'off'}`,
            `redis ${redis ? 'on' : 'off'}`,
        ].join(' | ');
        res.writeHead(200, { 'content-type': 'text/plain' })
            .end(`M19 mesh signalling server\n${meta}\ngroups:\n${status.join('\n') || '  (none)'}\n`);
        return;
    }
    res.writeHead(404).end('signalling: use ws:// upgrade or GET /status');
});

httpServer.on('upgrade', (req, socket, _head) => {
    const key = req.headers['sec-websocket-key'];
    if (!key) { socket.destroy(); return; }

    // Parse /mesh/<token>?peerId=<id>[&token=<jwt>]
    const url = new URL(req.url, `http://x`);
    const segs = url.pathname.split('/').filter(Boolean);
    if (segs.length !== 2 || segs[0] !== 'mesh') {
        socket.destroy(); return;
    }
    const token = segs[1];
    const peerId = url.searchParams.get('peerId') || '';
    if (!peerId) {
        socket.destroy(); return;
    }
    // M38-nat-impl-phase1 — optional publicHost / publicPort query
    // params carry the peer's STUN-discovered reflexive address.
    // Both must be present to record a non-null publicAddress; a
    // publicPort that isn't a positive integer is treated as absent.
    // See stun-client.mjs for how the caller discovers these; see
    // Peer.publicAddress for the downstream fan-out.
    let joinPublicAddress = null;
    const rawPublicHost = url.searchParams.get('publicHost') || '';
    const rawPublicPort = url.searchParams.get('publicPort') || '';
    if (rawPublicHost && rawPublicPort) {
        const p = parseInt(rawPublicPort, 10);
        if (Number.isFinite(p) && p > 0 && p <= 65535) {
            joinPublicAddress = { host: rawPublicHost, port: p };
        }
    }

    // M20 (item 8, part 1): JWT auth gate. Enabled only when
    // SIG_JWT_SECRET is set. The client passes the JWT in the URL's
    // `token` search parameter (the group-mesh path segment above
    // is the mesh token, unrelated to the JWT). The JWT payload
    // must contain a `peerId` matching the URL peerId, and (if
    // present) a `mesh` matching the URL path token.
    if (JWT_SECRET) {
        const jwt = url.searchParams.get('token') || url.searchParams.get('jwt') || '';
        const v = verifyJwtHs256(jwt, JWT_SECRET);
        if (!v.ok) {
            log(`AUTH reject ${token}:${peerId} — ${v.reason}`);
            socket.write('HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n');
            socket.destroy();
            return;
        }
        if (v.payload.peerId && v.payload.peerId !== peerId) {
            log(`AUTH reject ${token}:${peerId} — payload peerId mismatch`);
            socket.write('HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n');
            socket.destroy();
            return;
        }
        if (v.payload.mesh && v.payload.mesh !== token) {
            log(`AUTH reject ${token}:${peerId} — payload mesh mismatch`);
            socket.write('HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n');
            socket.destroy();
            return;
        }
        vlog(`AUTH ok ${token}:${peerId}`);
    }

    if (!groups.has(token)) groups.set(token, new Map());
    const group = groups.get(token);

    // M23-mesh (Item D): if this peerId has a pending peer-left in
    // the debounce window, cancel it so the announcement is
    // suppressed and existing peers keep their mesh view intact.
    // Must run BEFORE the duplicate-peerId check below so that the
    // (rare) case where the group still contains the entry AND we
    // just cancelled a pending broadcast is handled coherently: if
    // the group entry is stale (its socket already closed but the
    // debounce timer had not yet fired to garbage-collect the empty
    // group), we let the reconnect proceed.
    const cancelled = cancelPendingPeerLeft(token, peerId);
    if (cancelled) {
        vlog(`accept reconnect ${token}:${peerId} within debounce window`);
    }

    // Accept the WS.
    const accept = wsAccept(key);
    socket.write([
        'HTTP/1.1 101 Switching Protocols',
        'Upgrade: websocket',
        'Connection: Upgrade',
        `Sec-WebSocket-Accept: ${accept}`,
        '', '',
    ].join('\r\n'));

    if (group.has(peerId)) {
        // Duplicate peerId within a token. Emit an error frame + close.
        try {
            socket.write(encodeFrame(JSON.stringify({
                type: 'error',
                message: `peerId ${peerId} already present in token ${token}`,
            }), 0x1));
        } catch (_) {}
        try { socket.end(encodeFrame(Buffer.from([0x03, 0xed]), 0x8)); } catch (_) {}
        return;
    }

    const peer = new Peer(socket, token, peerId, joinPublicAddress);
    // Snapshot existing peers BEFORE inserting the new one so the
    // new peer's `peers-list` doesn't include itself.
    const existingIds = [...group.keys()];
    // M20 (part 3): fold cross-instance peers into the `peers-list`.
    const rr = remoteRoster.get(token);
    const remoteIds = rr ? [...rr.keys()] : [];
    group.set(peerId, peer);
    // M38-nat-impl-phase1 — log the peer's advertised reflexive
    // address on join. Absent (`publicAddress=null`) means the peer
    // is either same-LAN, has STUN disabled, or every configured
    // STUN server failed. Present means at least one STUN server
    // answered with an XOR-MAPPED-ADDRESS and cross-NAT connectivity
    // should be reachable in principle (WebRTC ICE will confirm).
    const publicSuffix = joinPublicAddress
        ? ` public=${joinPublicAddress.host}:${joinPublicAddress.port}`
        : ' public=none';
    log(`peer joined: ${token}:${peerId} (local ${group.size}, remote ${remoteIds.length})${publicSuffix}`);

    // (1) Send the new peer the list of ALL peers (local + remote).
    //     It will initiate offers to each of them.
    //     M38-nat-impl-phase1 — publicAddresses is a peerId → { host,
    //     port } | null map, keyed by every peer in `peers`. Absent
    //     entries mean the peer never advertised a public address;
    //     null entries mean the peer explicitly reported none.
    //     Cross-instance peers land under `null` in this snapshot —
    //     the roster event that seeded them didn't carry the field
    //     pre-M38; those addresses become visible when the sig-server
    //     restarts under M38-aware peers on both sides.
    const publicAddresses = {};
    for (const id of existingIds) {
        const p = group.get(id);
        publicAddresses[id] = p ? p.publicAddress : null;
    }
    for (const id of remoteIds) {
        const remoteEntry = rr.get(id);
        publicAddresses[id] = (remoteEntry && typeof remoteEntry === 'object')
            ? (remoteEntry.publicAddress || null)
            : null;
    }
    peer.send({
        type: 'peers-list',
        peers: [...existingIds, ...remoteIds],
        publicAddresses,
    });

    // (2) Broadcast the new peer's arrival to all local existing peers,
    //     and publish a roster event so remote instances broadcast too.
    //     M38-nat-impl-phase1 — the joiner's publicAddress rides
    //     along in the peer-joined frame so existing peers can
    //     record it without needing a follow-up round-trip.
    for (const other of group.values()) {
        if (other === peer) continue;
        other.send({
            type: 'peer-joined',
            peer: peerId,
            publicAddress: joinPublicAddress,
        });
    }
    publishRoster(token, 'joined', peerId, joinPublicAddress);

    socket.on('data', (chunk) => {
        peer.buf = Buffer.concat([peer.buf, chunk]);
        while (true) {
            const frame = decodeFrame(peer.buf);
            if (!frame) break;
            peer.buf = peer.buf.subarray(frame.consumed);
            if (frame.opcode === 0x1) {
                // Text frame: parse as JSON, route by `to`.
                let msg;
                try {
                    msg = JSON.parse(frame.payload.toString('utf-8'));
                } catch (e) {
                    vlog(`bad JSON from ${token}:${peerId}: ${e.message}`);
                    continue;
                }
                const toId = msg.to;
                if (!toId) {
                    vlog(`no 'to' from ${token}:${peerId} type=${msg.type} — ignoring`);
                    continue;
                }
                // Overwrite `from` so a peer can't forge identity.
                msg.from = peerId;
                const dst = group.get(toId);
                if (dst) {
                    dst.send(msg);
                    vlog(`route ${token} ${peerId} -> ${toId} type=${msg.type}`);
                    // M40-nat-impl-phase3 — count trickle frames for
                    // /status observability.
                    if (msg.type === 'ice-candidate') iceTrickleStats.candidateRelayed++;
                    else if (msg.type === 'ice-candidate-done') iceTrickleStats.doneRelayed++;
                    continue;
                }
                // Not local — check remote roster; if present, publish
                // to Redis for cross-instance delivery.
                const rr2 = remoteRoster.get(token);
                if (rr2 && rr2.has(toId)) {
                    publishRoute(token, peerId, toId, msg);
                    // M38-nat-impl-phase1 — remoteRoster values grew
                    // from a bare srcInstance string to an object
                    // { srcInstance, publicAddress }; log accordingly.
                    const entry = rr2.get(toId);
                    const srcInstance = (entry && typeof entry === 'object')
                        ? entry.srcInstance
                        : entry;
                    vlog(`redis-route ${token} ${peerId} -> ${toId}@${srcInstance} type=${msg.type}`);
                    // M40-nat-impl-phase3 — count trickle frames that
                    // rode the Redis pub/sub cross-instance path.
                    if (msg.type === 'ice-candidate') iceTrickleStats.candidateRedis++;
                    else if (msg.type === 'ice-candidate-done') iceTrickleStats.doneRedis++;
                } else {
                    vlog(`route miss ${token}:${peerId} -> ${toId} type=${msg.type}`);
                    // M40-nat-impl-phase3 — count trickle frames the
                    // sig-server couldn't deliver (typical during
                    // peer teardown or peer roster churn).
                    if (msg.type === 'ice-candidate') iceTrickleStats.candidateDropped++;
                    else if (msg.type === 'ice-candidate-done') iceTrickleStats.doneDropped++;
                }
            } else if (frame.opcode === 0x8) {
                socket.end(encodeFrame(frame.payload, 0x8));
                return;
            } else if (frame.opcode === 0x9) {
                socket.write(encodeFrame(frame.payload, 0xa));
            }
            // Binary frames intentionally ignored — protocol is JSON.
        }
    });
    socket.on('close', () => {
        log(`peer left: ${token}:${peerId}`);
        peer.alive = false;
        group.delete(peerId);
        // M23-mesh (Item D): route through the debounce path — when
        // PEER_LEFT_DEBOUNCE_MS > 0 a same-peerId reconnect within
        // the window suppresses the broadcast entirely. With debounce
        // disabled (== 0) this call is byte-equivalent to the pre-M23
        // immediate broadcast + roster publish + empty-group GC.
        announcePeerLeft(token, peerId);
    });
    socket.on('error', (e) => {
        log(`socket err ${token}:${peerId}: ${e.message}`);
        peer.alive = false;
    });
});

// ---------------------------------------------------------------------
// M32-sigport-fix — pidfile ownership helpers.
//
// The pidfile is written AFTER a successful listen() so we never claim
// ownership of a port we don't hold. On startup we consult any prior
// pidfile: if it names a live PID, we refuse to launch (loud error);
// if the PID is dead, we treat the file as stale and continue. On
// shutdown we only unlink when the recorded PID matches ours, so a
// racing sibling can't clobber another instance's marker.
// ---------------------------------------------------------------------
function isProcessAlive(pid) {
    if (!Number.isInteger(pid) || pid <= 0) return false;
    try {
        process.kill(pid, 0);
        return true;
    } catch (e) {
        // EPERM = process exists but not ours; still counts as alive.
        if (e && e.code === 'EPERM') return true;
        return false;
    }
}

function readPidfile() {
    try {
        const raw = fs.readFileSync(PIDFILE, 'utf-8').trim();
        const pid = parseInt(raw, 10);
        if (!Number.isFinite(pid)) return null;
        return pid;
    } catch (_) {
        return null;
    }
}

function claimPidfile() {
    // Only fires in fixed-port mode. Ephemeral-port bindings never
    // race for the same port so pre-listen collision detection is
    // meaningless there — the pidfile is written after listen()
    // resolves the kernel-assigned port instead.
    if (!STRICT_PORT || EPHEMERAL_PORT || !PIDFILE) return;
    const existing = readPidfile();
    if (existing != null) {
        if (isProcessAlive(existing)) {
            log(`ERROR: port ${REQUESTED_PORT} pidfile ${PIDFILE} names live PID ${existing};`
                + ` refusing to start (set SIG_STRICT_PORT=0 to override).`);
            process.exit(3);
        }
        log(`stale pidfile ${PIDFILE} (PID ${existing} not alive); removing.`);
        try { fs.unlinkSync(PIDFILE); } catch (_) {}
    }
}

function writePidfile() {
    if (!STRICT_PORT || !PIDFILE) return;
    try {
        fs.mkdirSync(SOCK_DIR, { recursive: true });
        // Write via tmp + rename for atomicity so a racing reader
        // never sees a half-written PID.
        const tmp = `${PIDFILE}.${process.pid}.tmp`;
        fs.writeFileSync(tmp, `${process.pid}\n`, { mode: 0o644 });
        fs.renameSync(tmp, PIDFILE);
        vlog(`wrote pidfile ${PIDFILE} pid=${process.pid}`);
    } catch (e) {
        log(`WARN: could not write pidfile ${PIDFILE}: ${e.message}`);
    }
}

function releasePidfile() {
    if (!STRICT_PORT || !PIDFILE) return;
    try {
        const owner = readPidfile();
        if (owner === process.pid) {
            fs.unlinkSync(PIDFILE);
            vlog(`removed pidfile ${PIDFILE}`);
        }
    } catch (_) {}
}

// ---------------------------------------------------------------------
// M33-manifest — per-shard sig-server manifest.
//
// Layout at `<SIG_SOCK_DIR>/manifest.json`:
//   { "sigServers": [
//       { shardId, host, port, pid, wsUrl, pidfilePath, startedAt }
//     ] }
//
// Concurrent sig-server startups on the SAME sockdir need read-
// modify-write atomicity to avoid clobbering each other's entries.
// We use a companion lockfile at `<manifest>.lock` with O_EXCL
// semantics (fs.writeFileSync flag 'wx'); acquisition retries with a
// 25ms async backoff up to a bounded number of attempts. Stale locks
// (holder PID not alive) are cleared and the acquisition retried.
//
// If the lock cannot be acquired the sig-server logs a WARN and
// continues without a manifest entry (the pidfile still gives
// drivers a fallback discovery path). This never blocks startup.
// ---------------------------------------------------------------------
async function withManifestLock(fn) {
    const maxAttempts = 200;
    for (let attempt = 0; attempt < maxAttempts; attempt++) {
        try {
            fs.mkdirSync(SOCK_DIR, { recursive: true });
            fs.writeFileSync(MANIFEST_LOCK, `${process.pid}\n`, { flag: 'wx', mode: 0o644 });
        } catch (e) {
            if (e.code !== 'EEXIST') throw e;
            // Detect stale lock (dead holder).
            let ownerPid = null;
            try {
                const raw = fs.readFileSync(MANIFEST_LOCK, 'utf-8').trim();
                const n = parseInt(raw, 10);
                if (Number.isFinite(n)) ownerPid = n;
            } catch (_) {}
            if (ownerPid != null && ownerPid !== process.pid && !isProcessAlive(ownerPid)) {
                try { fs.unlinkSync(MANIFEST_LOCK); } catch (_) {}
                continue;
            }
            await new Promise((r) => setTimeout(r, 25));
            continue;
        }
        try {
            return await fn();
        } finally {
            try { fs.unlinkSync(MANIFEST_LOCK); } catch (_) {}
        }
    }
    throw new Error(`could not acquire manifest lock at ${MANIFEST_LOCK} after ${maxAttempts} attempts`);
}

function readManifestSync() {
    try {
        const raw = fs.readFileSync(MANIFEST_PATH, 'utf-8');
        const parsed = JSON.parse(raw);
        if (parsed && Array.isArray(parsed.sigServers)) return parsed;
    } catch (_) {}
    return { sigServers: [] };
}

function writeManifestSync(manifest) {
    const tmp = `${MANIFEST_PATH}.${process.pid}.tmp`;
    fs.writeFileSync(tmp, JSON.stringify(manifest, null, 2) + '\n', { mode: 0o644 });
    fs.renameSync(tmp, MANIFEST_PATH);
}

// GC helper: drop entries whose PID is not alive. Runs whenever we
// touch the manifest so a crashed sig-server's stale entry doesn't
// linger for readers.
function gcManifestEntries(entries) {
    return entries.filter((e) =>
        e && typeof e.pid === 'number' && isProcessAlive(e.pid)
    );
}

async function updateManifest(entry) {
    try {
        await withManifestLock(() => {
            const manifest = readManifestSync();
            const live = gcManifestEntries(manifest.sigServers || []);
            // Drop any prior entry with the same shardId or same
            // (host, port) — either would be stale after this write.
            const filtered = live.filter((e) =>
                e.shardId !== entry.shardId &&
                !(e.host === entry.host && e.port === entry.port)
            );
            filtered.push(entry);
            manifest.sigServers = filtered;
            writeManifestSync(manifest);
        });
        vlog(`updated manifest ${MANIFEST_PATH} shard=${entry.shardId} port=${entry.port}`);
    } catch (e) {
        log(`WARN: could not update manifest ${MANIFEST_PATH}: ${e.message}`);
    }
}

async function removeFromManifest() {
    try {
        await withManifestLock(() => {
            const manifest = readManifestSync();
            const live = gcManifestEntries(manifest.sigServers || []);
            manifest.sigServers = live.filter((e) => e.pid !== process.pid);
            writeManifestSync(manifest);
        });
        vlog(`removed self from manifest ${MANIFEST_PATH} pid=${process.pid}`);
    } catch (_) {}
}

// Synchronous variant for the 'exit' hook where we can't await.
// Skips the lock (best-effort — the process is dying anyway) but
// still GCs dead PIDs so a racing shutdown can't leave phantom
// entries. The next lock-holding writer will re-clean regardless.
function removeFromManifestSync() {
    try {
        if (!fs.existsSync(MANIFEST_PATH)) return;
        const manifest = readManifestSync();
        const live = gcManifestEntries(manifest.sigServers || []);
        manifest.sigServers = live.filter((e) => e.pid !== process.pid);
        writeManifestSync(manifest);
    } catch (_) {}
}

// ---------------------------------------------------------------------
// M34-redis-manifest — Redis manifest publish/heartbeat/cleanup.
//
// Layout at `manifest:<SIG_MANIFEST_REDIS_KEY>:<shard-id>`:
//   JSON string of the manifest entry (same shape as the fs manifest
//   entries), value is written with an EXPIRE of 3× the heartbeat
//   cadence so a crashed sig-server's key evaporates without needing
//   a background reaper on the driver side.
//
// Cross-machine driver discovery is the driving use case: any
// Redis-connected driver can enumerate the run's sig-servers via
// `SCAN cursor MATCH manifest:<key>:*` (M35-redis-scan; was `KEYS`
// at M34) without needing filesystem access to the per-sig-server
// SOCK_DIR. See `readManifestFromRedis` in
// `multi-machine-orchestrator.mjs`.
//
// Backward-compat: when SIG_MANIFEST_REDIS_KEY is unset the entire
// Redis manifest path is a no-op (M33 filesystem-only behaviour is
// preserved byte-for-byte). When SIG_MANIFEST_REDIS_KEY is set but
// REDIS_URL is empty or unreachable, the sig-server logs a WARN and
// continues with filesystem-only.
//
// Scope discipline: SET/DEL/GET all run on the pub connection so
// they never interact with the pub/sub subscribed-state issues
// M32-multi-machine caught (see `_RedisConn` header).
// ---------------------------------------------------------------------
let manifestRedisHeartbeatTimer = null;

async function publishManifestToRedis(entry) {
    if (!MANIFEST_REDIS_KEY) return;
    if (!redis) return;
    const key = manifestRedisKeyFor(entry.shardId);
    try {
        await redis.set(key, JSON.stringify(entry), MANIFEST_REDIS_TTL_S);
        vlog(`redis-manifest SET ${key} ttl=${MANIFEST_REDIS_TTL_S}s`);
    } catch (e) {
        log(`WARN: redis-manifest SET ${key} failed: ${e.message}`);
    }
}

function startManifestRedisHeartbeat(entry) {
    if (!MANIFEST_REDIS_KEY) return;
    if (!redis) return;
    if (manifestRedisHeartbeatTimer) return;
    manifestRedisHeartbeatTimer = setInterval(() => {
        // Fire-and-forget; SET failures are logged inside
        // publishManifestToRedis and never block the sig-server.
        publishManifestToRedis(entry).catch(() => {});
    }, MANIFEST_REDIS_HEARTBEAT_MS);
    if (manifestRedisHeartbeatTimer
        && typeof manifestRedisHeartbeatTimer.unref === 'function') {
        manifestRedisHeartbeatTimer.unref();
    }
    log(`redis-manifest heartbeat every ${MANIFEST_REDIS_HEARTBEAT_MS}ms`
        + ` (ttl ${MANIFEST_REDIS_TTL_S}s) shard=${entry.shardId}`);
}

function stopManifestRedisHeartbeat() {
    if (manifestRedisHeartbeatTimer) {
        clearInterval(manifestRedisHeartbeatTimer);
        manifestRedisHeartbeatTimer = null;
    }
}

async function removeManifestFromRedis(shardId) {
    if (!MANIFEST_REDIS_KEY) return;
    if (!redis) return;
    const key = manifestRedisKeyFor(shardId);
    try {
        await redis.del(key);
        vlog(`redis-manifest DEL ${key}`);
    } catch (e) {
        vlog(`redis-manifest DEL ${key} failed: ${e.message}`);
    }
}

await initRedis();

// M32-sigport-fix — pre-listen pidfile check. Bails before we even
// attempt to bind if another live sig-server owns the port.
claimPidfile();

// M32-sigport-fix — attach explicit 'error' handler BEFORE listen() so
// EADDRINUSE surfaces with a diagnostic instead of an unhandled event
// (which the prior implementation printed as a stack trace, and which
// downstream driving scripts happily ignored while curl'ing a
// SIBLING test's still-running sig-server on the same port).
httpServer.on('error', (e) => {
    if (e && e.code === 'EADDRINUSE') {
        log(`ERROR: port ${REQUESTED_PORT} on ${HOST} already in use (EADDRINUSE).`
            + ` Another sig-server (this project or otherwise) owns it.`);
        process.exit(4);
    }
    log(`ERROR: httpServer error: ${e && e.message ? e.message : e}`);
    process.exit(5);
});

await new Promise((resolve, reject) => {
    // 'listening' event fires when bind succeeds; the callback below
    // is equivalent, but keeping both plumbings makes the Promise
    // reject clearly if 'error' fires before 'listening'.
    const onError = (e) => reject(e);
    httpServer.once('error', onError);
    // M33-manifest — REQUESTED_PORT=0 (or SIG_EPHEMERAL_PORT=1) asks
    // the kernel to pick a free ephemeral port; we resolve the actual
    // bound port from httpServer.address() after this listener fires.
    httpServer.listen(REQUESTED_PORT, HOST, () => {
        httpServer.removeListener('error', onError);
        resolve();
    });
}).catch((_e) => {
    // The httpServer 'error' listener above already handled the exit.
    // If we get here without process.exit having fired, exit anyway.
    process.exit(6);
});

// M33-manifest — resolve the actual bound port before writing the
// pidfile or manifest entry. In fixed-port mode this equals
// REQUESTED_PORT (verified below as a sanity check); in ephemeral
// mode it is the kernel-assigned free port.
const addr = httpServer.address();
BOUND_PORT = (addr && typeof addr === 'object') ? addr.port : REQUESTED_PORT;
if (!EPHEMERAL_PORT && BOUND_PORT !== REQUESTED_PORT) {
    log(`WARN: bound port ${BOUND_PORT} differs from requested ${REQUESTED_PORT}`);
}
if (EPHEMERAL_PORT) {
    // Finalize the pidfile path against the ACTUAL port so drivers
    // that fall back to pidfile lookup can still find it.
    PIDFILE = path.join(SOCK_DIR, `zenoh-wasm-sig-server-${BOUND_PORT}.pid`);
    // Ephemeral mode still writes a pidfile — but does NOT run the
    // pre-listen collision check (the kernel guarantees uniqueness).
    // The pidfile lets drivers cross-check ownership via /status or
    // manifest.
}

// Bind succeeded — now safe to claim ownership.
writePidfile();

// M33-manifest — publish this sig-server's coordinates into the
// per-run manifest so drivers can discover ws:// URLs by shardId.
// M37-split-machine — ANNOUNCE_HOST (defaults to HOST) is what gets
// baked into the wsUrl peers will dial. In genuine split-machine
// deployments the operator sets HOST=0.0.0.0 (or a per-interface
// bind address) and SIG_ANNOUNCE_HOST=<routable IP> so the other
// machine's driver receives a URL it can actually reach.
const SCHEME = (TLS_KEY_PATH && TLS_CERT_PATH) ? 'wss' : 'ws';
const WS_URL = `${SCHEME}://${ANNOUNCE_HOST}:${BOUND_PORT}`;
const manifestEntry = {
    shardId: SHARD_ID,
    host: ANNOUNCE_HOST,
    bindHost: HOST,
    port: BOUND_PORT,
    pid: process.pid,
    wsUrl: WS_URL,
    // pidfilePath is only meaningful when writePidfile() actually
    // creates the file; report null when SIG_STRICT_PORT=0 so
    // readers don't chase a phantom path.
    pidfilePath: STRICT_PORT ? PIDFILE : null,
    startedAt: STARTED_AT,
    instance: INSTANCE_ID,
};
await updateManifest(manifestEntry);

// M34-redis-manifest — publish to Redis if opted-in via
// SIG_MANIFEST_REDIS_KEY. If Redis was unreachable (initRedis logged
// the WARN and left `redis` null) we log a second one so operators
// see the manifest-side fallback explicitly, then continue with
// filesystem-only.
if (MANIFEST_REDIS_KEY) {
    if (!REDIS_URL) {
        log(`WARN: SIG_MANIFEST_REDIS_KEY=${MANIFEST_REDIS_KEY} set but REDIS_URL empty;`
            + ` skipping Redis manifest (filesystem-only fallback active)`);
    } else if (!redis) {
        log(`WARN: SIG_MANIFEST_REDIS_KEY=${MANIFEST_REDIS_KEY} set but Redis unreachable;`
            + ` skipping Redis manifest (filesystem-only fallback active)`);
    } else {
        await publishManifestToRedis(manifestEntry);
        startManifestRedisHeartbeat(manifestEntry);
    }
}

log(`listening on ${SCHEME}://${HOST}:${BOUND_PORT}/mesh/<token>?peerId=<id>${JWT_SECRET ? '&token=<jwt>' : ''} (instance ${INSTANCE_ID}, shard=${SHARD_ID}${EPHEMERAL_PORT ? ', ephemeral' : ''}${STRICT_PORT ? `, pidfile=${PIDFILE}` : ''}, manifest=${MANIFEST_PATH}${MANIFEST_REDIS_KEY && redis ? `, redis-manifest=${manifestRedisKeyFor(SHARD_ID)}` : ''}${ANNOUNCE_HOST !== HOST ? `, announce=${SCHEME}://${ANNOUNCE_HOST}:${BOUND_PORT}` : ''})`);

let shuttingDown = false;
async function shutdown() {
    if (shuttingDown) return;
    shuttingDown = true;
    log('shutting down');
    for (const [_token, group] of groups) {
        for (const peer of group.values()) peer.close();
    }
    groups.clear();
    try { httpServer.close(); } catch (_) {}
    // M34-redis-manifest — stop the heartbeat and DEL the entry
    // before exit so cross-machine drivers see the key disappear
    // immediately (rather than waiting up to the TTL for it to
    // expire). Best-effort with a bounded await so shutdown stays
    // responsive if Redis is slow.
    stopManifestRedisHeartbeat();
    try {
        await Promise.race([
            removeManifestFromRedis(SHARD_ID),
            new Promise((r) => setTimeout(r, 500)),
        ]);
    } catch (_) {}
    // M33-manifest — remove our entry before exit so the next run's
    // driver doesn't see a phantom URL. `removeFromManifest` is
    // async and lock-protected; give it a bounded time so shutdown
    // stays responsive even if another writer holds the lock.
    try {
        await Promise.race([
            removeFromManifest(),
            new Promise((r) => setTimeout(r, 1000)),
        ]);
    } catch (_) {}
    releasePidfile();
    process.exit(0);
}
process.on('SIGINT', () => { shutdown().catch(() => process.exit(1)); });
process.on('SIGTERM', () => { shutdown().catch(() => process.exit(1)); });
// Belt-and-suspenders — normal exit paths (e.g. an uncaught throw
// after startup) still get the pidfile removed so the next run's
// stale-file cleanup path isn't the only recovery. The manifest
// cleanup uses the sync variant since 'exit' can't await.
process.on('exit', () => {
    releasePidfile();
    removeFromManifestSync();
});
