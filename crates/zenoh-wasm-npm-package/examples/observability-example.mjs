// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 21 — observability surface demo.
//
// Exercises the M21 wrapper additions that are consumer-visible
// without any wire traffic:
//
//   1. `OpenOptions.onConcurrencyCollision` — fires per contested
//      mutex acquire, gives {waiter,holder,priority,timestamp}.
//   2. `Subscription.currentBackoffMs` — live adaptive-backoff snapshot.
//   3. `Session.subscriptionBackoffStats()` — aggregate min/max/avg.
//   4. `Session.resetPutStats()` — zeroes counters + per-subscriber map.
//   5. `Session.putStats()` with the enriched shape
//      (dropsBySubscriber, dropsByReason).
//
// Runs against a live router (default `ws://127.0.0.1:7454/`) if one
// is reachable — otherwise fails gracefully with a clear message.
//
// Success line: `observability-example OK: collisions=<n> backoff=<snap> reset=<ok>`

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M21_OBS_KEY || 'demo/m21/obs';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    // Collision counter — the callback is a hot-path observer so we
    // just bump a plain integer, no locks needed under single-thread JS.
    let collisions = 0;
    const collisionLog = [];

    log(`opening session -> ${WS_URL}`);
    const sess = await Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${WS_URL}`] },
        },
        {
            onConcurrencyCollision: (info) => {
                collisions++;
                if (collisionLog.length < 5) {
                    collisionLog.push(
                        `${info.waiterLabel} waited on ${info.holderLabel ?? '(unknown)'} `
                        + `[${info.waiterPriority}/${info.holderPriority ?? 'none'}]`,
                    );
                }
            },
            adaptiveBackoffMaxMs: 100,
        },
    );

    try {
        // Force a couple of consumer-vs-consumer collisions so the hook
        // gets a workout. Two overlapping subscribe calls contest the
        // mutex on session-level acquires (subscribe is quick but not
        // instant under the wasm crossing).
        const sub1 = await sess.subscribe(`${KEY}/a/**`);
        const sub2 = await sess.subscribe(`${KEY}/b/**`);
        log(`created 2 subscriptions; kicking off overlapping puts to force collisions`);
        await Promise.all([
            sess.put(`${KEY}/a/one`, 'first'),
            sess.put(`${KEY}/b/two`, 'second'),
            sess.put(`${KEY}/a/three`, 'third'),
        ]);

        // Start iterators so the adaptive-backoff logic engages. We
        // consume samples eagerly then let the loops idle for a few
        // hundred ms so the backoff grows.
        const iterOne = (async () => {
            let n = 0;
            for await (const s of sub1) {
                n++;
                if (n >= 1) break;
            }
            return n;
        })();
        const iterTwo = (async () => {
            let n = 0;
            for await (const s of sub2) {
                n++;
                if (n >= 1) break;
            }
            return n;
        })();
        await Promise.all([iterOne, iterTwo]);

        // Iterators drained; kick them again with a fresh loop so we
        // can observe the backoff growing on empty polls.
        const backgroundIter = (async () => {
            for await (const _ of sub1) {
                break; // exit after any next arrival
            }
        })();
        // Let the poll loop run empty for ~400ms so adaptive backoff
        // grows past the base pollIntervalMs.
        await new Promise((r) => setTimeout(r, 400));
        const backoffSnapshot = sess.subscriptionBackoffStats();
        const sub1Backoff = sub1.currentBackoffMs;

        // Wake the background iterator so we can join and close cleanly.
        await sess.put(`${KEY}/a/wakeup`, 'w');
        await backgroundIter;

        // Enriched put-stats: baseline snapshot BEFORE reset, then
        // reset, then snapshot AFTER. Upstream's `Session::
        // reset_put_stats` (patch 0029) deliberately preserves
        // `total_puts` / `put_errors` / `last_put_ts_ns` — those are
        // wrapper-owned since-session-open counters — and only zeros
        // the drop counters (`dropped`, `subscriberDrops`,
        // `dropsBySubscriber`, `dropsByReason`). Verify that shape
        // holds.
        const preReset = await sess.putStats();
        await sess.resetPutStats();
        const postReset = await sess.putStats();
        const resetOk = postReset.dropped === 0n
            && postReset.subscriberDrops === 0n
            && postReset.dropsBySubscriber.size === 0
            && postReset.dropsByReason.queueFull === 0n
            && postReset.dropsByReason.faceClosed === 0n
            && postReset.dropsByReason.unknownSubscriber === 0n
            && postReset.dropsByReason.timeout === 0n
            && postReset.dropsByReason.other === 0n
            // totalPuts / putErrors survive — they're
            // wrapper-owned "since session open" counters.
            && postReset.totalPuts === preReset.totalPuts;

        log(`collisions observed: ${collisions}`);
        for (const entry of collisionLog) log(`  ${entry}`);
        log(`sub1.currentBackoffMs (post-idle): ${sub1Backoff}ms`);
        log(
            backoffSnapshot === null
                ? `subscriptionBackoffStats: null (no subs?)`
                : `subscriptionBackoffStats: min=${backoffSnapshot.min} max=${backoffSnapshot.max} avg=${backoffSnapshot.avg.toFixed(2)} count=${backoffSnapshot.count}`,
        );
        log(`preReset totalPuts=${preReset.totalPuts} postReset totalPuts=${postReset.totalPuts}`);
        log(
            `postReset shape: dropsBySubscriber.size=${postReset.dropsBySubscriber.size} `
            + `dropsByReason.queueFull=${postReset.dropsByReason.queueFull}`,
        );

        if (!resetOk) {
            throw new Error(
                `resetPutStats did not zero the drop counters (or the ` +
                `wrapper-owned totalPuts changed): ` +
                JSON.stringify(postReset, (_k, v) => {
                    if (typeof v === 'bigint') return v.toString();
                    if (v instanceof Map) return Object.fromEntries(v);
                    return v;
                }),
            );
        }
        // sub1Backoff should have grown past base pollIntervalMs (5ms
        // default) after idle — expect >= 5. If the pump/adaptive
        // scheduler didn't get a chance the value is at least the base.
        if (sub1Backoff < 5) {
            throw new Error(`sub1.currentBackoffMs=${sub1Backoff}; expected >= 5`);
        }
        log(`observability-example OK: collisions=${collisions} backoff=${sub1Backoff}ms reset=ok`);

        await sub1.close();
        await sub2.close();
    } finally {
        try { await sess.close(); } catch { /* ignore */ }
    }
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
