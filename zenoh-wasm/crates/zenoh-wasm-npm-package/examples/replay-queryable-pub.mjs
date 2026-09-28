// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — `BoundedReplayQueryable` publisher process.
//
// Publisher side of the two-process BoundedReplayQueryable demo. Uses
// the M19 ref-class to attach both the subscriber (that observes each
// sample locally) and the cooperating queryable (that answers
// `?seq=<cursor>` queries). No hand-rolled buffer loop, no
// hand-rolled query parser — the class does both.
//
// Two-process constraint applies here (see docs/milestone-18-wrapper-
// polish.md §"Two-Session-in-one-process constraint"). Run
// replay-queryable-sub.mjs in a second Node process.
//
// Success line: `replay-queryable-pub OK: published=<N> latestSeq=<S>`

import { Session, BoundedReplayQueryable, InMemoryReplayStorage } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY_PREFIX = process.env.M19_REPLAY_PREFIX || 'demo/m19/replay';
const TOTAL = parseInt(process.env.M19_REPLAY_TOTAL || '10', 10);
const INTERVAL_MS = parseInt(process.env.M19_REPLAY_INTERVAL_MS || '100', 10);
const DURATION_MS = parseInt(process.env.M19_REPLAY_PUB_DURATION_MS || '15000', 10);
const MAX_SAMPLES = parseInt(process.env.M19_REPLAY_MAX_SAMPLES || '100', 10);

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

    // Attach the BoundedReplayQueryable — subscribes to the same key
    // it publishes on (so it observes every sample from the router),
    // declares a queryable at the same key.
    // Reply payload is JSON with { seq, payload } so the subscriber
    // can advance its cursor.
    const replay = new BoundedReplayQueryable(sess, {
        keyPrefix: KEY_PREFIX,
        storage: new InMemoryReplayStorage(MAX_SAMPLES),
        cursorFieldName: 'seq',
        encoding: 'application/json',
        formatReply: (entry) => JSON.stringify({
            seq: entry.seq.toString(),
            body: new TextDecoder().decode(entry.sample.payload),
            key: entry.sample.keyExpr,
        }),
    });
    await replay.start();
    log(`replay started; keyPrefix=${KEY_PREFIX} maxSamples=${MAX_SAMPLES}`);

    // Settle window for the sub to install its subscription route.
    const SETTLE_MS = parseInt(process.env.M19_REPLAY_PUB_SETTLE_MS || '1500', 10);
    log(`settling ${SETTLE_MS}ms for subscriber to install`);
    await new Promise((r) => setTimeout(r, SETTLE_MS));

    log(`publishing ${TOTAL} samples @ ${INTERVAL_MS}ms`);
    let published = 0;
    const deadline = Date.now() + DURATION_MS;
    while (published < TOTAL && Date.now() < deadline) {
        const key = `${KEY_PREFIX}/msg-${published}`;
        try {
            await sess.put(key, `payload-${published}`);
            published++;
            log(`  put #${published}/${TOTAL} on ${key}`);
        } catch (e) {
            log(`  put #${published + 1}: err ${e.message ?? e}`);
        }
        await new Promise((r) => setTimeout(r, INTERVAL_MS));
    }
    log(`published ${published} samples; keeping session open for replay queries`);

    // Give the subscriber some time to observe live samples, then
    // trigger the replay query.
    const remaining = Math.max(0, deadline - Date.now());
    await new Promise((r) => setTimeout(r, remaining));

    const latest = await replay.latestSeq();
    log(`latest seq observed: ${latest}`);

    log('closing replay queryable');
    await replay.close();
    await sess.close();
    log('session closed');

    console.log(`replay-queryable-pub OK: published=${published} latestSeq=${latest ?? 'null'}`);
}

try {
    await main();
    process.exit(0);
} catch (err) {
    console.error('replay-queryable-pub FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
