// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Minimal WebSocket echo server for the M8 Firefox/Chromium
// suppression bisection.
//
// Serves:
//   - GET /                → repro.html  (browser-side driver)
//   - GET /repro.html      → repro.html
//   - GET /favicon.ico     → 204
//   - POST /report         → collects the per-browser test result
//                            (resolves once received, sets exit code)
//   - WS  ws://…/echo      → echoes back every text frame verbatim,
//                            but ONLY after receiving the "trigger"
//                            message. That gives the driver a chance
//                            to construct an RTCPeerConnection before
//                            any second message arrives — the exact
//                            ordering that reproduced the Firefox bug
//                            in M7.
//
// The whole server exits after receiving one /report POST (with a
// small grace period so any in-flight WS traffic can drain).
//
// The result is a plain-JSON payload:
//   { browser: 'firefox'|'chromium', afterCtor: true|false,
//     receivedCount: N, log: '...' }

import * as http from 'node:http';
import * as fs from 'node:fs';
import * as path from 'node:path';
import * as crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));

const HTTP_PORT = parseInt(process.env.BISECT_HTTP_PORT || '9987', 10);

// ---------------------------------------------------------------------
// Minimal, hand-rolled RFC6455 server. Zero npm deps so this can run
// on a bare Node install. Only text/binary frames + close/ping/pong;
// no per-message-deflate, no fragmentation reassembly (browsers send
// each frame whole for messages this small).
// ---------------------------------------------------------------------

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

// Parse a single frame from the head of the buffer. Returns
// { payload, opcode, consumed } or null if not enough bytes.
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

// Sockets ever-open at this instant, per test session — used for
// forwarding logs.
const activeSockets = new Set();

// Bank of received reports. New reports append; the server keeps
// running (until SIGINT) so multiple browser runs can post here.
const receivedReports = [];

const httpServer = http.createServer((req, res) => {
    if (req.method === 'POST' && req.url === '/report') {
        const chunks = [];
        req.on('data', (c) => chunks.push(c));
        req.on('end', () => {
            let payload;
            try {
                payload = JSON.parse(Buffer.concat(chunks).toString('utf-8'));
            } catch (e) {
                payload = { error: `bad JSON: ${e}` };
            }
            res.writeHead(204).end();
            receivedReports.push(payload);
            console.log('=== REPORT ===');
            console.log(JSON.stringify(payload, null, 2));
            console.log('=== END REPORT ===');
        });
        return;
    }
    if (req.method === 'GET' && req.url === '/favicon.ico') {
        res.writeHead(204).end();
        return;
    }
    if (req.method === 'GET' && (req.url === '/' || req.url === '/repro.html' || req.url === '/repro-passive.html')) {
        const file = req.url === '/repro-passive.html' ? 'repro-passive.html' : 'repro.html';
        try {
            const html = fs.readFileSync(path.join(__dirname, file));
            res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(html);
        } catch (e) {
            res.writeHead(500).end(`server read err: ${e}`);
        }
        return;
    }
    res.writeHead(404).end('nope');
});

// WebSocket upgrade handler.
httpServer.on('upgrade', (req, socket, head) => {
    const key = req.headers['sec-websocket-key'];
    if (!key || req.url !== '/echo') {
        socket.destroy();
        return;
    }
    const accept = wsAccept(key);
    socket.write([
        'HTTP/1.1 101 Switching Protocols',
        'Upgrade: websocket',
        'Connection: Upgrade',
        `Sec-WebSocket-Accept: ${accept}`,
        '', '',
    ].join('\r\n'));
    console.log(`[ws] upgraded (${socket.remoteAddress}:${socket.remotePort})`);
    activeSockets.add(socket);

    // send helper — text frame
    const send = (str) => {
        try {
            socket.write(encodeFrame(str, 0x1));
        } catch (e) {
            console.error(`[ws] send err: ${e}`);
        }
    };

    let buf = Buffer.alloc(0);
    socket.on('data', (chunk) => {
        buf = Buffer.concat([buf, chunk]);
        while (true) {
            const frame = decodeFrame(buf);
            if (!frame) break;
            buf = buf.subarray(frame.consumed);
            if (frame.opcode === 0x1) {
                const msg = frame.payload.toString('utf-8');
                console.log(`[ws] recv text: ${msg}`);
                // Contract:
                //   * "hello"    → server sends "reply-1" IMMEDIATELY.
                //     Baseline that fires BEFORE any RTCPeerConnection
                //     construction in the driver.
                //   * "trigger"  → driver signals that
                //     RTCPeerConnection has been constructed. Server
                //     waits 250ms, then sends "reply-2".
                //   * "third"    → server sends "reply-3" IMMEDIATELY.
                //     Extra check with the RTCPeerConnection alive.
                if (msg === 'hello') send('reply-1');
                else if (msg === 'trigger') {
                    setTimeout(() => send('reply-2'), 250);
                }
                else if (msg === 'third') send('reply-3');
                else if (msg === 'arm-delayed') {
                    // Passive-recv variant: fire reply-1 immediately,
                    // then reply-2 after 1s. The client will construct
                    // its RTCPeerConnection between the two.
                    send('reply-1');
                    setTimeout(() => send('reply-2'), 1000);
                }
                else send(`echo:${msg}`);
            } else if (frame.opcode === 0x8) {
                // close
                socket.end(encodeFrame(frame.payload, 0x8));
                break;
            } else if (frame.opcode === 0x9) {
                // ping → pong
                socket.write(encodeFrame(frame.payload, 0xa));
            }
        }
    });
    socket.on('close', () => {
        console.log('[ws] closed');
        activeSockets.delete(socket);
    });
    socket.on('error', (e) => {
        console.log(`[ws] err: ${e.message}`);
        activeSockets.delete(socket);
    });
});

await new Promise((r) => httpServer.listen(HTTP_PORT, '127.0.0.1', r));
console.log(`[bisect-server] listening on http://127.0.0.1:${HTTP_PORT}/`);

// Server keeps running until killed. Use SIGINT/SIGTERM to shut down.
function shutdown() {
    console.log(`[bisect-server] shutting down (${receivedReports.length} reports received)`);
    for (const s of activeSockets) {
        try { s.destroy(); } catch (_) {}
    }
    httpServer.close();
    process.exit(0);
}
process.on('SIGINT', shutdown);
process.on('SIGTERM', shutdown);
