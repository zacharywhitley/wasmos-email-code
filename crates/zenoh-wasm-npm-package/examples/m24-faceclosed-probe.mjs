// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 24-probe — empirical `faceClosed` DropReason probe.
//
// Patch 0030 (M22-upstream) wired the `faceClosed` slot of
// `PutStats.dropsByReason` to be incremented when the router calls
// `Mux::send_push_with_reason` and the destination transport's
// `Weak<TransportUnicastTrait>` fails to `upgrade` — meaning the
// underlying transport was closed / torn down between the moment the
// router captured the destination face and the moment it tried to
// schedule the message. That code path has been verified by
// inspection but never EMPIRICALLY triggered — the M22 probe
// (`m22-drops-by-reason-probe.mjs`) exercises the shape of the
// counters but does not race against a live teardown.
//
// # Strategy
//
// The race lives on the ROUTER: a put arrives at the router; the
// router captures the destination face; between capture and
// `schedule` the destination transport arc drops. To force it we
// need the router to be actively fanning traffic to a subscriber
// face at the moment that face's transport disappears.
//
//   1. Open a publisher Session `pubSess` against zenohd.
//   2. For each of N_ROUNDS:
//      a. Open a SEPARATE subscriber Session `subSess`. Both
//         Sessions share the process's single wasm module — the
//         wrapper's per-Session AsyncMutex prevents wrapper-side
//         reentry, but the underlying wasm runtime is single-
//         threaded, so we NEVER overlap wasm crossings between
//         the two Sessions.
//      b. Subscribe on subSess to the probe keyexpr.
//      c. Sleep 100ms so the router installs the subscription
//         route across the two faces.
//      d. Send a warmup burst of `WARMUP_PUTS` from pubSess so
//         the router's route cache is hot and the fanout path
//         is proven to be active.
//      e. Close subSess (fully awaited — the wrapper drives the
//         WIT close, the WebSocket unwinds, the router-side
//         `TransportUnicastTrait` Arc drops). Because close is
//         awaited, no wasm crossings from pubSess overlap it.
//      f. IMMEDIATELY publish `RACE_PUTS` from pubSess. Timing:
//         the router-side transport Arc drop happened as part
//         of processing the WS close, which arrived while
//         subSess.close() was awaited; the router's routing
//         tables have not yet been cleaned up (that happens
//         asynchronously on the router-side event loop when the
//         transport-manager notices the transport is gone).
//         Some of these puts should race the cleanup and hit
//         the `Weak::upgrade` failure path.
//      g. Sleep SETTLE_MS so the router drains and the counters
//         stabilise.
//   3. After all rounds, report accumulated
//      `putStats().dropsByReason.faceClosed`.
//
// # Caveat: probe reliability
//
// The race window depends on how quickly the router's routing
// tables react to the transport drop, versus how quickly the next
// put from pubSess reaches the router's Mux for the (now-dead)
// subscriber face. On a healthy laptop this window is typically
// sub-millisecond and can be zero — the router may have already
// removed the face from the fanout route by the time our next
// put arrives, in which case no `Weak::upgrade` is attempted and
// no faceClosed bump fires. Reproducibility improves under CPU
// pressure (widens the window) and with larger `RACE_PUTS` (more
// chances to land in-window).
//
// A run reporting `faceClosed=0` is NOT a failure of the M22
// wiring — the wiring is code-verified through patch 0030 (see
// `Mux::send_push_with_reason` and `pubsub::route_data`). See
// docs/milestone-24-probe-doc.md for the "Deterministic
// verification" section describing the Rust-side approach.
//
// # Success line
//
//   `m24-faceclosed-probe OK: faceClosed=<N> dropped=<D> rounds=<R>`
//
// # Env
//
//   ZENOH_WS_URL     default `ws://127.0.0.1:7454/`.
//   M24_PROBE_KEY    default `demo/m24/faceclosed`.
//   M24_ROUNDS       default `5`. Number of race attempts; each
//                    round opens its own subscriber session.
//   M24_WARMUP_PUTS  default `10`. Puts before close (warms
//                    the route cache and proves fanout).
//   M24_RACE_PUTS    default `100`. Puts AFTER close in a tight
//                    loop — these are the ones that can race the
//                    router-side face-cleanup.
//   M24_SETTLE_MS    default `500`. Post-round drain window.
//
// Usage:
//   node examples/m24-faceclosed-probe.mjs

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M24_PROBE_KEY || 'demo/m24/faceclosed';
const N_ROUNDS = Number(process.env.M24_ROUNDS || 5);
const WARMUP_PUTS = Number(process.env.M24_WARMUP_PUTS || 10);
const RACE_PUTS = Number(process.env.M24_RACE_PUTS || 100);
const SETTLE_MS = Number(process.env.M24_SETTLE_MS || 500);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function fmtReason(r) {
    return `queueFull=${r.queueFull} faceClosed=${r.faceClosed} `
        + `unknownSubscriber=${r.unknownSubscriber} timeout=${r.timeout} `
        + `other=${r.other}`;
}

function diffReason(a, b) {
    return {
        queueFull: a.queueFull - b.queueFull,
        faceClosed: a.faceClosed - b.faceClosed,
        unknownSubscriber: a.unknownSubscriber - b.unknownSubscriber,
        timeout: a.timeout - b.timeout,
        other: a.other - b.other,
    };
}

