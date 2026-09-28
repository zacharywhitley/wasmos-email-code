// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 18 — `session.putWithAck()` subscriber process.
//
// Subscriber side of the two-process putWithAck demo. Declares a
// cooperating queryable on `sys/put-ack/subscriber-1` that echoes
// back an ack when queried. The queryable is what makes the
// publisher's `putWithAck(peerKey='sys/put-ack/subscriber-1')`
// resolve.
//
// Also subscribes to the DATA_KEY so consumers can see the
// published samples flow through in real time.
//
// Success line: `put-with-ack-sub OK: dataReceived=<D> acksSent=<A>`

import { Session, payloadAsString } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const DATA_KEY = process.env.M18_DATA_KEY || 'demo/m18/ack-data';
const DATA_SEL = process.env.M18_DATA_SEL || 'demo/m18/**';
const ACK_KEY = process.env.M18_ACK_KEY || 'sys/put-ack/subscriber-1';
const RUN_MS = parseInt(process.env.M18_SUB_RUN_MS || '20000', 10);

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

    // Subscribe to the data channel — record samples for observation.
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

    // Cooperating ack queryable. Each incoming query gets a small
    // reply payload that includes the highest data-seq observed so
    // far — useful for callers who want to know "how far along am I
    // in the peer's stream".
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

    console.log(`put-with-ack-sub OK: dataReceived=${dataReceived} acksSent=${acksSent}`);
}

try {
    await main();
    process.exit(0);
} catch (err) {
    console.error('put-with-ack-sub FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
