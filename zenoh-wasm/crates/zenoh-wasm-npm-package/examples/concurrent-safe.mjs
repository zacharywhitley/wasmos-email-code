// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 10-interim — concurrent-safe.mjs
//
// Demonstrates the JSPI concurrency guard added to the TS wrapper.
// Before this milestone, running `session.get(...)` in parallel with a
// `for await sub` loop on the same Session silently deadlocked — the
// two JSPI-suspending calls on the same wasm instance starved each
// other (see docs/milestone-9-demo-app.md §"friction 3"). With the
// per-Session async mutex added in M10-interim, both flows queue
// through a single serializer and complete without a hang.
//
// This example fires a `session.get(...)` while a background
// `for await sub` is actively polling; the reply arrives, the sample
// arrives, both flows finish, and the session closes cleanly. On the
// pre-M10i wrapper this would have hung indefinitely.
//
// Prerequisites:
//   * Node.js 22.4+ (built-in global WebSocket + stable JSPI)
//   * A running zenohd with a ws/ locator, e.g.
//       cargo run --release --package zenohd -- \
//         --no-multicast-scouting -l ws/127.0.0.1:7455
//
// Run:
//   node examples/concurrent-safe.mjs
//   ZENOH_WS_URL=ws://127.0.0.1:7455/ node examples/concurrent-safe.mjs
//   DEBUG_CONCURRENCY=1 node examples/concurrent-safe.mjs  # log queue events

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7447/';
const DEBUG = !!process.env.DEBUG_CONCURRENCY;
const SUB_KEY = 'demo/concurrent/beat';
const SUB_SEL = 'demo/concurrent/**';
const QUERY_KEY = 'demo/concurrent/answer';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    // NB: debugConcurrency is an OPTION (second arg), not a config field.
    const sess = await Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${WS_URL}`] },
        },
        {
            debugConcurrency: DEBUG,
        },
    );
    log(`session opened to ${WS_URL} (debugConcurrency=${DEBUG})`);

    // Declare a subscription and a queryable on the same session.
    // The queryable answers the get() below; the subscription proves
    // that a background poll can run in parallel with get() without
    // starvation.
    const sub = await sess.subscribe(SUB_SEL);
    const queryable = await sess.declareQueryable(QUERY_KEY);
    log(`subscribed to ${SUB_SEL} + queryable on ${QUERY_KEY}`);

    // Background: queryable drain. Answers ONE query then stops.
    const drainQ = (async () => {
        for await (const query of queryable) {
            log(`  [drainQ] got query on ${query.keyExpr}`);
            await query.reply('pong-concurrent', 'text/plain');
            query.finish();
            return true;
        }
        return false;
    })();

    // Background: subscription drain. Yields one sample then stops.
    let sampleReceived = null;
    const drainS = (async () => {
        for await (const sample of sub) {
            sampleReceived = payloadAsString(sample);
            log(`  [drainS] got sample on ${sample.keyExpr}: "${sampleReceived}"`);
            return true;
        }
        return false;
    })();

    // Main flow: fire a put + a get in parallel with the background
    // drains. Pre-M10i, this exact pattern (get + for await sub +
    // for await queryable, all overlapping on the same wasm) is the
    // documented starvation case.
    log('firing put + get in parallel with background drains');
    const t0 = Date.now();
    const [_, replies] = await Promise.all([
        sess.put(SUB_KEY, 'beat-concurrent'),
        sess.get(QUERY_KEY, undefined, { consolidation: 'none' }),
    ]);

    // Consume the first ok reply.
    let replyPayload = null;
    for await (const reply of replies) {
        if (reply.ok) {
            replyPayload = payloadAsString(reply.ok);
            log(`  [main]   got reply: "${replyPayload}"`);
            break;
        } else if (reply.err) {
            throw new Error(`unexpected reply err: ${reply.err}`);
        }
    }

    // Await both background drains — with the mutex in place they
    // both complete; pre-M10i one or both would have hung.
    const [qAnswered, sAnswered] = await Promise.all([drainQ, drainS]);
    const dt = Date.now() - t0;
    log(`concurrent round-trip completed in ${dt}ms`);

    if (!qAnswered) throw new Error('queryable never saw the query');
    if (!sAnswered) throw new Error('subscription never yielded the sample');
    if (replyPayload !== 'pong-concurrent') {
        throw new Error(`reply payload mismatch: expected pong-concurrent, got ${JSON.stringify(replyPayload)}`);
    }
    if (sampleReceived !== 'beat-concurrent') {
        throw new Error(`sample payload mismatch: expected beat-concurrent, got ${JSON.stringify(sampleReceived)}`);
    }

    await replies.close();
    await sub.close();
    await queryable.close();
    await sess.close();
    log('closed cleanly');

    console.log('concurrent-safe roundtrip OK');
}

try {
    await main();
    process.exit(0);
} catch (err) {
    console.error(`concurrent-safe FAIL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
