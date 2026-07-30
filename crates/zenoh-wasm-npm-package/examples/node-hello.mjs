// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Node.js hello-world for @tegmentum/zenoh-wasm.
//
// Prerequisites:
//   * Node.js 22.4+ (built-in global WebSocket + stable JSPI)
//   * A running zenohd with a ws/ locator, e.g.
//       cargo run --release --package zenohd -- \
//         --no-multicast-scouting -l ws/127.0.0.1:7447
//
// Run:
//   node examples/node-hello.mjs
//   ZENOH_WS_URL=ws://127.0.0.1:7449/ node examples/node-hello.mjs

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7447/';

async function main() {
    console.log(`[hello] opening session to ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    console.log('[hello] session opened');

    const sub = await sess.subscribe('demo/hello/**');
    console.log('[hello] subscribed to demo/hello/**');

    await sess.put('demo/hello/world', 'hello from node');
    console.log('[hello] published "hello from node" on demo/hello/world');

    // Wait for the local-echo sample (client-mode Zenoh echoes local
    // puts to matching local subscribers synchronously).
    for await (const sample of sub) {
        console.log(`[hello] received: key=${sample.keyExpr} payload="${payloadAsString(sample)}"`);
        break; // one message is enough for hello-world
    }
    await sub.close();
    console.log('pub/sub roundtrip OK');

    // --- Milestone 8: query/queryable round-trip on the same session.
    // Sequential — matches the M7-get host driver's shape: get delivers
    // the query into the local queryable's fifo synchronously, we
    // pick it up, reply, then poll the reply-stream. Consolidation
    // "none" is required on the single-session path (see
    // docs/milestone-7-get-queryable.md §6).
    const queryable = await sess.declareQueryable('demo/hello/query/*');
    console.log('[hello] queryable declared on demo/hello/query/*');

    const replies = await sess.get('demo/hello/query/answer', undefined, {
        consolidation: 'none',
    });
    console.log('[hello] get issued on demo/hello/query/answer');

    // Step 1: pick up the inbound query from the queryable and reply.
    for await (const query of queryable) {
        console.log(`[hello] queryable got query on ${query.keyExpr}`);
        await query.reply('pong from node', 'text/plain');
        query.finish();
        break;
    }

    // Step 2: consume the reply from the reply-stream.
    for await (const reply of replies) {
        if (reply.ok) {
            console.log(`[hello] reply: key=${reply.ok.keyExpr} payload="${payloadAsString(reply.ok)}"`);
        } else if (reply.err) {
            console.log(`[hello] reply err: ${reply.err}`);
        }
        break;
    }
    await replies.close();
    await queryable.close();
    console.log('query/queryable roundtrip OK');

    await sess.close();
    console.log('[hello] closed cleanly');
}

try {
    await main();
    process.exit(0);
} catch (err) {
    console.error(`[hello] FAIL: ${err.stack ?? err}`);
    process.exit(1);
}
