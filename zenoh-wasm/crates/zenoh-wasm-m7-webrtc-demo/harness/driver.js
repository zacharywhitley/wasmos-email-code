// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 7 — browser-side driver for the WebRTC link round-trip.
// Runs inside Firefox headless via geckodriver.
//
// # Two peers, one browser
//
// The M7 demo runs both peers in ONE browser process — not two. The
// original two-browser design used a Node WebSocket signalling server
// to pair peers across separate Firefox instances; empirically that
// setup hit a Firefox-headless issue where role B's WebSocket message
// events silently stopped firing after RTCPeerConnection construction
// (the signalling server confirmed forwarding the offer to B, but B's
// addEventListener('message') never dispatched). See
// docs/milestone-7-webrtc-transport.md §retro for the full narrative.
//
// The pivot: instead of signalling across browsers, pair two
// RTCPeerConnections in the SAME window via direct SDP exchange (no
// network signalling channel at all). That still exercises:
//   * RTCPeerConnection ICE + DTLS+SCTP handshake (real, on loopback).
//   * RTCDataChannel message-oriented transport (real).
//   * The zenoh:host/webrtc WIT surface end-to-end (host-impl JS →
//     transpiled bundle → guest wasm → link.read/write).
//   * JSPI-suspending recv (via the JSPI-aware host-impl).
//
// What it doesn't exercise:
//   * A signalling server (out of scope for a transport-only demo).
//   * Cross-browser NAT traversal (would need TURN in real deployment).
//
// # Flow
//
//   1. Read ?token=<pair-token> query param. (No ?sig — one-browser.)
//   2. Set up TWO RTCPeerConnections locally, pcA + pcB.
//   3. Wire pcA.onicecandidate → pcB.addIceCandidate and vice versa.
//   4. pcA.createDataChannel('zenoh'); pcB waits for ondatachannel.
//   5. pcA.createOffer → pcA.setLocalDescription → pcB.setRemoteDescription.
//   6. pcB.createAnswer → pcB.setLocalDescription → pcA.setRemoteDescription.
//   7. Both channels open (ICE completes on loopback in ~10ms).
//   8. registerPreconnected(token+':A', dcA) and (token+':B', dcB).
//   9. Load transpiled guest bundle (dynamic import).
//  10. Two link handles: linkA = linkNetwork.connect(token+':A'),
//      linkB = linkNetwork.connect(token+':B'). Each wraps one side
//      of the RTCDataChannel.
//  11. linkA.write("hello-webrtc-<token>").
//  12. linkB.read() → verify payload matches.
//  13. linkB.write(bytes). Echo back.
//  14. linkA.read() → verify echo matches.
//  15. Close both links; POST /report ok.

import { registerPreconnected } from '../host-impl/webrtc.js';
// Dynamic import for the transpiled guest bundle — see design record
// §retro for why the top-level static import was moved to a dynamic
// one.
async function loadGuest() {
    const mod = await import('../js-out/link-webrtc.js');
    return mod.linkNetwork;
}

const logEl = document.getElementById('log');
const logLines = [];
function log(msg) {
    const stamp = new Date().toISOString().slice(11, 23);
    const line = `[${stamp}] ${msg}`;
    logLines.push(line);
    if (logEl) logEl.textContent = logLines.join('\n');
    console.log(line);
}

async function reportResult(status, detail) {
    try {
        await fetch('/report', {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ status, detail, log: logLines.join('\n') }),
        });
    } catch (e) {
        console.error('failed to POST /report:', e);
    }
}

const enc = new TextEncoder();
const dec = new TextDecoder();

