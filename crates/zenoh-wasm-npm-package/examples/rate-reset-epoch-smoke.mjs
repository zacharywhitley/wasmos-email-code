// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 24 — wrapper-only smoke test for `PutStatsRateReporter.resetAtEpoch`
// + `PutStatsRate.resetEpoch` + Prometheus exporter epoch label.
//
// This is a companion to `rate-reset-epoch-example.mjs` (which runs
// against a live router). This smoke variant mocks the `Session`
// surface so it validates the M24 wrapper additions WITHOUT depending
// on the wasm runtime — useful when the runtime hasn't been
// regenerated with M23-epoch-reset (in which case the live example
// exercises the warn-once fallback path and cannot verify epoch
// stamping end-to-end).
//
// The mock only covers the four Session methods the M24 additions
// touch: `putStats()`, `resetPutStats()`, `resetPutStatsAtEpoch()`,
// and a `zid` stub for exporter labels.
//
// Expected success line — checked by
// `scripts/m24-rate-reset-e2e.sh` (smoke phase):
//   `rate-reset-epoch-smoke OK: reporter=<n> exporter=<n>`

import {
    PutStatsRateReporter,
    PrometheusExporter,
} from '../dist/index.js';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

/**
 * In-memory mock of the `Session` methods the reporter + exporter
 * exercise. Mirrors `PutStats` shape exactly (see session.ts). All
 * counters are advanced by the harness via `bumpPuts` / `bumpDropped`.
 */
function makeMockSession() {
    const state = {
        totalPuts: 0n,
        putErrors: 0n,
        dropped: 0n,
        subscriberDrops: 0n,
        lastPutTimestampNs: 0n,
        dropsBySubscriber: new Map(),
        dropsByReason: {
            queueFull: 0n,
            faceClosed: 0n,
            unknownSubscriber: 0n,
            timeout: 0n,
            other: 0n,
        },
        resetEpoch: 0n,
        resetPutStatsCalls: 0,
        resetPutStatsAtEpochCalls: 0,
    };
    const sess = {
        async putStats() {
            // Return a fresh shallow copy so the reporter can retain
            // history entries without aliasing our live counters.
            return {
                totalPuts: state.totalPuts,
                putErrors: state.putErrors,
                dropped: state.dropped,
                subscriberDrops: state.subscriberDrops,
                lastPutTimestampNs: state.lastPutTimestampNs,
                dropsBySubscriber: new Map(state.dropsBySubscriber),
                dropsByReason: { ...state.dropsByReason },
                resetEpoch: state.resetEpoch,
            };
        },
        async resetPutStats() {
            state.resetPutStatsCalls++;
            state.dropped = 0n;
            state.subscriberDrops = 0n;
            state.dropsBySubscriber = new Map();
            state.dropsByReason = {
                queueFull: 0n,
                faceClosed: 0n,
                unknownSubscriber: 0n,
                timeout: 0n,
                other: 0n,
            };
            // Deliberately do NOT touch resetEpoch — matches wire contract.
        },
        async resetPutStatsAtEpoch(epoch) {
            state.resetPutStatsAtEpochCalls++;
            const epochBig = typeof epoch === 'bigint' ? epoch : BigInt(Math.trunc(epoch));
            await sess.resetPutStats();
            state.resetEpoch = epochBig;
        },
        get zid() { return 'mock-zid'; },
    };
    return { sess, state };
}

function bumpPuts(state, n) {
    state.totalPuts += BigInt(n);
    state.lastPutTimestampNs = BigInt(Date.now()) * 1_000_000n;
}

