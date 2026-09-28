// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 9 — close-ack-example.mjs
//
// Demonstrates the application-layer goodbye handshake added to the
// wrapper as `session.closeWithAck({ peerKey })`.
//
// Simplification for the same-process demo: uses ONE session that
// declares its OWN close-ack queryable (self-loopback). The wrapper's
// closeWithAck issues a `get` on that key, the local queryable's
// iterator answers with an `ok` reply, and closeAsync fires
// internally. Same-session query/reply routing is what
// `query-reply.mjs` already exercises — that pattern is proven to
// work in this wasm host.
//
// In a REAL deployment, the "peer" queryable lives on a DIFFERENT
// session (typically a different process on a different machine), and
// the closing side has learned the peer's ZID from a discovery /
// configuration layer. See `docs/milestone-9-close-ack.md` §5 for
// the cooperating-peer requirement. The mechanism the wrapper
// implements is topology-agnostic — the demo intentionally keeps the
// topology trivial so the goodbye protocol itself is the focus.
//
// Prerequisites:
//   * Node.js 22.4+ (built-in global WebSocket + stable JSPI).
//   * A running zenohd with a ws/ locator, e.g.
//       cargo run --release --package zenohd -- \
//         --no-multicast-scouting -l ws/127.0.0.1:7452
//
// Run:
//   node examples/close-ack-example.mjs
//   ZENOH_WS_URL=ws://127.0.0.1:7452/ node examples/close-ack-example.mjs

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7452/';
const ACK_KEY = 'sys/close-ack/self';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    log(`session opened to ${WS_URL}`);

    // Declare the ack queryable — a REAL cooperating peer would set
    // one of these up at startup on a well-known key like
    // `sys/close-ack/<own-zid>`.
    const ackQueryable = await sess.declareQueryable(ACK_KEY);
    log(`ack queryable declared on ${ACK_KEY}`);

    // Drain the queryable in the background — the leaver side of the
    // handshake will issue a get that lands here. We answer the FIRST
    // query with `ok:draining` and finish.
    const drainer = (async () => {
        for await (const query of ackQueryable) {
            const payloadInfo = query.payload
                ? `${query.payload.byteLength} bytes`
                : 'none';
            log(`ack queryable got query on ${query.keyExpr} (payload=${payloadInfo})`);
            await query.reply('ack:draining', 'text/plain');
            query.finish();
            log('ack reply sent');
            return true;
        }
        return false;
    })();

    // The goodbye handshake: issue the get, await one ok reply, then
    // closeAsync. The wrapper does all of this inside closeWithAck.
    log(`calling closeWithAck({ peerKey: ${ACK_KEY}, timeoutMs: 5000 })`);
    const t0 = Date.now();
    const result = await sess.closeWithAck({
        peerKey: ACK_KEY,
        timeoutMs: 5000,
        closeTimeoutMs: 5000,
    });
    const dt = Date.now() - t0;
    log(`closeWithAck returned ${JSON.stringify(result)} in ${dt}ms`);

    // Assertions.
    if (!result.ackObserved) throw new Error('ackObserved was false');
    if (!sess.isClosed) throw new Error('session not marked closed');
    const answered = await drainer;
    if (!answered) throw new Error('queryable never saw the close-ack query');

    console.log('close-ack roundtrip OK');
}

try {
    await main();
    process.exit(0);
} catch (e) {
    console.error(`close-ack example FAIL: ${e && e.stack ? e.stack : e}`);
    process.exit(1);
}
