// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2b-ws — browser-side driver for the round-trip
// test. Runs inside Firefox headless via geckodriver; reads the WS
// echo server URL from ?ws=..., preconnects a WebSocket to it,
// registers it, then drives the transpiled guest component through
// connect → write → read → close and POSTs the result to /report so
// the outer bash script can exit deterministically.
//
// Structural note: this file deliberately avoids top-level await
// beyond the outer IIFE so the module executes fully in one event-
// loop tick — the harness page has no dependency graph to resolve,
// only side effects to run.

import { registerPreconnected } from '../host-impl/websocket.js';
import { linkNetwork } from '../js-out/link-ws-browser.js';

const logEl = document.getElementById('log');
const logLines = [];
function log(msg) {
    // Prepend a millisecond timestamp for later cross-referencing
    // with the echo server's log if debugging.
    const stamp = new Date().toISOString().slice(11, 23);
    const line = `[${stamp}] ${msg}`;
    logLines.push(line);
    logEl.textContent = logLines.join('\n');
    console.log(line);
}

async function reportResult(status, detail) {
    // POST the outcome back to the harness HTTP server. The bash
    // script waits for this call before exiting, so if this fetch
    // fails the script times out and reports FAIL itself.
    try {
        await fetch('/report', {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ status, detail, log: logLines.join('\n') }),
        });
    } catch (e) {
        // Nothing we can do — the outer timeout will catch it.
        console.error('failed to POST /report:', e);
    }
}

// Encode/decode helpers. TextEncoder returns Uint8Array — the exact
// shape our WIT `list<u8>` marshals through.
const enc = new TextEncoder();
const dec = new TextDecoder();

// Read all bytes we expect (payload.length) from the guest, retrying
// on the guest's "would-block" sentinel. Between retries we yield to
// the browser event loop with setTimeout so onmessage callbacks (which
// enqueue into the JS-side inbound buffer) get a chance to fire — the
// core of the shape-(b) sync-in-async bridge described in the host
// WIT doc-comment.
async function readNBytes(link, wanted) {
    const chunks = [];
    let received = 0;
    const start = Date.now();
    const DEADLINE_MS = 5000;

    while (received < wanted) {
        if (Date.now() - start > DEADLINE_MS) {
            throw new Error(
                `read timeout after ${DEADLINE_MS}ms; got ${received}/${wanted} bytes`,
            );
        }
        try {
            const chunk = link.read(Math.max(wanted - received, 1));
            if (chunk.length === 0) {
                // Defensive — shouldn't happen with our impl, but if
                // it does, yield anyway so we don't spin.
                await new Promise((r) => setTimeout(r, 5));
                continue;
            }
            chunks.push(chunk);
            received += chunk.length;
        } catch (e) {
            // Guest surfaces "no data available" as
            // LinkError::Other("would-block") — see lib.rs::read
            // slow-path comment. jco wraps guest-returned err variants
            // in a `ComponentError` and exposes the raw variant on
            // `e.payload` (see js-out/link-ws-browser.js `ComponentError`
            // class). The shape is `{ tag: 'other', val: 'would-block' }`.
            const p = e && e.payload;
            if (p && p.tag === 'other' && typeof p.val === 'string' && p.val.includes('would-block')) {
                await new Promise((r) => setTimeout(r, 5));
                continue;
            }
            // Anything else is real — re-throw for the outer catch.
            throw e;
        }
    }
    // Concat into a single Uint8Array.
    const out = new Uint8Array(received);
    let off = 0;
    for (const c of chunks) {
        out.set(c, off);
        off += c.length;
    }
    return out;
}

(async () => {
    try {
        // Pull the WS URL from the query string so the outer bash
        // script can inject the ephemeral echo-server port.
        const params = new URLSearchParams(location.search);
        const wsUrl = params.get('ws');
        if (!wsUrl) {
            throw new Error('missing ?ws=<url> query parameter');
        }
        log(`ws url: ${wsUrl}`);

        // Step 1: preconnect. See preconnect-by-URL contract in
        // wit/deps/host/websocket.wit — Socket::connect(url) does NOT
        // initiate a handshake, it just looks up an already-open
        // socket from a URL registry.
        const ws = new WebSocket(wsUrl);
        ws.binaryType = 'arraybuffer';
        await new Promise((resolve, reject) => {
            ws.addEventListener('open', () => resolve(), { once: true });
            ws.addEventListener('error', (e) => reject(new Error(`WS open failed: ${e.type}`)), {
                once: true,
            });
        });
        log('preconnect: WebSocket opened');
        registerPreconnected(wsUrl, ws);
        log('preconnect: registered under URL');

        // Step 2: instantiate the guest. jco's transpiled module
        // already resolved zenoh:host/websocket → our host-impl via
        // the --map flag, and evaluated the WASM at import time.
        log('guest: linkNetwork.connect(url)');
        const link = linkNetwork.connect(wsUrl);

        // Step 3: probe metadata. These are cheap sync calls; they
        // don't touch the WebSocket at all — the guest returns
        // hardcoded advertisements from its impl.
        const meta = {
            mtu: link.mtu(),
            local: link.localAddress(),
            remote: link.remoteAddress(),
            reliability: link.reliability(),
            framing: link.framing(),
        };
        log(`metadata: ${JSON.stringify(meta)}`);

        // Sanity assertions on the metadata (matches the doc-comment
        // contract on WsBrowserLinkResource).
        if (meta.mtu !== 65535) throw new Error(`unexpected mtu ${meta.mtu}, want u16::MAX`);
        if (meta.local !== 'ws-browser://local') throw new Error(`unexpected local ${meta.local}`);
        if (meta.remote !== wsUrl) throw new Error(`unexpected remote ${meta.remote}, want ${wsUrl}`);
        if (meta.reliability !== 'reliable') throw new Error(`unexpected reliability ${meta.reliability}`);
        if (meta.framing !== 'preserved') throw new Error(`unexpected framing ${meta.framing}`);

        // Step 4: round-trip a payload. Write then read echo.
        const payload = enc.encode('hello-ws-browser');
        const wrote = link.write(payload);
        log(`write: sent ${wrote} bytes`);
        if (wrote !== payload.length) {
            throw new Error(`write returned ${wrote}, want ${payload.length}`);
        }

        const echoed = await readNBytes(link, payload.length);
        const echoedStr = dec.decode(echoed);
        log(`read: got ${echoed.length} bytes = ${JSON.stringify(echoedStr)}`);

        if (echoedStr !== 'hello-ws-browser') {
            throw new Error(`round-trip mismatch: got ${JSON.stringify(echoedStr)}`);
        }

        // Step 5: close. Explicit close returns immediately once the
        // JS-side WebSocket.close(1000) has been invoked; the peer's
        // close ack arrives asynchronously (visible in the echo
        // server's log).
        link.close();
        log('close: OK');

        // Report success.
        await reportResult('ok', 'ws-browser link roundtrip OK');
        // Also mutate the title so a human loading the page sees the
        // outcome at a glance.
        document.title = 'ws-browser link roundtrip OK';
        log('DONE');
    } catch (err) {
        const detail = err && err.stack ? err.stack : String(err);
        log(`FAIL: ${detail}`);
        document.title = `FAIL: ${err}`;
        await reportResult('fail', detail);
    }
})();
