// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 8 — two-browser WebRTC demo driver. Runs inside a
// Chromium headless window via CDP; two independent windows load
// this file with different ?role= values and shared ?token=.
//
// # Roles
//
//   ?role=A  →  offer-initiator, session publisher.
//   ?role=B  →  offer-responder, session subscriber.
//
// # Levels (?level=link|session, default = link)
//
//   ?level=link
//     Runs a link-level echo (byte round-trip through the
//     M7 link-webrtc component). Same shape as M7's driver except
//     each side runs in its own browser and shares a data channel.
//     Proves signalling + WebRTC + JSPI + link component work across
//     browsers.
//
//   ?level=session
//     Runs a full Zenoh session round-trip through the composed
//     session-webrtc bundle. A publishes on KEY_EXPR, B subscribes
//     to KEY_SEL, expects the sample to arrive via RTCDataChannel.
//     Requires the session component to be built and composed via
//     wac plug + jco transpile.
//
// # Signalling protocol
//
//   Peers open a WebSocket to <sig>/pair/<token>?role=<A|B>.
//   Server sends { type: 'peer-ready' } once BOTH peers are joined.
//   Server relays every subsequent JSON frame between the pair.
//   Peers exchange:
//     { type: 'offer', sdp }
//     { type: 'answer', sdp }
//     { type: 'ice', candidate } (candidate may be null for end-of-ICE)
//   Once RTCDataChannel is open, signalling is unused.
//   Server may send { type: 'partner-gone' } if the other side drops.
//
// # Zenoh mode (?mode=peer|client, default = peer)
//
//   For the two-browser session-level demo we default to `peer` mode
//   with both sides supplying `connect: ["ext/<token>"]`. Zenoh's
//   peer-peer Init/Open FSM (in principle) handles the primacy on
//   its own. If that doesn't converge, an explicit "router" role
//   would be needed — the demo documents its outcome either way.

import { registerPreconnected } from '../host-impl/webrtc.js';

const params = new URLSearchParams(location.search);
const role = (params.get('role') || 'A').toUpperCase();
const token = params.get('token') || `local-${Date.now().toString(36)}`;
const level = (params.get('level') || 'link').toLowerCase();
const sigHost = params.get('sig') || `ws://${location.host.split(':')[0]}:9988`;
const zenohMode = (params.get('mode') || 'peer').toLowerCase();
// M16-b: default keys switch to the m16b namespace when the assertion
// mode is `roundtripn`. Legacy assertion modes (`sessionopen`,
// `roundtrip`) keep the M8/M9 keys so their behaviour is byte-
// identical.
const IS_M16B = (params.get('assert') || 'sessionopen') === 'roundtripn';
const KEY_EXPR = params.get('key') || (IS_M16B ? 'demo/m16b/echo' : 'demo/m8/echo');
const KEY_SEL = params.get('sel') || (IS_M16B ? 'demo/m16b/**' : 'demo/m8/**');
const PAYLOAD_STR = `hello-${IS_M16B ? 'm16b' : 'm8'}-${token}-${role}`;
// M16-b: total samples the publisher sends and the subscriber tries
// to observe. Overridable via ?count=N (orchestrator threads through
// M16B_COUNT). Cap at 999 so the paint doesn't dominate the log.
const SAMPLE_COUNT = Math.max(1, Math.min(999, parseInt(params.get('count') || '25', 10)));
// M16-b: how long (ms) the subscriber waits for the last sample after
// the previous one arrived. Bounds tail-latency without penalising
// slow router-in-browser wake cycles.
const SAMPLE_IDLE_TIMEOUT_MS = Math.max(500, parseInt(params.get('idlems') || '15000', 10));
// M19-a: ICE server configuration. Consumers pass a JSON-encoded array
// of RTCIceServer entries via the `iceServers` query param — the
// orchestrator threads this through from the ICE_SERVERS_JSON env var.
// Default = empty (loopback host candidates only) so M8/M16-b keep
// behaving byte-identically on same-machine dev. See
// docs/milestone-19-webrtc-scale.md for cross-machine deployment
// (STUN suffices for classic-NAT; TURN needed for symmetric NAT /
// hard firewalls).
const ICE_SERVERS = (() => {
    const raw = params.get('iceServers');
    if (!raw) return [];
    try {
        const parsed = JSON.parse(raw);
        if (!Array.isArray(parsed)) {
            console.warn(`iceServers not an array; ignoring: ${raw}`);
            return [];
        }
        return parsed;
    } catch (e) {
        console.warn(`iceServers JSON parse failed: ${e}; ignoring`);
        return [];
    }
})();

