// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 24 — `PutStatsRateReporter.resetAtEpoch(epoch)` demo.
//
// Exercises the M24 addition:
//
//   1. `PutStatsRateReporter.resetAtEpoch(epoch)` — the cursor-anchored
//      companion to `PutStatsRateReporter.reset()`. Delegates to
//      `Session.resetPutStatsAtEpoch(epoch)` and clears the reporter's
//      internal snapshot ring so the next snapshot yields a fresh
//      baseline.
//   2. `PutStatsRate.resetEpoch` — the top-level mirror of
//      `absolutePutStats.resetEpoch` on each rate sample; exporters use
//      this to label rate lines by the epoch that generated them.
//   3. Rate calculation is unaffected by the reset — the clamp-to-zero
//      semantics established in M22-observability apply to
//      `putsPerSec` / `dropsPerSec` when a reset zeroes counters
//      mid-window, so metric plots do not see spurious downward spikes.
//
// Expected success line — checked by
// `scripts/m24-rate-reset-e2e.sh` — is:
//   `rate-reset-epoch-example OK: epoch1=<n> epoch2=<n> samples=<n>`

import { Session, PutStatsRateReporter } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY_EXPR = process.env.M24_KEY_EXPR || 'demo/m24/rate-reset';
const RATE_HZ = parseFloat(process.env.M24_RATE_HZ || '50');
const PHASE_MS = parseInt(process.env.M24_PHASE_MS || '2000', 10);
const SAMPLE_MS = parseInt(process.env.M24_SAMPLE_MS || '500', 10);
const SETTLE_MS = parseInt(process.env.M24_SETTLE_MS || '500', 10);
const EPOCH_1 = BigInt(process.env.M24_EPOCH_1 || '1000');
const EPOCH_2 = BigInt(process.env.M24_EPOCH_2 || '2000');
const MIN_AVG_PUTS_PER_SEC = parseFloat(process.env.M24_MIN_AVG_PPS || '5');

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function pad(n, w) {
    return String(n).padStart(w, ' ');
}

/**
 * Run a background publisher at RATE_HZ for durationMs, sharing the
 * open Session with the sampler. Returns `{ sent, putErrors }`.
 */
function startPublisher(sess, key, durationMs, tag) {
    let sent = 0;
    let putErrors = 0;
    const intervalMs = 1000 / RATE_HZ;
    const publisherEnd = Date.now() + durationMs;
    let nextAt = Date.now();
    const donePromise = (async () => {
        while (Date.now() < publisherEnd) {
            try {
                await sess.put(key, `${tag}-${sent}`);
                sent++;
            } catch (e) {
                putErrors++;
                if (putErrors <= 3) log(`  put err: ${e.message ?? e}`);
            }
            nextAt += intervalMs;
            const wait = nextAt - Date.now();
            if (wait > 0) await new Promise((r) => setTimeout(r, wait));
        }
    })();
    return { donePromise, counts: () => ({ sent, putErrors }) };
}

/**
 * Sample the reporter every SAMPLE_MS until the deadline. Returns
 * the list of snapshots gathered (each carrying `resetEpoch`).
 */
async function sampleWhile(reporter, deadlineMs, phaseLabel) {
    const samples = [];
    const iter = reporter.rates(SAMPLE_MS);
    for await (const rate of iter) {
        samples.push(rate);
        const perSubStr = rate.dropsBySubscriberDelta.size > 0
            ? [...rate.dropsBySubscriberDelta.entries()]
                .map(([zid, n]) => `${zid.slice(0, 6)}=${n}`)
                .join(', ')
            : '(none)';
        log(
            `  [${phaseLabel}] window=${pad(rate.windowMs, 4)}ms  ` +
            `puts/s=${pad(rate.putsPerSec.toFixed(1), 6)}  ` +
            `drops/s=${pad(rate.dropsPerSec.toFixed(1), 6)}  ` +
            `epoch=${pad(rate.resetEpoch, 5)}  ` +
            `absEpoch=${rate.absolutePutStats.resetEpoch}  ` +
            `perSub=[${perSubStr}]  ` +
            `total=${rate.absolutePutStats.totalPuts}`,
        );
        if (Date.now() >= deadlineMs) break;
    }
    return samples;
}

