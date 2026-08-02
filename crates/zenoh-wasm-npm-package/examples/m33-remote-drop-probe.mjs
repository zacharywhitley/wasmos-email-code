// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 33-dropnotice — remote-router drop-notice observability
// probe.
//
// Exercises the M33 wrapper surface (`PutStats.remoteDropped`,
// `remoteDropsByReason`, `remoteDropNoticeCount`) end-to-end from a
// JS session against a real zenohd router. See
// docs/milestone-33-dropnotice.md for the design and
// docs/milestone-32-remote-router-design.md §Option B for the
// mechanism.
//
// # Current behaviour (M34 wire integration is active)
//
// M33 shipped the wrapper surface + upstream aggregator + Session-
// side receiver + callback delivery. M34 (patch 0051) added the
// missing wire hop: an `OAM_DROP_NOTICE` frame flushed by the
// router's per-face background task every 250ms, decoded on the
// publisher-side demux, and routed into the Session's remote-drop
// counters via an auto-installed delivery hook.
//
// On M34+ against a M34-patched zenohd, `remoteDropped` bumps
// UNDER SUSTAINED REMOTE-SIDE CONGESTION. In a healthy single-
// subscriber probe workload the router does NOT actually drop
// anything (the local subscriber drains at line rate), so
// `remoteDropped` stays at 0n as an expected steady-state
// observation — same as any other "no-drops-observed" probe. The
// probe therefore asserts:
//
//   * The fields are present, correctly typed, and readable.
//   * `sum(remoteDropsByReason) == remoteDropped` (M33 invariant;
//     trivially true when both are zero, load-bearing when a
//     congested test forces drops).
//   * If `remoteDropped > 0` then `remoteDropNoticeCount > 0`
//     (the notice-count is monotone in the drop path).
//   * `resetPutStats()` clears the remote counters (M33 addendum).
//
// A separate stress probe (M34-followup) will force actual drops
// via a slow-subscriber setup and assert `remoteDropped > 0`
// deterministically; the current probe is the "wrapper surface +
// invariants" regression guard.
//
// # What the probe verifies
//
//   1. `putStats()` returns the enriched shape (`remoteDropped`,
//      `remoteDropsByReason`, `remoteDropNoticeCount` all present).
//   2. Every M33 slot reads `0n` on a fresh session.
//   3. `resetPutStats()` succeeds and clears remote counters
//      (M33-addendum reset semantic).
//   4. After a burst, `remoteDropsByReason` sums to `remoteDropped`
//      (the M33 primary invariant — trivially satisfied when both
//      are zero, load-bearing when a slow-subscriber setup forces
//      drops).
//   5. If `remoteDropped > 0` then `remoteDropNoticeCount > 0`
//      (the wire path fired at least once).
//
// # What the probe does NOT verify
//
//   * Actual DropNotice frames on the wire in the healthy path
//     (a single-subscriber workload does not force drops; the
//     M34-followup stress probe covers that scenario).
//   * Multi-hop notice chaining (M35+).
//
// # Usage
//   node examples/m33-remote-drop-probe.mjs
//
// Environment:
//   ZENOH_WS_URL   — WebSocket URL of the router (default
//                    ws://127.0.0.1:7454/).
//   M33_PROBE_KEY  — key expression prefix (default demo/m33/remote).
//   M33_PROBE_COUNT — number of puts to fire (default 200).
//
// Success line:
//   m33-remote-drop-probe OK: remoteDropped=N remoteNotices=M

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M33_PROBE_KEY || 'demo/m33/remote';
const N = Number(process.env.M33_PROBE_COUNT || 200);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function fmtRemote(stats) {
    const r = stats.remoteDropsByReason;
    return `remoteDropped=${stats.remoteDropped} `
        + `queueFull=${r.queueFull} faceClosed=${r.faceClosed} `
        + `unknownSubscriber=${r.unknownSubscriber} timeout=${r.timeout} `
        + `other=${r.other} notices=${stats.remoteDropNoticeCount}`;
}

function sumRemoteByReason(r) {
    return r.queueFull + r.faceClosed + r.unknownSubscriber
        + r.timeout + r.other;
}