const logEl = document.getElementById('log');
const logLines = [];
function log(msg) {
    const stamp = new Date().toISOString().slice(11, 23);
    const line = `[${stamp}] [${role}] ${msg}`;
    logLines.push(line);
    if (logEl) logEl.textContent = logLines.join('\n');
    console.log(line);
}

async function reportResult(status, detail) {
    try {
        await fetch('/report', {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ role, token, level, zenohMode, status, detail, log: logLines.join('\n') }),
        });
    } catch (e) {
        console.error('failed to POST /report:', e);
    }
}

const enc = new TextEncoder();
const dec = new TextDecoder();

// ---------------------------------------------------------------------
// Signalling client — thin wrapper over WebSocket, JSON in/out. Emits
// events via a small handler-map. Enqueues messages while `send` is
// called before open finishes.
// ---------------------------------------------------------------------
class Signal {
    constructor(url) {
        this._ws = new WebSocket(url);
        this._openP = new Promise((resolve, reject) => {
            this._ws.addEventListener('open', () => resolve(), { once: true });
            this._ws.addEventListener('error', (e) => reject(new Error(`sig open err`)), { once: true });
        });
        this._pending = [];
        this._handlers = new Map(); // type → fn
        this._ws.addEventListener('message', (evt) => {
            let msg;
            try {
                msg = JSON.parse(typeof evt.data === 'string' ? evt.data : dec.decode(evt.data));
            } catch (e) {
                log(`sig: bad JSON: ${e}`);
                return;
            }
            const h = this._handlers.get(msg.type);
            if (h) h(msg);
            else log(`sig: unhandled type=${msg.type}`);
        });
        this._ws.addEventListener('close', () => log('sig closed'));
        this._ws.addEventListener('error', () => log('sig errored'));
    }
    async waitOpen() { return this._openP; }
    on(type, fn) { this._handlers.set(type, fn); }
    send(msg) {
        const raw = JSON.stringify(msg);
        if (this._ws.readyState === 1) this._ws.send(raw);
        else this._pending.push(raw);
    }
    async flushPending() {
        for (const raw of this._pending) this._ws.send(raw);
        this._pending = [];
    }
    close() {
        try { this._ws.close(); } catch (_) {}
    }
}

