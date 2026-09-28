// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 30-wit-observability — probe for the additive
// `PutStats.dropsBySubscriberCap` field.
//
// Companion to `m29-update-config-probe.mjs`. The M29 probe verified
// the update PATH (call the WIT, don't throw) but couldn't observe
// the effective cap directly — the M29 landing doc's own M30 followup
// note called this out:
//
//   > "putStats().dropsBySubscriberEvicted only rises on actual
//   >  evictions, and a benign probe workload will never trigger
//   >  one."
//
// M30 adds `PutStats.dropsBySubscriberCap` (sourced from a new
// upstream `Primitives::push_drops_by_subscriber_cap()` accessor
// that returns `cap_per_shard * SHARDS` on Face) so probes can assert
// the flip directly.
//
// Steps:
//   1. Open a router-mode session (patch 0043's `TablesLock::
//      update_config` walks the running faces; only router / peer
//      modes have real per-face LRU containers to resize).
//   2. Read the baseline cap (`putStats().dropsBySubscriberCap`).
//      Non-zero on any modern (M30+) runtime — the default is 256.
//   3. Call `updateConfig({ observability: { dropsBySubscriberCap:
//      CAP_1 }})`.
//   4. Poll `putStats()` until `dropsBySubscriberCap` reflects the
//      new value (bounded 5s wait, 25 ms interval — same shape M28
//      integration test uses).
//   5. Repeat for `CAP_2` to prove the notifier subscriber loop
//      re-fires cleanly.
//   6. Assert the rounded-total contract holds: the reported value is
//      `Math.ceil(N/16) * 16` where 16 = `BoundedDropsBySubscriber::
//      SHARDS`. `500` rounds up to `512`; `1024` stays at `1024`;
//      etc.
//
// Success line:
//   `m30-cap-observability-probe OK: baseline=<n>n after1=<n>n after2=<n>n`

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7463/';
const CAP_1 = Number(process.env.M30_CAP_1 || 500);   // deliberately non-multiple of 16 to test rounding
const CAP_2 = Number(process.env.M30_CAP_2 || 1024);
const SHARDS = 16; // matches upstream `BoundedDropsBySubscriber::SHARDS`
const POLL_INTERVAL_MS = 25;
const POLL_DEADLINE_MS = 5_000;

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function expectedCap(n) {
    // Mirror upstream: cap.div_ceil(SHARDS) * SHARDS. Handles the 0
    // case (which upstream clamps to 1 per shard = SHARDS total; but
    // we don't exercise it here).
    return Math.ceil(n / SHARDS) * SHARDS;
}

async function waitForCap(sess, expected) {
    const deadline = Date.now() + POLL_DEADLINE_MS;
    let last = -1n;
    while (Date.now() < deadline) {
        const stats = await sess.putStats();
        last = stats.dropsBySubscriberCap;
        if (Number(last) === expected) return last;
        await new Promise((r) => setTimeout(r, POLL_INTERVAL_MS));
    }
    throw new Error(
        `waitForCap: expected ${expected} within ${POLL_DEADLINE_MS}ms; ` +
        `last observation was ${last}`,
    );
}

async function main() {
    log(`opening router-mode session -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'router',
        connect: { endpoints: [`ext/${WS_URL}`] },
        scouting: { multicast: { enabled: false } },
    });
    log('router-mode session opened');

    let baseline = 0n;
    let after1 = 0n;
    let after2 = 0n;
    try {
        // Step 2: baseline. Should be non-zero on M30+ runtimes; a
        // zero here signals either a pre-M30 raw runtime (regen was
        // not re-run) or a session state where `primitives()`
        // couldn't be reached (session-closed race — shouldn't
        // happen right after open).
        const baseStats = await sess.putStats();
        baseline = baseStats.dropsBySubscriberCap;
        if (baseline === 0n) {
            throw new Error(
                'baseline dropsBySubscriberCap is 0n; either pre-M30 raw runtime ' +
                '(re-run regen-runtime.sh) or session state was inconsistent',
            );
        }
        log(`baseline cap: ${baseline}n`);

        // Step 3-4: update to CAP_1 (non-multiple-of-16 to exercise
        // rounding). Wait for the notifier subscriber loop to walk
        // the faces + resize the containers. Under a benign
        // single-face session this happens well under 100 ms in
        // practice; the 5 s deadline is generous for CI jitter.
        await sess.updateConfig({
            observability: { dropsBySubscriberCap: CAP_1 },
        });
        after1 = await waitForCap(sess, expectedCap(CAP_1));
        log(`after updateConfig(${CAP_1}): cap=${after1}n (expected ${expectedCap(CAP_1)})`);

        // Step 5: repeat with CAP_2 (a plain multiple of 16 — no
        // rounding — for a cleaner assertion).
        await sess.updateConfig({
            observability: { dropsBySubscriberCap: CAP_2 },
        });
        after2 = await waitForCap(sess, expectedCap(CAP_2));
        log(`after updateConfig(${CAP_2}): cap=${after2}n (expected ${expectedCap(CAP_2)})`);

        // Step 6: rounding contract. CAP_1 = 500 → 512 (32 per
        // shard × 16). CAP_2 = 1024 → 1024. Break the invariant
        // hard if either flips wrong.
        if (Number(after1) !== expectedCap(CAP_1)) {
            throw new Error(
                `rounding assert fail: updateConfig(${CAP_1}) → ${after1}, ` +
                `expected ${expectedCap(CAP_1)}`,
            );
        }
        if (Number(after2) !== expectedCap(CAP_2)) {
            throw new Error(
                `rounding assert fail: updateConfig(${CAP_2}) → ${after2}, ` +
                `expected ${expectedCap(CAP_2)}`,
            );
        }
    } finally {
        await sess.close();
    }

    console.log(
        `m30-cap-observability-probe OK: baseline=${baseline}n after1=${after1}n after2=${after2}n`,
    );
}

main().catch((err) => {
    console.error(`m30-cap-observability-probe FAILED: ${err.stack ?? err}`);
    process.exit(1);
});
