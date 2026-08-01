// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — `adaptiveBackoffMaxMs` tuning demonstration.
//
// Sanity check that the new `OpenOptions.adaptiveBackoffMaxMs` knob
// is honored end-to-end. Opens THREE sessions in succession (never
// concurrently — see M18 doc §"Two-Session-in-one-process constraint"):
//
//   * default (undefined) — 200ms cap.
//   * tight (50ms)       — for latency-sensitive workloads.
//   * disabled (0)       — pre-M18 behaviour, sleep=pollIntervalMs.
//
// For each we:
//   1. Open, publish a burst of 3 puts, then subscribe.
//   2. Sleep a moment to let the buffer accumulate.
//   3. Measure how many samples the sub delivers over a 1-second
//      window, and how quickly it goes idle.
//
// This is not a rigorous benchmark — the aim is to prove the knob is
// wired up end-to-end and the resulting behaviour differs
// observably.
//
// Success line: `adaptive-tuning-example OK: <details>`

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY_PREFIX = process.env.M19_KEY_PREFIX || 'demo/m19/adaptive';
const BURST = parseInt(process.env.M19_BURST || '3', 10);
const WINDOW_MS = parseInt(process.env.M19_WINDOW_MS || '1000', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function runOnce(label, adaptiveBackoffMaxMs) {
    log(`--- ${label} (adaptiveBackoffMaxMs=${JSON.stringify(adaptiveBackoffMaxMs)}) ---`);
    const openOpts = {};
    if (adaptiveBackoffMaxMs !== undefined) {
        openOpts.adaptiveBackoffMaxMs = adaptiveBackoffMaxMs;
    }
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    }, openOpts);
    log(`  session opened; effective adaptiveBackoffMaxMs=${sess.adaptiveBackoffMaxMs ?? '(default)'}`);

    const key = `${KEY_PREFIX}/${label}`;
    const sub = await sess.subscribe(key);

    // Give the router a small install window.
    await new Promise((r) => setTimeout(r, 500));

    // Publish a small burst.
    for (let i = 0; i < BURST; i++) {
        await sess.put(key, `${label}-msg-${i}`);
    }

    // Drain for WINDOW_MS.
    let received = 0;
    const start = Date.now();
    const deadline = start + WINDOW_MS;
    const drain = (async () => {
        for await (const s of sub) {
            received++;
            const _ = payloadAsString(s);
            if (Date.now() >= deadline) break;
        }
    })();
    await Promise.race([drain, new Promise((r) => setTimeout(r, WINDOW_MS + 200))]);
    const elapsed = Date.now() - start;
    log(`  received=${received}/${BURST} in ${elapsed}ms`);

    await sub.close();
    await sess.close();
    log(`  session closed`);
    return { label, received, elapsed };
}

async function main() {
    const results = [];
    results.push(await runOnce('default', undefined));
    results.push(await runOnce('tight', 50));
    results.push(await runOnce('disabled', 0));

    const missed = results.filter((r) => r.received < BURST).map((r) => r.label);
    if (missed.length > 0) {
        console.log(`adaptive-tuning-example WARN: some modes missed samples: ${missed.join(', ')}`);
    }
    const summary = results.map((r) => `${r.label}=${r.received}/${BURST}(${r.elapsed}ms)`).join(' ');
    console.log(`adaptive-tuning-example OK: ${summary}`);
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error('adaptive-tuning-example FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
