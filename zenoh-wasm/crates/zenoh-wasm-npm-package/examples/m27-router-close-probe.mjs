// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 27 — router-mode close semantics smoke probe.
//
// Companion to `m26-wasm-router-probe.mjs`. Once patch 0040 unblocks
// `Session.open({ mode: 'router' })`, we still need to verify that
// closing a router-mode session terminates cleanly — router HAT adds
// a `TreesComputationWorker::spawn_abortable` task
// (`upstream/zenoh/zenoh/src/net/routing/hat/router/mod.rs`) that
// wasn't exercised by any pre-M27 close-path test.
//
// What this probe covers:
//   1. `Session.open({ mode: 'router' })` succeeds (patch 0040).
//   2. `session.close()` returns Ok without hanging.
//   3. Node.js process exits without needing --force / SIGKILL —
//      the router HAT's TreesComputationWorker task honours the
//      runtime's cancellation token when the session drops. If any
//      spawned task remained pending (`TerminatableTask` not aborted,
//      `tokio::task::JoinHandle` leaked, etc.) the wasm session
//      component would keep the tokio runtime alive and Node's
//      process termination would block on it.
//
// What this probe does NOT cover:
//   * Multi-hop routing across a Chord graph — the Chord mesh e2e
//     script (`scripts/m26-chord-router-e2e.sh`) requires the browser
//     harness. This probe is single-session smoke.
//   * `close-async(timeout_ms)` with a router-mode session — see
//     `scripts/m8-cleanup-e2e.sh` for the M8 close-async coverage;
//     this probe uses the fast fire-and-signal `close()` path.
//
// Prerequisites:
//   * Node.js 22.4+
//   * A running zenohd with a ws/ locator, e.g.
//       ./upstream/zenoh/target/release/zenohd \
//         --listen tcp/127.0.0.1:0 --listen ws/127.0.0.1:7447 \
//         --no-multicast-scouting
//
// Success line:
//   `m27-router-close-probe OK: opened, put, sub, closed cleanly`
//
// Failure modes:
//   * If open hangs — patch 0040 not applied (see docs/
//     milestone-27-router-unblock.md).
//   * If close hangs — router HAT's TreesComputationWorker isn't
//     honouring the cancellation token; task lifecycle bug.
//   * If the process needs SIGKILL — same as above, but harder to
//     diagnose; usually a spawned task with no cancellation token.

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7447/';
const KEY = process.env.M27_PROBE_KEY || 'demo/m27/close';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    log(`open: router-mode session -> ${WS_URL}`);
    const openStart = Date.now();
    const sess = await Session.open({
        mode: 'router',
        connect: { endpoints: [`ext/${WS_URL}`] },
        scouting: { multicast: { enabled: false } },
    });
    log(`open: session opened in ${Date.now() - openStart}ms`);

    // Quick sanity check that the router-mode session is functional:
    // put + local-echo subscribe.
    const sub = await sess.subscribe(`${KEY}/**`);
    await sess.put(`${KEY}/one`, 'router-close-probe');
    let got = false;
    for await (const sample of sub) {
        log(`recv: key=${sample.keyExpr} payload="${payloadAsString(sample)}"`);
        got = true;
        break;
    }
    if (!got) {
        throw new Error('expected 1 local-echo sample, got 0');
    }
    await sub.close();

    // Fast close. patch 0012's Drop + patch 0020's close_wasm_sync
    // are shared with client/peer mode; the M27 concern is whether
    // router HAT's `TreesComputationWorker` (spawn_abortable) also
    // observes the same cancellation-token pathway.
    log(`close: session.close()`);
    const closeStart = Date.now();
    await sess.close();
    log(`close: returned in ${Date.now() - closeStart}ms`);

    console.log(`m27-router-close-probe OK: opened, put, sub, closed cleanly`);
}

main().catch((err) => {
    console.error(`m27-router-close-probe FAILED: ${err.stack ?? err}`);
    process.exit(1);
});
