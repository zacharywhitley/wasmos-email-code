// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 18 — replay-on-reconnect subscriber process.
//
// Subscriber side of the two-process replay demo. See
// replay-on-reconnect-pub.mjs for the publisher and
// docs/milestone-18-wrapper-polish.md §"Item 7" for the design.
//
// Opens a Session with `reconnect.replayQueryable` configured. On
// each successful reconnect, the wrapper issues a `get` against the
// cooperating queryable to backfill samples missed during the
// disconnect window; the wrapper hands each reply to the
// `onReplay` callback which returns the next cursor value.
//
// This process triggers a synthetic mid-run reconnect via
// `session._triggerReconnect()` to force the replay path.
//
// Success line: `replay-on-reconnect-sub OK: observed=<N>/<TOTAL>`

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const DATA_KEY = process.env.M18_DATA_KEY || 'demo/m18/data';
const DATA_SEL = process.env.M18_DATA_SEL || 'demo/m18/**';
const REPLAY_KEY = process.env.M18_REPLAY_KEY || 'sys/replay/subscriber-1';
const EXPECTED_TOTAL = parseInt(process.env.M18_TOTAL || '15', 10);
const WAIT_MS = parseInt(process.env.M18_SUB_WAIT_MS || '13000', 10);
const RECONNECT_AT_MS = parseInt(process.env.M18_RECONNECT_AT_MS || '3000', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [sub] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const observed = new Set();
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
                maxBackoffMs: 3000,
                replayQueryable: {
                    key: REPLAY_KEY,
                    cursorFieldName: 'seq',
                    initialCursor: '-1', // -1 = "give me everything"
                    timeoutMs: 5000,
                    onReplay: (reply) => {
                        if (!reply.ok) return undefined;
                        try {
                            const s = new TextDecoder().decode(reply.ok.payload);
                            const entry = JSON.parse(s);
                            observed.add(entry.seq);
                            log(`  replay: backfilled seq=${entry.seq} (${entry.payload})`);
                            return String(entry.seq);
                        } catch (e) {
                            log(`  replay: decode err ${e.message ?? e}`);
                            return undefined;
                        }
                    },
                },
            },
        },
    );
    sess.onReplayComplete(({ attempt, count, cursor }) => {
        log(`  onReplayComplete attempt=${attempt} count=${count} cursor=${cursor}`);
    });
    sess.onReconnect(({ attempt, keyExprs }) => {
        log(`  onReconnect attempt=${attempt} keyExprs=${keyExprs.join(',')}`);
    });
    sess.onDisconnect(({ attempt, reason }) => {
        log(`  onDisconnect attempt=${attempt} reason=${reason}`);
    });
    log('session opened');

    const sub = await sess.subscribe(DATA_SEL);
    log(`subscribed to ${DATA_SEL}`);

    // Live subscriber loop — record each seq we see.
    (async () => {
        for await (const s of sub) {
            const p = payloadAsString(s);
            const m = /^msg-(\d+)/.exec(p);
            if (m) {
                const seq = parseInt(m[1], 10);
                observed.add(seq);
                if (observed.size % 5 === 0) log(`  live: observed ${observed.size} distinct seq (last=${seq})`);
            }
        }
    })().catch((e) => log(`live loop err: ${e.message ?? e}`));

    // Trigger a synthetic disconnect partway through so the replay
    // path exercises.
    setTimeout(() => {
        log(`triggering synthetic disconnect at t+${RECONNECT_AT_MS}ms`);
        sess._triggerReconnect('demo-trigger');
    }, RECONNECT_AT_MS);

    // Wait long enough for pub + reconnect + replay + tail-drain.
    await new Promise((r) => setTimeout(r, WAIT_MS));

    log(`SUMMARY: observed=${observed.size} distinct seq values`);
    log(`  cursor value: ${sess.replayCursorValue}`);
    const missing = [];
    for (let s = 0; s < EXPECTED_TOTAL; s++) {
        if (!observed.has(s)) missing.push(s);
    }

    await sub.close();
    await sess.close();
    log('session closed');

    // Success threshold: observing >= EXPECTED_TOTAL - MAX_LOSS
    // distinct seq values. Small tolerance (default 1) allows for
    // subscription-install race at the head of the stream and the
    // occasional dropped-at-boundary reply the wrapper's drainReplay
    // can't cleanly detect (upstream Zenoh's `Reply::result()` gives
    // no "stream complete" signal on wasm, so drainReplay exits on
    // quiet timeout — a slow last reply can miss the window).
    // Consumers who need lossless replay must design a stronger
    // protocol (per-sample ack, resumable cursor with dedup).
    const MAX_LOSS = parseInt(process.env.M18_MAX_LOSS || '1', 10);
    const observedCount = observed.size;
    const lossCount = EXPECTED_TOTAL - observedCount;
    if (lossCount > MAX_LOSS) {
        console.log(`replay-on-reconnect-sub FAIL: observed=${observedCount}/${EXPECTED_TOTAL} missing=${missing.length} maxAllowedLoss=${MAX_LOSS}: ${missing.slice(0, 5).join(',')}${missing.length > 5 ? ',…' : ''}`);
        return 1;
    }
    console.log(`replay-on-reconnect-sub OK: observed=${observedCount}/${EXPECTED_TOTAL} missing=${missing.length} (within tolerance ${MAX_LOSS})`);
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error('replay-on-reconnect-sub FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
