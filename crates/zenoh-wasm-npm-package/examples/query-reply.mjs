// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Node.js query/queryable example for @tegmentum/zenoh-wasm.
//
// Demonstrates the M8 additions: declareQueryable + get + reply-stream
// on a single session. Same routing story as node-hello.mjs's pub/sub
// echo — the locally-emitted query is fed to the local queryable, and
// the local reply lands on our reply stream.
//
// Prerequisites:
//   * Node.js 22.4+ (built-in global WebSocket + stable JSPI)
//   * A running zenohd with a ws/ locator, e.g.
//       cargo run --release --package zenohd -- \
//         --no-multicast-scouting -l ws/127.0.0.1:7447
//
// Run:
//   node examples/query-reply.mjs
//   ZENOH_WS_URL=ws://127.0.0.1:7449/ node examples/query-reply.mjs

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7447/';

async function main() {
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    console.log(`[q] session opened to ${WS_URL}`);

    const queryable = await sess.declareQueryable('demo/qr/*');
    console.log('[q] queryable declared on demo/qr/*');

    // Consolidation "none" — see docs/milestone-7-get-queryable.md §6.
    const replies = await sess.get('demo/qr/answer', undefined, {
        consolidation: 'none',
    });
    console.log('[q] get issued on demo/qr/answer');

    // Sequential — get delivers the query into the queryable's fifo
    // synchronously; we drain it, reply, then poll the reply-stream.
    for await (const query of queryable) {
        console.log(`[q] queryable got query on ${query.keyExpr}`);
        await query.reply(`answer for ${query.keyExpr}`, 'text/plain');
        query.finish();
        break;
    }

    for await (const reply of replies) {
        if (reply.ok) {
            console.log(`[q] reply: ${reply.ok.keyExpr} -> "${payloadAsString(reply.ok)}"`);
        } else if (reply.err) {
            console.log(`[q] reply err: ${reply.err}`);
        }
        break;
    }

    await replies.close();
    await queryable.close();
    await sess.close();
    console.log('[q] closed cleanly');
}

try {
    await main();
    process.exit(0);
} catch (err) {
    console.error(`[q] FAIL: ${err.stack ?? err}`);
    process.exit(1);
}
