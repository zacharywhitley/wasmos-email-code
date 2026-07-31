// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 11 — cross-session e2e subscriber process.
//
// Companion to `m11-cross-session-pub.mjs`. Runs in a SEPARATE Node
// process against the same zenohd so that the pub and sub live in two
// distinct wasm sessions. On pre-M11 wasm this shape delivers ZERO
// samples end-to-end: the publisher's puts are enqueued into the
// wasm-side transmission pipeline, but the per-link `write_loop` task
// spawned onto `ZRuntime::TX` never gets polled (patch 0022 handovers
// but this pre-M11 build never actually drives Application from the
// WIT-export bodies). See
// `docs/milestone-10-net-zruntime-investigation.md` for the exact hop
// where the samples get stranded.
//
// Post-M11 (this build), the WIT-export bodies drive Application via
// `ZRuntime::Application.block_on(...)`, and every WIT call runs a
// bounded `yield_now()` loop that gives the per-link TX/RX loops a
// scheduler slot to drain the pipeline. That's the whole fix.
//
// This subscriber process:
//   1. Opens a wasm session against zenohd (client mode).
//   2. Declares a subscription on ${SEL}.
//   3. Polls for samples until it has received at least ${TARGET}, or
//      until ${TIMEOUT_MS} elapses since the LAST received sample.
//   4. Prints `cross-session roundtrip OK: <N>/${TOTAL} samples received`
//      on success, `cross-session roundtrip FAIL` otherwise.

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const SEL = process.env.M11_KEY_SEL || 'demo/m11/**';
const TOTAL = parseInt(process.env.M11_TOTAL || '25', 10);
const TARGET = parseInt(process.env.M11_TARGET || '20', 10);
const TIMEOUT_MS = parseInt(process.env.M11_SUB_TIMEOUT_MS || '10000', 10);
const POLL_INTERVAL_MS = parseInt(process.env.M11_SUB_POLL_MS || '25', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [sub] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const sess = await Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${WS_URL}`] },
        },
        {
            // M15: pump drives the wasm session's spawned read_loop /
            // write_loop tasks between WIT calls. Without it the JS
            // side never re-enters block_on, so the tasks are alive
            // but never polled — KeepAlives never fire, samples
            // never dispatch. Wake injection at
            // host-impl/websocket.js provides the extra scheduling
            // opportunities INSIDE each block_on cycle so the JSPI-
            // suspending recv can be unstuck.
            pump: true,
        },
    );
    log('session opened');

    const sub = await sess.subscribe(SEL);
    log(`subscribed to ${SEL}`);

    // Give the router a moment to install our subscription route so
    // the publisher's early samples aren't dropped for lack of a
    // route. The publisher side sleeps a bit BEFORE its first put
    // for the same reason.
    await new Promise((r) => setTimeout(r, 500));

    const received = [];
    const start = Date.now();
    let lastSampleAt = start;

    while (received.length < TARGET) {
        // Timeout is measured against the LAST received sample, not
        // wall-clock. That gives the publisher enough real time to
        // finish its 5-second publish window regardless of Node
        // startup latency.
        const idle = Date.now() - lastSampleAt;
        if (idle > TIMEOUT_MS) {
            log(`timeout: ${received.length} samples in ${Date.now() - start}ms, ${idle}ms since last`);
            break;
        }
        const sample = await sub.nextSample();
        if (sample) {
            const payload = payloadAsString(sample);
            received.push(payload);
            lastSampleAt = Date.now();
            if (received.length === 1
                || received.length === TARGET
                || received.length % 5 === 0) {
                log(`  got sample #${received.length}/${TOTAL}: key=${sample.keyExpr} payload="${payload}"`);
            }
        } else {
            await new Promise((r) => setTimeout(r, POLL_INTERVAL_MS));
        }
    }

    const dt = Date.now() - start;
    log(`received ${received.length}/${TOTAL} samples in ${dt}ms`);

    await sub.close();
    await sess.close();
    log('session closed');

    if (received.length >= TARGET) {
        console.log(`cross-session roundtrip OK: ${received.length}/${TOTAL} samples received`);
        return 0;
    }
    console.log(`cross-session roundtrip FAIL: only ${received.length}/${TOTAL} samples received`);
    return 1;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error(`[sub] FAIL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
