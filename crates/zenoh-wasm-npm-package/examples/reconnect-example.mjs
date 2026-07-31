// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 8 — reconnect-example.mjs
//
// Demonstrates the reconnect state machine (Session.open({ reconnect:
// { enabled: true } })). The example:
//
//   1. Opens a Session with reconnect enabled.
//   2. Subscribes to `demo/m8/**`.
//   3. Publishes a first sample; waits for its echo.
//   4. Registers onDisconnect + onReconnect handlers.
//   5. When ZENOH_M8_KILL_ZENOHD is set, expects the operator (or the
//      turnkey script) to kill and restart zenohd during the loop.
//      The example detects the disconnect via the handler, waits for
//      the reconnect handler to fire, publishes a second sample,
//      waits for its echo.
//   6. Closes via closeAsync(5000) — awaitable teardown (M8).
//
// The turnkey script `scripts/m8-cleanup-e2e.sh` drives this
// end-to-end, killing and restarting zenohd from the orchestrator so
// the example can observe both handlers firing.
//
// Standalone run (manual):
//   1. Launch zenohd on ws://127.0.0.1:7451:
//        cargo run --release --package zenohd -- \
//          --no-multicast-scouting -l ws/127.0.0.1:7451
//   2. In another shell:
//        node examples/reconnect-example.mjs
//   3. Kill zenohd (Ctrl-C), then restart it — the example should
//      log `[reconnect] onReconnect` after backoff and complete.

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7451/';
const KEY = 'demo/m8/echo';
const SEL = 'demo/m8/**';
const KILL_MODE = !!process.env.ZENOH_M8_KILL_ZENOHD;
const DISCONNECT_TIMEOUT_MS = Number(process.env.ZENOH_M8_DISCONNECT_TIMEOUT_MS || 30000);
const RECONNECT_TIMEOUT_MS = Number(process.env.ZENOH_M8_RECONNECT_TIMEOUT_MS || 30000);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function readOne(sub, label, timeoutMs = 5000) {
    const start = Date.now();
    for await (const sample of sub) {
        log(`  [${label}] got sample: ${payloadAsString(sample)}`);
        return sample;
    }
    // AsyncIterator returned — subscription closed unexpectedly.
    if (Date.now() - start > timeoutMs) {
        throw new Error(`${label}: sub exhausted after ${timeoutMs}ms`);
    }
    return null;
}

async function waitForEvent(kind, session, timeoutMs) {
    return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
            reject(new Error(`Timed out waiting for ${kind} event after ${timeoutMs}ms`));
        }, timeoutMs);
        if (kind === 'disconnect') {
            const unsub = session.onDisconnect((info) => {
                clearTimeout(timer);
                unsub();
                resolve(info);
            });
        } else {
            const unsub = session.onReconnect((info) => {
                clearTimeout(timer);
                unsub();
                resolve(info);
            });
        }
    });
}

async function main() {
    log(`[reconnect] opening session with reconnect enabled to ${WS_URL}`);
    const sess = await Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${WS_URL}`] },
        },
        {
            reconnect: {
                enabled: true,
                maxRetries: 30,
                backoffMs: 500,
                maxBackoffMs: 5000,
            },
        },
    );
    log('[reconnect] session opened');

    const sub = await sess.subscribe(SEL);
    log(`[reconnect] subscribed to ${SEL}`);

    // Round 1 — publish + echo (steady state)
    const first = 'hello-m8-before-disconnect';
    await sess.put(KEY, first);
    log(`[reconnect] round-1 put ${JSON.stringify(first)}`);
    let got = null;
    for await (const sample of sub) {
        got = payloadAsString(sample);
        log(`[reconnect] round-1 got: ${JSON.stringify(got)}`);
        break;
    }
    if (got !== first) throw new Error(`round-1 mismatch: ${JSON.stringify(got)} !== ${JSON.stringify(first)}`);
    log('[reconnect] round-1 OK');

    if (!KILL_MODE) {
        log('[reconnect] ZENOH_M8_KILL_ZENOHD not set — skipping disconnect roundtrip');
        await sess.closeAsync(5000);
        log('[reconnect] closed cleanly (closeAsync)');
        console.log('reconnect roundtrip OK (single-round mode)');
        return;
    }

    log('[reconnect] waiting for the orchestrator to kill zenohd (expect onDisconnect)');
    const disconnectPromise = waitForEvent('disconnect', sess, DISCONNECT_TIMEOUT_MS);
    const reconnectPromise = waitForEvent('reconnect', sess, RECONNECT_TIMEOUT_MS);

    const dc = await disconnectPromise;
    log(`[reconnect] onDisconnect fired: ${JSON.stringify(dc)}`);

    log('[reconnect] waiting for onReconnect (orchestrator should restart zenohd)');
    const rc = await reconnectPromise;
    log(`[reconnect] onReconnect fired: ${JSON.stringify(rc)}`);

    // Round 2 — publish + echo (post-reconnect)
    const second = 'hello-m8-after-reconnect';
    // Give upstream Zenoh a moment to settle after the reconnect.
    await new Promise((r) => setTimeout(r, 500));
    await sess.put(KEY, second);
    log(`[reconnect] round-2 put ${JSON.stringify(second)}`);
    got = null;
    for await (const sample of sub) {
        got = payloadAsString(sample);
        log(`[reconnect] round-2 got: ${JSON.stringify(got)}`);
        break;
    }
    if (got !== second) throw new Error(`round-2 mismatch: ${JSON.stringify(got)} !== ${JSON.stringify(second)}`);
    log('[reconnect] round-2 OK — reconnect + re-subscribe verified');

    await sess.closeAsync(5000);
    log('[reconnect] closed cleanly (closeAsync)');
    console.log('reconnect roundtrip OK');
}

try {
    await main();
    process.exit(0);
} catch (e) {
    console.error('reconnect example FAIL:', e && e.stack ? e.stack : e);
    process.exit(1);
}
