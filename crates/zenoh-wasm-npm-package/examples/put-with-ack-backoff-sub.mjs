// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — `putWithAckBackoff` subscriber process.
//
// Same shape as put-with-ack-sub.mjs (declares a cooperating queryable
// on `sys/put-ack/subscriber-1`, subscribes to the data key, echoes an
// ack per query). The difference is on the publisher side: this sub
// is meant to be paired with `put-with-ack-backoff-pub.mjs`.
//
// Success line: `putWithAckBackoff-sub OK: dataReceived=<D> acksSent=<A>`

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const DATA_SEL = process.env.M19_DATA_SEL || 'demo/m19/**';
const ACK_KEY = process.env.M19_ACK_KEY || 'sys/put-ack/subscriber-1';
const RUN_MS = parseInt(process.env.M19_SUB_RUN_MS || '15000', 10);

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

    let dataReceived = 0;
    let lastSeenSeq = -1;
    const sub = await sess.subscribe(DATA_SEL);
    (async () => {
        for await (const s of sub) {
            const p = payloadAsString(s);
            const m = /^msg-(\d+)/.exec(p);
            if (m) lastSeenSeq = parseInt(m[1], 10);
            dataReceived++;
            log(`  data: got ${p} (received=${dataReceived})`);
        }
    })().catch((e) => log(`data loop err: ${e.message ?? e}`));

    let acksSent = 0;
    const ackQ = await sess.declareQueryable(ACK_KEY);
    (async () => {
        for await (const query of ackQ) {
            try {
                await query.reply(`ack:lastSeq=${lastSeenSeq}`, 'text/plain');
                acksSent++;
                log(`  ack: sent lastSeq=${lastSeenSeq} (acksSent=${acksSent})`);
            } catch (e) {
                log(`  ack: reply err ${e.message ?? e}`);
            }
            query.finish();
        }
    })().catch((e) => log(`ack loop err: ${e.message ?? e}`));

    log(`running for ${RUN_MS}ms (data key=${DATA_SEL} ack key=${ACK_KEY})`);
    await new Promise((r) => setTimeout(r, RUN_MS));

    await ackQ.close();
    await sub.close();
    await sess.close();
    log('session closed');

    console.log(`putWithAckBackoff-sub OK: dataReceived=${dataReceived} acksSent=${acksSent}`);
}

try {
    await main();
    process.exit(0);
} catch (err) {
    console.error('putWithAckBackoff-sub FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
