// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 9 — presence-app publisher (one simulated user per process).
//
// Opens a Zenoh client session, declares a queryable at
// `presence/<userId>/profile` that replies with `{userId, displayName,
// joinedAtMs}`, and publishes a heartbeat every HEARTBEAT_MS ms on
// `presence/<userId>/beat` containing `{userId, sequence, tsMs}`.
//
// Also publishes an initial "online" status on `presence/<userId>/status`
// and, on SIGTERM/SIGINT, publishes "offline" and closeAsyncs the
// session so the router sees us leave promptly.
//
// Usage:
//   node publisher.mjs --user alice --router ws://127.0.0.1:7451/
//                      [--rate 3] [--display-name "Alice"]
//
// Env:
//   ZENOH_WS_URL — default router url when --router is not given.
//
// This process is the "app" a real consumer would write for one user
// device. The orchestrator spawns N of these to simulate a room.

import { Session, ZenohSessionError } from '@tegmentum/zenoh-wasm';

// ---- args ------------------------------------------------------------
function argv(name, fallback) {
    const i = process.argv.indexOf(`--${name}`);
    if (i >= 0 && i + 1 < process.argv.length) return process.argv[i + 1];
    return fallback;
}
const USER_ID = argv('user', 'anon');
const DISPLAY_NAME = argv('display-name', USER_ID);
const ROUTER = argv('router', process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7453/');
const HEARTBEAT_HZ = Number(argv('rate', '1'));
const HEARTBEAT_MS = Math.max(50, Math.round(1000 / HEARTBEAT_HZ));

const KEY_BEAT = `presence/${USER_ID}/beat`;
const KEY_STATUS = `presence/${USER_ID}/status`;
const KEY_PROFILE = `presence/${USER_ID}/profile`;

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] pub[${USER_ID}] ${msg}`);
}

// ---- main ------------------------------------------------------------
let sess;
let queryable;
let queryablePump; // background task draining incoming queries
let heartbeat;
let sequence = 0;
let closing = false;

async function main() {
    log(`opening session to ${ROUTER}`);
    sess = await Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${ROUTER}`] },
        },
        {
            // We want each publisher process to survive a brief zenohd
            // hiccup — a real "user device" would reconnect rather
            // than exit.
            reconnect: {
                enabled: true,
                maxRetries: 30,
                backoffMs: 500,
                maxBackoffMs: 5000,
            },
        },
    );
    log('session opened');

    // Announce presence. This is a plain put; the app's "did user
    // <X> join?" event stream is `presence/*/status`.
    await sess.put(KEY_STATUS, 'online');
    log(`put online status on ${KEY_STATUS}`);

    // Declare queryable so peers can fetch our profile card via
    // `sess.get('presence/**/profile')`.
    queryable = await sess.declareQueryable(KEY_PROFILE);
    log(`queryable declared on ${KEY_PROFILE}`);

    // Background: drain inbound queries and reply. NOTE — we cannot
    // hold this task at the top of main() because we also need the
    // heartbeat loop to run; async iterators don't compose with
    // "several things running in parallel on the same session" out
    // of the box, so we spawn each pump on its own Promise chain.
    queryablePump = (async () => {
        try {
            for await (const q of queryable) {
                const profile = {
                    userId: USER_ID,
                    displayName: DISPLAY_NAME,
                    joinedAtMs: JOINED_AT_MS,
                    rateHz: HEARTBEAT_HZ,
                };
                await q.reply(JSON.stringify(profile), 'application/json');
                q.finish();
            }
        } catch (e) {
            if (!closing) log(`queryable pump err: ${e && e.message ? e.message : e}`);
        }
    })();

    // Heartbeat loop.
    heartbeat = setInterval(() => {
        void publishBeat();
    }, HEARTBEAT_MS);
    log(`heartbeat scheduled every ${HEARTBEAT_MS} ms`);

    // Publish one immediate beat so consumers don't wait a full
    // interval for the first tile.
    await publishBeat();
}

async function publishBeat() {
    if (closing) return;
    const payload = JSON.stringify({
        userId: USER_ID,
        sequence: sequence++,
        tsMs: Date.now(),
    });
    try {
        await sess.put(KEY_BEAT, payload);
        if (sequence % 10 === 1) {
            log(`sent beats: ${sequence}`);
        }
    } catch (e) {
        if (e instanceof ZenohSessionError && e.tag === 'other') {
            // Disconnected — just skip this beat. Reconnect handler
            // will announce when we're back.
            return;
        }
        log(`beat put err: ${e && e.message ? e.message : e}`);
    }
}

async function shutdown(signal) {
    if (closing) return;
    closing = true;
    log(`shutdown (signal=${signal})`);
    if (heartbeat) clearInterval(heartbeat);
    try {
        if (sess && !sess.isClosed) {
            // Best-effort: publish offline. Skip if the session is
            // already in a bad state.
            try { await sess.put(KEY_STATUS, 'offline'); } catch { /* ignore */ }
        }
    } finally {
        try { if (queryable) await queryable.close(); } catch { /* ignore */ }
        try { if (queryablePump) await queryablePump; } catch { /* ignore */ }
        try { if (sess) await sess.closeAsync(3000); } catch { /* ignore */ }
        log('closed cleanly');
        process.exit(0);
    }
}

const JOINED_AT_MS = Date.now();

process.on('SIGTERM', () => { void shutdown('SIGTERM'); });
process.on('SIGINT', () => { void shutdown('SIGINT'); });

try {
    await main();
    // Keep alive — the heartbeat + queryable pump are the reason
    // this process should live.
} catch (err) {
    log(`FATAL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
