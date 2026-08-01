// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 30-wit-observability — probe for the WIT-side
// `CongestionControl::BlockFirst` surface. Exercises the full
// `Session.putWithOptions(..., { congestionControl: { blockFirst: N }})`
// path against a live zenohd:
//
//   1. `putWithOptions` with `congestionControl = { blockFirst: 100 }`
//      succeeds against a real session — the guest path
//      (`SessionResource::put_impl` with `Some(WitCongestionControl::
//      BlockFirst(_))`) is wired end-to-end.
//   2. `putWithOptions` with `congestionControl = 'block'`,
//      `'drop'`, and `undefined` (=upstream default) all succeed.
//   3. `putWithOptions` with no `options` argument = plain put; the
//      probe verifies that shape too so a caller who reaches for
//      `putWithOptions` on every path (rather than switching between
//      `put`/`putWithOptions` depending on whether they want an
//      override) has a stable calling shape.
//   4. Empirical Timeout observation: publish a burst on a loopback
//      session with `blockFirst: 100`. On a REAL congested wire this
//      would drive `putStats().dropsByReason.timeout > 0n`; on
//      loopback the transport is fast enough that the probe usually
//      observes 0. Documented as a ceiling — matches the M24
//      face-closed probe's shape (see the M24 doc for the
//      loopback-cannot-force-drops story).
//
// What this probe does NOT do:
//   * Assert `dropsByReason.timeout > 0n`. Loopback is too fast to
//     saturate the transport pipeline reliably; a real drop-storm
//     needs zenohd with a low `wait_before_drop` config + a slow /
//     lossy sink. Empirical verification of the timeout path is
//     covered by an M30-followup native test (see the M30 landing
//     doc).
//
// Success line:
//   `m30-timeout-wasm-probe OK: variants={block,drop,blockFirst,none,default} timeoutObserved=<n>n`

import {
    Session,
    payloadAsString,
} from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7462/';
const KEY = process.env.M30_TIMEOUT_KEY || 'demo/m30/timeout';
const BURST = Number(process.env.M30_TIMEOUT_BURST || 200);
const BLOCK_FIRST_MS = Number(process.env.M30_BLOCK_FIRST_MS || 100);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    log(`opening client-mode session -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
        scouting: { multicast: { enabled: false } },
    });
    log('client session opened');

    let variants = [];
    let timeoutObserved = 0n;

    try {
        // ---- Step 1: each variant round-trips once. Failures here
        // ---- signal a broken WIT/wrapper path — a probe error at
        // ---- this stage means the abi shape is wrong, not that the
        // ---- transport is uncongested.
        for (const cc of [
            { label: 'block', value: 'block' },
            { label: 'drop',  value: 'drop' },
            { label: 'blockFirst', value: { blockFirst: BLOCK_FIRST_MS } },
        ]) {
            await sess.putWithOptions(`${KEY}/variant/${cc.label}`, `payload-${cc.label}`, {
                congestionControl: cc.value,
            });
            variants.push(cc.label);
        }
        // undefined + no options = upstream default (Drop for Push).
        await sess.putWithOptions(`${KEY}/variant/none`, 'payload-none', { congestionControl: undefined });
        variants.push('none');
        await sess.putWithOptions(`${KEY}/variant/default`, 'payload-default');
        variants.push('default');
        log(`variants OK: ${variants.join(',')}`);

        // ---- Step 2: sanity — a subscriber sees the published samples.
        // ----          Confirms the underlying `put` path still delivers
        // ----          regardless of the CC override.
        const sub = await sess.subscribe(`${KEY}/variant/**`);
        // Publish one more so the subscriber picks something up.
        await sess.put(`${KEY}/variant/verify`, 'verify');
        let seen = 0;
        const t0 = Date.now();
        for await (const sample of sub) {
            log(`received: key=${sample.keyExpr} payload="${payloadAsString(sample)}"`);
            seen++;
            if (seen >= 1) break;
            if (Date.now() - t0 > 5_000) break;
        }
        await sub.close();
        if (seen < 1) {
            throw new Error('subscriber saw zero samples — plain put path broken');
        }

        // ---- Step 3: empirical Timeout attempt. Burst with
        // ---- `blockFirst: BLOCK_FIRST_MS` and check the counter.
        // ---- On loopback this usually reads zero; the probe reports
        // ---- whatever it observes but does NOT fail on zero (that
        // ---- would flake in CI). Real timeout observation belongs
        // ---- to a native test with a slow / lossy sink.
        const before = await sess.putStats();
        for (let i = 0; i < BURST; i++) {
            try {
                await sess.putWithOptions(`${KEY}/burst/${i}`, `payload-${i}`, {
                    congestionControl: { blockFirst: BLOCK_FIRST_MS },
                });
            } catch (e) {
                // Under a real congested loopback the put may throw
                // if the session is torn down mid-burst; log and stop
                // rather than blow up the probe.
                log(`WARN: burst put ${i} threw: ${e?.message ?? e}`);
                break;
            }
        }
        const after = await sess.putStats();
        timeoutObserved = after.dropsByReason.timeout - before.dropsByReason.timeout;
        log(`burst delta: totalPuts=${after.totalPuts - before.totalPuts} timeout=${timeoutObserved}`);
        if (timeoutObserved === 0n) {
            log('note: loopback transport is fast enough that BlockFirst rarely times out; ' +
                'this is expected and matches the M24 faceclosed-probe empirical ceiling.');
        }
    } finally {
        await sess.close();
    }

    console.log(
        `m30-timeout-wasm-probe OK: variants={${variants.join(',')}} timeoutObserved=${timeoutObserved}n`,
    );
}

main().catch((err) => {
    console.error(`m30-timeout-wasm-probe FAILED: ${err.stack ?? err}`);
    process.exit(1);
});
