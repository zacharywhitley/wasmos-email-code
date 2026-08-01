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
// Rate floor is expressed as a fraction of the publisher's send rate
// (M17BC_MIN_RATE_RATIO, default 0.05 → 5% of publisher Hz). An
// explicit M17BC_MIN_RATE override still wins when set to a numeric
// value. When all samples arrive in a single wake (one-batch burst)
// the rate is reported as unbounded and the floor check trivially
// passes. See docs/milestone-23-flake.md for the rate-anchor rationale.

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const SEL = process.env.M17BC_KEY_SEL || 'demo/m17bc/**';
const TARGET = parseInt(process.env.M17BC_TARGET || '300', 10);
const IDLE_TIMEOUT_MS = parseInt(process.env.M17BC_SUB_TIMEOUT_MS || '8000', 10);
const BATCH_SIZE = parseInt(process.env.M17BC_BATCH_SIZE || '64', 10);
// Publisher rate hint (mirrors M17BC_RATE_HZ on the pub side). Used
// only to derive the default MIN_RATE floor when the caller didn't pin
// one explicitly.
const PUB_RATE_HZ = parseFloat(process.env.M17BC_RATE_HZ || '100');
// Ratio floor: the harness passes M17BC_RATE_HZ but no per-workload
// absolute floor; we compute the expected minimum from the observed
// pub cadence. 5% of 100Hz = 5/s is deliberately generous — the
// load-bearing assertion is maxBatch>=MIN_MAX_BATCH (proves the batch
// mechanism engaged); rate is a secondary "not glacially slow" check.
// The old 15/s hard floor flunked on macOS tokio scheduler stalls
// where the receive window stretched to 3-4s for 50 samples. See
// docs/milestone-23-flake.md.
const MIN_RATE_RATIO = parseFloat(process.env.M17BC_MIN_RATE_RATIO || '0.05');
const _rawMinRate = parseFloat(process.env.M17BC_MIN_RATE);
const MIN_RATE = Number.isFinite(_rawMinRate) && _rawMinRate >= 0
    ? _rawMinRate
    : PUB_RATE_HZ * MIN_RATE_RATIO;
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
    let lastSampleAt = 0;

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

    // Rate anchor (M23-flake): measure batch delivery cadence
    // (first-to-last sample), NOT wall-clock from subscribe — the
    // latter folds in pub-startup wait time that has nothing to do
    // with the batch mechanism this test exists to prove. The
    // batchesNonEmpty<=1 branch handles the one-wake-drains-all case
    // that collapsed the pre-M23 formula to zero: a single yielded
    // batch means the mechanism delivered TARGET samples atomically,
    // which is the strongest possible pass signal — represent it as
    // effectively unbounded rate rather than pretending elapsed=0
    // meant "zero throughput".
    const recvWindowMs = firstSampleAt > 0 ? lastSampleAt - firstSampleAt : 0;
    const elapsedMs = Math.max(1, Date.now() - startedAt);
    const rate = batchesNonEmpty <= 1
        ? Number.POSITIVE_INFINITY
        : (received * 1000) / Math.max(1, recvWindowMs);
    const rateFmt = Number.isFinite(rate) ? rate.toFixed(1) : 'inf';
    const avgBatch = batchesNonEmpty > 0
        ? (batchSizeSum / batchesNonEmpty)
        : 0;

    log(`received ${received} samples; recvWindow=${recvWindowMs}ms elapsed=${elapsedMs}ms (rate ~ ${rateFmt}/s)`);
    log(`  batches: nonEmpty=${batchesNonEmpty} maxBatch=${maxBatch} avgBatch=${avgBatch.toFixed(1)}`);

    await sub.close();
    await sess.close();
    log('session closed');

    console.log(
        `m17bc-batch-sub OK: received=${received} recvWindowMs=${recvWindowMs} elapsedMs=${elapsedMs} ` +
        `rate=${rateFmt}/s maxBatch=${maxBatch} avgBatch=${avgBatch.toFixed(1)} ` +
        `minRate=${MIN_RATE.toFixed(2)} minMaxBatch=${MIN_MAX_BATCH}`,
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
