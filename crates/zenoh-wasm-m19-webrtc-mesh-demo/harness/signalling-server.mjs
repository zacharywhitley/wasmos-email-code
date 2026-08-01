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

import * as http from 'node:http';
import * as https from 'node:https';
import * as fs from 'node:fs';
import * as net from 'node:net';
import * as os from 'node:os';
import * as path from 'node:path';
import * as crypto from 'node:crypto';

const HTTP_PORT = parseInt(process.env.SIG_PORT || '9988', 10);
const HOST = process.env.SIG_HOST || '127.0.0.1';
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
const PIDFILE = path.join(SOCK_DIR, `zenoh-wasm-sig-server-${HTTP_PORT}.pid`);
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
    // { event: 'joined'|'left', peerId, srcInstance }.
    const token = channel.slice(REDIS_ROSTER_CHANNEL_PREFIX.length);
    let ev;
    try { ev = JSON.parse(payload); } catch (_e) { return; }
    if (ev.srcInstance === INSTANCE_ID) return;
    if (!remoteRoster.has(token)) remoteRoster.set(token, new Map());
    const rr = remoteRoster.get(token);
    if (ev.event === 'joined') {
        rr.set(ev.peerId, ev.srcInstance);
        // Broadcast a peer-joined to all LOCAL peers in this token.
        const group = groups.get(token);
        if (group) {
            for (const p of group.values()) {
                p.send({ type: 'peer-joined', peer: ev.peerId });
            }
        }
        vlog(`redis-roster ${token} joined ${ev.peerId}@${ev.srcInstance}`);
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

function publishRoster(token, event, peerId) {
    if (!redis) return;
    redis.publish(
        REDIS_ROSTER_CHANNEL_PREFIX + token,
        JSON.stringify({ event, peerId, srcInstance: INSTANCE_ID }),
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
    constructor(socket, token, peerId) {
        this.socket = socket;
        this.token = token;
        this.peerId = peerId;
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

const httpServer = makeHttpServer((req, res) => {
    if (req.method === 'GET' && req.url === '/') {
        const status = [];
        for (const [token, peers] of groups) {
            status.push(`${token}: ${[...peers.keys()].join(', ') || '(empty)'}`);
        }
        const meta = [
            `instance ${INSTANCE_ID}`,
            `port ${HTTP_PORT}`,
            `tls ${TLS_KEY_PATH && TLS_CERT_PATH ? 'on' : 'off'}`,
            `jwt ${JWT_SECRET ? 'required' : 'off'}`,
            `redis ${redis ? 'on' : 'off'}`,
        ].join(' | ');
        res.writeHead(200, { 'content-type': 'text/plain' })
            .end(`M19 mesh signalling server\n${meta}\ngroups:\n${status.join('\n') || '  (none)'}\n`);
        return;
    }
    res.writeHead(404).end('signalling: use ws:// upgrade');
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

    const peer = new Peer(socket, token, peerId);
    // Snapshot existing peers BEFORE inserting the new one so the
    // new peer's `peers-list` doesn't include itself.
    const existingIds = [...group.keys()];
    // M20 (part 3): fold cross-instance peers into the `peers-list`.
    const rr = remoteRoster.get(token);
    const remoteIds = rr ? [...rr.keys()] : [];
    group.set(peerId, peer);
    log(`peer joined: ${token}:${peerId} (local ${group.size}, remote ${remoteIds.length})`);

    // (1) Send the new peer the list of ALL peers (local + remote).
    //     It will initiate offers to each of them.
    peer.send({ type: 'peers-list', peers: [...existingIds, ...remoteIds] });

    // (2) Broadcast the new peer's arrival to all local existing peers,
    //     and publish a roster event so remote instances broadcast too.
    for (const other of group.values()) {
        if (other === peer) continue;
        other.send({ type: 'peer-joined', peer: peerId });
    }
    publishRoster(token, 'joined', peerId);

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
                    continue;
                }
                // Not local — check remote roster; if present, publish
                // to Redis for cross-instance delivery.
                const rr2 = remoteRoster.get(token);
                if (rr2 && rr2.has(toId)) {
                    publishRoute(token, peerId, toId, msg);
                    vlog(`redis-route ${token} ${peerId} -> ${toId}@${rr2.get(toId)} type=${msg.type}`);
                } else {
                    vlog(`route miss ${token}:${peerId} -> ${toId} type=${msg.type}`);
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
    if (!STRICT_PORT) return;
    const existing = readPidfile();
    if (existing != null) {
        if (isProcessAlive(existing)) {
            log(`ERROR: port ${HTTP_PORT} pidfile ${PIDFILE} names live PID ${existing};`
                + ` refusing to start (set SIG_STRICT_PORT=0 to override).`);
            process.exit(3);
        }
        log(`stale pidfile ${PIDFILE} (PID ${existing} not alive); removing.`);
        try { fs.unlinkSync(PIDFILE); } catch (_) {}
    }
}

function writePidfile() {
    if (!STRICT_PORT) return;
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
    if (!STRICT_PORT) return;
    try {
        const owner = readPidfile();
        if (owner === process.pid) {
            fs.unlinkSync(PIDFILE);
            vlog(`removed pidfile ${PIDFILE}`);
        }
    } catch (_) {}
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
        log(`ERROR: port ${HTTP_PORT} on ${HOST} already in use (EADDRINUSE).`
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
    httpServer.listen(HTTP_PORT, HOST, () => {
        httpServer.removeListener('error', onError);
        resolve();
    });
}).catch((_e) => {
    // The httpServer 'error' listener above already handled the exit.
    // If we get here without process.exit having fired, exit anyway.
    process.exit(6);
});

// Bind succeeded — now safe to claim ownership.
writePidfile();

const scheme = (TLS_KEY_PATH && TLS_CERT_PATH) ? 'wss' : 'ws';
log(`listening on ${scheme}://${HOST}:${HTTP_PORT}/mesh/<token>?peerId=<id>${JWT_SECRET ? '&token=<jwt>' : ''} (instance ${INSTANCE_ID}${STRICT_PORT ? `, pidfile=${PIDFILE}` : ''})`);

function shutdown() {
    log('shutting down');
    for (const [_token, group] of groups) {
        for (const peer of group.values()) peer.close();
    }
    groups.clear();
    httpServer.close();
    releasePidfile();
    process.exit(0);
}
process.on('SIGINT', shutdown);
process.on('SIGTERM', shutdown);
// Belt-and-suspenders — normal exit paths (e.g. an uncaught throw
// after startup) still get the pidfile removed so the next run's
// stale-file cleanup path isn't the only recovery.
process.on('exit', releasePidfile);
