#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 40 — Phase 3 NAT impl (ICE candidate trickling) assertion.
#
# What this script proves:
#
#   Part A — signalling-server routing:
#     Starts the M19 sig-server on an ephemeral port, connects two fake
#     WS peers, has one peer emit three `ice-candidate` frames plus one
#     `ice-candidate-done` frame, and asserts:
#       * The remote peer receives each frame verbatim with `from`
#         stamped by the sig-server.
#       * `/status.iceTrickleStats.candidateRelayed == 3`
#       * `/status.iceTrickleStats.doneRelayed == 1`
#       * A route-miss (frame to unknown peer) increments the
#         `candidateDropped` / `doneDropped` counters.
#
#   Part B — driver-side trickle logic (mocked RTCPeerConnection):
#     Exercises the buffer-and-flush guard (candidates arriving before
#     setRemoteDescription land in `pendingIce` and flush on resolve),
#     the outbound frame shape (candidate / sdpMid / sdpMLineIndex /
#     usernameFragment), the trickle-disabled path (no `ice-candidate`
#     frames; offer/answer sends wait for `iceGatheringState ===
#     "complete"`), and the counter surface.
#
# No Chromium, no wasm — this script runs the sig-server standalone and
# a mocked RTCPeerConnection in pure Node, so it works in any CI
# environment with node on PATH.
#
# Environment (all optional):
#   * SIG_PORT_TEST — sig-server bind port (default 19989). Choose a
#                     port that isn't already held by another sig-server.
#   * LOG_DIR       — where to write the per-part logs (default: mktemp)

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m40-nat-phase3-XXXXXX)}"
: "${SIG_PORT_TEST:=19989}"

echo "[m40-e2e] repo root:      $REPO_ROOT"
echo "[m40-e2e] sig port:       $SIG_PORT_TEST"
echo "[m40-e2e] log dir:        $LOG_DIR"

for tool in node; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "MISSING: $tool" >&2
        exit 2
    fi
done

# --- Part A: signalling-server relay of ice-candidate frames ---
echo "[m40-e2e] Part A: sig-server ice-candidate / ice-candidate-done relay"

PART_A_LOG="$LOG_DIR/part-a-sig-relay.log"

# Inline Node script — spawns sig-server as child, opens two raw WS
# connections, exchanges ice-candidate frames, polls /status. Full
# assertions inline to keep the script self-contained.
if ! REPO_ROOT="$REPO_ROOT" SIG_PORT_TEST="$SIG_PORT_TEST" \
    node --input-type=module -e "
import * as http from 'node:http';
import * as net from 'node:net';
import * as crypto from 'node:crypto';
import { spawn } from 'node:child_process';

const REPO_ROOT = process.env.REPO_ROOT;
const PORT = parseInt(process.env.SIG_PORT_TEST, 10);
const sigChild = spawn('node',
    ['crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs'],
    { cwd: REPO_ROOT,
      env: { ...process.env, SIG_PORT: String(PORT), SIG_STRICT_PORT: '0', SIG_VERBOSE: '1' },
      stdio: ['ignore', 'pipe', 'pipe'] });
sigChild.stdout.on('data', (b) => process.stderr.write('[sig] ' + b));
sigChild.stderr.on('data', (b) => process.stderr.write('[sig-err] ' + b));

