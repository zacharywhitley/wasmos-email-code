// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 38 (Phase 1 of M37-nat-design) — minimal RFC 5389 STUN
// client for reflexive-address discovery.
//
// # Scope
//
// Bare-bones: sends a STUN Binding Request over UDP and parses the
// Binding Success Response, returning the XOR-MAPPED-ADDRESS (or
// legacy MAPPED-ADDRESS) as `{ host, port, family }`. No TLS, no
// authentication, no ICE — pure server-reflexive candidate discovery
// per RFC 5389 §7.1.
//
// # Why hand-rolled
//
// Zero npm deps to stay consistent with every other M19 harness
// piece (signalling-server.mjs, orchestrator.mjs — all stdlib
// Node.js). The full STUN spec is heavyweight (authentication,
// message integrity, fingerprint, retransmission) but the Binding
// Request/Response pair is ~50 lines of straightforward wire code.
//
// # Wire format (RFC 5389 §6)
//
// Header (20 bytes):
//   0                   1                   2                   3
//   0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
//  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//  |0 0|     Message Type      |         Message Length            |
//  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//  |                         Magic Cookie                          |
//  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//  |                                                               |
//  |                     Transaction ID (96 bits)                  |
//  |                                                               |
//  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//
// Binding Request: type=0x0001, length=0 (no attributes required).
// Binding Success Response: type=0x0101, one or more attributes.
//
// Attributes we parse (RFC 5389 §15):
//   * XOR-MAPPED-ADDRESS (0x0020) — preferred (RFC 5389 introduced
//     the XOR variant to defeat NATs that rewrite payload IPs).
//   * MAPPED-ADDRESS (0x0001) — legacy fallback for pre-RFC-5389
//     servers.
//
// # Fallback semantics
//
// discoverPublicAddress iterates the servers list in order. On the
// first success it returns immediately. On per-server failure
// (timeout, network unreachable, malformed response) it logs and
// tries the next. If every server fails it returns null — callers
// treat null as "STUN unavailable; proceed with LAN-only mode".
// This matches the M38 task's "falls back cleanly" requirement.

import * as dgram from 'node:dgram';
import * as dns from 'node:dns/promises';
import * as crypto from 'node:crypto';

const STUN_MAGIC_COOKIE = 0x2112a442;
const STUN_MAGIC_COOKIE_HI = 0x2112; // first 16 bits, used for XOR-PORT

const MSG_BINDING_REQUEST = 0x0001;
const MSG_BINDING_SUCCESS = 0x0101;
const MSG_BINDING_ERROR = 0x0111;

const ATTR_MAPPED_ADDRESS = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS = 0x0020;

const FAMILY_IPV4 = 0x01;
const FAMILY_IPV6 = 0x02;

// Build a Binding Request. No attributes, so message length is 0
// and the packet is a bare 20-byte header.
function buildBindingRequest(txnId) {
    if (!Buffer.isBuffer(txnId) || txnId.length !== 12) {
        throw new Error('txnId must be a 12-byte Buffer');
    }
    const buf = Buffer.alloc(20);
    buf.writeUInt16BE(MSG_BINDING_REQUEST, 0);
    buf.writeUInt16BE(0, 2); // message length: no attributes
    buf.writeUInt32BE(STUN_MAGIC_COOKIE, 4);
    txnId.copy(buf, 8);
    return buf;
}

