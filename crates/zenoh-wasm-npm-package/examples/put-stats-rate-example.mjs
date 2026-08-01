// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 22 — canonical `PutStatsRateReporter` demo.
//
// Exercises the M22 rate-reporter helper against a live router.
//
//   1. Opens a session.
//   2. Runs a background publisher at ~50 Hz for 5 s.
//   3. Uses `PutStatsRateReporter` to sample every 500 ms while the
//      publisher runs.
//   4. Prints the observed `putsPerSec`, `dropsPerSec`, and any
//      per-subscriber breakdown for each window.
//   5. Verifies a non-zero average put rate and a reasonable drop rate
//      (expected `0` in a clean local run against zenohd).
//
// The expected success line — checked by
// `scripts/m22-observability-e2e.sh` — is:
//   `put-stats-rate-example OK: samples=<n> avgPutsPerSec=<r> maxDropsPerSec=<d>`

import { Session, PutStatsRateReporter } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY_EXPR = process.env.M22_KEY_EXPR || 'demo/m22/rate';
const RATE_HZ = parseFloat(process.env.M22_RATE_HZ || '50');
const DURATION_MS = parseInt(process.env.M22_DURATION_MS || '5000', 10);
const SAMPLE_MS = parseInt(process.env.M22_SAMPLE_MS || '500', 10);
const SETTLE_MS = parseInt(process.env.M22_SETTLE_MS || '500', 10);
const MIN_AVG_PUTS_PER_SEC = parseFloat(process.env.M22_MIN_AVG_PPS || '5');
const MAX_DROPS_PER_SEC = parseFloat(process.env.M22_MAX_DPS || '1000');

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function pad(n, w) {
    return String(n).padStart(w, ' ');
}

async function main() {
    log(`opening session -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    try {
        log(`session opened; RATE_HZ=${RATE_HZ} DURATION_MS=${DURATION_MS} SAMPLE_MS=${SAMPLE_MS}`);
        await new Promise((r) => setTimeout(r, SETTLE_MS));

        const reporter = new PutStatsRateReporter(sess, {
            windowMs: SAMPLE_MS,
            history: 1,
        });

        // Background publisher — drives put traffic while the reporter
        // samples. Errors are counted, not fatal.
        let sent = 0;
        let putErrors = 0;
        const publisherEnd = Date.now() + DURATION_MS;
        const publisher = (async () => {
            const intervalMs = 1000 / RATE_HZ;
            let nextAt = Date.now();
            while (Date.now() < publisherEnd) {
                try {
                    await sess.put(KEY_EXPR, `m22-sample-${sent}`);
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

        // Sample the reporter every SAMPLE_MS until the publisher
        // finishes. First rate() yield sleeps SAMPLE_MS to build a
        // baseline; subsequent yields diff against the immediately-
        // prior snapshot.
        const rateSamples = [];
        const iter = reporter.rates(SAMPLE_MS);
        const samplerEnd = Date.now() + DURATION_MS + SETTLE_MS;
        for await (const rate of iter) {
            rateSamples.push(rate);
            const subs = rate.dropsBySubscriberDelta.size > 0
                ? [...rate.dropsBySubscriberDelta.entries()]
                    .map(([zid, n]) => `${zid.slice(0, 6)}=${n}`)
                    .join(', ')
                : '(none)';
            log(
                `  window=${pad(rate.windowMs, 4)}ms  ` +
                `puts/s=${pad(rate.putsPerSec.toFixed(1), 6)}  ` +
                `drops/s=${pad(rate.dropsPerSec.toFixed(1), 6)}  ` +
                `subDrops/s=${pad(rate.subscriberDropsPerSec.toFixed(1), 6)}  ` +
                `perSub=[${subs}]  ` +
                `total=${rate.absolutePutStats.totalPuts}`,
            );
            if (Date.now() >= samplerEnd) break;
        }

        await publisher;

        // Compute the summary. Exclude the FIRST sample from the
        // average — it captures the ramp-up interval where the publisher
        // was still spinning up. If only 1 sample was gathered, use it.
        const scoreSamples = rateSamples.length > 1
            ? rateSamples.slice(1)
            : rateSamples;
        const avgPutsPerSec = scoreSamples.reduce((a, s) => a + s.putsPerSec, 0)
            / Math.max(1, scoreSamples.length);
        const maxDropsPerSec = scoreSamples.reduce(
            (a, s) => Math.max(a, s.dropsPerSec), 0,
        );

        log(`publisher done: sent=${sent} putErrors=${putErrors}`);
        log(`avg puts/s (over ${scoreSamples.length} sample(s)) = ${avgPutsPerSec.toFixed(2)}`);
        log(`max drops/s = ${maxDropsPerSec.toFixed(2)}`);

        if (avgPutsPerSec < MIN_AVG_PUTS_PER_SEC) {
            throw new Error(
                `avgPutsPerSec=${avgPutsPerSec.toFixed(2)} below expected floor ${MIN_AVG_PUTS_PER_SEC}`,
            );
        }
        if (maxDropsPerSec > MAX_DROPS_PER_SEC) {
            throw new Error(
                `maxDropsPerSec=${maxDropsPerSec.toFixed(2)} above expected ceiling ${MAX_DROPS_PER_SEC}`,
            );
        }

        // Exercise the reset() path — after reset, the next snapshot's
        // drop deltas should be 0 (no drops in the clean local run).
        await reporter.reset();
        const postReset = await reporter.snapshot();
        if (postReset.dropsPerSec !== 0) {
            log(`  NOTE: postReset dropsPerSec=${postReset.dropsPerSec} (expected 0 in a clean run)`);
        }

        log(
            `put-stats-rate-example OK: samples=${rateSamples.length} ` +
            `avgPutsPerSec=${avgPutsPerSec.toFixed(2)} ` +
            `maxDropsPerSec=${maxDropsPerSec.toFixed(2)}`,
        );
    } finally {
        try { await sess.close(); } catch { /* ignore */ }
    }
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