function sleep(ms) { return new Promise((r) => setTimeout(r, ms)); }
function httpGet(url) {
    return new Promise((resolve, reject) => {
        http.get(url, (res) => {
            let body = ''; res.on('data', (c) => body += c);
            res.on('end', () => resolve(body)); res.on('error', reject);
        }).on('error', reject);
    });
}
async function waitForStatus() {
    for (let i = 0; i < 60; i++) {
        try { const b = await httpGet('http://127.0.0.1:' + PORT + '/status');
              return JSON.parse(b); }
        catch (_) { await sleep(100); }
    }
    throw new Error('sig-server never came up');
}
function makeMaskedFrame(text) {
    const payload = Buffer.from(text, 'utf-8');
    const len = payload.length;
    const mask = crypto.randomBytes(4);
    const head = [0x81];
    if (len < 126) head.push(0x80 | len);
    else if (len < 65536) head.push(0x80 | 126, (len >> 8) & 0xff, len & 0xff);
    const masked = Buffer.alloc(len);
    for (let i = 0; i < len; i++) masked[i] = payload[i] ^ mask[i % 4];
    return Buffer.concat([Buffer.from(head), mask, masked]);
}
function decodeFrame(buf) {
    if (buf.length < 2) return null;
    const b0 = buf[0], b1 = buf[1];
    const opcode = b0 & 0x0f;
    let len = b1 & 0x7f;
    let off = 2;
    if (len === 126) { if (buf.length < 4) return null;
                       len = buf.readUInt16BE(2); off = 4; }
    else if (len === 127) { if (buf.length < 10) return null;
                            len = Number(buf.readBigUInt64BE(2)); off = 10; }
    if (buf.length < off + len) return null;
    return { opcode, payload: buf.slice(off, off + len), consumed: off + len };
}
async function wsConnect(peerId) {
    const key = crypto.randomBytes(16).toString('base64');
    return new Promise((resolve, reject) => {
        const sock = net.connect(PORT, '127.0.0.1', () => {
            sock.write('GET /mesh/m40e2e?peerId=' + peerId + ' HTTP/1.1\r\n' +
                       'Host: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n' +
                       'Sec-WebSocket-Key: ' + key + '\r\nSec-WebSocket-Version: 13\r\n\r\n');
        });
        let hdrDone = false, hdrBuf = Buffer.alloc(0), dataBuf = Buffer.alloc(0);
        const messages = [], waiters = [];
        const deliver = (m) => { if (waiters.length) waiters.shift()(m); else messages.push(m); };
        let resolved = false;
        sock.on('data', (c) => {
            if (!hdrDone) {
                hdrBuf = Buffer.concat([hdrBuf, c]);
                const i = hdrBuf.indexOf('\r\n\r\n');
                if (i < 0) return;
                dataBuf = hdrBuf.slice(i + 4); hdrDone = true;
            } else dataBuf = Buffer.concat([dataBuf, c]);
            while (true) {
                const f = decodeFrame(dataBuf);
                if (!f) break;
                dataBuf = dataBuf.slice(f.consumed);
                if (f.opcode === 0x1) {
                    try { deliver(JSON.parse(f.payload.toString('utf-8'))); }
                    catch (_) {}
                }
            }
            if (hdrDone && !resolved) {
                resolved = true;
                resolve({
                    send: (o) => sock.write(makeMaskedFrame(JSON.stringify(o))),
                    recv: (timeout = 2000) => messages.length
                        ? Promise.resolve(messages.shift())
                        : new Promise((r, j) => {
                            const t = setTimeout(() => j(new Error('recv timeout')), timeout);
                            waiters.push((m) => { clearTimeout(t); r(m); });
                          }),
                    close: () => { try { sock.end(); } catch (_) {} },
                });
            }
        });
        sock.on('error', reject);
    });
}

const results = [];
const assert = (cond, msg) => results.push((cond ? 'ok:   ' : 'FAIL: ') + msg);

try {
    const boot = await waitForStatus();
    assert(boot.iceTrickleStats, '/status exposes iceTrickleStats');
    assert(boot.iceTrickleStats.candidateRelayed === 0, 'candidateRelayed starts at 0');

    const alice = await wsConnect('alice');
    await alice.recv();
    const bob = await wsConnect('bob');
    const bobGreet = await bob.recv();
    await alice.recv(); // consume peer-joined

    assert(bobGreet.peers.includes('alice'), 'bob peers-list includes alice');

    alice.send({ type: 'ice-candidate', to: 'bob', candidate: {
        candidate: 'candidate:1 1 udp 2113667327 192.168.1.10 60000 typ host',
        sdpMid: '0', sdpMLineIndex: 0, usernameFragment: 'ufrag',
    }});
    alice.send({ type: 'ice-candidate', to: 'bob', candidate: {
        candidate: 'candidate:2 1 udp 1677729535 203.0.113.10 60001 typ srflx',
        sdpMid: '0', sdpMLineIndex: 0, usernameFragment: 'ufrag',
    }});
    alice.send({ type: 'ice-candidate', to: 'bob', candidate: {
        candidate: 'candidate:3 1 udp 41886207 198.51.100.20 3478 typ relay',
        sdpMid: '0', sdpMLineIndex: 0, usernameFragment: 'ufrag',
    }});
    alice.send({ type: 'ice-candidate-done', to: 'bob' });

    const f1 = await bob.recv(), f2 = await bob.recv(), f3 = await bob.recv(), f4 = await bob.recv();
    assert(f1.type === 'ice-candidate' && f1.from === 'alice' &&
           f1.candidate.candidate.includes('typ host'), 'bob got host candidate from=alice');
    assert(f2.candidate.candidate.includes('typ srflx'), 'bob got srflx candidate');
    assert(f3.candidate.candidate.includes('typ relay'), 'bob got relay candidate');
    assert(f4.type === 'ice-candidate-done' && f4.from === 'alice', 'bob got done marker');

    await sleep(100);
    const post = JSON.parse(await httpGet('http://127.0.0.1:' + PORT + '/status'));
    assert(post.iceTrickleStats.candidateRelayed === 3,
        'candidateRelayed == 3 (got ' + post.iceTrickleStats.candidateRelayed + ')');
    assert(post.iceTrickleStats.doneRelayed === 1,
        'doneRelayed == 1 (got ' + post.iceTrickleStats.doneRelayed + ')');

    alice.send({ type: 'ice-candidate', to: 'ghost', candidate: { candidate: 'x', sdpMid: '0', sdpMLineIndex: 0 }});
    alice.send({ type: 'ice-candidate-done', to: 'ghost' });
    await sleep(100);
    const post2 = JSON.parse(await httpGet('http://127.0.0.1:' + PORT + '/status'));
    assert(post2.iceTrickleStats.candidateDropped === 1,
        'candidateDropped == 1 after route-miss');
    assert(post2.iceTrickleStats.doneDropped === 1,
        'doneDropped == 1 after route-miss');

    alice.close(); bob.close();
} finally {
    sigChild.kill('SIGKILL');
}

