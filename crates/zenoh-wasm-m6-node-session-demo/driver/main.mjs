// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 6 — Node.js host driver for the full session round-trip.
//
// Runs the same composed session-component + ws-browser link component
// artifact that Milestone 5 Phase 5 drove from Firefox headless. The
// only differences from the browser story:
//
//   * No HTML, no HTTP server, no geckodriver, no WebDriver. Node loads
//     the jco-transpiled ES module directly.
//   * WebSocket is Node 22.4+'s built-in global WebSocket (undici-
//     backed). Its API surface matches the WHATWG spec that browser
//     WebSocket implements, so the JSPI-aware host-impl at
//     ../host-impl/websocket.js works BYTE-IDENTICAL — that file is a
//     symlink into the Phase 5 crate. See docs/milestone-6-node-session.md
//     §"Same host-impl across browser and Node" for the verification.
//   * JSPI: Node 22+ ships stable JSPI in V8. If WebAssembly.Suspending
//     is not present at module scope (older Node, or JSPI feature-
//     flagged off), scripts/m6-node-session-e2e.sh reruns Node with
//     --experimental-wasm-jspi. Either way, by the time driver/main.mjs
//     imports the transpiled bundle, WebAssembly.Suspending must be a
//     constructor.
//
// Flow (analogous to Phase 5 harness/driver.js):
//   1. Read ws URL from ZENOH_WS_URL env (default ws://127.0.0.1:7449/).
//   2. Preconnect a WebSocket, await open, register under the URL.
//   3. session.open with a client-mode ext/<wsUrl> endpoint.
//   4. session.subscribe('demo/m6/**').
//   5. session.put('demo/m6/echo', payload).
//   6. Poll subscription.nextSample() until the local-echoed sample
//      lands (client-mode Zenoh does the local echo synchronously; one
//      poll is usually enough).
//   7. Verify payload; close subscription; close session.
//   8. Print "session roundtrip OK" and exit 0.
//
// Structural notes:
//   * Top-level await is fine here — we set "type": "module" in
//     package.json and Node ≥ 22 supports TLA at ESM top level.
//   * The transpiled bundle location is ../js-out/session-node.js —
//     matches the --name flag we pass to jco in the reproducer.
//   * The jco --async-exports set marks every session/subscription
//     method as a `promising` boundary, so each call returns a
//     Promise<T>. Awaiting is mandatory; a bare sess.put() returns a
//     Promise that's still resolving when the next call races it.

import { registerPreconnected } from '../host-impl/websocket.js';
import { session } from '../js-out/session-node.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7449/';
const KEY_EXPR = 'demo/m6/echo';
const KEY_SEL = 'demo/m6/**';
const PAYLOAD_STR = 'hello-m6-node';
const POLL_LIMIT = 200;
const POLL_INTERVAL_MS = 25;

const enc = new TextEncoder();
const dec = new TextDecoder();

const stamp = () => new Date().toISOString().slice(11, 23);
const log = (msg) => console.log(`[${stamp()}] ${msg}`);

async function main() {
    log(`node: ${process.version}`);
    log(`ws url: ${WS_URL}`);

    // Sanity-check JSPI. This is the operator-friendly canary if the
    // Node build or flag setup does not have JSPI: the transpiled
    // bundle would otherwise fail at import time with a
    // `WebAssembly.Suspending is not a constructor` TypeError.
    if (typeof WebAssembly.Suspending !== 'function') {
        throw new Error('WebAssembly.Suspending is not a function — JSPI required. '
            + 'On Node <22.4, rerun with --experimental-wasm-jspi.');
    }
    log('WebAssembly.Suspending present — JSPI enabled');
    if (typeof WebSocket !== 'function') {
        throw new Error('global WebSocket not available — this driver targets Node ≥ 22.4');
    }

    // (1) Preconnect. The session component's link factory looks up
    // this exact URL string via link-network.connect during open.
    const ws = new WebSocket(WS_URL);
    ws.binaryType = 'arraybuffer';
    await new Promise((resolve, reject) => {
        ws.addEventListener('open', () => resolve(), { once: true });
        ws.addEventListener('error', (e) => {
            const detail = (e && (e.message || e.type)) || 'unknown';
            reject(new Error(`WS open failed: ${detail}`));
        }, { once: true });
    });
    log('preconnect: WebSocket opened');
    registerPreconnected(WS_URL, ws);
    log('preconnect: registered under URL');

    // (2) Open the session. JSON5 config with a client-mode
    // ext/<wsUrl> endpoint that the session component will resolve
    // through the imported link-network.connect (satisfied by the
    // ws-browser link component in the composition, which in turn
    // calls Socket.connect(url) on our host-impl).
    const configJson5 = `{ mode: "client", connect: { endpoints: ["ext/${WS_URL}"] } }`;
    log(`session.open config: ${configJson5}`);
    const sess = await session.open(configJson5);
    log('session opened');

    // (3) Subscribe BEFORE put so the local-echo path definitely
    // observes the sample.
    const sub = await sess.subscribe(KEY_SEL);
    log(`subscribed to ${KEY_SEL}`);

    // (4) Publish.
    const payload = enc.encode(PAYLOAD_STR);
    await sess.put(KEY_EXPR, payload);
    log(`put ${payload.length} bytes on ${KEY_EXPR}`);

    // (5) Poll for the sample. Yield to the event loop between polls
    // so any JSPI-suspended tasks and the incoming WS onmessage
    // callbacks can make progress. Client-mode local-echo usually
    // lands on the first poll.
    let got = null;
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

    // (6) Teardown. Subscription close is best-effort — the session
    // close cascades. Explicit calls exercise the WIT close paths.
    await sub.close();
    log('subscription closed');
    await sess.close();
    log('session closed');
}

try {
    await main();
    console.log('session roundtrip OK');
    process.exit(0);
} catch (err) {
    const detail = err && err.stack ? err.stack : String(err);
    console.error(`[${stamp()}] FAIL: ${detail}`);
    process.exit(1);
}