async function main() {
    log(`opening session -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });

    try {
        log(`session opened; RATE_HZ=${RATE_HZ} PHASE_MS=${PHASE_MS} SAMPLE_MS=${SAMPLE_MS}`);
        await new Promise((r) => setTimeout(r, SETTLE_MS));

        const reporter = new PutStatsRateReporter(sess, {
            windowMs: SAMPLE_MS,
            history: 1,
        });

        // ---- Phase 1 — baseline (no epoch stamped, resetEpoch === 0n) ----
        log(`phase 1: publish ${PHASE_MS}ms, expect resetEpoch === 0n`);
        const p1 = startPublisher(sess, KEY_EXPR, PHASE_MS, 'p1');
        const p1Samples = await sampleWhile(
            reporter,
            Date.now() + PHASE_MS + SETTLE_MS,
            'p1',
        );
        await p1.donePromise;

        // Assertion: every sample must carry resetEpoch === 0n. This
        // is the "unset sentinel" — no reset-at-epoch has been called.
        // Also verify the top-level mirror matches
        // absolutePutStats.resetEpoch (they must agree).
        for (const s of p1Samples) {
            if (s.resetEpoch !== 0n) {
                throw new Error(
                    `phase 1: resetEpoch expected 0n, got ${s.resetEpoch}`,
                );
            }
            if (s.resetEpoch !== s.absolutePutStats.resetEpoch) {
                throw new Error(
                    `phase 1: top-level resetEpoch (${s.resetEpoch}) ` +
                    `disagreed with absolutePutStats.resetEpoch ` +
                    `(${s.absolutePutStats.resetEpoch})`,
                );
            }
        }
        log(`  phase 1 OK: ${p1Samples.length} sample(s), all resetEpoch===0n`);

        // ---- Phase 2 — resetAtEpoch(EPOCH_1), publish more ----
        log(`phase 2: reporter.resetAtEpoch(${EPOCH_1}) then publish ${PHASE_MS}ms`);
        await reporter.resetAtEpoch(EPOCH_1);
        // Confirm underlying session sees the stamped epoch immediately.
        const postResetStats = await sess.putStats();
        if (postResetStats.resetEpoch !== EPOCH_1) {
            throw new Error(
                `phase 2 preflight: session.putStats().resetEpoch expected ` +
                `${EPOCH_1}, got ${postResetStats.resetEpoch}`,
            );
        }
        const p2 = startPublisher(sess, KEY_EXPR, PHASE_MS, 'p2');
        const p2Samples = await sampleWhile(
            reporter,
            Date.now() + PHASE_MS + SETTLE_MS,
            'p2',
        );
        await p2.donePromise;

        // Assertion: every sample after resetAtEpoch(EPOCH_1) must
        // carry resetEpoch === EPOCH_1.
        for (const s of p2Samples) {
            if (s.resetEpoch !== EPOCH_1) {
                throw new Error(
                    `phase 2: resetEpoch expected ${EPOCH_1}, got ${s.resetEpoch}`,
                );
            }
        }
        // Rate sanity: the reporter's history was cleared by
        // resetAtEpoch, so the first phase-2 sample bootstraps a
        // fresh baseline and subsequent samples yield real rates.
        // Both must be non-negative (clamp-to-zero on straddle).
        for (const s of p2Samples) {
            if (s.putsPerSec < 0) {
                throw new Error(
                    `phase 2: putsPerSec=${s.putsPerSec} is negative ` +
                    `(clamp-to-zero contract violated across reset)`,
                );
            }
            if (s.dropsPerSec < 0) {
                throw new Error(
                    `phase 2: dropsPerSec=${s.dropsPerSec} is negative ` +
                    `(clamp-to-zero contract violated across reset)`,
                );
            }
        }
        log(`  phase 2 OK: ${p2Samples.length} sample(s), all resetEpoch===${EPOCH_1}`);

        // ---- Phase 3 — resetAtEpoch(EPOCH_2), publish more ----
        log(`phase 3: reporter.resetAtEpoch(${EPOCH_2}) then publish ${PHASE_MS}ms`);
        await reporter.resetAtEpoch(EPOCH_2);
        const p3 = startPublisher(sess, KEY_EXPR, PHASE_MS, 'p3');
        const p3Samples = await sampleWhile(
            reporter,
            Date.now() + PHASE_MS + SETTLE_MS,
            'p3',
        );
        await p3.donePromise;

        // Assertion: every sample after resetAtEpoch(EPOCH_2) must
        // carry resetEpoch === EPOCH_2 (epoch cursor moved forward
        // as expected).
        for (const s of p3Samples) {
            if (s.resetEpoch !== EPOCH_2) {
                throw new Error(
                    `phase 3: resetEpoch expected ${EPOCH_2}, got ${s.resetEpoch}`,
                );
            }
        }
        log(`  phase 3 OK: ${p3Samples.length} sample(s), all resetEpoch===${EPOCH_2}`);

        // ---- Phase 4 — plain reset() preserves the epoch cursor ----
        // (Regression guard: plain reset() must NOT touch the epoch
        // slot, consistent with the WIT contract in session.wit.)
        log(`phase 4: reporter.reset() (plain) must preserve resetEpoch===${EPOCH_2}`);
        await reporter.reset();
        const afterPlain = await sess.putStats();
        if (afterPlain.resetEpoch !== EPOCH_2) {
            throw new Error(
                `phase 4: plain reset() cleared the epoch slot ` +
                `(expected ${EPOCH_2}, got ${afterPlain.resetEpoch})`,
            );
        }
        log(`  phase 4 OK: plain reset() preserved epoch cursor`);

        // ---- Summary — average put rate across phase 2 + phase 3 ----
        // Exclude the first sample of each phase (bootstrap window
        // captures the ramp-up; not representative).
        const scoreSamples = [
            ...p2Samples.slice(1),
            ...p3Samples.slice(1),
        ];
        const avgPutsPerSec = scoreSamples.reduce((a, s) => a + s.putsPerSec, 0)
            / Math.max(1, scoreSamples.length);
        log(`summary: avg puts/s across phases 2+3 = ${avgPutsPerSec.toFixed(2)} ` +
            `(over ${scoreSamples.length} sample(s))`);
        if (avgPutsPerSec < MIN_AVG_PUTS_PER_SEC) {
            throw new Error(
                `avgPutsPerSec=${avgPutsPerSec.toFixed(2)} below expected ` +
                `floor ${MIN_AVG_PUTS_PER_SEC} — reset likely broke rate calc`,
            );
        }

        const totalSamples = p1Samples.length + p2Samples.length + p3Samples.length;
        log(
            `rate-reset-epoch-example OK: epoch1=${EPOCH_1} ` +
            `epoch2=${EPOCH_2} samples=${totalSamples}`,
        );
    } finally {
        try { await sess.close(); } catch { /* ignore */ }
    }
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
