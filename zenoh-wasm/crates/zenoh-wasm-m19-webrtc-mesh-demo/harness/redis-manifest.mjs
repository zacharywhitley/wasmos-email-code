// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 34-redis-manifest — driver-side helper for reading the
// Redis manifest published by the sig-server.
// Milestone 35-redis-scan — swap `KEYS pattern` for a bounded
// `SCAN cursor MATCH pattern` loop so drivers pointed at a shared
// multi-tenant Redis don't block the server on the pattern scan.
//
// Zero-dep RESP client focused on the READ side (SCAN, MGET, GET).
// The signalling server maintains its own hand-rolled RESP client
// (see `signalling-server.mjs` §"minimal RESP client for Redis
// pub/sub") which handles publish + psubscribe; this module is a
// smaller sibling that drivers use to discover sig-server URLs
// across machines without needing filesystem access to the
// per-sig-server `SIG_SOCK_DIR/manifest.json`.
//
// Key layout (must match signalling-server.mjs):
//   `manifest:<SIG_MANIFEST_REDIS_KEY>:<shard-id>` → JSON blob
//   of the manifest entry, with a TTL that the sig-server refreshes
//   every SIG_MANIFEST_REDIS_HEARTBEAT_MS. Stale entries expire
//   automatically; no client-side reaper needed.
//
// This client opens ONE TCP connection, issues the required
// commands (SCAN loop + MGET), then closes. Not intended for
// long-lived use — every call to `readManifestFromRedis` is a
// fresh connect/close round-trip. Cost dominates the round-trip
// time to Redis; at the harness scale (<100 shards) that's <10 ms
// local, and the SCAN cursor loop typically terminates on the
// first cursor since the default COUNT=100 easily covers the
// manifest keyspace.
//
// Scope discipline (see M34 landing): GET/SCAN/MGET/DEL are all
// non-subscribing commands, so they never trigger the "subscribed
// state" trap that M32-multi-machine caught for the sig-server's
// pub/sub connection.

import * as net from 'node:net';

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

class MiniRespConn {
    constructor(url) {
        const u = new URL(url);
        this.host = u.hostname;
        this.port = parseInt(u.port || '6379', 10);
        this.pass = u.password ? decodeURIComponent(u.password) : '';
        this.db = u.pathname && u.pathname.length > 1
            ? parseInt(u.pathname.slice(1), 10)
            : 0;
        this._sock = null;
        this._buf = Buffer.alloc(0);
        this._pending = [];
    }
    connect(timeoutMs = 5000) {
        return new Promise((resolve, reject) => {
            const sock = net.connect(this.port, this.host);
            let done = false;
            const timer = setTimeout(() => {
                if (done) return;
                done = true;
                try { sock.destroy(); } catch (_) {}
                reject(new Error(`redis connect timeout ${this.host}:${this.port} after ${timeoutMs}ms`));
            }, timeoutMs);
            sock.on('connect', async () => {
                if (done) return;
                done = true;
                clearTimeout(timer);
                this._sock = sock;
                try {
                    if (this.pass) await this._sendRaw(['AUTH', this.pass]);
                    if (this.db) await this._sendRaw(['SELECT', String(this.db)]);
                    resolve();
                } catch (e) { reject(e); }
            });
            sock.on('error', (e) => {
                if (done) return;
                done = true;
                clearTimeout(timer);
                reject(e);
            });
            sock.on('close', () => { this._sock = null; });
            sock.on('data', (chunk) => this._onData(chunk));
        });
    }
    _sendRaw(argv) {
        return new Promise((resolve, reject) => {
            if (!this._sock) return reject(new Error('redis mini: not connected'));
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
            const p = this._pending.shift();
            if (!p) continue;
            if (typeof value === 'string' && /^ERR /.test(value)) {
                p.reject(new Error(value));
            } else {
                p.resolve(value);
            }
        }
    }
    close() {
        try { this._sock && this._sock.end(); } catch (_) {}
        this._sock = null;
    }
    // M35-redis-scan — non-blocking replacement for `KEYS pattern`.
    // Issues `SCAN cursor MATCH pattern COUNT count` in a bounded
    // loop until the cursor returns to '0', accumulating every key
    // the server yields. Deduplicates because SCAN may (rarely)
    // return the same key twice across cursor iterations.
    //
    // `count` is a hint to Redis for how much work per iteration,
    // not a strict batch size. At the harness manifest scale
    // (<100 keys with a run-scoped prefix) the loop terminates on
    // the first iteration in practice; `maxIter` is a safety cap
    // that fires only if the caller has pointed at a keyspace
    // several orders of magnitude larger than expected. Callers
    // that legitimately need to walk millions of keys should tune
    // maxIter explicitly rather than let the default trip.
    async scanKeys(pattern, { count = 100, maxIter = 10 } = {}) {
        const seen = new Set();
        let cursor = '0';
        let iter = 0;
        do {
            const reply = await this._sendRaw([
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
                // Safety cap — very large keyspaces need explicit tuning.
                throw new Error(
                    `scanKeys exceeded maxIter=${maxIter} for pattern=${pattern} `
                    + `(cursor=${cursor}, accumulated=${seen.size})`,
                );
            }
        } while (cursor !== '0');
        return [...seen];
    }
}

// Read every manifest entry under `manifest:<keyPrefix>:*`.
// Returns an array of parsed entries (shape matches the fs manifest
// entries — shardId, host, port, pid, wsUrl, pidfilePath, startedAt,
// instance). Filters out entries that fail to parse.
//
// Throws on Redis-level errors (connect refused, timeout, RESP
// protocol error). Caller can catch and fall back to the filesystem
// manifest.
export async function readManifestFromRedis(redisUrl, keyPrefix, {
    connectTimeoutMs = 5000,
    scanCount = 100,
    scanMaxIter = 10,
} = {}) {
    if (!redisUrl) throw new Error('redis url required');
    if (!keyPrefix) throw new Error('key prefix required');
    const conn = new MiniRespConn(redisUrl);
    try {
        await conn.connect(connectTimeoutMs);
        const pattern = `manifest:${keyPrefix}:*`;
        // M35-redis-scan: use `SCAN MATCH` (non-blocking, cursor-
        // driven) instead of `KEYS` so a driver against a shared
        // multi-tenant Redis doesn't wedge the server on the
        // pattern scan. At harness-scale manifests the loop
        // terminates on the first cursor.
        const keys = await conn.scanKeys(pattern, {
            count: scanCount,
            maxIter: scanMaxIter,
        });
        if (!Array.isArray(keys) || keys.length === 0) return [];
        const values = await conn._sendRaw(['MGET', ...keys]);
        if (!Array.isArray(values)) return [];
        const entries = [];
        for (const v of values) {
            if (typeof v !== 'string') continue;
            try {
                const parsed = JSON.parse(v);
                if (parsed && typeof parsed === 'object') entries.push(parsed);
            } catch (_) {
                // corrupt entry — ignore
            }
        }
        return entries;
    } finally {
        conn.close();
    }
}

// Convenience: resolve a single shard's ws:// URL by shardId,
// returning null if the shard isn't present in Redis. Does NOT
// throw on missing shard — returns null so callers can fall back.
export async function resolveShardUrlFromRedis(redisUrl, keyPrefix, shardId, opts) {
    const entries = await readManifestFromRedis(redisUrl, keyPrefix, opts);
    const found = entries.find((e) => e && e.shardId === shardId);
    return found ? found.wsUrl : null;
}
