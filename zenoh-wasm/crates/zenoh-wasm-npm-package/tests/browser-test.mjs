// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Browser-side test driver for the npm package.
//
// Loaded by tests/browser-test.html — this module exercises the
// SAME public API surface `examples/browser-hello.html` uses (the
// package's exports), then reports the outcome by (a) updating
// document.title and (b) POSTing /report to the ambient test HTTP
// server (started by tests/orchestrator.mjs).
//
// The package under test lives at ../dist/index.js relative to
// tests/browser-test.html — i.e. the HTTP server's docroot is the
// package root.

import { Session, payloadAsString } from '../dist/index.js';

const logEl = document.getElementById('log');
const lines = [];
function log(msg) {
    lines.push(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
    if (logEl) logEl.textContent = lines.join('\n');
    console.log(lines[lines.length - 1]);
}

async function reportResult(status, detail) {
    try {
        await fetch('/report', {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ status, detail, log: lines.join('\n') }),
        });
    } catch (e) {
        console.error('failed to POST /report:', e);
    }
}

const params = new URLSearchParams(location.search);
const WS_URL = params.get('ws') || 'ws://127.0.0.1:7447/';
const KEY = 'demo/m7/echo';
const SEL = 'demo/m7/**';
const PAYLOAD = 'hello-m7-browser';

