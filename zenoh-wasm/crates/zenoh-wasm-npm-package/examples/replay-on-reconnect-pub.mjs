// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 18 — replay-on-reconnect publisher process.
//
// Publisher side of the two-process replay-on-reconnect demo.
// See replay-on-reconnect-sub.mjs for the subscriber side and
// docs/milestone-18-wrapper-polish.md §"Item 7" for the design.
//
// Two Node processes are required — pre-M18 the wrapper's pump
// spawns a Runtime::block_on per session which nests inside the JS
// event loop; running two Sessions in one process re-entrantly
// nests block_on and panics upstream. Real deployments run
// publisher and subscriber on separate machines anyway.
//
// This publisher:
//   1. Publishes samples on `demo/m18/data` with a monotonic seq.
//   2. Declares a cooperating queryable on `sys/replay/subscriber-1`.
//      Each incoming query includes `?seq=<cursor>`; we reply with
//      one message per buffered sample whose seq > cursor.
//   3. Runs until DURATION_MS elapses.
//
// Env:
//   M18_TOTAL         — how many samples to publish (default 15)
//   M18_INTERVAL_MS   — inter-put interval (default 100ms)

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const DATA_KEY = process.env.M18_DATA_KEY || 'demo/m18/data';
const REPLAY_KEY = process.env.M18_REPLAY_KEY || 'sys/replay/subscriber-1';
const TOTAL = parseInt(process.env.M18_TOTAL || '15', 10);
const INTERVAL_MS = parseInt(process.env.M18_INTERVAL_MS || '100', 10);
const DURATION_MS = parseInt(process.env.M18_PUB_DURATION_MS || '15000', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [pub] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    log('session opened');

    // In-memory buffer of every sample published. A production
    // implementation would use a bounded ring or persistent storage.
    const buffer = [];

    // Cooperating replay queryable. Query has `parameters` = the
    // URL-style suffix; we parse `seq=<cursor>` and stream back
    // all buffered samples with a larger seq.
    const replayQueryable = await sess.declareQueryable(REPLAY_KEY);
    (async () => {
        for await (const query of replayQueryable) {
            try {
                const params = query.parameters ?? '';
                const m = /seq=([^&]+)/.exec(params);
                const cursor = m ? parseInt(decodeURIComponent(m[1]), 10) : -1;
                let replied = 0;
                for (const entry of buffer) {
                    if (entry.seq > cursor) {
                        await query.reply(JSON.stringify(entry), 'application/json');
                        replied++;
                    }
                }
                log(`  replay: served ${replied} sample(s) after seq=${cursor}`);
            } catch (e) {
                log(`  replay: err ${e.message ?? e}`);
            }
            query.finish();
        }
    })().catch((e) => log(`replay queryable loop err: ${e.message ?? e}`));

    // Settle window: give the subscriber time to open its session,
    // subscribe, and install its route on the router. Without this
    // the earliest published samples race the sub's subscription
    // install and are lost from live delivery — the replay path
    // still backfills them but the demo timings get muddled.
    const SETTLE_MS = parseInt(process.env.M18_PUB_SETTLE_MS || '1500', 10);
    log(`settling ${SETTLE_MS}ms for subscriber route to install`);
    await new Promise((r) => setTimeout(r, SETTLE_MS));

    log(`publishing ${TOTAL} samples on ${DATA_KEY} @ ${INTERVAL_MS}ms interval`);
    let nextSeq = 0;
    const deadline = Date.now() + DURATION_MS;
    while (nextSeq < TOTAL && Date.now() < deadline) {
        const entry = { seq: nextSeq, payload: `msg-${nextSeq}` };
        buffer.push(entry);
        try {
            await sess.put(DATA_KEY, entry.payload);
            log(`  put #${nextSeq + 1}/${TOTAL}: seq=${nextSeq}`);
        } catch (e) {
            log(`  put #${nextSeq + 1}: err ${e.message ?? e}`);
        }
        nextSeq++;
        await new Promise((r) => setTimeout(r, INTERVAL_MS));
    }
    log(`published ${nextSeq} samples; keeping session open for replay queries`);

    // Keep the publisher alive so the subscriber can query us
    // during and after its reconnect. Sleep until deadline.
    const remaining = Math.max(0, deadline - Date.now());
    await new Promise((r) => setTimeout(r, remaining));
    log('publisher window elapsed; closing');

    await replayQueryable.close();
    await sess.close();
    log('session closed');
    console.log(`replay-on-reconnect-pub OK: published=${nextSeq} buffered=${buffer.length}`);
}

try {
    await main();
    process.exit(0);
} catch (err) {
    console.error('replay-on-reconnect-pub FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
