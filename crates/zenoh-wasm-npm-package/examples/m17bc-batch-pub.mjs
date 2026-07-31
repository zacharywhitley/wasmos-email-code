// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 17-bc — batch-subscription throughput reproducer (PUB side).
//
// Companion to `m17bc-batch-sub.mjs`. Publishes at RATE_HZ samples/s
// for DURATION_MS ms, polls `putStats()` every 250ms and logs the
// trailing snapshot so the shell script can inspect the counters.
//
// Success line: `m17bc-batch-pub OK: sent=<N> putErrors=<E> ratePutStats=<R>/s`

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY_EXPR = process.env.M17BC_KEY_EXPR || 'demo/m17bc/echo';
const RATE_HZ = parseFloat(process.env.M17BC_RATE_HZ || '100');
const DURATION_MS = parseInt(process.env.M17BC_DURATION_MS || '5000', 10);
const SETTLE_MS = parseInt(process.env.M17BC_PUB_SETTLE_MS || '500', 10);
const STATS_INTERVAL_MS = parseInt(process.env.M17BC_STATS_INTERVAL_MS || '250', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [pub] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    log(`session opened; RATE_HZ=${RATE_HZ} DURATION_MS=${DURATION_MS}`);

    await new Promise((r) => setTimeout(r, SETTLE_MS));

    const intervalMs = 1000 / RATE_HZ;
    const startedAt = Date.now();
    let sent = 0;
    let putRejects = 0;

    // Kick off a stats poller in the background — the whole point of
    // this example is to demonstrate putStats() surfacing counters
    // while the publisher is hot. Log a few snapshots.
    const statsSnapshots = [];
    let lastStats = { totalPuts: 0n, putErrors: 0n, lastPutTimestampNs: undefined };
    const poller = setInterval(async () => {
        try {
            const s = await sess.putStats();
            const dtSec = statsSnapshots.length
                ? (Date.now() - statsSnapshots[statsSnapshots.length - 1].tMs) / 1000
                : 0;
            const dPuts = Number(s.totalPuts - lastStats.totalPuts);
            const rateSince = dtSec > 0 ? dPuts / dtSec : 0;
            statsSnapshots.push({
                tMs: Date.now(),
                totalPuts: s.totalPuts,
                putErrors: s.putErrors,
                rateSince,
            });
            lastStats = s;
            if (statsSnapshots.length % 4 === 0) {
                log(
                    `  putStats: total=${s.totalPuts} errors=${s.putErrors} ` +
                    `rateSince=${rateSince.toFixed(1)}/s`,
                );
            }
        } catch (e) {
            log(`putStats err: ${e.message ?? e}`);
        }
    }, STATS_INTERVAL_MS);

    // Publish loop.
    const endAt = startedAt + DURATION_MS;
    let scheduledNext = startedAt;
    while (Date.now() < endAt) {
        try {
            await sess.put(KEY_EXPR, `m17bc-${sent}`);
            sent++;
        } catch (e) {
            putRejects++;
            if (putRejects <= 3) log(`put rejected: ${e.message ?? e}`);
        }
        scheduledNext += intervalMs;
        const sleepMs = Math.max(0, scheduledNext - Date.now());
        if (sleepMs > 0) {
            await new Promise((r) => setTimeout(r, sleepMs));
        }
    }
    clearInterval(poller);

    const finalStats = await sess.putStats();
    const elapsedSec = (Date.now() - startedAt) / 1000;
    const ratePutStats = Number(finalStats.totalPuts) / elapsedSec;

    log(`SUMMARY: sent=${sent} putRejects=${putRejects} elapsed=${elapsedSec.toFixed(2)}s`);
    log(`  finalStats: total=${finalStats.totalPuts} errors=${finalStats.putErrors} ` +
        `lastPutTs=${finalStats.lastPutTimestampNs ?? 'none'}`);

    // Give the last samples time to drain to the router before close.
    await new Promise((r) => setTimeout(r, SETTLE_MS));

    await sess.close();
    log('session closed');

    // Report `sent` vs `finalStats.totalPuts`: they should match
    // (or differ by <= 1 in a race window).
    const drift = Math.abs(sent - Number(finalStats.totalPuts));
    if (drift > 2) {
        console.log(`m17bc-batch-pub FAIL: drift ${drift} between local sent=${sent} and putStats.totalPuts=${finalStats.totalPuts}`);
        return 1;
    }

    console.log(
        `m17bc-batch-pub OK: sent=${sent} putErrors=${finalStats.putErrors} ` +
        `ratePutStats=${ratePutStats.toFixed(1)}/s totalPuts=${finalStats.totalPuts}`,
    );
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error(`[pub] FAIL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
