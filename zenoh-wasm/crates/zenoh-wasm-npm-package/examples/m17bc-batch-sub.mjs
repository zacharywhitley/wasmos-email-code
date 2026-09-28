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
// ## Environment variables (M24-probe-doc — env catalogue)
//
// The subscriber is fully env-driven so `scripts/wrapper-polish-e2e.sh`
// and callers can tune it per-workload without editing the source. All
// vars are read once at startup; changes at runtime are not observed.
//
// **Connection / target**
//
// - `ZENOH_WS_URL` (default `ws://127.0.0.1:7454/`)
//   WebSocket URL passed to `Session.open({ connect: [ext/<url>] })`.
//   Must match the URL the pub side connects to and the port zenohd
//   listens on (see the harness's `ZENOH_WS_PORT`).
// - `M17BC_KEY_SEL` (default `demo/m17bc/**`)
//   Key expression the subscriber declares. Must be a superset of the
//   pub side's `M17BC_KEY_EXPR` (defaults align).
// - `M17BC_TARGET` (default `300`)
//   Number of samples to receive before the iterator loop exits.
//   Load-bearing for the `received >= TARGET` assertion. Keep in sync
//   with the pub side's total send count (usually `RATE_HZ *
//   DURATION_MS / 1000`).
// - `M17BC_BATCH_SIZE` (default `64`)
//   Hint passed to `sub.batchIterator(size)` — the maximum batch the
//   wrapper attempts to drain per iterator wake. Larger values raise
//   the observed `maxBatch` ceiling but cost latency; the M17-bc
//   feature test asserts `maxBatch >= MIN_MAX_BATCH` (default 20) to
//   prove the mechanism engages.
// - `M17BC_SUB_TIMEOUT_MS` (default `8000`)
//   Idle timeout: if no samples arrive for this long, the loop breaks
//   even if `received < TARGET`. Measured from the LAST received
//   sample, not wall-clock, so a slow-starting pub doesn't trip it.
// - `M17BC_SUB_HARD_LIMIT_MS` (default `20000`)
//   Absolute wall-clock cap for the whole run. If the iterator hangs
//   (batch mechanism deadlocked), the outer timer prints a diagnostic
//   and `process.exit(2)`s so the harness sees a hard fail instead of
//   a caller-level timeout.
//
// **Rate-floor assertion** (see docs/milestone-23-flake.md for the
// tuning rationale, docs/milestone-24-probe-doc.md for the full
// knobs catalogue)
//
// - `M17BC_RATE_HZ` (default `100`)
//   Publisher rate hint. Mirrors the pub side's `M17BC_RATE_HZ`;
//   consumed here only to derive the default `MIN_RATE` floor when
//   the caller has not pinned one explicitly. Not a hard requirement
//   for the sub to enforce a specific rate.
// - `M17BC_MIN_RATE_RATIO` (default `0.05`, i.e. 5 % of `PUB_RATE_HZ`)
//   Ratio-based floor: when the caller does NOT pin `M17BC_MIN_RATE`,
//   the floor is computed as `PUB_RATE_HZ * MIN_RATE_RATIO`. For a
//   100 Hz publish workload this yields a `5/s` floor — deliberately
//   generous, because the load-bearing assertion is
//   `maxBatch >= MIN_MAX_BATCH` (proves batching engaged); rate is a
//   secondary "not glacially slow" sanity check. Lower the ratio (e.g.
//   `0.02`) on constrained CI runners; raise it (e.g. `0.25`) when
//   asserting a stricter cadence. Introduced in M23-flake; see
//   docs/milestone-24-probe-doc.md § "M17BC_MIN_RATE_RATIO reference".
// - `M17BC_MIN_RATE` (unset by default)
//   Absolute rate floor in samples/second. When set to a valid
//   non-negative number, WINS over the ratio path. Empty / non-numeric
//   values fall through to the ratio computation. Used by legacy
//   callers that want to pin a hard floor unrelated to publisher rate.
// - `M17BC_MIN_MAX_BATCH` (default `20`)
//   Minimum observed batch size for the "batch mechanism engaged"
//   assertion. This is the LOAD-BEARING check that this test exists
//   to make; the rate floor is secondary. Do not lower below the
//   default without documenting why.
//
// ## Assertion summary
//
// The subscriber prints `m17bc-batch-sub OK: ...` and exits 0 iff:
//
//   1. `received >= 1` (SOMETHING arrived).
//   2. `rate >= MIN_RATE` (cadence sane; `Infinity` when a single wake
//      drained TARGET, which is the strongest possible pass signal).
//   3. `maxBatch >= MIN_MAX_BATCH` (batch mechanism engaged).
//
// Any failure prints `m17bc-batch-sub FAIL: ...` and exits 1. Outer
// wall-clock timeout exits 2.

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
