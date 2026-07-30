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