console.log(results.join('\n'));
const failed = results.filter((r) => r.startsWith('FAIL:')).length;
if (failed > 0) { console.error(failed + ' assertion(s) failed'); process.exit(1); }
console.log('m40 sig-server relay assertions: ' + results.length + '/' + results.length + ' pass');
" > "$PART_A_LOG" 2>&1; then
    echo "  FAIL Part A"
    cat "$PART_A_LOG"
    exit 1
fi
echo "  ok   Part A"
sed 's/^/       /' "$PART_A_LOG"

# --- Part B: driver-side trickle logic (mocked RTCPeerConnection) ---
echo "[m40-e2e] Part B: driver-side buffer/flush + trickle-disabled path"

PART_B_LOG="$LOG_DIR/part-b-driver-logic.log"
if ! node --input-type=module -e "
const results = [];
const assert = (cond, msg) => results.push((cond ? 'ok:   ' : 'FAIL: ') + msg);
class MockPc {
    constructor() {
        this.iceGatheringState = 'gathering';
        this.listeners = new Map();
        this._localDescription = null;
        this._remoteDescription = null;
        this._added = [];
    }
    addEventListener(t, f) {
        if (!this.listeners.has(t)) this.listeners.set(t, []);
        this.listeners.get(t).push(f);
    }
    removeEventListener(t, f) {
        const l = this.listeners.get(t) || [];
        const i = l.indexOf(f);
        if (i >= 0) l.splice(i, 1);
    }
    fire(t, e) { for (const f of (this.listeners.get(t) || [])) f(e); }
    async createOffer() { return { type: 'offer', sdp: 'OFFER' }; }
    async createAnswer() { return { type: 'answer', sdp: 'ANSWER' }; }
    async setLocalDescription(d) { this._localDescription = d; }
    async setRemoteDescription(d) { this._remoteDescription = d; }
    get localDescription() { return this._localDescription; }
    async addIceCandidate(c) {
        if (!this._remoteDescription) throw new Error('InvalidStateError');
        this._added.push(c);
    }
}

// Extracted logic identical to driver.js::makePairConn
function mkPair(pc, remoteId, trickleDisabled, send) {
    let remoteSet = false;
    const pending = [];
    const stats = { sent: 0, sentDone: 0, recv: 0, recvDone: 0, recvBuffered: 0 };
    const addRemoteIce = async (c) => { if (c === null) return; try { await pc.addIceCandidate(c); } catch (_) {} };
    pc.addEventListener('icecandidate', (evt) => {
        if (trickleDisabled) return;
        if (evt.candidate) {
            const c = evt.candidate;
            send({ type: 'ice-candidate', to: remoteId,
                   candidate: { candidate: c.candidate, sdpMid: c.sdpMid,
                                sdpMLineIndex: c.sdpMLineIndex,
                                usernameFragment: c.usernameFragment } });
            stats.sent++;
        } else { send({ type: 'ice-candidate-done', to: remoteId }); stats.sentDone++; }
    });
    const waitGather = () => pc.iceGatheringState === 'complete'
        ? Promise.resolve()
        : new Promise((r) => {
            const chk = () => { if (pc.iceGatheringState === 'complete') { pc.removeEventListener('icegatheringstatechange', chk); r(); } };
            pc.addEventListener('icegatheringstatechange', chk);
          });
    return {
        stats,
        initiateOffer: async () => {
            await pc.setLocalDescription(await pc.createOffer());
            if (trickleDisabled) await waitGather();
            send({ type: 'offer', to: remoteId, sdp: pc.localDescription });
        },
        handleOffer: async (sdp) => {
            await pc.setRemoteDescription(sdp);
            remoteSet = true;
            for (const c of pending) await addRemoteIce(c);
            pending.length = 0;
            await pc.setLocalDescription(await pc.createAnswer());
            if (trickleDisabled) await waitGather();
            send({ type: 'answer', to: remoteId, sdp: pc.localDescription });
        },
        handleAnswer: async (sdp) => {
            await pc.setRemoteDescription(sdp);
            remoteSet = true;
            for (const c of pending) await addRemoteIce(c);
            pending.length = 0;
        },
        handleIceCandidate: async (c) => {
            stats.recv++;
            if (!remoteSet) { pending.push(c); stats.recvBuffered++; return; }
            await addRemoteIce(c);
        },
        handleIceCandidateDone: async () => { stats.recvDone++; },
    };
}

