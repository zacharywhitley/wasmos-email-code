// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 11 — cross-session e2e publisher process.
//
// Half of the two-Node reproducer that finally exercises real distributed
// pub/sub between wasm sessions on wasm — the failure mode M9 uncovered
// and M10's investigation traced (see
// `docs/milestone-10-net-zruntime-investigation.md`).
//
// This publisher process:
//   1. Opens a wasm session against zenohd (client mode).
//   2. Publishes ${TOTAL} samples on ${KEY_EXPR}, one every ${INTERVAL_MS}.
//   3. Closes the session and exits.
//
// The companion `m11-cross-session-sub.mjs` runs in a separate Node
// process against the same zenohd; if `session.put` on the publisher
// side actually reaches the subscriber process (rather than getting
// stranded in the wasm-side transmission pipeline the way pre-M11
// wasm sessions would leave it), the subscriber will receive samples
// and print `cross-session roundtrip OK: <N>/${TOTAL} samples received`.
//
// Prerequisites:
//   * Node.js 22.4+ (built-in global WebSocket + stable JSPI)
//   * A running zenohd with a ws/ locator (see scripts/m11-cross-session-e2e.sh)

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY_EXPR = process.env.M11_KEY_EXPR || 'demo/m11/echo';
const TOTAL = parseInt(process.env.M11_TOTAL || '25', 10);
const INTERVAL_MS = parseInt(process.env.M11_INTERVAL_MS || '200', 10);
const SETTLE_MS = parseInt(process.env.M11_PUB_SETTLE_MS || '500', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [pub] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const sess = await Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${WS_URL}`] },
        },
        {
            // M15: see the sub-side example for the pump rationale.
            pump: true,
        },
    );
    log('session opened');

    // Give the subscriber some head-room to declare its subscription
    // before we start publishing. The subscriber side sleeps a bit AFTER
    // subscribe returns for the same reason — we want the router to
    // have Session B's subscription route installed before Session A's
    // first sample flows through.
    await new Promise((r) => setTimeout(r, SETTLE_MS));

    log(`publishing ${TOTAL} samples on ${KEY_EXPR} @ ${INTERVAL_MS}ms interval`);
    for (let i = 0; i < TOTAL; i++) {
        const payload = `m11-sample-${i}`;
        await sess.put(KEY_EXPR, payload);
        if (i === 0 || i === TOTAL - 1 || (i + 1) % 5 === 0) {
            log(`  put #${i + 1}/${TOTAL}: "${payload}"`);
        }
        if (i < TOTAL - 1) {
            await new Promise((r) => setTimeout(r, INTERVAL_MS));
        }
    }
    log(`all ${TOTAL} puts issued`);

    // Give the last batch time to drain to the router before we close.
    // Without this, close's fire-and-forget drop can race the pipeline
    // flush and the final N samples never leave the wasm side.
    await new Promise((r) => setTimeout(r, SETTLE_MS));

    await sess.close();
    log('session closed');
    console.log('publisher OK');
}

try {
    await main();
    process.exit(0);
} catch (err) {
    console.error(`[pub] FAIL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
