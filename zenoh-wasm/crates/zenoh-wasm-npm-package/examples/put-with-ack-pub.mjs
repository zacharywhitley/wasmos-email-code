// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 18 — `session.putWithAck()` publisher process.
//
// Companion to put-with-ack-sub.mjs. Two Node processes are required
// (running two Sessions in one process nests upstream's
// Runtime::block_on and panics — see replay-on-reconnect for the
// same constraint).
//
// Publisher publishes samples on `demo/m18/ack-data` and confirms
// delivery via a `get` against the subscriber's cooperating
// queryable on `sys/put-ack/subscriber-1`.
//
// Semantics reminder: `putWithAck` publishes THEN issues a
// `get` — the ack proves a cooperating peer is alive, NOT that
// the specific published sample was delivered. Real "which sample
// did you get" semantics require the caller to include a correlation
// ID in the payload and have the peer echo it in the reply. See
// docs/milestone-18-wrapper-polish.md §"Item 3" for the shape.
//
// Success line: `put-with-ack-pub OK: acked=<N>/<TOTAL> avgLatencyMs=<L>`

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const DATA_KEY = process.env.M18_DATA_KEY || 'demo/m18/ack-data';
const ACK_KEY = process.env.M18_ACK_KEY || 'sys/put-ack/subscriber-1';
const TOTAL = parseInt(process.env.M18_TOTAL || '5', 10);
const TIMEOUT_MS = parseInt(process.env.M18_TIMEOUT_MS || '5000', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [pub] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    log('session opened');

    // Give the subscriber's queryable a moment to register on the
    // router.
    await new Promise((r) => setTimeout(r, 800));

    let acked = 0;
    let totalLatency = 0;
    let failed = 0;
    for (let i = 0; i < TOTAL; i++) {
        const start = Date.now();
        try {
            const r = await sess.putWithAck(DATA_KEY, `msg-${i}`, {
                peerKey: ACK_KEY,
                timeoutMs: TIMEOUT_MS,
            });
            const latency = Date.now() - start;
            totalLatency += latency;
            if (r.ackObserved) {
                acked++;
                log(`  put #${i + 1}/${TOTAL}: acked in ${latency}ms`);
            }
        } catch (e) {
            failed++;
            log(`  put #${i + 1}: FAIL ${e.tag ?? 'unknown'} — ${e.message ?? e}`);
        }
        // Small inter-put pause.
        await new Promise((r) => setTimeout(r, 100));
    }

    await sess.close();
    log('session closed');

    if (acked === 0) {
        console.log(`put-with-ack-pub FAIL: no acks observed (${failed} failures)`);
        return 1;
    }
    const avgLatencyMs = (totalLatency / acked).toFixed(1);
    console.log(`put-with-ack-pub OK: acked=${acked}/${TOTAL} failed=${failed} avgLatencyMs=${avgLatencyMs}`);
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error('put-with-ack-pub FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