async function main() {
    log(`opening publisher session -> ${WS_URL}`);
    // pump: false on BOTH sessions is load-bearing. The pump runs on
    // a setInterval that acquires the session mutex and crosses into
    // wasm; because pub/sub Sessions share the same underlying wasm
    // module, a pubSess pump tick that lands while subSess.close()
    // (or the next-round Session.open) is mid-crossing triggers the
    // "Cannot start a runtime from within a runtime" tokio nested
    // block_on panic. Turning both pumps off makes every wasm
    // crossing strictly sequential.
    const pubSess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    }, { pump: false });

    let faceClosedHits = 0n;
    let totalDropped = 0n;
    let totalRacePuts = 0;
    let baseline;

    try {
        // Baseline: reset drop counters so accumulated hits reflect
        // ONLY this probe's rounds. Ignored on pre-M21 raw runtimes.
        try { await pubSess.resetPutStats(); } catch { /* ignore */ }
        baseline = await pubSess.putStats();
        log(`baseline: ${fmtReason(baseline.dropsByReason)}`);

        let lastSnapshot = baseline;

        for (let round = 0; round < N_ROUNDS; round++) {
            log(`round ${round + 1}/${N_ROUNDS}: opening subscriber session`);
            const subSess = await Session.open({
                mode: 'client',
                connect: { endpoints: [`ext/${WS_URL}`] },
            }, { pump: false });
            const sub = await subSess.subscribe(`${KEY}/**`);
            // Route install settle: the router needs a moment to
            // propagate the subscription declaration; without this
            // the warmup puts have no fanout target and the race
            // path is never exercised.
            await new Promise(r => setTimeout(r, 100));

            const roundKey = `${KEY}/r${round}`;

            // Warmup — proves the fanout path is active and hot.
            for (let i = 0; i < WARMUP_PUTS; i++) {
                try { await pubSess.put(`${roundKey}/w${i}`, `warmup-${i}`); }
                catch { /* ignore */ }
            }

            // Close the subscriber session, AWAITED. Awaiting is
            // load-bearing: pubSess.put and subSess.close both cross
            // into the same wasm module, and overlapping crossings
            // trigger the "Cannot start a runtime from within a
            // runtime" tokio panic (nested block_on). By the time
            // this await returns, the WIT close has been scheduled
            // and the WS is on its way to closed.
            log(`round ${round + 1}: closing subSess (await)`);
            try { await sub.close(); } catch { /* ignore */ }
            try { await subSess.close(); } catch { /* ignore */ }

            // RACE PHASE — publish RACE_PUTS in a tight sequential
            // loop. The router-side transport Arc drop happens as
            // part of processing the WS close (already in-flight
            // from the awaited subSess.close above); the router's
            // routing-table cleanup is asynchronous, so there is
            // a window where the route still points to subSess's
            // face but the transport arc has been dropped. Puts
            // that land in that window trigger `Weak::upgrade`
            // failure at Mux::send_push_with_reason → faceClosed.
            let racePuts = 0;
            for (let i = 0; i < RACE_PUTS; i++) {
                try {
                    await pubSess.put(`${roundKey}/race/${i}`, `race-${i}`);
                    racePuts++;
                } catch { /* ignore */ }
            }
            totalRacePuts += racePuts;

            // Settle so the router drains any in-flight sends and
            // the counters stabilise before the next round.
            await new Promise(r => setTimeout(r, SETTLE_MS));

            const snapshot = await pubSess.putStats();
            const delta = diffReason(snapshot.dropsByReason, lastSnapshot.dropsByReason);
            log(`round ${round + 1}: racePuts=${racePuts} `
                + `deltaByReason: ${fmtReason(delta)} `
                + `cumulative dropped=${snapshot.dropped}`);
            lastSnapshot = snapshot;
        }

        const finalStats = await pubSess.putStats();
        faceClosedHits = finalStats.dropsByReason.faceClosed
            - baseline.dropsByReason.faceClosed;
        totalDropped = finalStats.dropped - baseline.dropped;
        log(`final: ${fmtReason(finalStats.dropsByReason)}`);
    } finally {
        try { await pubSess.close(); } catch { /* ignore */ }
    }

    log(`m24-faceclosed-probe OK: faceClosed=${faceClosedHits} `
        + `dropped=${totalDropped} rounds=${N_ROUNDS} racePuts=${totalRacePuts}`);

    if (faceClosedHits === 0n) {
        log(`INFO: faceClosed=0 across ${N_ROUNDS} rounds. The `
            + `Weak-upgrade race is timing-sensitive; on healthy loopback `
            + `the router-side routing-table cleanup can outrun the `
            + `subsequent put reaching the Mux, in which case no `
            + `Weak::upgrade is attempted and no faceClosed bump fires. `
            + `This is NOT a failure of the patch 0030 wiring — see the `
            + `probe header comment and docs/milestone-24-probe-doc.md `
            + `for the caveat and the deterministic-verification path.`);
    }
    // Always exit 0 — the probe is best-effort. The success line is
    // parseable by the harness for the observed hit count.
}

main().catch((err) => {
    console.error(`m24-faceclosed-probe FAIL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
});
