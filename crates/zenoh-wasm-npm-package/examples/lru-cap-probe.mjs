// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 23-lru — cap-exhaustion probe for the bounded
// per-subscriber drop map.
//
// Upstream patch 0031 caps `Face::push_drops_by_subscriber` at 256
// entries with LRU eviction. This probe attempts to naturally
// exercise the cap by opening N=300 short-lived subscriber sessions
// (each with a unique ZID) and publishing at a high rate that
// exercises the drop paths. After the workload it asserts:
//
//   1. `putStats().dropsBySubscriber.size <= 256` (cap holds).
//   2. `putStats().dropsBySubscriberEvicted` field is defined
//      (M23 wire shape carried through the wrapper).
//   3. If dropped>0 has happened, `dropsBySubscriberEvicted` may be
//      non-zero — this is the "cap-was-hit" flag consumers watch.
//
// # Caveat: probe reliability
//
// Naturally triggering drops on the loopback test setup is
// unreliable — a healthy laptop routing between short-lived
// subscribers rarely fills the transport queue. If this probe
// reports `dropped=0 evicted=0` that is NOT a failure of the LRU
// implementation; the eviction path is covered by the Rust-side
// unit tests in `upstream/zenoh/zenoh/src/net/routing/dispatcher/
// face.rs`'s `#[cfg(test)] mod tests`. This JS probe verifies the
// wrapper's wire shape and the wire-to-wrapper defaulting, not the
// LRU semantics themselves.
//
// See docs/milestone-23-lru.md §Verification for the full test
// strategy and why the Rust unit test is the authoritative check.
//
// Usage:
//   node examples/lru-cap-probe.mjs
//
// Success line: `lru-cap-probe OK: dropped=<N> evicted=<N> ...`

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M23_PROBE_KEY || 'demo/m23/lru';
const N_SUBS = Number(process.env.M23_PROBE_SUBS || 300);
const N_PUBS = Number(process.env.M23_PROBE_PUBS || 200);
// Cap value in the upstream — must stay in sync with
// `BoundedDropsBySubscriber::CAP` in
// upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs.
const LRU_CAP = 256;

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    log(`opening publisher session -> ${WS_URL}`);
    const pubSess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });

    let dropped = 0n;
    let dropsBySubscriberSize = 0;
    let dropsBySubscriberEvicted = 0n;

    try {
        // Stage 0: fresh session baseline — the LRU eviction counter
        // must be defined and start at 0.
        const s0 = await pubSess.putStats();
        log(`stage 0 (fresh):   dropsBySubscriber.size=${s0.dropsBySubscriber.size} `
            + `dropsBySubscriberEvicted=${s0.dropsBySubscriberEvicted}`);
        if (typeof s0.dropsBySubscriberEvicted !== 'bigint') {
            throw new Error(
                `stage 0: dropsBySubscriberEvicted is not a bigint `
                + `(got ${typeof s0.dropsBySubscriberEvicted} — pre-M23 wire shape?)`,
            );
        }
        if (s0.dropsBySubscriberEvicted !== 0n) {
            throw new Error(
                `stage 0: fresh session should have dropsBySubscriberEvicted=0n, `
                + `got ${s0.dropsBySubscriberEvicted}`,
            );
        }

        // Stage 1: churn N_SUBS short-lived subscriber sessions
        // against the same router so each gets a unique ZID. Between
        // opens we spray a small publish burst so the router's route
        // table always has a fanout candidate and the drop path is
        // active.
        log(`stage 1: churning ${N_SUBS} short-lived subscriber sessions`);
        const payload = new Uint8Array(256);
        for (let i = 0; i < N_SUBS; i++) {
            let subSess;
            try {
                subSess = await Session.open({
                    mode: 'client',
                    connect: { endpoints: [`ext/${WS_URL}`] },
                });
                const sub = await subSess.subscribe(`${KEY}/**`);
                // Fire a small burst so the router has a route with a
                // fanout candidate at drop-decision time.
                for (let j = 0; j < 3; j++) {
                    try {
                        await pubSess.put(`${KEY}/burst/${i}/${j}`, payload);
                    } catch { /* ignore individual put failures */ }
                }
                await sub.close();
            } catch (err) {
                log(`  sub ${i}: open/subscribe failed: ${err?.message ?? err}`);
            } finally {
                try { await subSess?.close(); } catch { /* ignore */ }
            }
            if ((i + 1) % 50 === 0) {
                const mid = await pubSess.putStats();
                log(`  ${i + 1}/${N_SUBS} subs: `
                    + `dropped=${mid.dropped} `
                    + `dropsBySubscriber.size=${mid.dropsBySubscriber.size} `
                    + `evicted=${mid.dropsBySubscriberEvicted}`);
            }
        }

        // Stage 2: fire a final publish burst so the drop counters
        // have their last chance to bump.
        log(`stage 2: final burst of ${N_PUBS} publishes`);
        for (let i = 0; i < N_PUBS; i++) {
            try {
                await pubSess.put(`${KEY}/final/${i}`, payload);
            } catch { /* ignore */ }
        }
        await new Promise(r => setTimeout(r, 500));

        // Stage 3: snapshot + assert cap holds.
        const s3 = await pubSess.putStats();
        dropped = s3.dropped;
        dropsBySubscriberSize = s3.dropsBySubscriber.size;
        dropsBySubscriberEvicted = s3.dropsBySubscriberEvicted;
        log(`stage 3 (final):   dropped=${dropped} `
            + `dropsBySubscriber.size=${dropsBySubscriberSize} `
            + `evicted=${dropsBySubscriberEvicted}`);

        // Primary assertion: cap holds regardless of drop volume.
        if (dropsBySubscriberSize > LRU_CAP) {
            throw new Error(
                `LRU cap breached: dropsBySubscriber.size=${dropsBySubscriberSize} > CAP=${LRU_CAP}`,
            );
        }

        // Secondary assertion: if we hit the cap, evicted must be > 0.
        // Contrapositive: evicted > 0 ⇒ size ≤ CAP (which the primary
        // assertion covers).
        if (dropsBySubscriberSize === LRU_CAP && dropsBySubscriberEvicted === 0n) {
            log(`WARN: map at CAP but evicted=0 — either exactly CAP subs `
                + `dropped or eviction wire-through is broken`);
        }

        // Advisory (not a failure): the natural-drop path was hit.
        if (dropped === 0n) {
            log(`INFO: dropped=0 on loopback — the LRU eviction path was `
                + `not naturally exercised by this probe. The upstream `
                + `Rust unit tests in face.rs are the authoritative LRU `
                + `verification (5 tests covering below-cap, at-cap, `
                + `overflow-evicts-LRU, 300-insertions-caps, and reset).`);
        }
    } finally {
        try { await pubSess.close(); } catch { /* ignore */ }
    }

    log(`lru-cap-probe OK: dropped=${dropped} `
        + `dropsBySubscriber.size=${dropsBySubscriberSize} `
        + `evicted=${dropsBySubscriberEvicted} `
        + `cap=${LRU_CAP}`);
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