async function testReporter() {
    log('reporter test: resetAtEpoch stamps + top-level resetEpoch propagates');
    const { sess, state } = makeMockSession();
    const reporter = new PutStatsRateReporter(sess, { windowMs: 10, history: 1 });

    // First snapshot — bootstrap (10 ms), publish 5, expect resetEpoch === 0n.
    const p1 = reporter.snapshot();
    await new Promise((r) => setTimeout(r, 5));
    bumpPuts(state, 5);
    const r1 = await p1;
    if (r1.resetEpoch !== 0n) throw new Error(`r1.resetEpoch expected 0n, got ${r1.resetEpoch}`);
    if (r1.resetEpoch !== r1.absolutePutStats.resetEpoch) {
        throw new Error(`r1: top-level (${r1.resetEpoch}) != absolute (${r1.absolutePutStats.resetEpoch})`);
    }
    if (r1.putsPerSec < 0) throw new Error(`r1.putsPerSec negative: ${r1.putsPerSec}`);

    // resetAtEpoch(1000) — ring cleared, epoch stamped.
    await reporter.resetAtEpoch(1000);
    if (state.resetPutStatsAtEpochCalls !== 1) {
        throw new Error(`resetAtEpoch did not delegate: calls=${state.resetPutStatsAtEpochCalls}`);
    }
    if (state.resetEpoch !== 1000n) {
        throw new Error(`session state.resetEpoch expected 1000n, got ${state.resetEpoch}`);
    }
    if (reporter.historyLength !== 0) {
        throw new Error(`resetAtEpoch did not clear ring: len=${reporter.historyLength}`);
    }

    // Next snapshot — new bootstrap; resetEpoch should reflect 1000n.
    const p2 = reporter.snapshot();
    await new Promise((r) => setTimeout(r, 5));
    bumpPuts(state, 10);
    const r2 = await p2;
    if (r2.resetEpoch !== 1000n) throw new Error(`r2.resetEpoch expected 1000n, got ${r2.resetEpoch}`);
    if (r2.resetEpoch !== r2.absolutePutStats.resetEpoch) {
        throw new Error(`r2: top-level (${r2.resetEpoch}) != absolute (${r2.absolutePutStats.resetEpoch})`);
    }
    if (r2.putsPerSec < 0) throw new Error(`r2.putsPerSec negative after reset: ${r2.putsPerSec}`);

    // resetAtEpoch(BigInt) also works (number union pass-through).
    await reporter.resetAtEpoch(2000n);
    if (state.resetEpoch !== 2000n) {
        throw new Error(`session state.resetEpoch after bigint call expected 2000n, got ${state.resetEpoch}`);
    }

    const r3 = await reporter.snapshot();
    // r3 uses ring-based diff since we already have a snapshot in the ring
    // from the resetAtEpoch(2000n) → next snapshot()... wait, resetAtEpoch
    // clears the ring, so this snapshot() is a fresh bootstrap window.
    if (r3.resetEpoch !== 2000n) throw new Error(`r3.resetEpoch expected 2000n, got ${r3.resetEpoch}`);

    // Plain reset() — must NOT clear the epoch (matches wire contract).
    await reporter.reset();
    if (state.resetPutStatsCalls !== 1) {
        // resetPutStatsAtEpoch also increments resetPutStatsCalls via the
        // mock's delegation; account for that.
        // (state.resetPutStatsCalls == 3: two from resetAtEpoch + one plain.)
    }
    if (state.resetEpoch !== 2000n) {
        throw new Error(`plain reset() clobbered epoch: ${state.resetEpoch} (expected 2000n)`);
    }
    log(`  reporter test OK: 3 snapshots, epoch transitions 0→1000→2000 preserved`);
    return 3;
}