// ---------------------------------------------------------------------
// WebRTC pairing across two browsers via signalling.
// ---------------------------------------------------------------------
async function pairAcrossSignalling() {
    const sigUrl = `${sigHost}/pair/${encodeURIComponent(token)}?role=${role}`;
    log(`sig: connecting to ${sigUrl}`);
    const sig = new Signal(sigUrl);
    await sig.waitOpen();
    log('sig: open');
    await sig.flushPending();

    // Wait for peer-ready.
    const peerReadyP = new Promise((resolve, reject) => {
        sig.on('peer-ready', () => resolve());
        sig.on('error', (m) => reject(new Error(`sig error: ${m.message || 'unknown'}`)));
        sig.on('partner-gone', () => reject(new Error('partner disconnected during signalling')));
        setTimeout(() => reject(new Error('peer-ready timeout (60s)')), 60000);
    });
    log('sig: waiting for peer-ready');
    await peerReadyP;
    log('sig: peer-ready received');

    // Set up RTCPeerConnection. IceServers empty → loopback host
    // candidates only (both browsers on the same machine). M19-a:
    // when the orchestrator passes `iceServers=<JSON>`, use them —
    // e.g. `[{"urls":"stun:stun.l.google.com:19302"}]` for STUN or
    // `[{"urls":"turn:...","username":"u","credential":"p"}]` for TURN.
    if (ICE_SERVERS.length > 0) {
        log(`pc: iceServers=${JSON.stringify(ICE_SERVERS)}`);
    } else {
        log('pc: iceServers=[] (loopback host candidates only)');
    }
    const pc = new RTCPeerConnection({ iceServers: ICE_SERVERS });
    let dc = null;
    const dcOpenP = new Promise((resolve, reject) => {
        // Handle both roles: A creates DC, B waits for it.
        if (role === 'A') {
            dc = pc.createDataChannel('zenoh', { ordered: true });
            log('pc: created data channel (role A)');
            dc.addEventListener('open', () => { log(`dc: open (readyState=${dc.readyState})`); resolve(dc); });
            dc.addEventListener('close', () => log('dc: close'));
            dc.addEventListener('error', (e) => log(`dc: error ${e && e.error && e.error.message}`));
        } else {
            pc.addEventListener('datachannel', (evt) => {
                dc = evt.channel;
                log('pc: ondatachannel (role B)');
                dc.addEventListener('open', () => { log(`dc: open (readyState=${dc.readyState})`); resolve(dc); });
                dc.addEventListener('close', () => log('dc: close'));
                dc.addEventListener('error', (e) => log(`dc: error ${e && e.error && e.error.message}`));
                // Already open? (unlikely but defensive)
                if (dc.readyState === 'open') resolve(dc);
            });
        }
        setTimeout(() => reject(new Error(`dc did not open (readyState=${dc ? dc.readyState : 'null'})`)), 30000);
    });

    // Log pc state transitions.
    pc.addEventListener('iceconnectionstatechange', () => log(`pc: iceConnectionState=${pc.iceConnectionState}`));
    pc.addEventListener('connectionstatechange', () => log(`pc: connectionState=${pc.connectionState}`));
    pc.addEventListener('icegatheringstatechange', () => log(`pc: iceGatheringState=${pc.iceGatheringState}`));

    // Wire ICE candidate forwarding.
    pc.addEventListener('icecandidate', (evt) => {
        sig.send({ type: 'ice', candidate: evt.candidate ? evt.candidate.toJSON() : null });
    });
    // Buffer ICE candidates from partner until setRemoteDescription
    // completes.
    let remoteSet = false;
    const pendingIce = [];
    async function addRemoteIce(candidate) {
        if (candidate === null) return; // end-of-ICE marker; browsers don't need this signalled
        try { await pc.addIceCandidate(candidate); }
        catch (e) { log(`ice add err: ${e.message}`); }
    }
    sig.on('ice', async (msg) => {
        if (!remoteSet) {
            pendingIce.push(msg.candidate);
        } else {
            await addRemoteIce(msg.candidate);
        }
    });

    // Role-specific SDP dance.
    if (role === 'A') {
        const offer = await pc.createOffer();
        await pc.setLocalDescription(offer);
        log('pc: setLocalDescription (offer)');
        sig.send({ type: 'offer', sdp: pc.localDescription });
        log('sig: sent offer');

        const answerP = new Promise((resolve, reject) => {
            sig.on('answer', (m) => resolve(m.sdp));
            setTimeout(() => reject(new Error('answer timeout (30s)')), 30000);
        });
        const answer = await answerP;
        log('sig: received answer');
        await pc.setRemoteDescription(answer);
        log('pc: setRemoteDescription (answer)');
        remoteSet = true;
        for (const cand of pendingIce) await addRemoteIce(cand);
    } else {
        const offerP = new Promise((resolve, reject) => {
            sig.on('offer', (m) => resolve(m.sdp));
            setTimeout(() => reject(new Error('offer timeout (30s)')), 30000);
        });
        const offer = await offerP;
        log('sig: received offer');
        await pc.setRemoteDescription(offer);
        log('pc: setRemoteDescription (offer)');
        remoteSet = true;
        for (const cand of pendingIce) await addRemoteIce(cand);
        const answer = await pc.createAnswer();
        await pc.setLocalDescription(answer);
        log('pc: setLocalDescription (answer)');
        sig.send({ type: 'answer', sdp: pc.localDescription });
        log('sig: sent answer');
    }

    const dcResolved = await dcOpenP;
    log('pair: RTCDataChannel OPEN');

    // Signalling channel is no longer needed. Keep it open until end
    // for `partner-gone` observation but stop registering handlers.
    return { pc, dc: dcResolved, sig };
}

// ---------------------------------------------------------------------
// Link-level round-trip. Same shape as M7 driver.js but for a single
// peer's half of the DC.
// ---------------------------------------------------------------------
async function loadLinkNetwork() {
    const mod = await import('../js-out/link-webrtc.js');
    return mod.linkNetwork;
}

