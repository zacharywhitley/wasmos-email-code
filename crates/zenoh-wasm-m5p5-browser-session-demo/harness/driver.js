// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 5 — browser-side driver for the full session
// round-trip. Runs inside Firefox headless (via geckodriver with JSPI
// enabled through moz:firefoxOptions.prefs — see orchestrator.mjs).
//
// Flow:
//   1. Read ?ws=<url> query param — the WS URL zenohd is listening on.
//   2. Preconnect a WebSocket, await onopen, register under URL.
//   3. Call session.open('{ mode: "client", connect: { endpoints: ["ext/<wsUrl>"] } }').
//      The session component's open body parses the endpoint, calls
//      link_network.connect(wsUrl), gets our preconnected socket back,
//      wraps it as a portable Link, registers it in the per-session
//      ExternalLinkRegistry, and drives the Zenoh Init/Open FSM. Each
//      read inside that FSM reaches all the way through the composed
//      wasm to our JSPI-suspending recv() in ../host-impl/websocket.js.
//   4. Call session.subscribe('demo/m5p5/**') to install a local
//      subscriber. Under client-mode Zenoh, local puts on matching
//      keys echo back into local subscriber channels synchronously,
//      so no server round-trip is required for the sample to land.
//   5. Call session.put('demo/m5p5/echo', payload).
//   6. Poll subscription.nextSample() up to N times with a small
//      yield between calls (setTimeout(0) so onmessage events land
//      between polls). Under JSPI the guest may itself have driven
//      progress inside the put's synchronous body, so the sample
//      often lands on the first poll.
//   7. Verify payload; call subscription.close() + session.close().
//   8. POST {status:'ok', ...} to /report and update the page title.
//
// Structural note: this driver is the Phase 5 analogue of the Phase
// 2b-ws driver at ../../zenoh-wasm-link-ws-browser-component/harness/
// driver.js. It differs in one important way: no would-block retry
// loop, because the JSPI transpile absorbs would-block into the
// wasm-suspend mechanism (see host-impl/websocket.js). If you find
// this driver hanging on a session call, the failure is either JSPI
// not enabled (Firefox pref missing) or the peer never sending back
// InitAck (zenohd not listening / transport_ws not enabled).

import { registerPreconnected } from '../host-impl/websocket.js';
import { session } from '../js-out/session-browser.js';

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
const KEY_EXPR = 'demo/m5p5/echo';
const KEY_SEL = 'demo/m5p5/**';
const PAYLOAD_STR = 'hello-m5p5-browser';

(async () => {
    try {
        const params = new URLSearchParams(location.search);
        const wsUrl = params.get('ws');
        if (!wsUrl) throw new Error('missing ?ws=<url> query parameter');
        log(`ws url: ${wsUrl}`);

        // Sanity: JSPI must be present. Absence is not fatal here (the
        // guest may still work if none of its imports actually need to
        // suspend), but the friendlier failure mode is to say so up-front.
        if (typeof WebAssembly.Suspending !== 'function') {
            log('WARN: WebAssembly.Suspending not present — JSPI likely disabled');
        } else {
            log('WebAssembly.Suspending present — JSPI enabled');
        }

        // (1) Preconnect the WebSocket. The session component's link
        // factory will look up this exact URL string.
        const ws = new WebSocket(wsUrl);
        ws.binaryType = 'arraybuffer';
        await new Promise((resolve, reject) => {
            ws.addEventListener('open', () => resolve(), { once: true });
            ws.addEventListener('error', (e) => reject(new Error(`WS open failed: ${e.type}`)), { once: true });
        });
        log('preconnect: WebSocket opened');
        registerPreconnected(wsUrl, ws);
        log('preconnect: registered under URL');

        // (2) Open the session. JSON5 config with a client-mode
        // ext/… endpoint that maps to our preconnected WS via
        // link-network.connect inside the session component.
        // JSPI note: every guest export we marked --async-exports in
        // the jco transpile now returns a Promise from JS's POV,
        // because jco wraps it with WebAssembly.promising. Each such
        // call MUST be awaited — a bare `sess.put(...)` returns a
        // Promise-that-is-in-progress, and any subsequent guest call
        // that touches the same session state races the still-running
        // promising call.
        const configJson5 = `{ mode: "client", connect: { endpoints: ["ext/${wsUrl}"] } }`;
        log(`session.open config: ${configJson5}`);
        const sess = await session.open(configJson5);
        log('session opened');

        // (3) Subscribe BEFORE put so the sample is definitely
        // observed (upstream Zenoh's local echo depends on the
        // subscriber being declared at put time).
        const sub = await sess.subscribe(KEY_SEL);
        log(`subscribed to ${KEY_SEL}`);

        // (4) Publish.
        const payload = enc.encode(PAYLOAD_STR);
        await sess.put(KEY_EXPR, payload);
        log(`put ${payload.length} bytes on ${KEY_EXPR}`);

        // (5) Poll for the sample. Give the browser event loop a
        // chance between polls so any residual JSPI-suspended tasks
        // can make progress. Client-mode local-echo usually lands on
        // the first poll.
        let got = null;
        const POLL_LIMIT = 200;
        const POLL_INTERVAL_MS = 25;
        for (let i = 0; i < POLL_LIMIT; i++) {
            const sample = await sub.nextSample();
            if (sample) {
                log(`got sample after ${i} polls: key=${sample.keyExpr} payload_len=${sample.payload.length}`);
                got = sample;
                break;
            }
            await new Promise((r) => setTimeout(r, POLL_INTERVAL_MS));
        }
        if (!got) throw new Error(`no sample after ${POLL_LIMIT} polls`);
        const echoedStr = dec.decode(got.payload);
        if (echoedStr !== PAYLOAD_STR) {
            throw new Error(`payload mismatch: expected ${JSON.stringify(PAYLOAD_STR)}, got ${JSON.stringify(echoedStr)}`);
        }
        log('payload matches');

        // (6) Teardown. Subscription close is best-effort — the
        // session close cascades and would tear it down anyway; we
        // call it explicitly to exercise the WIT close path.
        await sub.close();
        log('subscription closed');

        // session.close intentionally returns before the peer's close
        // ack arrives (fire-and-forget Drop path per patch 0012 —
        // Phase 4 landing doc §6 "close-via-Drop"). Whether the
        // spawned drop task ticks before jco tears the module down is
        // Phase 4 forewarning (b): the report below notes what
        // actually happened.
        await sess.close();
        log('session closed');

        await reportResult('ok', 'session roundtrip OK');
        document.title = 'session roundtrip OK';
        log('DONE — session roundtrip OK');
    } catch (err) {
        const detail = err && err.stack ? err.stack : String(err);
        log(`FAIL: ${detail}`);
        document.title = `FAIL: ${err}`;
        await reportResult('fail', detail);
    }
})();