// Parse a Binding Response. Returns the reflexive address as
// { host, port, family } or throws.
function parseBindingResponse(buf, expectedTxnId) {
    if (buf.length < 20) throw new Error(`STUN response too short (${buf.length} bytes)`);
    const type = buf.readUInt16BE(0);
    const msgLen = buf.readUInt16BE(2);
    const cookie = buf.readUInt32BE(4);
    const txnId = buf.subarray(8, 20);
    if (cookie !== STUN_MAGIC_COOKIE) {
        throw new Error(`STUN magic cookie mismatch: got 0x${cookie.toString(16)}`);
    }
    if (!txnId.equals(expectedTxnId)) {
        throw new Error('STUN txn id mismatch');
    }
    if (type === MSG_BINDING_ERROR) {
        throw new Error('STUN Binding Error response');
    }
    if (type !== MSG_BINDING_SUCCESS) {
        throw new Error(`STUN unexpected response type 0x${type.toString(16)}`);
    }
    if (buf.length < 20 + msgLen) {
        throw new Error(`STUN body truncated: header says ${msgLen}, have ${buf.length - 20}`);
    }

    // Walk attributes. Prefer XOR-MAPPED-ADDRESS; keep MAPPED-ADDRESS
    // as fallback if we see one before hitting an XOR entry.
    let mapped = null;
    let xorMapped = null;
    let off = 20;
    const end = 20 + msgLen;
    while (off + 4 <= end) {
        const attrType = buf.readUInt16BE(off);
        const attrLen = buf.readUInt16BE(off + 2);
        const attrStart = off + 4;
        if (attrStart + attrLen > end) break;
        const val = buf.subarray(attrStart, attrStart + attrLen);
        if (attrType === ATTR_XOR_MAPPED_ADDRESS) {
            xorMapped = parseXorMappedAddress(val);
        } else if (attrType === ATTR_MAPPED_ADDRESS) {
            mapped = parseMappedAddress(val);
        }
        // Attributes are padded to 4-byte boundaries.
        off = attrStart + attrLen;
        const pad = (4 - (attrLen % 4)) % 4;
        off += pad;
    }
    if (xorMapped) return xorMapped;
    if (mapped) return mapped;
    throw new Error('STUN response missing MAPPED-ADDRESS / XOR-MAPPED-ADDRESS');
}

// XOR-MAPPED-ADDRESS layout (RFC 5389 §15.2):
//   0                   1                   2                   3
//   0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
//  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//  |x x x x x x x x|    Family     |         X-Port                |
//  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//  |                X-Address (Variable)
//  +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//
// X-Port = port XOR (first 16 bits of magic cookie).
// X-Address (IPv4) = address XOR (magic cookie).
// X-Address (IPv6) = address XOR (magic cookie || transaction id).
function parseXorMappedAddress(val) {
    if (val.length < 4) throw new Error('XOR-MAPPED-ADDRESS too short');
    const family = val.readUInt8(1);
    const xPort = val.readUInt16BE(2);
    const port = xPort ^ STUN_MAGIC_COOKIE_HI;
    if (family === FAMILY_IPV4) {
        if (val.length < 8) throw new Error('XOR-MAPPED-ADDRESS IPv4 payload too short');
        const xAddr = val.readUInt32BE(4);
        const addr = xAddr ^ STUN_MAGIC_COOKIE;
        const host = [
            (addr >>> 24) & 0xff,
            (addr >>> 16) & 0xff,
            (addr >>> 8) & 0xff,
            addr & 0xff,
        ].join('.');
        return { host, port, family: 'ipv4' };
    }
    if (family === FAMILY_IPV6) {
        // IPv6 unhandled in Phase 1 — the M19 harness is IPv4-only
        // via the sig-server bind (127.0.0.1 / SIG_ANNOUNCE_HOST).
        // Fall through to MAPPED-ADDRESS if present; return null so
        // caller can try the next STUN server.
        return null;
    }
    throw new Error(`XOR-MAPPED-ADDRESS unsupported family 0x${family.toString(16)}`);
}

function parseMappedAddress(val) {
    if (val.length < 4) throw new Error('MAPPED-ADDRESS too short');
    const family = val.readUInt8(1);
    const port = val.readUInt16BE(2);
    if (family === FAMILY_IPV4) {
        if (val.length < 8) throw new Error('MAPPED-ADDRESS IPv4 payload too short');
        const host = `${val[4]}.${val[5]}.${val[6]}.${val[7]}`;
        return { host, port, family: 'ipv4' };
    }
    // IPv6 legacy MAPPED-ADDRESS deliberately unhandled — see above.
    return null;
}