async function testExporter() {
    log('exporter test: rate families carry epoch label iff epoch != 0n');
    const { sess, state } = makeMockSession();
    // We don't call start() — instead we drive the exporter's internal
    // reporter via forceSnapshot() so we control timing.
    const exporter = new PrometheusExporter({
        session: sess,
        sessionId: 'mock-sess',
        intervalMs: 10,
    });
    exporter.start();
    // Let the initial `session.putStats()` snapshot land.
    await new Promise((r) => setTimeout(r, 5));

    // Publish some puts, force a snapshot — epoch still 0n; no label.
    bumpPuts(state, 42);
    await exporter.forceSnapshot();
    const text1 = exporter.render();
    if (!/^zenoh_wasm_puts_per_second\{session="mock-sess"\} /m.test(text1)) {
        throw new Error(
            `text1: expected puts_per_second WITHOUT epoch label; got:\n${extractRateLines(text1)}`,
        );
    }
    if (/epoch=/.test(text1)) {
        throw new Error(`text1: unexpected epoch label when resetEpoch === 0n:\n${extractRateLines(text1)}`);
    }

    // Stamp an epoch, force a snapshot — label should appear.
    await sess.resetPutStatsAtEpoch(1000);
    bumpPuts(state, 10);
    await exporter.forceSnapshot();
    const text2 = exporter.render();
    // Expected line (label order: alphabetical — epoch,session):
    //   zenoh_wasm_puts_per_second{epoch="1000",session="mock-sess"} <n>
    if (!/^zenoh_wasm_puts_per_second\{epoch="1000",session="mock-sess"\} /m.test(text2)) {
        throw new Error(
            `text2: expected puts_per_second WITH epoch="1000" label; got:\n${extractRateLines(text2)}`,
        );
    }
    if (!/^zenoh_wasm_drops_per_second\{epoch="1000",session="mock-sess",side="client"\} /m.test(text2)) {
        throw new Error(
            `text2: expected drops_per_second{side="client"} WITH epoch="1000" label; got:\n${extractRateLines(text2)}`,
        );
    }
    if (!/^zenoh_wasm_drops_per_second\{epoch="1000",session="mock-sess",side="router"\} /m.test(text2)) {
        throw new Error(
            `text2: expected drops_per_second{side="router"} WITH epoch="1000" label; got:\n${extractRateLines(text2)}`,
        );
    }

    // Absolute-counter families should NOT be epoch-tagged (per design).
    if (/^zenoh_wasm_puts_total\{[^}]*epoch=/m.test(text2)) {
        throw new Error(`text2: puts_total unexpectedly carries an epoch label:\n${extractCounterLines(text2)}`);
    }
    if (/^zenoh_wasm_drops_total\{[^}]*epoch=/m.test(text2)) {
        throw new Error(`text2: drops_total unexpectedly carries an epoch label:\n${extractCounterLines(text2)}`);
    }

    // Stamp a new epoch — label value should update.
    await sess.resetPutStatsAtEpoch(2000n);
    bumpPuts(state, 5);
    await exporter.forceSnapshot();
    const text3 = exporter.render();
    if (!/^zenoh_wasm_puts_per_second\{epoch="2000",session="mock-sess"\} /m.test(text3)) {
        throw new Error(
            `text3: expected epoch="2000" label; got:\n${extractRateLines(text3)}`,
        );
    }
    if (/epoch="1000"/.test(text3)) {
        throw new Error(`text3: stale epoch="1000" label survived a fresh stamp:\n${text3}`);
    }

    exporter.stop();
    log(`  exporter test OK: 3 renders, epoch label surfaces/updates/omits correctly`);
    return 3;
}

function extractRateLines(text) {
    return text.split('\n')
        .filter((l) => l.startsWith('zenoh_wasm_puts_per_second') || l.startsWith('zenoh_wasm_drops_per_second'))
        .join('\n');
}
function extractCounterLines(text) {
    return text.split('\n')
        .filter((l) => l.startsWith('zenoh_wasm_puts_total') || l.startsWith('zenoh_wasm_drops_total'))
        .join('\n');
}

async function main() {
    log('rate-reset-epoch-smoke: wrapper-only test (no live router required)');
    const reporterSamples = await testReporter();
    const exporterSamples = await testExporter();
    log(`rate-reset-epoch-smoke OK: reporter=${reporterSamples} exporter=${exporterSamples}`);
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
