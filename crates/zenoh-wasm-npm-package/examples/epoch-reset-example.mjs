// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 23 — cursor-anchored resetPutStats demo.
//
// Exercises the M23 wrapper additions:
//
//   1. `Session.resetPutStatsAtEpoch(epoch)` — clear drop counters +
//      stamp `epoch` on the source face's monotonic cursor slot.
//   2. `PutStats.resetEpoch` — surfaces the stamped epoch back
//      through the snapshot so the caller can correlate a
//      `dropped == 42` reading with the specific reset call it
//      followed.
//   3. Idempotency for identical epochs — calling
//      `resetPutStatsAtEpoch(N)` twice in a row must not error.
//
// Runs against a live router (default `ws://127.0.0.1:7454/`) if
// one is reachable — otherwise fails with a clear message.
//
// The expected success line — checked by
// `scripts/m23-epoch-reset-e2e.sh` — is:
//   `epoch-reset-example OK: epoch1=<n> epoch2=<n> totalPuts=<n>`

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M23_KEY_EXPR || 'demo/m23/epoch';
const PHASE_1_PUTS = parseInt(process.env.M23_PHASE_1_PUTS || '100', 10);
const PHASE_2_PUTS = parseInt(process.env.M23_PHASE_2_PUTS || '50', 10);
// Fixed test-plan epochs (per the M23 design brief).
const EPOCH_1 = BigInt(process.env.M23_EPOCH_1 || '1000');
const EPOCH_2 = BigInt(process.env.M23_EPOCH_2 || '2000');

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function publishN(sess, key, n) {
    for (let i = 0; i < n; i++) {
        await sess.put(key, `m23-${i}`);
    }
}

async function main() {
    log(`opening session -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });

    try {
        // ---- Baseline ----
        // Fresh session: resetEpoch must be 0n (unset sentinel).
        const baseline = await sess.putStats();
        if (baseline.resetEpoch !== 0n) {
            throw new Error(
                `baseline.resetEpoch expected 0n on a fresh session, got ${baseline.resetEpoch}`,
            );
        }
        log(`baseline OK: totalPuts=${baseline.totalPuts} resetEpoch=${baseline.resetEpoch}`);

        // ---- Phase 1: publish N samples, then stamp epoch1 ----
        log(`phase 1: publish ${PHASE_1_PUTS} samples then resetPutStatsAtEpoch(${EPOCH_1})`);
        await publishN(sess, KEY, PHASE_1_PUTS);
        const afterPhase1Puts = await sess.putStats();
        log(
            `  after ${PHASE_1_PUTS} puts: totalPuts=${afterPhase1Puts.totalPuts} ` +
            `dropped=${afterPhase1Puts.dropped} resetEpoch=${afterPhase1Puts.resetEpoch}`,
        );

        await sess.resetPutStatsAtEpoch(EPOCH_1);

        // ---- Phase 2: publish more, verify resetEpoch reflects epoch1 ----
        log(`phase 2: publish ${PHASE_2_PUTS} more samples`);
        await publishN(sess, KEY, PHASE_2_PUTS);
        const afterPhase2 = await sess.putStats();
        log(
            `  after phase 2: totalPuts=${afterPhase2.totalPuts} ` +
            `dropped=${afterPhase2.dropped} resetEpoch=${afterPhase2.resetEpoch}`,
        );

        // Assertion: totalPuts is monotonic across reset (M22 contract
        // preserved) — resetPutStats* does NOT clear wrapper-owned
        // totalPuts. Expected: PHASE_1_PUTS + PHASE_2_PUTS.
        const expectedTotal = BigInt(PHASE_1_PUTS + PHASE_2_PUTS);
        if (afterPhase2.totalPuts !== expectedTotal) {
            throw new Error(
                `totalPuts expected ${expectedTotal}, got ${afterPhase2.totalPuts} ` +
                `(monotonic-across-reset contract violated)`,
            );
        }

        // Assertion: resetEpoch reflects EPOCH_1.
        if (afterPhase2.resetEpoch !== EPOCH_1) {
            throw new Error(
                `resetEpoch after epoch1 reset expected ${EPOCH_1}, ` +
                `got ${afterPhase2.resetEpoch}`,
            );
        }

        // Assertion: dropped is 0 in a clean local run (no congestion
        // against a fresh zenohd on the loopback interface). Loose
        // ceiling: allow small transient drops. The e2e knob
        // M23_MAX_DROPPED bumps this if run under CI contention.
        const maxDropped = BigInt(process.env.M23_MAX_DROPPED || '5');
        if (afterPhase2.dropped > maxDropped) {
            throw new Error(
                `dropped=${afterPhase2.dropped} exceeded ceiling ${maxDropped} — ` +
                `expected 0 in a clean local run`,
            );
        }

        // ---- Phase 3: re-stamp with epoch2, verify snapshot updates ----
        log(`phase 3: resetPutStatsAtEpoch(${EPOCH_2})`);
        await sess.resetPutStatsAtEpoch(EPOCH_2);
        const afterEpoch2 = await sess.putStats();
        log(
            `  after epoch2 reset: totalPuts=${afterEpoch2.totalPuts} ` +
            `dropped=${afterEpoch2.dropped} resetEpoch=${afterEpoch2.resetEpoch}`,
        );
        if (afterEpoch2.resetEpoch !== EPOCH_2) {
            throw new Error(
                `resetEpoch after epoch2 reset expected ${EPOCH_2}, ` +
                `got ${afterEpoch2.resetEpoch}`,
            );
        }
        // Wrapper-owned totalPuts remains monotonic — the epoch reset
        // only clears the drop counters.
        if (afterEpoch2.totalPuts !== expectedTotal) {
            throw new Error(
                `totalPuts after epoch2 reset expected ${expectedTotal}, ` +
                `got ${afterEpoch2.totalPuts}`,
            );
        }

        // ---- Phase 4: idempotency — re-stamp epoch2 again ----
        log(`phase 4: idempotency — resetPutStatsAtEpoch(${EPOCH_2}) again`);
        await sess.resetPutStatsAtEpoch(EPOCH_2);
        const afterIdemp = await sess.putStats();
        if (afterIdemp.resetEpoch !== EPOCH_2) {
            throw new Error(
                `resetEpoch after idempotent reset expected ${EPOCH_2}, ` +
                `got ${afterIdemp.resetEpoch}`,
            );
        }

        // ---- Phase 5: mixed variant — plain resetPutStats() must NOT
        // clear the resetEpoch slot (that variant is deliberately
        // epoch-agnostic; the wrapper docs are clear about it). ----
        log(`phase 5: plain resetPutStats() must NOT clear resetEpoch`);
        await sess.resetPutStats();
        const afterPlain = await sess.putStats();
        if (afterPlain.resetEpoch !== EPOCH_2) {
            throw new Error(
                `resetEpoch after plain resetPutStats() expected preserved ` +
                `at ${EPOCH_2}, got ${afterPlain.resetEpoch} — ` +
                `plain resetPutStats leaked into the epoch cursor slot`,
            );
        }

        log(
            `epoch-reset-example OK: epoch1=${EPOCH_1} epoch2=${EPOCH_2} ` +
            `totalPuts=${afterPlain.totalPuts}`,
        );
    } finally {
        try { await sess.close(); } catch { /* ignore */ }
    }
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
