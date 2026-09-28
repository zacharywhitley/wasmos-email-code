// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 8 — WebSocket signalling server for the two-browser
// WebRTC demo. Zero npm deps — RFC6455 by hand, exactly the same
// shape used by the M8 bisection ws-echo-server.
//
// # Protocol
//
// Peers connect to  ws://<host>:<port>/pair/<token>?role=<A|B>.
// The server pairs the first two peers with the same token.
//
// When BOTH peers have joined, the server emits `{type:'peer-ready'}`
// to each. From then on, every frame received from one peer is
// blindly forwarded verbatim to the other. Peers exchange
// { type: 'offer'|'answer'|'ice', payload: ... }
// until the RTCDataChannel opens; after that they SHOULD stop using
// the signalling socket (the server doesn't care either way).
//
// # Isolation
//
// One pair per token. If a third peer tries to join a full token,
// the server closes it with 1013 "try again later" plus a payload
// explaining "token already paired". If a peer disconnects, its
// partner keeps its slot but its send buffer starts to drop; the
// partner should error/close on its own when its `partner === null`.
//
// # Extensibility
//
// Multiple tokens can coexist in a single running server. Tokens
// are just strings, no auth, no persistence — this is a local dev
// signalling server, not production infrastructure. See
// docs/milestone-8-webrtc-two-browser.md §3 for the production
// design considerations.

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

// token → { A: Peer|null, B: Peer|null }
const pairs = new Map();

function log(...a) {
    console.log('[sig]', ...a);
}
function vlog(...a) {
    if (VERBOSE) console.log('[sig/v]', ...a);
}

class Peer {
    constructor(socket, token, role) {
        this.socket = socket;
        this.token = token;
        this.role = role;
        this.partner = null;
        this.buf = Buffer.alloc(0);
        this.alive = true;
    }
    send(str) {
        if (!this.alive) return;
        try {
            this.socket.write(encodeFrame(str, 0x1));
        } catch (e) {
            log(`send err (${this.token}:${this.role}): ${e.message}`);
        }
    }
    close() {
        if (!this.alive) return;
        this.alive = false;
        try { this.socket.end(); } catch (_) {}
    }
}

const httpServer = http.createServer((req, res) => {
    // Diagnostic endpoint. GET / prints server status.
    if (req.method === 'GET' && req.url === '/') {
        const status = [];
        for (const [token, pair] of pairs) {
            status.push(`${token}: A=${pair.A ? 'yes' : 'no'} B=${pair.B ? 'yes' : 'no'}`);
        }
        res.writeHead(200, { 'content-type': 'text/plain' })
            .end(`M8 signalling server\nport ${HTTP_PORT}\npairs:\n${status.join('\n') || '  (none)'}\n`);
        return;
    }
    res.writeHead(404).end('signalling: use ws:// upgrade');
});

httpServer.on('upgrade', (req, socket, _head) => {
    const key = req.headers['sec-websocket-key'];
    if (!key) { socket.destroy(); return; }

    // Parse /pair/<token>?role=<A|B>
    const url = new URL(req.url, `http://x`);
    const segs = url.pathname.split('/').filter(Boolean);
    if (segs.length !== 2 || segs[0] !== 'pair') {
        socket.destroy(); return;
    }
    const token = segs[1];
    const role = (url.searchParams.get('role') || '').toUpperCase();
    if (role !== 'A' && role !== 'B') {
        socket.destroy(); return;
    }
    if (!pairs.has(token)) pairs.set(token, { A: null, B: null });
    const pair = pairs.get(token);
    if (pair[role]) {
        // Slot taken. Close with a message.
        const accept = wsAccept(key);
        socket.write([
            'HTTP/1.1 101 Switching Protocols',
            'Upgrade: websocket',
            'Connection: Upgrade',
            `Sec-WebSocket-Accept: ${accept}`,
            '', '',
        ].join('\r\n'));
        const payload = JSON.stringify({ type: 'error', message: `token ${token}:${role} already paired` });
        try { socket.write(encodeFrame(payload, 0x1)); } catch (_) {}
        try { socket.end(encodeFrame(Buffer.from([0x03, 0xed]), 0x8)); } catch (_) {} // 1005 conflict
        return;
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

    const peer = new Peer(socket, token, role);
    pair[role] = peer;
    log(`peer joined: ${token}:${role}`);

    // If both sides present, wire partner refs and emit peer-ready.
    if (pair.A && pair.B) {
        pair.A.partner = pair.B;
        pair.B.partner = pair.A;
        log(`pair ready: ${token} (A + B)`);
        pair.A.send(JSON.stringify({ type: 'peer-ready' }));
        pair.B.send(JSON.stringify({ type: 'peer-ready' }));
    }

    socket.on('data', (chunk) => {
        peer.buf = Buffer.concat([peer.buf, chunk]);
        while (true) {
            const frame = decodeFrame(peer.buf);
            if (!frame) break;
            peer.buf = peer.buf.subarray(frame.consumed);
            if (frame.opcode === 0x1 || frame.opcode === 0x2) {
                // Blind forward to partner.
                if (peer.partner) {
                    vlog(`forward ${token} ${peer.role}->${peer.partner.role} (${frame.payload.length} bytes)`);
                    try {
                        peer.partner.socket.write(encodeFrame(frame.payload, frame.opcode));
                    } catch (e) {
                        log(`forward err: ${e.message}`);
                    }
                } else {
                    vlog(`${token}:${peer.role} sent but no partner yet — dropping ${frame.payload.length} bytes`);
                }
            } else if (frame.opcode === 0x8) {
                socket.end(encodeFrame(frame.payload, 0x8));
                return;
            } else if (frame.opcode === 0x9) {
                socket.write(encodeFrame(frame.payload, 0xa));
            }
        }
    });
    socket.on('close', () => {
        log(`peer left: ${token}:${role}`);
        peer.alive = false;
        pair[role] = null;
        if (peer.partner) {
            // Notify the partner. Optional; the partner may already
            // have its RTCDataChannel and no longer need signalling.
            peer.partner.partner = null;
            try {
                peer.partner.send(JSON.stringify({ type: 'partner-gone' }));
            } catch (_) {}
        }
        if (!pair.A && !pair.B) {
            pairs.delete(token);
            log(`pair ${token} garbage-collected (both sides gone)`);
        }
    });
    socket.on('error', (e) => {
        log(`socket err ${token}:${role}: ${e.message}`);
        peer.alive = false;
    });
});

await new Promise((r) => httpServer.listen(HTTP_PORT, HOST, r));
log(`listening on ws://${HOST}:${HTTP_PORT}/pair/<token>?role=<A|B>`);

function shutdown() {
    log('shutting down');
    for (const [token, pair] of pairs) {
        if (pair.A) pair.A.close();
        if (pair.B) pair.B.close();
    }
    pairs.clear();
    httpServer.close();
    process.exit(0);
}
process.on('SIGINT', shutdown);
process.on('SIGTERM', shutdown);
