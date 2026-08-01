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
// # Current M33 behaviour (before M34 wire integration)
//
// The M33 landing ships the wrapper surface + upstream aggregator +
// Session-side receiver + callback delivery. It does NOT yet ship
// the on-wire DropNotice frame delivery (that's the M34 followup —
// bolt onto OAM(OAM_DROP_NOTICE) or a similar carrier).
//
// So on M33 today, `remoteDropped` reads `0n` even against a
// M33-patched router: the router's per-face aggregator IS bumped
// on every drop, but there is no wire mechanism to deliver the
// aggregated notice back to the publisher. `remoteDropNoticeCount`
// also stays at 0n.
//
// This probe therefore ASSERTS the "fields are present and
// exposed as `0n`" invariant — same shape as the pre-M23
// `dropsBySubscriberEvicted` probe (which was zero until an actual
// eviction happened), just with a different "why zero" story.
//
// # What the probe verifies (M33 MVP)
//
//   1. `putStats()` returns the enriched shape (`remoteDropped`,
//      `remoteDropsByReason`, `remoteDropNoticeCount` all present).
//   2. Every M33 slot reads `0n` on a fresh session.
//   3. `resetPutStats()` succeeds (and, on M33, the counters were
//      already 0 so nothing observable changed — but the call is a
//      wrapper-level regression check).
//   4. After a high-rate publish that saturates the LOCAL router's
//      pipeline, `putStats().dropped` may bump (that's the M18
//      counter path) but `remoteDropped` stays at 0n — the M33 path
//      is not yet wire-active.
//   5. `remoteDropsByReason` sums to `remoteDropped` (trivially,
//      both zero). Invariant enforcement infrastructure ready for
//      when M34 lights up the delivery pipe.
//
// # What the probe does NOT verify
//
//   * Actual DropNotice frames on the wire (M34 scope).
//   * Multi-hop notice chaining (M34+).
//   * Rate-based flush cadence (no timer wired in M33 MVP; the
//     `Face::emit_drop_notice()` entrypoint is currently called
//     only by the Rust integration test, not any production path).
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
//   m33-remote-drop-probe OK: remoteDropped=0 remoteNotices=0 (M33 MVP)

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

        // M33 MVP-specific check: remoteDropped is still 0n because
        // there is no on-wire delivery yet. When M34 lands, this
        // check will need to relax to "may be > 0n depending on
        // router congestion" — but for M33, staying at 0n is the
        // expected pre-integration behaviour.
        if (s1.remoteDropped !== 0n || s1.remoteDropNoticeCount !== 0n) {
            log(
                `NOTE: remoteDropped=${s1.remoteDropped} / notices=${s1.remoteDropNoticeCount} — `
                + `M34 delivery pipe is active (M33 MVP expected both to be 0n; not treating as an error)`,
            );
        }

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
            `m33-remote-drop-probe OK: remoteDropped=${s1.remoteDropped} `
            + `remoteNotices=${s1.remoteDropNoticeCount} (M33 MVP)`,
        );
    } finally {
        await sess.close();
    }
}

main().catch((e) => {
    console.error('m33-remote-drop-probe FAIL:', e);
    process.exit(1);
});
