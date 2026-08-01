// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — `strictConcurrency: 'consumer'` demonstration.
//
// Verifies the three modes of strict-concurrency:
//   * false (off)      — every consumer call queues; no throws.
//   * 'consumer'       — accidental consumer-vs-consumer contention
//                        throws immediately; consumer-vs-pump
//                        collisions pass silently (recommended).
//   * 'all' (or true)  — every contested acquire throws, INCLUDING
//                        consumer-vs-pump collisions (pre-M19).
//
// The pump is always-on for `mode: 'client'` — so an 'all'-mode
// consumer will occasionally see spurious throws even if the consumer
// code has no accidental parallelism. 'consumer' mode is the
// intended everyday default for strict-mode users.
//
// Success line: `strict-consumer-example OK: <details>`

import { Session, ZenohSessionError } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M19_STRICT_KEY || 'demo/m19/strict';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

// Trigger a consumer-vs-consumer collision by firing two puts without
// awaiting the first. Under strictConcurrency the second call throws
// synchronously (or the awaited call throws) with tag 'other'.
async function twoConcurrentPuts(sess) {
    const p1 = sess.put(KEY, 'a');
    let strictThrown = false;
    try {
        const p2 = sess.put(KEY, 'b');
        await Promise.all([p1, p2]);
    } catch (e) {
        if (e instanceof ZenohSessionError && e.message.includes('strict-concurrency')) {
            strictThrown = true;
        } else {
            throw e;
        }
    }
    // Drain any residual promise that may already have resolved
    try { await p1; } catch { /* strict throw already surfaced */ }
    return strictThrown;
}

async function testMode(mode) {
    log(`--- testing strictConcurrency: ${JSON.stringify(mode)} ---`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    }, {
        strictConcurrency: mode,
    });
    log(`  session opened, isStrictConcurrency=${sess.isStrictConcurrency} level=${sess.strictConcurrencyLevel}`);

    // Do a couple of quiet puts first to warm up.
    await sess.put(KEY, 'warmup-1');
    await sess.put(KEY, 'warmup-2');

    // Now attempt a consumer-vs-consumer collision.
    const consumerCollisionThrew = await twoConcurrentPuts(sess);
    log(`  consumer-vs-consumer collision: threw=${consumerCollisionThrew}`);

    await sess.close();
    return { mode, consumerCollisionThrew };
}

async function main() {
    const results = [];
    // Off mode — should NOT throw on collision.
    results.push(await testMode(false));
    // Consumer mode — SHOULD throw on collision.
    results.push(await testMode('consumer'));
    // All mode — SHOULD throw on collision.
    results.push(await testMode('all'));

    // Verify expected outcomes.
    const off = results.find((r) => r.mode === false);
    const consumer = results.find((r) => r.mode === 'consumer');
    const all = results.find((r) => r.mode === 'all');

    let failures = 0;
    if (off.consumerCollisionThrew) {
        log(`FAIL: off mode threw on consumer collision`);
        failures++;
    }
    if (!consumer.consumerCollisionThrew) {
        log(`FAIL: consumer mode did NOT throw on consumer collision`);
        failures++;
    }
    if (!all.consumerCollisionThrew) {
        log(`FAIL: all mode did NOT throw on consumer collision`);
        failures++;
    }

    if (failures > 0) {
        console.log(`strict-consumer-example FAIL: ${failures} assertion(s) failed`);
        return 1;
    }
    console.log(`strict-consumer-example OK: off=quiet consumer=throws all=throws`);
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error('strict-consumer-example FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