async function main() {
    log(`opening session -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });

    try {
        // Stage 0 — fresh session, every M33 field is present and
        // reads as `0n`. This is the pre-M34 baseline; a future
        // regression that drops the fields would surface as
        // `undefined` and crash the strict-eq check below.
        const s0 = await sess.putStats();
        log(`stage 0 (fresh): ${fmtRemote(s0)}`);
        if (typeof s0.remoteDropped !== 'bigint') {
            throw new Error(`stage 0: remoteDropped missing/wrong type (got ${typeof s0.remoteDropped})`);
        }
        if (typeof s0.remoteDropNoticeCount !== 'bigint') {
            throw new Error(`stage 0: remoteDropNoticeCount missing/wrong type`);
        }
        if (!s0.remoteDropsByReason
            || typeof s0.remoteDropsByReason.queueFull !== 'bigint') {
            throw new Error(`stage 0: remoteDropsByReason missing / malformed`);
        }
        if (s0.remoteDropped !== 0n) {
            throw new Error(`stage 0: remoteDropped != 0n (got ${s0.remoteDropped})`);
        }
        if (s0.remoteDropNoticeCount !== 0n) {
            throw new Error(`stage 0: remoteDropNoticeCount != 0n`);
        }
        if (sumRemoteByReason(s0.remoteDropsByReason) !== 0n) {
            throw new Error(`stage 0: sum(remoteDropsByReason) != 0n`);
        }

        // Stage 1 — subscribe + publish a burst. On the LOCAL router
        // path this exercises the M18 `dropped` bump; the M33
        // `remoteDropped` should NOT bump on M33 MVP because no wire
        // delivery pipe is installed. Assert that inequality.
        const sub = await sess.subscribe(`${KEY}/**`);
        log(`stage 1: publishing ${N} messages to ${KEY}/burst`);
        const payload = new Uint8Array(256);
        for (let i = 0; i < N; i++) {
            try {
                await sess.put(`${KEY}/burst/${i}`, payload);
            } catch (e) {
                log(`put ${i} error (best-effort): ${e.message || e}`);
            }
        }

        // Give the local subscriber a chance to drain / any pending
        // pipeline settle.
        await new Promise((r) => setTimeout(r, 500));

        const s1 = await sess.putStats();
        log(`stage 1 (after burst): ${fmtRemote(s1)}`);
        log(`stage 1 (M18 aggregate): dropped=${s1.dropped} subDrops=${s1.subscriberDrops}`);

        // M33 primary invariant: sum matches total (trivially true
        // for a probe-workload where both are zero, but the check
        // is the invariant that MUST hold when M34 lights up the
        // pipe).
        if (sumRemoteByReason(s1.remoteDropsByReason) !== s1.remoteDropped) {
            throw new Error(
                `M33 invariant violation: sum(remoteDropsByReason)=${sumRemoteByReason(s1.remoteDropsByReason)}`
                + ` != remoteDropped=${s1.remoteDropped}`,
            );
        }

        // M34 wire is active: if the router observed any drops on
        // this session's face and the 250ms flush cadence has ticked
        // at least once, `remoteDropped` may be > 0n. Enforce the
        // notice-count monotonicity invariant here: any nonzero
        // remote-drop-count implies at least one DropNotice frame
        // was successfully applied (the aggregator elides empty
        // notices, so a nonzero count means a nonzero delta arrived).
        if (s1.remoteDropped > 0n && s1.remoteDropNoticeCount === 0n) {
            throw new Error(
                `M34 invariant violation: remoteDropped=${s1.remoteDropped} > 0`
                + ` but remoteDropNoticeCount=0 — a nonzero drop delta must be`
                + ` carried by at least one DropNotice frame`,
            );
        }
        // Give the router's 250ms flush cadence a couple of ticks
        // to fire in case there was any tail-end delivery, then
        // re-read for the summary log.
        await new Promise((r) => setTimeout(r, 600));
        const s1b = await sess.putStats();
        log(`stage 1b (after M34 flush window): ${fmtRemote(s1b)}`);

        // Stage 2 — resetPutStats should succeed and clear
        // remote counters too (the M33-addendum reset semantic).
        await sess.resetPutStats();
        const s2 = await sess.putStats();
        log(`stage 2 (after reset): ${fmtRemote(s2)}`);
        if (s2.remoteDropped !== 0n || s2.remoteDropNoticeCount !== 0n) {
            throw new Error(
                `stage 2: reset did not clear remote counters `
                + `(dropped=${s2.remoteDropped} notices=${s2.remoteDropNoticeCount})`,
            );
        }
        if (sumRemoteByReason(s2.remoteDropsByReason) !== 0n) {
            throw new Error(`stage 2: reset did not clear remoteDropsByReason`);
        }

        await sub.close();
        console.log(
            `m33-remote-drop-probe OK: remoteDropped=${s1b.remoteDropped} `
            + `remoteNotices=${s1b.remoteDropNoticeCount}`,
        );
    } finally {
        await sess.close();
    }
}

main().catch((e) => {
    console.error('m33-remote-drop-probe FAIL:', e);
    process.exit(1);
});
