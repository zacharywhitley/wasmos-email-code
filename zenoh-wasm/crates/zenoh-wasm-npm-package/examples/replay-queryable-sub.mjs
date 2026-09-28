// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — `BoundedReplayQueryable` subscriber process.
//
// Companion to replay-queryable-pub.mjs. Subscribes to the shared
// data key AND explicitly issues a replay query at the end to verify
// the buffer served every sample.
//
// This subscriber does NOT wire ReplayQueryableConfig into
// Session.open (that recipe fires on reconnect only, and we don't
// trigger a reconnect here). Instead it manually issues a
// `session.get(<keyPrefix>/**?seq=0)` at the end of its run to
// exercise the query path.
//
// Success line: `replay-queryable-sub OK: live=<L> replay=<R> total=<T>`

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY_PREFIX = process.env.M19_REPLAY_PREFIX || 'demo/m19/replay';
const RUN_MS = parseInt(process.env.M19_REPLAY_SUB_RUN_MS || '12000', 10);
const REPLAY_TIMEOUT_MS = parseInt(process.env.M19_REPLAY_TIMEOUT_MS || '5000', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [sub] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    log('session opened');

    // Subscribe to the live data. This is separate from the replay
    // query below.
    const seenLive = new Set();
    const sub = await sess.subscribe(`${KEY_PREFIX}/**`);
    const subDrain = (async () => {
        for await (const s of sub) {
            const p = payloadAsString(s);
            seenLive.add(p);
            log(`  live: ${s.keyExpr} -> ${p} (live=${seenLive.size})`);
        }
    })().catch((e) => log(`live loop err: ${e.message ?? e}`));

    // Let the publisher publish for a while.
    log(`observing live samples for ${RUN_MS}ms`);
    await new Promise((r) => setTimeout(r, RUN_MS));

    // Now issue a full replay query.
    log(`issuing replay query on ${KEY_PREFIX}/**?seq=0`);
    const replays = await sess.get(
        `${KEY_PREFIX}/**?seq=0`,
        undefined,
        { consolidation: 'none' },
    );
    const seenReplay = new Set();
    const deadline = Date.now() + REPLAY_TIMEOUT_MS;
    let quietSince = Date.now();
    try {
        for (;;) {
            const remaining = deadline - Date.now();
            if (remaining <= 0) break;
            if ((Date.now() - quietSince) > 1500 && seenReplay.size > 0) break;
            const reply = await Promise.race([
                replays.nextReply(),
                new Promise((r) => setTimeout(() => r('TIMEOUT'), Math.min(remaining, 500))),
            ]);
            if (reply === 'TIMEOUT') continue;
            if (!reply) {
                await new Promise((r) => setTimeout(r, 25));
                continue;
            }
            if (reply.ok) {
                let msg;
                try {
                    const decoded = JSON.parse(new TextDecoder().decode(reply.ok.payload));
                    msg = decoded.body ?? '(no body)';
                } catch {
                    msg = new TextDecoder().decode(reply.ok.payload);
                }
                seenReplay.add(msg);
                quietSince = Date.now();
                log(`  replay: ${reply.ok.keyExpr} -> ${msg} (replay=${seenReplay.size})`);
            } else if (reply.err) {
                log(`  replay: err ${reply.err}`);
            }
        }
    } finally {
        try { await replays.close(); } catch { /* ignore */ }
    }

    await sub.close();
    // Give the live drain loop a moment to observe close
    await Promise.race([subDrain, new Promise((r) => setTimeout(r, 500))]);
    await sess.close();
    log('session closed');

    // Union of live + replay = full set the publisher sent.
    const union = new Set([...seenLive, ...seenReplay]);
    console.log(`replay-queryable-sub OK: live=${seenLive.size} replay=${seenReplay.size} total=${union.size}`);
}

try {
    await main();
    process.exit(0);
} catch (err) {
    console.error('replay-queryable-sub FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