// -------------------------------------------------------------------
// Pair two RTCPeerConnections in-process. Returns {dcA, dcB} once
// both data channels report readyState === 'open'.
// -------------------------------------------------------------------
async function pairLocal() {
    log('pair: creating pcA + pcB');
    const pcA = new RTCPeerConnection({ iceServers: [] });
    const pcB = new RTCPeerConnection({ iceServers: [] });

    // Log state transitions for both.
    for (const [name, pc] of [['pcA', pcA], ['pcB', pcB]]) {
        pc.addEventListener('iceconnectionstatechange', () => log(`pair: ${name}.iceConnectionState=${pc.iceConnectionState}`));
        pc.addEventListener('connectionstatechange', () => log(`pair: ${name}.connectionState=${pc.connectionState}`));
        pc.addEventListener('icegatheringstatechange', () => log(`pair: ${name}.iceGatheringState=${pc.iceGatheringState}`));
    }

    // ICE candidate crossover — pcA candidates go to pcB and vice
    // versa. In a real deployment this crosses the wire via a
    // signalling channel; here they cross via a synchronous JS call.
    pcA.addEventListener('icecandidate', (evt) => {
        if (evt.candidate) pcB.addIceCandidate(evt.candidate).catch((e) => log(`pair: pcB.addIceCandidate err: ${e}`));
    });
    pcB.addEventListener('icecandidate', (evt) => {
        if (evt.candidate) pcA.addIceCandidate(evt.candidate).catch((e) => log(`pair: pcA.addIceCandidate err: ${e}`));
    });

    // pcA creates the data channel; pcB waits for ondatachannel.
    const dcA = pcA.createDataChannel('zenoh', { ordered: true });
    log('pair: pcA created data channel');
    const dcBPromise = new Promise((resolve, reject) => {
        pcB.addEventListener('datachannel', (evt) => { resolve(evt.channel); }, { once: true });
        setTimeout(() => reject(new Error('timeout waiting for pcB ondatachannel')), 15000);
    });

    // SDP offer/answer exchange — no signalling channel, direct calls.
    const offer = await pcA.createOffer();
    await pcA.setLocalDescription(offer);
    log('pair: pcA setLocalDescription (offer)');
    await pcB.setRemoteDescription(pcA.localDescription);
    log('pair: pcB setRemoteDescription (offer)');
    const answer = await pcB.createAnswer();
    await pcB.setLocalDescription(answer);
    log('pair: pcB setLocalDescription (answer)');
    await pcA.setRemoteDescription(pcB.localDescription);
    log('pair: pcA setRemoteDescription (answer)');

    const dcB = await dcBPromise;
    log('pair: pcB got dcB via ondatachannel');

    // Await open on both channels.
    await Promise.all([
        new Promise((resolve, reject) => {
            if (dcA.readyState === 'open') { resolve(); return; }
            dcA.addEventListener('open', () => resolve(), { once: true });
            setTimeout(() => reject(new Error(`dcA did not open (state=${dcA.readyState})`)), 15000);
        }),
        new Promise((resolve, reject) => {
            if (dcB.readyState === 'open') { resolve(); return; }
            dcB.addEventListener('open', () => resolve(), { once: true });
            setTimeout(() => reject(new Error(`dcB did not open (state=${dcB.readyState})`)), 15000);
        }),
    ]);
    log(`pair: BOTH data channels OPEN (dcA=${dcA.readyState}, dcB=${dcB.readyState})`);

    return { dcA, dcB, pcA, pcB };
}

// -------------------------------------------------------------------
// Read `wanted` bytes from a JSPI-wrapped link.read. Under JSPI the
// guest suspends transparently, so no would-block retry is needed —
// just await each read.
// -------------------------------------------------------------------
async function readNBytes(link, wanted) {
    const chunks = [];
    let received = 0;
    const start = Date.now();
    const DEADLINE_MS = 10000;

    while (received < wanted) {
        if (Date.now() - start > DEADLINE_MS) {
            throw new Error(`read timeout after ${DEADLINE_MS}ms; got ${received}/${wanted} bytes`);
        }
        const chunk = await link.read(Math.max(wanted - received, 1));
        if (chunk.length === 0) { await new Promise((r) => setTimeout(r, 5)); continue; }
        chunks.push(chunk);
        received += chunk.length;
    }
    const out = new Uint8Array(received);
    let off = 0;
    for (const c of chunks) { out.set(c, off); off += c.length; }
    return out;
}

