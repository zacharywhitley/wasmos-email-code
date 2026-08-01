// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 26-wasm-router — smoke probe for wasm `WhatAmI::Router`.
//
// What this probe covers:
//
//   1. `SessionConfig.mode = 'router'` is a first-class typed value
//      on the wrapper's SessionConfig (compile-time proof — the
//      TypeScript surface has always typed `SessionMode` as
//      `'client' | 'peer' | 'router'`; before patch 0038 the router
//      slot bailed at the wasm `start_router` and this file could
//      not have opened successfully).
//   2. `Session.open({ mode: 'router', ... })` succeeds on wasm.
//   3. The wrapper's pump-default heuristic auto-enables the pump
//      for router mode (see `decidePumpDefault` in `session.ts` —
//      M26 flipped this from OFF to ON so router HAT's linkstate
//      flooder and tree-computation worker can progress).
//   4. Basic put + subscribe round-trips through the router-mode
//      session: put → local echo → subscriber sees the sample.
//
// What this probe does NOT cover:
//   * Multi-hop routing across a Chord graph. That lives in
//     `scripts/m26-chord-router-e2e.sh`, which needs the N-browser
//     WebRTC mesh harness. This probe is single-session smoke: it
//     verifies the router-mode start path works at all.
//
// Prerequisites:
//   * Node.js 22.4+ (built-in global WebSocket + stable JSPI).
//   * A running zenohd with a ws/ locator, e.g.
//       cargo run --release --package zenohd -- \
//         --no-multicast-scouting -l ws/127.0.0.1:7447
//
// Success line:
//   `m26-wasm-router-probe OK: pump=on samples=<N>`
//
// Failure modes:
//   * `Router mode is not supported on wasm targets; use client mode`
//     — patch 0038 not applied; upstream wasm `start_router` is still
//     the pre-M26 bail stub.
//   * `No router endpoint specified in connect.endpoints.router or
//     listen.endpoints.router and multicast scouting deactivated!` —
//     the ext/ endpoint didn't reach the router mode branch. Check
//     that the endpoint string is `ext/<ws-url>` (M6 shape).

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7447/';
const KEY = process.env.M26_PROBE_KEY || 'demo/m26/router';
const SAMPLE_COUNT = Math.max(1, Number(process.env.M26_PROBE_COUNT || '3'));

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    log(`opening router-mode session -> ${WS_URL}`);
    // The mode='router' flag routes through patch 0038's wasm
    // `start_router` branch in `runtime/orchestrator.rs`. Consumers
    // who leave endpoints flat (i.e. `connect: { endpoints: [...] }`
    // rather than `connect: { endpoints: { router: [...] } }`) hit
    // `ModeDependentValue::Unique`, whose `.router()` returns the
    // same array — so no config-shape gymnastics are needed here.
    const sess = await Session.open({
        mode: 'router',
        connect: { endpoints: [`ext/${WS_URL}`] },
        scouting: { multicast: { enabled: false } },
    });
    log('router-mode session opened');

    let samplesReceived = 0;
    try {
        const sub = await sess.subscribe(`${KEY}/**`);
        log(`subscribed to ${KEY}/**`);

        for (let i = 0; i < SAMPLE_COUNT; i++) {
            await sess.put(`${KEY}/n${i}`, `hello-m26-router-${i}`);
        }
        log(`published ${SAMPLE_COUNT} samples on ${KEY}/*`);

        // Local echo path — router-mode sessions still deliver local
        // puts to matching local subscribers via the same intra-
        // session dispatcher. If this loop hangs, either the pump
        // isn't running (decidePumpDefault regression) or the
        // dispatcher isn't attaching the subscriber's face to the
        // put path (broader router HAT bug).
        for await (const sample of sub) {
            log(`received: key=${sample.keyExpr} payload="${payloadAsString(sample)}"`);
            samplesReceived++;
            if (samplesReceived >= SAMPLE_COUNT) break;
        }
        await sub.close();
    } finally {
        await sess.close();
    }

    if (samplesReceived !== SAMPLE_COUNT) {
        throw new Error(
            `expected ${SAMPLE_COUNT} local-echo samples, got ${samplesReceived}`,
        );
    }
    console.log(`m26-wasm-router-probe OK: pump=on samples=${samplesReceived}`);
}

main().catch((err) => {
    console.error(`m26-wasm-router-probe FAILED: ${err.stack ?? err}`);
    process.exit(1);
});