// Case A — buffer-and-flush guard
{
    const pc = new MockPc();
    const sent = [];
    const p = mkPair(pc, 'bob', false, (m) => sent.push(m));
    await p.handleIceCandidate({ candidate: 'X1', sdpMid: '0', sdpMLineIndex: 0 });
    await p.handleIceCandidate({ candidate: 'X2', sdpMid: '0', sdpMLineIndex: 0 });
    assert(p.stats.recvBuffered === 2, 'A: 2 candidates buffered pre-remote');
    assert(pc._added.length === 0, 'A: no addIceCandidate calls yet');
    await p.handleAnswer({ type: 'answer', sdp: 'R' });
    assert(pc._added.length === 2, 'A: buffer flushed on setRemoteDescription');
    await p.handleIceCandidate({ candidate: 'X3', sdpMid: '0', sdpMLineIndex: 0 });
    assert(pc._added.length === 3, 'A: post-remote candidate immediate');
}

// Case B — outbound frame schema
{
    const pc = new MockPc();
    const sent = [];
    const p = mkPair(pc, 'bob', false, (m) => sent.push(m));
    pc.fire('icecandidate', { candidate: {
        candidate: 'candidate:1 1 udp 12345 192.168.1.1 5000 typ host',
        sdpMid: 'audio', sdpMLineIndex: 0, usernameFragment: 'ufrag',
    }});
    pc.iceGatheringState = 'complete';
    pc.fire('icegatheringstatechange', {});
    pc.fire('icecandidate', { candidate: null });
    assert(sent.length === 2, 'B: 2 frames sent (candidate + done)');
    assert(sent[0].type === 'ice-candidate', 'B: first frame is ice-candidate');
    assert(sent[0].candidate.sdpMid === 'audio' && sent[0].candidate.sdpMLineIndex === 0,
        'B: sdpMid / sdpMLineIndex preserved');
    assert(sent[0].candidate.usernameFragment === 'ufrag', 'B: usernameFragment preserved');
    assert(sent[1].type === 'ice-candidate-done', 'B: second frame is done');
}

// Case C — trickle-disabled offer waits for gathering-complete
{
    const pc = new MockPc();
    const sent = [];
    const p = mkPair(pc, 'bob', true, (m) => sent.push(m));
    const off = p.initiateOffer();
    let done = false;
    off.then(() => done = true);
    await new Promise((r) => setTimeout(r, 20));
    assert(!done, 'C: offer blocked until gathering complete');
    pc.fire('icecandidate', { candidate: { candidate: 'X', sdpMid: '0', sdpMLineIndex: 0 }});
    assert(sent.length === 0, 'C: no ice-candidate frame emitted (trickle disabled)');
    pc.iceGatheringState = 'complete';
    pc.fire('icegatheringstatechange', {});
    await off;
    assert(sent.length === 1 && sent[0].type === 'offer', 'C: exactly 1 offer sent after gathering');
    assert(p.stats.sent === 0 && p.stats.sentDone === 0,
        'C: trickle counters remain zero in disabled mode');
}

// Case D — trickle-disabled answer waits for gathering-complete
{
    const pc = new MockPc();
    const sent = [];
    const p = mkPair(pc, 'bob', true, (m) => sent.push(m));
    const ans = p.handleOffer({ type: 'offer', sdp: 'REMOTE' });
    let done = false;
    ans.then(() => done = true);
    await new Promise((r) => setTimeout(r, 20));
    assert(!done, 'D: answer blocked until gathering complete');
    pc.iceGatheringState = 'complete';
    pc.fire('icegatheringstatechange', {});
    await ans;
    assert(sent.length === 1 && sent[0].type === 'answer',
        'D: exactly 1 answer sent after gathering');
}

console.log(results.join('\n'));
const failed = results.filter((r) => r.startsWith('FAIL:')).length;
if (failed > 0) { console.error(failed + ' assertion(s) failed'); process.exit(1); }
console.log('m40 driver-logic assertions: ' + results.length + '/' + results.length + ' pass');
" > "$PART_B_LOG" 2>&1; then
    echo "  FAIL Part B"
    cat "$PART_B_LOG"
    exit 1
fi
echo "  ok   Part B"
sed 's/^/       /' "$PART_B_LOG"

echo
echo "m40-nat-phase3 ice-trickle assertions: Part A + Part B pass"
echo "[m40-e2e] logs preserved: $LOG_DIR"
exit 0