// -------------------------------------------------------------------
// Main
// -------------------------------------------------------------------
(async () => {
    try {
        const params = new URLSearchParams(location.search);
        const token = params.get('token') || `local-${Date.now().toString(36)}`;
        log(`token=${token}`);

        if (typeof WebAssembly.Suspending !== 'function') {
            log('WARN: WebAssembly.Suspending not present — JSPI likely disabled');
        } else {
            log('WebAssembly.Suspending present — JSPI enabled');
        }

        // (1) Pair two in-browser peers.
        const { dcA, dcB } = await pairLocal();

        // (2) Register both channels under separate token slots.
        const tokenA = `${token}:A`;
        const tokenB = `${token}:B`;
        registerPreconnected(tokenA, dcA);
        registerPreconnected(tokenB, dcB);
        log(`preconnect: registered ${tokenA} and ${tokenB}`);

        // (3) Load the transpiled guest bundle.
        log('guest: dynamic import of ../js-out/link-webrtc.js');
        const linkNetwork = await loadGuest();
        log('guest: bundle loaded');

        // (4) Two link handles — one per side of the RTCDataChannel.
        const linkA = await linkNetwork.connect(tokenA);
        const linkB = await linkNetwork.connect(tokenB);
        log('guest: linkA + linkB created');

        // (5) Probe metadata on linkA (linkB is symmetric).
        const meta = {
            mtu: await linkA.mtu(),
            local: await linkA.localAddress(),
            remote: await linkA.remoteAddress(),
            reliability: await linkA.reliability(),
            framing: await linkA.framing(),
        };
        log(`metadata: ${JSON.stringify(meta)}`);
        if (meta.mtu !== 65535) throw new Error(`unexpected mtu ${meta.mtu}`);
        if (meta.local !== 'webrtc://local') throw new Error(`unexpected local ${meta.local}`);
        if (meta.remote !== tokenA) throw new Error(`unexpected remote ${meta.remote}, want ${tokenA}`);
        if (meta.reliability !== 'reliable') throw new Error(`unexpected reliability ${meta.reliability}`);
        if (meta.framing !== 'preserved') throw new Error(`unexpected framing ${meta.framing}`);

        // (6) Round-trip: A writes → B reads → B writes back → A reads.
        const PAYLOAD_STR = `hello-webrtc-${token}`;
        const payload = enc.encode(PAYLOAD_STR);

        const wroteA = await linkA.write(payload);
        log(`linkA.write: ${wroteA} bytes`);
        if (wroteA !== payload.length) throw new Error(`linkA.write returned ${wroteA}`);

        const gotOnB = await readNBytes(linkB, payload.length);
        const gotOnBStr = dec.decode(gotOnB);
        log(`linkB.read: got ${gotOnB.length} bytes = ${JSON.stringify(gotOnBStr)}`);
        if (gotOnBStr !== PAYLOAD_STR) throw new Error(`B received wrong payload: ${JSON.stringify(gotOnBStr)}`);

        const wroteB = await linkB.write(gotOnB);
        log(`linkB.write (echo): ${wroteB} bytes`);

        const gotOnA = await readNBytes(linkA, payload.length);
        const gotOnAStr = dec.decode(gotOnA);
        log(`linkA.read (echo): got ${gotOnA.length} bytes = ${JSON.stringify(gotOnAStr)}`);
        if (gotOnAStr !== PAYLOAD_STR) throw new Error(`A received wrong echo: ${JSON.stringify(gotOnAStr)}`);

        // (7) Close both links. Best-effort — the enclosing pc drops
        // will tear the DC down anyway.
        try { await linkA.close(); log('linkA.close: OK'); } catch (e) { log(`linkA.close warn: ${e}`); }
        try { await linkB.close(); log('linkB.close: OK'); } catch (e) { log(`linkB.close warn: ${e}`); }

        await reportResult('ok', 'webrtc link roundtrip OK');
        document.title = 'webrtc link roundtrip OK';
        log('DONE');
    } catch (err) {
        const detail = err && err.stack ? err.stack : String(err);
        log(`FAIL: ${detail}`);
        document.title = `FAIL: ${err}`;
        await reportResult('fail', detail);
    }
})();
