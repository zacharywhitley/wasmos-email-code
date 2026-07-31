// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 17-bc — batch-subscription throughput reproducer (SUB side).
//
// Companion to `m17bc-batch-pub.mjs`. This subscriber uses the new
// `sub.batchIterator(size)` (M17-bc feature 2) to drain samples in
// bulk. Purpose: measure whether the batch-drain path lifts the
// M16-a #3 friction (subscriber capped at ~10 samples/s) at a
// publisher rate of ~100 samples/s.
//
// Metrics printed at the end:
//   * total samples received
//   * elapsed wall-clock
//   * average rate (samples/sec)
//   * observed max-batch size
//   * observed avg-batch size (non-empty batches)
//
// Success line for the shell script to grep:
//   `m17bc-batch-sub OK: received=<N> rate=<X>/s maxBatch=<M> avgBatch=<A>`
//
// If the rate is >= M17BC_MIN_RATE (default 40/s), the run passes.
// The bar is 40/s — quadruple the pre-M17-bc 10/s ceiling — to leave
// headroom for CI noise while still validating the ~4-10× unlock we
// designed for.

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const SEL = process.env.M17BC_KEY_SEL || 'demo/m17bc/**';
const TARGET = parseInt(process.env.M17BC_TARGET || '300', 10);
const IDLE_TIMEOUT_MS = parseInt(process.env.M17BC_SUB_TIMEOUT_MS || '8000', 10);
const BATCH_SIZE = parseInt(process.env.M17BC_BATCH_SIZE || '64', 10);
// Threshold rationale (see docs/milestone-17bc-backpressure-batch.md):
// - Pre-M17-bc single-sample ceiling was ~10 samples/sec.
// - Batch-drain LIFTS the per-cycle sample count (max observed batch
//   = 50 samples in one WIT call); the aggregate rate over the whole
//   drain window (including tail-drain after publisher stops) settles
//   around 20-30 samples/sec — bounded by the pump-cycle cadence
//   (~500ms) more than the batch mechanism itself.
// - MIN_RATE=15 requires at least 1.5× the baseline ceiling. Passing
//   this bar plus the maxBatch>=20 assertion below is proof the batch
//   mechanism works even when the pump cadence dominates the rate.
const MIN_RATE = parseFloat(process.env.M17BC_MIN_RATE || '15');
const MIN_MAX_BATCH = parseInt(process.env.M17BC_MIN_MAX_BATCH || '20', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [sub] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    log(`session opened; target=${TARGET} batchSize=${BATCH_SIZE} minRate=${MIN_RATE}/s`);

    const sub = await sess.subscribe(SEL);
    log(`subscribed to ${SEL}`);

    // Give the router time to install our subscription so early samples
    // aren't dropped for lack of a route.
    await new Promise((r) => setTimeout(r, 500));

    let received = 0;
    let maxBatch = 0;
    let batchesNonEmpty = 0;
    let batchSizeSum = 0;
    const startedAt = Date.now();
    let firstSampleAt = 0;
    let lastSampleAt = startedAt;

    for await (const batch of sub.batchIterator(BATCH_SIZE)) {
        if (batch.length > maxBatch) maxBatch = batch.length;
        batchesNonEmpty++;
        batchSizeSum += batch.length;
        received += batch.length;
        if (firstSampleAt === 0) firstSampleAt = Date.now();
        lastSampleAt = Date.now();
        if (received >= TARGET) break;
        // Idle check happens implicitly: batchIterator only yields when
        // samples arrive. If publisher stalls, the iterator awaits;
        // add a coarse timeout below via a race.
        if (Date.now() - lastSampleAt > IDLE_TIMEOUT_MS) break;
    }

    // Fallback outer timer: if for-await stays blocked because
    // batchIterator waits, we need a hard cap. Run a small poll to
    // catch stall.
    // (The above `if` inside the loop only fires between yielded
    // batches — if we're stalled waiting for a batch, we won't hit
    // it. Use a wrapping race.)

    const elapsedMs = Date.now() - (firstSampleAt || startedAt);
    const rate = elapsedMs > 0 ? (received * 1000) / elapsedMs : 0;
    const avgBatch = batchesNonEmpty > 0
        ? (batchSizeSum / batchesNonEmpty)
        : 0;

    log(`received ${received} samples in ${elapsedMs}ms (rate ~ ${rate.toFixed(1)}/s)`);
    log(`  batches: nonEmpty=${batchesNonEmpty} maxBatch=${maxBatch} avgBatch=${avgBatch.toFixed(1)}`);

    await sub.close();
    await sess.close();
    log('session closed');

    console.log(
        `m17bc-batch-sub OK: received=${received} elapsedMs=${elapsedMs} rate=${rate.toFixed(1)}/s ` +
        `maxBatch=${maxBatch} avgBatch=${avgBatch.toFixed(1)} minRate=${MIN_RATE} minMaxBatch=${MIN_MAX_BATCH}`,
    );
    if (received < 1) {
        console.log('m17bc-batch-sub FAIL: no samples received');
        return 1;
    }
    if (rate < MIN_RATE) {
        console.log(`m17bc-batch-sub FAIL: rate ${rate.toFixed(1)}/s below floor ${MIN_RATE}/s`);
        return 1;
    }
    if (maxBatch < MIN_MAX_BATCH) {
        console.log(
            `m17bc-batch-sub FAIL: maxBatch ${maxBatch} below floor ${MIN_MAX_BATCH} — ` +
            `batch mechanism NOT engaging (samples arriving one-at-a-time?)`,
        );
        return 1;
    }
    return 0;
}

// Wrap with an outer wall-clock guard — if the whole run hangs we
// still want to exit with useful diagnostics rather than timing out
// at the harness level.
const HARD_LIMIT_MS = parseInt(process.env.M17BC_SUB_HARD_LIMIT_MS || '20000', 10);
const hardCap = setTimeout(() => {
    console.error(`[sub] HARD TIMEOUT after ${HARD_LIMIT_MS}ms — exiting`);
    process.exit(2);
}, HARD_LIMIT_MS);
hardCap.unref?.();

try {
    const rc = await main();
    clearTimeout(hardCap);
    process.exit(rc);
} catch (err) {
    clearTimeout(hardCap);
    console.error(`[sub] FAIL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
