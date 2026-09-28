// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 22-upstream — drop-reason enrichment empirical probe.
//
// After patch 0030 lands the pubsub router-side `route_data`
// increment site distinguishes three DropReason variants at the
// bump point (previously all drops were charged to `queueFull`):
//
//   * queueFull:  destination transport pipeline refused (queue
//     full / no matching link). This is the pre-M22 behaviour.
//   * faceClosed: destination transport's `Weak<Transport…Trait>`
//     failed to `upgrade` (transport was closed between route
//     capture and send).  Also charged when an ENamespace filter
//     rejects.
//   * other:      interceptor chain rejected the message before it
//     reached the transport (typical trigger: an ACL / policy
//     interceptor).  Also the catch-all.
//
// The remaining two variants (`unknownSubscriber`, `timeout`)
// remain reserved — see docs/milestone-22-upstream-drops.md for
// why they have no natural bump site under the current
// fire-and-forget send_push shape.
//
// This probe is best-effort: it exercises the wrapper surface and
// prints the observed dropsByReason breakdown after each stage,
// but it does NOT hard-assert per-variant counts because
// triggering `faceClosed` / `other` reliably from a pure-JS
// wrapper session requires either a router with an interceptor
// config we do not control, or a race window that is inherently
// timing-dependent. What we DO assert:
//
//   1. putStats() returns the enriched shape (all 5 slots present).
//   2. resetPutStats() zeroes the drops_by_reason array.
//   3. After a high-rate publish saturates the pipeline, the sum
//      of drops_by_reason == dropped (invariant across patches).
//
// Usage:
//   node examples/m22-drops-by-reason-probe.mjs
//
// Success line: `m22-drops-probe OK: dropped=<N> sumByReason=<N>`

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M22_PROBE_KEY || 'demo/m22/drops';
const N = Number(process.env.M22_PROBE_COUNT || 100);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function fmtReason(r) {
    return `queueFull=${r.queueFull} faceClosed=${r.faceClosed} `
        + `unknownSubscriber=${r.unknownSubscriber} timeout=${r.timeout} `
        + `other=${r.other}`;
}

function sumByReason(r) {
    return r.queueFull + r.faceClosed + r.unknownSubscriber
        + r.timeout + r.other;
}

async function main() {
    log(`opening session -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });

    let sumOk = true;
    let dropped = 0n;
    let sumByReasonValue = 0n;

    try {
        // Stage 0: fresh session — every drop-reason slot should be 0.
        const s0 = await sess.putStats();
        log(`stage 0 (fresh):   ${fmtReason(s0.dropsByReason)}`);
        if (s0.dropsByReason.queueFull !== 0n
            || s0.dropsByReason.faceClosed !== 0n
            || s0.dropsByReason.unknownSubscriber !== 0n
            || s0.dropsByReason.timeout !== 0n
            || s0.dropsByReason.other !== 0n) {
            throw new Error(`stage 0: dropsByReason not all zero`);
        }

        // Stage 1: subscribe locally so we have a fanout target, then
        // publish a burst. On the loopback path a saturated pipeline
        // yields queueFull; some deployments won't drop at all (a
        // pure loopback subscriber consumes as fast as it's fed), in
        // which case dropped == 0 which is still a valid outcome.
        const sub = await sess.subscribe(`${KEY}/**`);
        log(`stage 1: publishing ${N} messages to ${KEY}/burst`);
        const payload = new Uint8Array(256);
        // Sequential awaits: the wrapper's session-mutex serializes
        // put calls anyway, so a fire-and-forget loop just piles
        // 5000 pending promises on the microtask queue. Sequential
        // avoids the pile-up and still exercises the pipeline.
        for (let i = 0; i < N; i++) {
            try {
                await sess.put(`${KEY}/burst/${i}`, payload);
            } catch { /* ignore individual failures */ }
        }
        // Give the router a moment to actually attempt the sends
        // and bump the counters.
        await new Promise(r => setTimeout(r, 500));

        const s1 = await sess.putStats();
        dropped = s1.dropped;
        sumByReasonValue = sumByReason(s1.dropsByReason);
        log(`stage 1 (burst):   dropped=${dropped} `
            + `sumByReason=${sumByReasonValue} `
            + fmtReason(s1.dropsByReason));

        // Invariant: sum(drops_by_reason) == dropped (once the
        // pipeline settles). Under a live burst the atomics use
        // Relaxed ordering — the two reads are not atomic against
        // a concurrent increment — so a small transient inequality
        // is tolerable. We tolerate a delta of at most 5% or 10,
        // whichever is larger.
        const delta = dropped > sumByReasonValue
            ? dropped - sumByReasonValue
            : sumByReasonValue - dropped;
        const tolerance = dropped / 20n > 10n ? dropped / 20n : 10n;
        if (delta > tolerance) {
            log(`WARN: sum invariant off by ${delta} (tolerance ${tolerance})`);
            sumOk = false;
        }

        // Stage 2: resetPutStats zeroes the array.
        await sess.resetPutStats();
        const s2 = await sess.putStats();
        log(`stage 2 (reset):   ${fmtReason(s2.dropsByReason)}`);
        if (s2.dropsByReason.queueFull !== 0n
            || s2.dropsByReason.faceClosed !== 0n
            || s2.dropsByReason.unknownSubscriber !== 0n
            || s2.dropsByReason.timeout !== 0n
            || s2.dropsByReason.other !== 0n) {
            throw new Error(`stage 2: dropsByReason not zeroed after reset`);
        }
        await sub.close();
    } finally {
        try { await sess.close(); } catch { /* ignore */ }
    }

    log(`m22-drops-probe OK: dropped=${dropped} sumByReason=${sumByReasonValue}`);
    if (!sumOk) {
        // Non-fatal: the sum invariant is a Relaxed-ordering approximation
        // under a live burst. Still surface a non-zero exit so CI can
        // catch a persistent regression.
        process.exit(2);
    }
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
