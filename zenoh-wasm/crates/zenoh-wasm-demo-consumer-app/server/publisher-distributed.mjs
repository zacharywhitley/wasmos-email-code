// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 16-a — distributed presence publisher.
//
// One simulated user per process. Similar to server/publisher.mjs but
// sized for M16-a's sustained-throughput test:
//   * Runs for at least DURATION_MS milliseconds (default 65 000).
//   * Publishes at RATE_HZ Hz (default 8).
//   * Includes displayName in every heartbeat payload so the browser
//     never needs a query/reply round-trip to identify a user.
//   * Retries put on ZenohSessionError('other', 'disconnected') without
//     terminating — the process survives a mid-run zenohd restart via
//     the wrapper's reconnect state machine.
//
// Usage:
//   node publisher-distributed.mjs --user alice --display-name Alice \
//        --router ws://127.0.0.1:7455/ --rate 8 --duration-ms 65000
//
// Env fallbacks: ZENOH_WS_URL, M16A_DURATION_MS, M16A_RATE_HZ.

import { Session, ZenohSessionError } from '@tegmentum/zenoh-wasm';

function argv(name, fallback) {
    const i = process.argv.indexOf(`--${name}`);
    if (i >= 0 && i + 1 < process.argv.length) return process.argv[i + 1];
    return fallback;
}

const USER_ID = argv('user', 'anon');
const DISPLAY_NAME = argv('display-name', USER_ID);
const ROUTER = argv('router', process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7455/');
const RATE_HZ = Number(argv('rate', process.env.M16A_RATE_HZ || '8'));
const DURATION_MS = Number(argv('duration-ms', process.env.M16A_DURATION_MS || '65000'));
const HEARTBEAT_MS = Math.max(20, Math.round(1000 / RATE_HZ));

const KEY_BEAT = `presence/${USER_ID}/beat`;
const KEY_STATUS = `presence/${USER_ID}/status`;

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] dpub[${USER_ID}] ${msg}`);
}

let sess;
let heartbeat;
let sequence = 0;
let published = 0;
let putErrors = 0;
let putDisconnected = 0;
let closing = false;
const startMs = Date.now();

async function main() {
    log(`opening session to ${ROUTER} (rate=${RATE_HZ}Hz, duration=${DURATION_MS}ms)`);
    sess = await Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${ROUTER}`] },
        },
        {
            reconnect: {
                enabled: true,
                maxRetries: 60,
                backoffMs: 500,
                maxBackoffMs: 5000,
            },
            // M15 wrapper needs pump for cross-session pub/sub to work.
            pump: true,
        },
    );
    log('session opened');

    sess.onDisconnect((info) => log(`onDisconnect ${JSON.stringify(info)}`));
    sess.onReconnect((info) => log(`onReconnect attempt=${info.attempt}`));

    await sess.put(KEY_STATUS, 'online').catch(() => { /* ignore */ });

    heartbeat = setInterval(() => { void publishBeat(); }, HEARTBEAT_MS);
    log(`heartbeat scheduled every ${HEARTBEAT_MS} ms`);
    await publishBeat();

    setTimeout(() => { void shutdown('duration'); }, DURATION_MS);
}

async function publishBeat() {
    if (closing) return;
    const seq = sequence++;
    const payload = JSON.stringify({
        userId: USER_ID,
        displayName: DISPLAY_NAME,
        sequence: seq,
        tsMs: Date.now(),
    });
    try {
        await sess.put(KEY_BEAT, payload);
        published++;
        if (published === 1 || published % 50 === 0) {
            log(`sent ${published} beats (seq ${seq}) putErr=${putErrors} disc=${putDisconnected}`);
        }
    } catch (e) {
        if (e instanceof ZenohSessionError && e.tag === 'other') {
            putDisconnected++;
            return;
        }
        putErrors++;
        log(`put err on seq=${seq}: ${e && e.message ? e.message : e}`);
    }
}

async function shutdown(reason) {
    if (closing) return;
    closing = true;
    log(`shutdown (${reason})`);
    if (heartbeat) clearInterval(heartbeat);
    log(`SUMMARY: elapsedMs=${Date.now() - startMs} sent=${published} putErr=${putErrors} disconnected=${putDisconnected}`);
    try {
        if (sess && !sess.isClosed) {
            try { await sess.put(KEY_STATUS, 'offline'); } catch { /* ignore */ }
            await sess.closeAsync(3000);
        }
    } catch { /* ignore */ }
    log('closed');
    process.exit(0);
}

process.on('SIGTERM', () => { void shutdown('SIGTERM'); });
process.on('SIGINT', () => { void shutdown('SIGINT'); });

try {
    await main();
} catch (err) {
    log(`FATAL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