// Send a Binding Request to `serverHost:serverPort` (already
// resolved to a numeric IP), wait for the response with `timeoutMs`.
// Returns { host, port, family } or throws.
function stunQuery(serverHost, serverPort, timeoutMs) {
    return new Promise((resolve, reject) => {
        // Detect UDP family from the IP shape — dgram's `type` must
        // match the destination address family.
        const isIpv6 = serverHost.includes(':');
        const sock = dgram.createSocket({ type: isIpv6 ? 'udp6' : 'udp4', reuseAddr: false });
        const txnId = crypto.randomBytes(12);
        const packet = buildBindingRequest(txnId);
        let done = false;
        const timer = setTimeout(() => {
            if (done) return;
            done = true;
            try { sock.close(); } catch (_) {}
            reject(new Error(`STUN timeout after ${timeoutMs}ms (server=${serverHost}:${serverPort})`));
        }, timeoutMs);
        if (timer && typeof timer.unref === 'function') timer.unref();
        sock.on('error', (e) => {
            if (done) return;
            done = true;
            clearTimeout(timer);
            try { sock.close(); } catch (_) {}
            reject(new Error(`STUN socket error (server=${serverHost}:${serverPort}): ${e.message}`));
        });
        sock.on('message', (msg) => {
            if (done) return;
            done = true;
            clearTimeout(timer);
            try { sock.close(); } catch (_) {}
            try {
                const reflex = parseBindingResponse(msg, txnId);
                if (!reflex) {
                    reject(new Error('STUN response parsed but no usable address'));
                    return;
                }
                resolve(reflex);
            } catch (e) {
                reject(e);
            }
        });
        sock.send(packet, 0, packet.length, serverPort, serverHost, (err) => {
            if (err && !done) {
                done = true;
                clearTimeout(timer);
                try { sock.close(); } catch (_) {}
                reject(new Error(`STUN send failed (server=${serverHost}:${serverPort}): ${err.message}`));
            }
        });
    });
}

// Parse a "host:port" string. Port defaults to 3478 (RFC 5389 §9).
function parseServerSpec(spec) {
    const s = spec.trim();
    if (!s) return null;
    // Support "host:port" and bare "host".
    const idx = s.lastIndexOf(':');
    if (idx > 0 && !s.includes(']') /* skip IPv6 brackets */) {
        const host = s.slice(0, idx);
        const port = parseInt(s.slice(idx + 1), 10) || 3478;
        return { host, port };
    }
    // IPv6-in-brackets like [::1]:19302
    if (s.startsWith('[')) {
        const rb = s.indexOf(']');
        if (rb > 0) {
            const host = s.slice(1, rb);
            const rest = s.slice(rb + 1);
            const port = rest.startsWith(':') ? (parseInt(rest.slice(1), 10) || 3478) : 3478;
            return { host, port };
        }
    }
    return { host: s, port: 3478 };
}

// Parse a comma-separated servers list into [{host, port}]. Filters
// empty entries; caller decides what to do on empty list (fall
// back to LAN-only).
export function parseServersList(csv) {
    if (!csv) return [];
    const out = [];
    for (const raw of csv.split(',')) {
        const spec = parseServerSpec(raw);
        if (spec && spec.host) out.push(spec);
    }
    return out;
}

// Resolve a hostname to a single A/AAAA record. For IPv4-only STUN
// discovery we prefer A records; falling back to AAAA when no A
// record exists lets a v6-only environment still succeed (rare, but
// costs nothing).
async function resolveHost(host, timeoutMs) {
    // Skip DNS if `host` already looks like an IP literal.
    if (/^\d{1,3}(\.\d{1,3}){3}$/.test(host)) return host;
    if (host.includes(':')) return host; // bare IPv6
    // dns.promises.lookup honours the OS resolver; we prefer IPv4
    // for consistency with the sig-server's default HOST=127.0.0.1
    // bind path.
    const t = new Promise((_, reject) =>
        setTimeout(() => reject(new Error(`DNS timeout for ${host} after ${timeoutMs}ms`)), timeoutMs));
    const q = dns.lookup(host, { family: 4 }).catch(() => dns.lookup(host, { family: 6 }));
    const { address } = await Promise.race([q, t]);
    return address;
}