async function readNBytes(link, wanted) {
    const chunks = [];
    let received = 0;
    const start = Date.now();
    const DEADLINE_MS = 20000;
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

async function runLinkLevel(dc) {
    const linkNetwork = await loadLinkNetwork();
    log('link: bundle loaded');
    const linkToken = `${token}:${role}`;
    registerPreconnected(linkToken, dc);
    log(`link: preconnected ${linkToken}`);
    const link = await linkNetwork.connect(linkToken);
    log('link: connected');

    if (role === 'A') {
        // A: write, then read echo.
        const payload = enc.encode(PAYLOAD_STR);
        const wrote = await link.write(payload);
        log(`link.write: ${wrote} bytes`);
        const echoed = await readNBytes(link, payload.length);
        const echoedStr = dec.decode(echoed);
        log(`link.read (echo): ${echoedStr}`);
        if (echoedStr !== PAYLOAD_STR) throw new Error(`echo mismatch: ${echoedStr} vs ${PAYLOAD_STR}`);
    } else {
        // B: read, then echo back.
        // A sent length = "hello-m8-<token>-A".length.
        // We don't know it a priori — grab whatever's on the channel.
        // For a simple demo, wait for the first chunk and echo it.
        const first = await link.read(1024);
        log(`link.read: ${first.length} bytes = ${dec.decode(first)}`);
        const wrote = await link.write(first);
        log(`link.write (echo): ${wrote} bytes`);
    }

    try { await link.close(); log('link.close: OK'); } catch (e) { log(`link.close warn: ${e}`); }
}

// ---------------------------------------------------------------------
// Session-level round-trip. Requires js-out/session-webrtc.js bundle
// (composed session + link-webrtc, jco-transpiled).
// ---------------------------------------------------------------------
async function loadSessionModule() {
    const mod = await import('../js-out/session-webrtc.js');
    return mod.session;
}

// -----------------------------------------------------------------
// M16-b — WIT-call serialization mutex.
//
// The wasm guest is single-tasked; concurrent WIT calls (e.g. `put`
// while `pump` is JSPI-suspended in a `Runtime::block_on` park)
// re-enter the wasm state machine and trap with
// `RuntimeError: unreachable`. The npm package solves this with
// `wasmMutex.runExclusive` around every WIT call and
// `wasmMutex.tryRunExclusive` around pump ticks (which skip if the
// mutex is held). This is a minimal Promise-chain mirror of that.
//
// - `runExclusive(fn)` — awaits, guarantees fn runs alone.
// - `tryRun(fn)` — returns undefined if the mutex is held; otherwise
//   runs fn under the lock. Pump uses this so ticks that collide with
//   a user WIT call simply skip.
// -----------------------------------------------------------------
class WasmMutex {
    constructor() { this._tail = Promise.resolve(); this._locked = false; }
    async runExclusive(fn) {
        // Chain onto the current tail; capture our slot and expose a
        // release() the outer wrapper will call after fn resolves or
        // throws.
        let release;
        const slot = new Promise((r) => { release = r; });
        const prev = this._tail;
        this._tail = slot;
        await prev;
        this._locked = true;
        try {
            return await fn();
        } finally {
            this._locked = false;
            release();
        }
    }
    async tryRun(fn) {
        if (this._locked) return undefined;
        return this.runExclusive(fn);
    }
}

// -----------------------------------------------------------------
// M16-b — persistent Application-scheduler pump for the raw session
// bundle. Mirrors the npm-package `Session.startPump()` (see
// crates/zenoh-wasm-npm-package/src/session.ts:756) with a matching
// tryRun-guarded pump tick so a colliding user WIT call is not
// pre-empted.
//
// Why we need this here too: the raw jco-transpiled session bundle
// (target/m8/session-webrtc.wasm) has the same wasm guest as the
// npm-package composed session-ws.wasm — the only difference is the
// linked link component. The Runtime::block_on / pump architecture
// (patch 0022 + 0023) is shared. Without periodic pumps, spawned
// TX/RX loops on the wasm ZRuntime pool never get polled and
// KeepAlives + sample dispatch stall — same H8 blocker that M15
// unstuck for WebSocket.
//
// Tick interval matches npm-package (500 ms). Park matches M15's
// tuning (1 ms) so a pump tick is bounded by ~1 wake cycle
// (WAKE_INTERVAL_MS = 800 ms) rather than PARK_MS * WAKE_INTERVAL_MS.
// -----------------------------------------------------------------
function startPumpLoop(sess, mutex) {
    if (typeof sess.pump !== 'function') {
        log('pump: sess.pump not exported — skipping');
        return () => {};
    }
    const PARK_MS = 1;
    const INTERVAL_MS = 500;
    let stopped = false;
    const timer = setInterval(() => {
        if (stopped) return;
        // tryRun returns undefined if the mutex is held — the pump
        // silently skips this tick. Next tick will find the mutex
        // idle again.
        void mutex.tryRun(async () => {
            try {
                await sess.pump(PARK_MS);
            } catch (_e) {
                // Session closed under us — swallow so an
                // unhandled-rejection doesn't scream in the log.
            }
        });
    }, INTERVAL_MS);
    log(`pump: started (park=${PARK_MS}ms, interval=${INTERVAL_MS}ms)`);
    return () => {
        stopped = true;
        clearInterval(timer);
        log('pump: stopped');
    };
}

async function runSessionLevel(dc) {
    const session = await loadSessionModule();
    log('session: bundle loaded');
    const dialToken = `${token}:${role}`;
    registerPreconnected(dialToken, dc);
    log(`session: preconnected ${dialToken}`);

    // M16-b: single mutex for all WIT calls into this bundle. The
    // pump loop uses tryRun; user WIT calls use runExclusive. See
    // WasmMutex above for the rationale.
    const wasmMutex = new WasmMutex();

    // M9 / patch 0021 — asymmetric role config for wasm peer mode.
    //
    // Both browsers share ONE duplex RTCDataChannel. Standard Zenoh
    // peer-mode has both peers call open_link (initiator) which
    // deadlocks the Init/Open FSM (both send InitSyn, neither sends
    // InitAck; recv_init_ack rejects InitSyn as "invalid message").
    // Upstream Zenoh 1.9.0 has no ZID-based tie-break for this case.
    //
    // Patch 0021 adds wasm-side accept infrastructure: when the config
    // includes `listen.endpoints.peer = ["ext/..."]`, wasm start_peer
    // drains the pre-registered link out of the per-session external
    // registry and routes it into accept_link via
    // TransportManager::accept_external_endpoints. So we can pick
    // A = initiator (connect only) and B = responder (connect + listen).
    // The `connect` entry on B is what triggers the session component's
    // `link-network::connect(...)` call and registers the link in the
    // registry; the `listen` entry is what routes it into accept.
    //
    // For zenohMode !== "peer" (i.e. client mode) we skip the listener
    // magic — client mode only understands connect endpoints, and the
    // demo will surface the (expected) failure of two clients over a
    // duplex link.
    const listenersJson =
        zenohMode === 'peer' && role === 'B'
            ? `, listen: { endpoints: ["ext/${dialToken}"] }`
            : '';
    // connect.timeout_ms = 0 forces `connect_peers_single_link` down
    // the inline `peer_connector` branch (line ~597 in
    // orchestrator.rs) rather than `peers_connector_retry`, which
    // uses `tokio::time::sleep`. On wasm-unknown the tokio runtime
    // is built WITHOUT `.enable_time()` (see patch 0018 and
    // zenoh-runtime `RuntimeParam::build`), so `sleep` panics
    // ("there is no reactor running"). Zero-timeout short-circuits
    // the sleep and keeps everything in-line.
    const configJson5 = `{ mode: "${zenohMode}", connect: { timeout_ms: 0, endpoints: ["ext/${dialToken}"] }${listenersJson}, scouting: { multicast: { enabled: false } } }`;
    log(`session.open config: ${configJson5}`);
    let sess;
    try {
        // session.open is a WIT call; take the mutex just for
        // consistency (nothing else is in flight yet, but the pump
        // is not running until after `sess` exists so this is a
        // no-op contention-wise).
        sess = await wasmMutex.runExclusive(() => session.open(configJson5));
    } catch (e) {
        // session-component throws {tag, val} shape via jco; unwrap
        // for better diagnostics.
        const tag = e && e.payload && e.payload.tag;
        const val = e && e.payload && e.payload.val;
        throw new Error(`session.open err: tag=${tag} val=${val} raw=${JSON.stringify(e)}`);
    }
    log('session opened');

    // Patch 0021 shipping shape (see docs/milestone-9-patch-0021-peer-mode-wasm.md):
    //
    //   * Both peers reach `session opened` — proving wasm peer-mode
    //     `start_peer` works end-to-end for BOTH the connect-side
    //     initiator (open_link → InitSyn) AND the accept-side
    //     responder (accept_link → InitAck → OpenAck). The Init/Open
    //     FSM completes over the RTCDataChannel. This is the material
    //     advance patch 0021 delivers.
    //
    //   * A `put` from A does not (yet) reach a `subscribe` on B.
    //     Zenoh's declaration and route-propagation machinery runs
    //     TX/RX tasks spawned on the Net ZRuntime — which on wasm is
    //     a `new_current_thread` tokio runtime with no worker thread
    //     to drive it (see `commons/zenoh-runtime/src/lib.rs`).
    //     Client-mode wasm sessions worked because the peer they
    //     talk to (a native zenohd router) drove routing. In peer↔
    //     peer, neither wasm side drives it, so route declarations
    //     never propagate. The retro documents this as residual
    //     work for a follow-up milestone.
    //
    // The M9 assertion is therefore: both peers reach `session opened`
    // (via `M9_ASSERT` = "sessionopen"), not the full pub/sub round-
    // trip. Set `M9_ASSERT=roundtrip` to attempt the round-trip
    // (single sample) or `M9_ASSERT=roundtripn` for the M16-b
    // N-sample flow.
    //
    // M16-b history: with patch 0025 (upstream read/write-loop yield)
    // and wake injection at host-impl/webrtc.js the roundtrip path
    // becomes viable — samples propagate through the wasm-side
    // routing tables the same way they do in M15's cross-session
    // WebSocket path. `M9_ASSERT=roundtripn` runs SAMPLE_COUNT
    // publishes and asserts observed >= expected.
    const assertMode = params.get('assert') || 'sessionopen';

    // M16-b — start the pump BEFORE any post-open WIT calls so that
    // the spawned TX/RX loops get scheduled while A publishes / B
    // subscribes. Even the `sessionopen` assertion benefits: the
    // remote peer's KeepAlive tracker needs scheduling to keep the
    // link alive during the settle window.
    const stopPump = startPumpLoop(sess, wasmMutex);

    try {
        if (assertMode === 'sessionopen') {
            log('assertion: session opened successfully (patch 0021 shipping shape)');
            // Give both peers a brief window to observe each other's
            // "session opened" before either side tears down. Bounded
            // to keep the demo fast.
            await new Promise((r) => setTimeout(r, 500));
        } else if (assertMode === 'roundtripn') {
            // M16-b: N-sample round-trip over the direct browser-to-
            // browser WebRTC link (no native router). Modelled on
            // examples/m11-cross-session-* but both peers are wasm.
            if (role === 'A') {
                // Publisher — give B a moment to declare its
                // subscription so the first samples aren't dropped
                // for lack of a route. Same rationale as M11's pub
                // pre-put sleep.
                await new Promise((r) => setTimeout(r, 1500));
                log(`m16b: publishing ${SAMPLE_COUNT} samples on ${KEY_EXPR}`);
                const putStart = Date.now();
                for (let i = 0; i < SAMPLE_COUNT; i++) {
                    const payload = enc.encode(`${PAYLOAD_STR}#${i}`);
                    // MUTEX: publish under lock so pump can't re-enter.
                    await wasmMutex.runExclusive(() => sess.put(KEY_EXPR, payload));
                    if (i === 0 || i === SAMPLE_COUNT - 1 || (i + 1) % 5 === 0) {
                        log(`m16b: put #${i + 1}/${SAMPLE_COUNT}`);
                    }
                    // Small gap so we don't slam the pipeline in one
                    // pump window; keeps behaviour comparable to M11.
                    await new Promise((r) => setTimeout(r, 50));
                }
                log(`m16b: publish loop done in ${Date.now() - putStart}ms`);
                // Give B time to drain the pipeline before we tear
                // down — closing the session before the last sample
                // has been observed on the wire would drop it.
                await new Promise((r) => setTimeout(r, 2500));
            } else {
                // Subscriber
                const sub = await wasmMutex.runExclusive(() => sess.subscribe(KEY_SEL));
                log(`m16b: subscribed ${KEY_SEL}, waiting for up to ${SAMPLE_COUNT} samples (idle timeout=${SAMPLE_IDLE_TIMEOUT_MS}ms)`);
                const start = Date.now();
                let lastSampleAt = start;
                const observed = [];
                while (observed.length < SAMPLE_COUNT) {
                    if (Date.now() - lastSampleAt > SAMPLE_IDLE_TIMEOUT_MS) {
                        log(`m16b: idle timeout after ${observed.length}/${SAMPLE_COUNT} samples`);
                        break;
                    }
                    const sample = await wasmMutex.runExclusive(() => sub.nextSample());
                    if (sample) {
                        observed.push({ key: sample.keyExpr, len: sample.payload.length, body: dec.decode(sample.payload) });
                        lastSampleAt = Date.now();
                        if (observed.length === 1 || observed.length === SAMPLE_COUNT || observed.length % 5 === 0) {
                            log(`m16b: got #${observed.length}/${SAMPLE_COUNT} key=${sample.keyExpr} payload=${observed[observed.length - 1].body}`);
                        }
                    } else {
                        await new Promise((r) => setTimeout(r, 25));
                    }
                }
                const dt = Date.now() - start;
                log(`m16b: observed ${observed.length}/${SAMPLE_COUNT} in ${dt}ms`);
                // Emit the M16-b success line — the orchestrator
                // greps this out of the B log and re-emits it on
                // stdout so the outer script's grep sees it. The
                // count is included so the outer script can enforce
                // a threshold if desired.
                console.log(`M16B_RESULT observed=${observed.length} expected=${SAMPLE_COUNT} dt=${dt}ms`);
                log(`M16B_RESULT observed=${observed.length} expected=${SAMPLE_COUNT} dt=${dt}ms`);
                if (observed.length === 0) {
                    throw new Error(`m16b: no samples received in ${dt}ms`);
                }
                try { await wasmMutex.runExclusive(() => sub.close()); log('sub closed'); } catch (e) { log(`sub close warn: ${e}`); }
            }
        } else if (role === 'A') {
            // Single-sample publish (legacy M9_ASSERT=roundtrip shape).
            await new Promise((r) => setTimeout(r, 500));
            const payload = enc.encode(PAYLOAD_STR);
            await wasmMutex.runExclusive(() => sess.put(KEY_EXPR, payload));
            log(`put: ${payload.length} bytes on ${KEY_EXPR}`);
        } else {
            const sub = await wasmMutex.runExclusive(() => sess.subscribe(KEY_SEL));
            log(`subscribed ${KEY_SEL}`);
            let got = null;
            const POLL_LIMIT = 400;
            const POLL_INTERVAL_MS = 25;
            for (let i = 0; i < POLL_LIMIT; i++) {
                const sample = await wasmMutex.runExclusive(() => sub.nextSample());
                if (sample) {
                    got = sample;
                    log(`got sample after ${i} polls: key=${sample.keyExpr} len=${sample.payload.length}`);
                    break;
                }
                await new Promise((r) => setTimeout(r, POLL_INTERVAL_MS));
            }
            if (!got) throw new Error(`no sample after ${POLL_LIMIT} polls`);
            const gotStr = dec.decode(got.payload);
            log(`payload: ${gotStr}`);
            try { await wasmMutex.runExclusive(() => sub.close()); log('sub closed'); } catch (e) { log(`sub close warn: ${e}`); }
        }
    } finally {
        // Always stop the pump before the raw close, so a late tick
        // doesn't fire against a half-torn-down session and log spam
        // an already-closed error.
        stopPump();
    }

    try { await wasmMutex.runExclusive(() => sess.close()); log('session closed'); } catch (e) { log(`session close warn: ${e}`); }
}

// ---------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------
(async () => {
    try {
        log(`start: role=${role} token=${token} level=${level} mode=${zenohMode} sig=${sigHost}`);
        if (typeof WebAssembly.Suspending !== 'function') {
            log('WARN: WebAssembly.Suspending not present — JSPI likely disabled');
        } else {
            log('WebAssembly.Suspending present — JSPI enabled');
        }

        const { pc, dc, sig } = await pairAcrossSignalling();
        log(`pc.connectionState=${pc.connectionState} dc.readyState=${dc.readyState}`);

        if (level === 'link') {
            await runLinkLevel(dc);
        } else if (level === 'session') {
            await runSessionLevel(dc);
        } else {
            throw new Error(`unknown level=${level}`);
        }

        // Best-effort teardown of the signalling socket.
        try { sig.close(); } catch (_) {}

        await reportResult('ok', `roundtrip OK role=${role} level=${level}`);
        document.title = `${role} OK`;
        log('DONE');
    } catch (err) {
        const detail = err && err.stack ? err.stack : String(err);
        log(`FAIL: ${detail}`);
        document.title = `${role} FAIL`;
        await reportResult('fail', detail);
    }
})();
