// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — N-browser WebRTC mesh signalling server.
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

import * as http from 'node:http';
import * as crypto from 'node:crypto';

const HTTP_PORT = parseInt(process.env.SIG_PORT || '9988', 10);
const HOST = process.env.SIG_HOST || '127.0.0.1';
const VERBOSE = process.env.SIG_VERBOSE === '1';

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

// token → Map<peerId, Peer>
const groups = new Map();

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

const httpServer = http.createServer((req, res) => {
    if (req.method === 'GET' && req.url === '/') {
        const status = [];
        for (const [token, peers] of groups) {
            status.push(`${token}: ${[...peers.keys()].join(', ') || '(empty)'}`);
        }
        res.writeHead(200, { 'content-type': 'text/plain' })
            .end(`M19 mesh signalling server\nport ${HTTP_PORT}\ngroups:\n${status.join('\n') || '  (none)'}\n`);
        return;
    }
    res.writeHead(404).end('signalling: use ws:// upgrade');
});

httpServer.on('upgrade', (req, socket, _head) => {
    const key = req.headers['sec-websocket-key'];
    if (!key) { socket.destroy(); return; }

    // Parse /mesh/<token>?peerId=<id>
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
    if (!groups.has(token)) groups.set(token, new Map());
    const group = groups.get(token);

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
    group.set(peerId, peer);
    log(`peer joined: ${token}:${peerId} (group size ${group.size})`);

    // (1) Send the new peer the list of existing peers. It will
    //     initiate offers to each of them.
    peer.send({ type: 'peers-list', peers: existingIds });

    // (2) Broadcast the new peer's arrival to all existing peers.
    for (const other of group.values()) {
        if (other === peer) continue;
        other.send({ type: 'peer-joined', peer: peerId });
    }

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
                const dst = group.get(toId);
                if (!dst) {
                    vlog(`route miss ${token}:${peerId} -> ${toId} type=${msg.type}`);
                    continue;
                }
                // Overwrite `from` so a peer can't forge identity.
                msg.from = peerId;
                dst.send(msg);
                vlog(`route ${token} ${peerId} -> ${toId} type=${msg.type}`);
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
        for (const other of group.values()) {
            try { other.send({ type: 'peer-left', peer: peerId }); } catch (_) {}
        }
        if (group.size === 0) {
            groups.delete(token);
            log(`group ${token} garbage-collected (empty)`);
        }
    });
    socket.on('error', (e) => {
        log(`socket err ${token}:${peerId}: ${e.message}`);
        peer.alive = false;
    });
});

await new Promise((r) => httpServer.listen(HTTP_PORT, HOST, r));
log(`listening on ws://${HOST}:${HTTP_PORT}/mesh/<token>?peerId=<id>`);

function shutdown() {
    log('shutting down');
    for (const [_token, group] of groups) {
        for (const peer of group.values()) peer.close();
    }
    groups.clear();
    httpServer.close();
    process.exit(0);
}
process.on('SIGINT', shutdown);
process.on('SIGTERM', shutdown);