// Discover the local peer's reflexive (public) address via STUN.
//
// `servers` is an array of { host, port } specs (typically produced
// by parseServersList). `timeoutMs` is a per-server timeout (the
// total worst-case duration is `servers.length * timeoutMs`).
//
// Returns { host, port, family, serverUsed } on success, or null if
// every server failed. `serverUsed` is the "host:port" string of
// the STUN server that answered.
//
// The `logger` callback (default: no-op) receives status strings —
// wire it to the caller's log function to surface STUN success /
// per-server failures / final fallback.
export async function discoverPublicAddress(servers, timeoutMs = 3000, logger = () => {}) {
    if (!Array.isArray(servers) || servers.length === 0) {
        logger('stun: no servers configured; returning null');
        return null;
    }
    for (const { host, port } of servers) {
        try {
            const resolved = await resolveHost(host, Math.min(timeoutMs, 2000));
            logger(`stun: querying ${host}:${port} (resolved=${resolved})`);
            const reflex = await stunQuery(resolved, port, timeoutMs);
            logger(`stun: reflexive address ${reflex.host}:${reflex.port} via ${host}:${port}`);
            return {
                host: reflex.host,
                port: reflex.port,
                family: reflex.family,
                serverUsed: `${host}:${port}`,
            };
        } catch (e) {
            logger(`stun: ${host}:${port} failed — ${e.message}`);
        }
    }
    logger('stun: all servers exhausted; returning null (LAN-only fallback)');
    return null;
}

// Default STUN server list per the M37-nat-design § "Google public
// STUN" recommendation. The task allows override via the
// M19_STUN_SERVERS env var (comma-separated host:port list).
export const DEFAULT_STUN_SERVERS = [
    { host: 'stun.l.google.com', port: 19302 },
];

// Convenience wrapper reading env config. Returns null when STUN
// discovery is disabled (`M19_STUN_DISABLED=1`) or when every server
// fails. Never throws — callers can rely on the return value alone.
export async function discoverPublicAddressFromEnv(env = process.env, logger = () => {}) {
    if (env.M19_STUN_DISABLED === '1') {
        logger('stun: disabled via M19_STUN_DISABLED=1');
        return null;
    }
    const servers = env.M19_STUN_SERVERS
        ? parseServersList(env.M19_STUN_SERVERS)
        : DEFAULT_STUN_SERVERS.slice();
    const timeoutMs = Math.max(250, parseInt(env.M19_STUN_TIMEOUT_MS || '3000', 10));
    try {
        return await discoverPublicAddress(servers, timeoutMs, logger);
    } catch (e) {
        // Belt-and-suspenders: discoverPublicAddress catches per-
        // server failures internally, but any thrown exception here
        // (e.g. bad env parse) still degrades to LAN-only.
        logger(`stun: unexpected error ${e.message}; treating as LAN-only`);
        return null;
    }
}

// Same-subnet heuristic. Given two IPv4 addresses in dotted-quad
// form, returns true when they share the /24 prefix. Deliberately
// crude — the M38 task's "prefer public when not same LAN" hint
// only needs to distinguish "we're both on 192.168.1.x" from "we're
// on 10.x.x.x and 172.16.x.x". A production implementation would
// consult the local netmask and route table; that's Phase 2/3
// territory per the design doc.
export function sameLanSubnet(a, b) {
    if (!a || !b) return false;
    const pa = a.split('.').map((n) => parseInt(n, 10));
    const pb = b.split('.').map((n) => parseInt(n, 10));
    if (pa.length !== 4 || pb.length !== 4) return false;
    if (pa.some(Number.isNaN) || pb.some(Number.isNaN)) return false;
    return pa[0] === pb[0] && pa[1] === pb[1] && pa[2] === pb[2];
}
