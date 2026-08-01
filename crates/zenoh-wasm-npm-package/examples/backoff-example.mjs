// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 18 — `session.putBackoff()` demonstration.
//
// Runs a stand-alone publisher against a local zenohd. First shows a
// baseline `put` loop; then switches to `putBackoff` and demonstrates
// that transient errors (e.g. deliberately toggling the WebSocket
// closed underneath the session, or router restarts) don't kill the
// publisher.
//
// The wrapper's `putBackoff`:
//   1. Snapshots putStats() before + after each attempt.
//   2. Treats a rejected put OR a stalled totalPuts counter as
//      backpressure.
//   3. Retries with exponential backoff (100ms → 5000ms cap) up to
//      `maxAttempts` (default 5).
//
// Design limitation: upstream Zenoh 1.9.0 does NOT surface
// router-side congestion drop to `Session::put`, so `putBackoff`
// cannot rate-limit against real congestion — it can only survive
// ABI-level transport errors. See
// docs/milestone-17bc-backpressure-batch.md §"What upstream Zenoh
// 1.9.0 exposes" for the depth on that limitation.
//
// Success line: `backoff-example OK: sent=<N> avgAttempts=<A>`

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M18_KEY || 'demo/m18/backoff';
const COUNT = parseInt(process.env.M18_COUNT || '20', 10);
const MAX_ATTEMPTS = parseInt(process.env.M18_MAX_ATTEMPTS || '3', 10);
const INITIAL_BACKOFF_MS = parseInt(process.env.M18_INITIAL_BACKOFF_MS || '100', 10);
const MAX_BACKOFF_MS = parseInt(process.env.M18_MAX_BACKOFF_MS || '5000', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const sess = await Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${WS_URL}`] },
        },
        {
            // Reconnect enabled so a router hiccup mid-run doesn't
            // kill the session — putBackoff will retry through the
            // brief `disconnected` state.
            reconnect: {
                enabled: true,
                maxRetries: 30,
                backoffMs: 500,
                maxBackoffMs: 5000,
            },
        },
    );
    log('session opened');

    let sent = 0;
    let totalAttempts = 0;
    let maxAttemptsObserved = 0;
    let failed = 0;
    for (let i = 0; i < COUNT; i++) {
        let attemptsThisPut = 0;
        try {
            await sess.putBackoff(KEY, `msg-${i}`, {
                maxAttempts: MAX_ATTEMPTS,
                initialBackoffMs: INITIAL_BACKOFF_MS,
                maxBackoffMs: MAX_BACKOFF_MS,
                onAttempt: (info) => {
                    attemptsThisPut = info.attempt;
                    if (info.attempt > 1) {
                        log(`  put ${i}: attempt ${info.attempt} after ${info.backoffMs}ms backoff (last err=${info.lastError?.message ?? info.lastError ?? 'none'})`);
                    }
                },
            });
            sent++;
            totalAttempts += attemptsThisPut;
            if (attemptsThisPut > maxAttemptsObserved) {
                maxAttemptsObserved = attemptsThisPut;
            }
        } catch (e) {
            failed++;
            log(`  put ${i}: FINAL FAIL after ${attemptsThisPut} attempts: ${e.message ?? e}`);
        }
        // Small inter-put pause so the demo isn't a tight loop.
        await new Promise((r) => setTimeout(r, 50));
    }

    const stats = await sess.putStats();
    log(`SUMMARY: sent=${sent} failed=${failed} totalAttempts=${totalAttempts} maxAttempts=${maxAttemptsObserved}`);
    log(`  putStats: totalPuts=${stats.totalPuts} putErrors=${stats.putErrors} lastPutTs=${stats.lastPutTimestampNs ?? 'none'}`);

    await sess.close();
    log('session closed');

    const avgAttempts = sent > 0 ? (totalAttempts / sent).toFixed(2) : '0';
    if (failed > 0) {
        console.log(`backoff-example FAIL: ${failed}/${COUNT} puts failed after ${MAX_ATTEMPTS} attempts each`);
        return 1;
    }
    console.log(`backoff-example OK: sent=${sent} avgAttempts=${avgAttempts} maxAttempts=${maxAttemptsObserved}`);
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error('backoff-example FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