try {
    log(`ws url: ${WS_URL}`);
    if (typeof WebAssembly.Suspending !== 'function') {
        log('WARN: WebAssembly.Suspending not present — JSPI likely disabled');
    } else {
        log('WebAssembly.Suspending present — JSPI enabled');
    }

    log('Session.open …');
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    log('session opened');

    const sub = await sess.subscribe(SEL);
    log(`subscribed to ${SEL}`);

    await sess.put(KEY, PAYLOAD);
    log(`put "${PAYLOAD}" on ${KEY}`);

    let got = null;
    let n = 0;
    for await (const sample of sub) {
        got = sample;
        log(`got sample after ${n} yields: key=${sample.keyExpr} bytes=${sample.payload.length}`);
        break;
    }
    if (!got) throw new Error('no sample received');
    const echoed = payloadAsString(got);
    if (echoed !== PAYLOAD) {
        throw new Error(`payload mismatch: expected ${JSON.stringify(PAYLOAD)}, got ${JSON.stringify(echoed)}`);
    }
    log('payload matches');

    await sub.close();
    log('subscription closed');
    log('pub/sub roundtrip OK');

    // -----------------------------------------------------------------
    // M8: query/queryable round-trip on the same session. Mirrors the
    // M7-get host driver's shape — declare queryable, issue get,
    // handle inbound query concurrently, consume the reply.
    // -----------------------------------------------------------------
    log('---- M8 query/queryable ----');
    const Q_KEY = 'demo/m8/query/answer';
    const Q_SEL = 'demo/m8/query/*';
    const Q_PAYLOAD = 'pong-m8-browser';

    const queryable = await sess.declareQueryable(Q_SEL);
    log(`queryable declared on ${Q_SEL}`);

    const replies = await sess.get(Q_KEY, undefined, { consolidation: 'none' });
    log(`get issued on ${Q_KEY}`);

    // Sequential — get delivers the query into the queryable's fifo
    // synchronously; drain it, reply, then poll the reply-stream.
    // Matches the M7-get host driver's step-8/9/10 pattern.
    let queryHandled = false;
    for await (const query of queryable) {
        log(`queryable got query on ${query.keyExpr}`);
        await query.reply(Q_PAYLOAD, 'text/plain');
        query.finish();
        queryHandled = true;
        break;
    }

    let gotReply = null;
    let rn = 0;
    for await (const reply of replies) {
        rn++;
        if (reply.ok) {
            log(`reply after ${rn - 1} yields: key=${reply.ok.keyExpr} bytes=${reply.ok.payload.length}`);
            gotReply = reply.ok;
            break;
        } else if (reply.err) {
            throw new Error(`unexpected reply error: ${reply.err}`);
        }
    }
    if (!gotReply) throw new Error('no reply received');
    if (!queryHandled) throw new Error('queryable never observed the query');
    const echoedQ = payloadAsString(gotReply);
    if (echoedQ !== Q_PAYLOAD) {
        throw new Error(`reply payload mismatch: expected ${JSON.stringify(Q_PAYLOAD)}, got ${JSON.stringify(echoedQ)}`);
    }
    log('query/queryable payload matches');

    await replies.close();
    log('reply-stream closed');
    await queryable.close();
    log('queryable closed');
    log('query/queryable roundtrip OK');

    // -----------------------------------------------------------------
    // M10-interim: JSPI concurrency guard. Fire session.get(...) IN
    // PARALLEL with a background subscription-drain and a queryable
    // drain — the exact shape M9 friction #3 documented as silently
    // hanging. With the per-Session mutex added in M10-interim this
    // completes deterministically. Runs BEFORE closeWithAck (which
    // owns the session teardown) so the concurrent-guard block gets
    // to close its own resources cleanly.
    // -----------------------------------------------------------------
    log('---- M10-interim concurrency guard ----');
    const CC_SUB_SEL = 'demo/m10i/**';
    const CC_SUB_KEY = 'demo/m10i/beat';
    const CC_Q_KEY = 'demo/m10i/answer';
    const ccSub = await sess.subscribe(CC_SUB_SEL);
    log(`subscribed to ${CC_SUB_SEL}`);
    const ccQueryable = await sess.declareQueryable(CC_Q_KEY);
    log(`queryable declared on ${CC_Q_KEY}`);

    // Background drainers — one for the sub, one for the queryable.
    let ccSampleGot = null;
    const ccDrainS = (async () => {
        for await (const s of ccSub) {
            ccSampleGot = payloadAsString(s);
            log(`m10i sub got sample "${ccSampleGot}"`);
            return true;
        }
        return false;
    })();
    let ccQueryHandled = false;
    const ccDrainQ = (async () => {
        for await (const q of ccQueryable) {
            log(`m10i queryable got query on ${q.keyExpr}`);
            await q.reply('pong-m10i', 'text/plain');
            q.finish();
            ccQueryHandled = true;
            return true;
        }
        return false;
    })();

    // Fire put + get concurrently. With mutex serialization both run
    // to completion; pre-M10i this pattern silently hung.
    const ccT0 = performance.now();
    const [_ccPut, ccReplies] = await Promise.all([
        sess.put(CC_SUB_KEY, 'beat-m10i'),
        sess.get(CC_Q_KEY, undefined, { consolidation: 'none' }),
    ]);
    let ccReplyGot = null;
    for await (const r of ccReplies) {
        if (r.ok) {
            ccReplyGot = payloadAsString(r.ok);
            log(`m10i reply "${ccReplyGot}"`);
            break;
        } else if (r.err) {
            throw new Error(`m10i unexpected reply err: ${r.err}`);
        }
    }
    const [ccQOk, ccSOk] = await Promise.all([ccDrainQ, ccDrainS]);
    const ccDt = performance.now() - ccT0;
    log(`m10i concurrent round-trip in ${Math.round(ccDt)}ms`);
    if (!ccQOk) throw new Error('m10i: queryable drain never returned');
    if (!ccSOk) throw new Error('m10i: subscription drain never returned');
    if (!ccQueryHandled) throw new Error('m10i: query never handled');
    if (ccReplyGot !== 'pong-m10i') throw new Error(`m10i reply mismatch: ${ccReplyGot}`);
    if (ccSampleGot !== 'beat-m10i') throw new Error(`m10i sample mismatch: ${ccSampleGot}`);
    await ccReplies.close();
    await ccSub.close();
    await ccQueryable.close();
    log('m10i concurrency-guard roundtrip OK');

    log('---- M9 closeWithAck ----');
    const CA_KEY = 'sys/close-ack/self';
    const caQueryable = await sess.declareQueryable(CA_KEY);
    log(`queryable declared on ${CA_KEY}`);

    const drainP = (async () => {
        for await (const q of caQueryable) {
            log(`self saw close-ack query on ${q.keyExpr}`);
            await q.reply('ack:draining', 'text/plain');
            q.finish();
            break;
        }
        await caQueryable.close();
    })();

    const t0 = performance.now();
    const result = await sess.closeWithAck({
        peerKey: CA_KEY,
        timeoutMs: 5000,
        closeTimeoutMs: 5000,
    });
    const dt = performance.now() - t0;
    log(`closeWithAck returned ${JSON.stringify(result)} in ${Math.round(dt)}ms`);
    if (!result.ackObserved) throw new Error('close-ack: ackObserved false');
    if (!sess.isClosed) throw new Error('close-ack: session not closed');
    await drainP;
    log('close-ack roundtrip OK');

    await reportResult('ok', 'npm package roundtrip OK');
    document.title = 'OK — npm package roundtrip';
    log('DONE — npm package roundtrip OK');
} catch (err) {
    const detail = err && err.stack ? err.stack : String(err);
    log(`FAIL: ${detail}`);
    document.title = `FAIL: ${err}`;
    await reportResult('fail', detail);
}
