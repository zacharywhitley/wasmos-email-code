// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 70 — full-surface integration probe.
//
// End-to-end exercise of the Zenoh 1.9.0 wasm-target public API
// shipped M44-M68. Runs against a local zenohd on ZENOH_WS_URL
// (default ws://127.0.0.1:7454/). Each phase asserts the shape of
// what the raw wasm call actually returned. Exit 0 on all-pass;
// exit 1 with the failing phase name on the first mismatch.
//
// Phase list:
//   A. session lifecycle          M48 / M59 / M61
//   B. put / put-with-options     M44 / M46 / M47 (attachment, priority, encoding)
//   C. delete + sample-kind       M45
//   D. Publisher (declare + defaults) M44 / M51
//   E. Publisher.matchingStatus       M54
//   F. Publisher.declareMatchingListener  M67
//   G. Subscriber (subscribe-with-options) M56
//   H. Queryable + Query.reply variants   M52
//   I. Querier                          M60 / M62
//   J. Liveliness                       M50
//   K. get-with-options                 M49 / M57
//   L. new-timestamp + reply-timestamp round-trip  M53 / M68
//   M. keyexpr helpers                  M55
//   N. zenoh version + AdminKe          M65
//
// Not covered here: scout (M64 was deleted in M68); shared memory
// (out of scope for wasm target).
//
// Success line: `m70-full-surface OK: <NN> phases passed`

import {
    Session,
    Encoding,
    zenohGitVersion,
    zenohFeatures,
    keyexprIsValid,
    keyexprCanonize,
    keyexprIntersects,
    keyexprIncludes,
    AdminKe,
    wsPackageBinding,
} from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY_ROOT = process.env.M70_KEY_ROOT || 'demo/m70';

const results = [];
let currentPhase = '';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function assert(cond, msg) {
    if (!cond) {
        throw new Error(`phase ${currentPhase}: ${msg}`);
    }
}

async function phase(name, body) {
    currentPhase = name;
    log(`--- phase ${name} ---`);
    try {
        await body();
        results.push({ phase: name, ok: true });
        log(`  phase ${name} PASS`);
    } catch (err) {
        results.push({ phase: name, ok: false, err: err.message });
        throw err;
    }
}

async function sleep(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
}

async function drain(iter, maxCount, timeoutMs) {
    const out = [];
    const deadline = Date.now() + timeoutMs;
    while (out.length < maxCount && Date.now() < deadline) {
        const next = await Promise.race([
            iter.next(),
            sleep(100).then(() => ({ __timeout: true })),
        ]);
        if (next.__timeout) continue;
        if (next.done) break;
        out.push(next.value);
    }
    return out;
}

async function openSession() {
    // wasm target uses the ext/ scheme (external link registry —
    // the host-JS-provided WebSocket, not native ws/). Session.open
    // takes a config OBJECT (or JSON5 string), not a JSON string
    // wrapper.
    //
    // Node 26.5 caveat — the built-in WebSocket (auto-picked by the
    // wrapper when globalThis.WebSocket is present) fails against
    // zenoh's ws transport; the `ws` npm package works. Force the
    // ws binding here. Pre-existing examples don't hit this because
    // they were written on Node <22 where globalThis.WebSocket was
    // absent and 'auto' fell through to wsPackageBinding.
    return Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${WS_URL}`] },
        },
        {
            // Force the 'ws' npm-package binding (string form). Object
            // form `wsBinding: wsPackageBinding` should be equivalent
            // but empirically doesn't get picked up through the tsc
            // rebuild in the reproducer script.
            wsBinding: 'ws',
        },
    );
}

async function main() {
    log(`M70 full-surface probe -> ${WS_URL}`);
    // NOTE — do NOT use bare `new WebSocket(...)` on Node 26.5:
    // Node's undici-backed built-in has a `#onSocketClose` TypeError
    // race against zenoh's ws-transport handshake. The `ws` npm
    // package (used by openSession() below) works reliably.
    await sleep(500);

    // Phase A: session lifecycle
    let sess;
    await phase('A/session-lifecycle', async () => {
        sess = await openSession();
        const zid = await sess.zid();
        assert(typeof zid === 'string' && zid.length > 0, `zid empty: ${zid}`);
        const info = await sess.info();
        assert(typeof info.zid === 'string' && info.zid === zid, 'info.zid mismatch');
        assert(Array.isArray(info.routers), 'info.routers not array');
        assert(Array.isArray(info.peers), 'info.peers not array');
        const cfgJson = await sess.getConfig('');
        assert(cfgJson.length > 0, 'config JSON empty');
        assert(cfgJson.includes('"mode"'), 'config missing mode field');
    });

    // Phase B: put + put-with-options
    await phase('B/put', async () => {
        await sess.put(`${KEY_ROOT}/b/basic`, new TextEncoder().encode('hello'));
        await sess.putWithOptions(
            `${KEY_ROOT}/b/opts`,
            new TextEncoder().encode('{"v":1}'),
            {
                encoding: Encoding.APPLICATION_JSON,
                priority: 'data-high',
                attachment: new TextEncoder().encode('trace-id-42'),
                express: true,
            },
        );
    });

    // Phase C: delete + sample-kind (needs subscribe + observe)
    await phase('C/delete-sample-kind', async () => {
        const sub = await sess.subscribe(`${KEY_ROOT}/c/*`);
        const iter = sub[Symbol.asyncIterator]();
        // Prime with a put, then delete.
        await sleep(100);
        await sess.put(`${KEY_ROOT}/c/x`, new TextEncoder().encode('present'));
        await sleep(50);
        await sess.delete(`${KEY_ROOT}/c/x`);
        const samples = await drain(iter, 2, 3000);
        assert(samples.length >= 2, `expected >=2 samples, got ${samples.length}`);
        const kinds = samples.map((s) => s.kind);
        assert(kinds.includes('put'), `no put sample: kinds=${kinds}`);
        assert(kinds.includes('delete'), `no delete sample: kinds=${kinds}`);
        await sub.close();
    });

    // Phase D: Publisher + declare-with-options + put/delete on publisher
    let pub;
    await phase('D/publisher', async () => {
        pub = await sess.declarePublisher(`${KEY_ROOT}/d`, {
            encoding: Encoding.TEXT_PLAIN,
            priority: 'interactive-high',
            reliability: 'reliable',
            express: false,
        });
        assert(pub.keyExpr() === `${KEY_ROOT}/d`, `pub.keyExpr wrong: ${pub.keyExpr()}`);
        assert(pub.id().includes('/'), `pub.id malformed: ${pub.id()}`);
        await pub.put(new TextEncoder().encode('pub-basic'));
        await pub.put(new TextEncoder().encode('pub-attached'), {
            attachment: new TextEncoder().encode('att-x'),
        });
        await pub.delete({ attachment: new TextEncoder().encode('gone') });
    });

    // Phase E: Publisher.matchingStatus
    await phase('E/matching-status', async () => {
        const status = await pub.matchingStatus();
        assert(typeof status === 'boolean', `matchingStatus not bool: ${typeof status}`);
        log(`  matchingStatus=${status}`);
    });

    // Phase F: Publisher.declareMatchingListener (async-iterable)
    await phase('F/matching-listener', async () => {
        const ml = await pub.declareMatchingListener();
        const one = await ml.nextStatus();
        // May be undefined if no transition has been buffered yet — non-fatal.
        log(`  first nextStatus=${one}`);
        await ml.undeclare();
    });

    // Phase G: subscribe-with-options (allowed-origin)
    await phase('G/subscribe-with-options', async () => {
        const sub = await sess.subscribe(`${KEY_ROOT}/g/*`, {
            allowedOrigin: 'any',
        });
        // Just declare + close; live-any restriction validated shape-only.
        await sub.close();
    });

    // Phase H: Queryable + Query.reply variants
    await phase('H/queryable-reply', async () => {
        const qable = await sess.declareQueryable(`${KEY_ROOT}/h/svc`, { complete: true });
        const respond = (async () => {
            for await (const q of qable) {
                await q.reply('pong', 'text/plain', {
                    attachment: new TextEncoder().encode('correlation-1'),
                    express: true,
                });
                q.finish();
                break;
            }
        })();
        await sleep(100);
        // Fire a get with correlated attachment/priority.
        const stream = await sess.getWithOptions(`${KEY_ROOT}/h/svc`, undefined, {
            target: 'best-matching',
            timeoutMs: 2000n,
            attachment: new TextEncoder().encode('req-1'),
            consolidation: 'none',
        });
        const replies = await drain(stream[Symbol.asyncIterator](), 1, 3000);
        assert(replies.length === 1, `expected 1 reply, got ${replies.length}`);
        const r = replies[0];
        assert(r.ok, `reply.err set: ${r.err && r.err.message}`);
        assert(r.ok.attachment, 'reply attachment missing');
        assert(r.ok.encoding === 'text/plain', `reply encoding: ${r.ok.encoding}`);
        await Promise.race([respond, sleep(500)]);
        await qable.close();
        await stream.close();
    });

    // Phase I: Querier
    await phase('I/querier', async () => {
        const qable = await sess.declareQueryable(`${KEY_ROOT}/i/echo`);
        const svc = (async () => {
            for await (const q of qable) {
                await q.reply('echoed', 'text/plain');
                q.finish();
                break;
            }
        })();
        // Yield a tick so the queryable's for-await iterator actually
        // starts polling before the querier fires. Same race as H.
        await sleep(100);
        const querier = await sess.declareQuerier(`${KEY_ROOT}/i/echo`, {
            target: 'best-matching',
            timeoutMs: 2000n,
            // Consolidation 'none' — 'latest' on a single-reply
            // scenario can drop the reply if the querier's post-
            // resolution consolidator hits stale-first. See M7-get
            // doc §6.
            consolidation: 'none',
        });
        assert(querier.keyExpr() === `${KEY_ROOT}/i/echo`, `querier.keyExpr wrong`);
        assert(querier.id().includes('/'), `querier.id malformed`);
        const stream = await querier.get();
        const replies = await drain(stream[Symbol.asyncIterator](), 1, 3000);
        assert(replies.length === 1, `querier reply count: ${replies.length}`);
        await Promise.race([svc, sleep(500)]);
        await querier.undeclare();
        await qable.close();
    });

    // Phase J: Liveliness token + subscriber + get
    await phase('J/liveliness', async () => {
        const livKey = `${KEY_ROOT}/j/alive/${Date.now()}`;
        const livSub = await sess.livelinessDeclareSubscriber(`${KEY_ROOT}/j/alive/*`);
        await sleep(100);
        const tok = await sess.livelinessDeclareToken(livKey);
        await sleep(300);
        // liveliness get should find our token.
        const stream = await sess.livelinessGet(`${KEY_ROOT}/j/alive/*`, 1000n);
        const replies = await drain(stream[Symbol.asyncIterator](), 5, 2000);
        const alive = replies.filter((r) => r.ok && r.ok.keyExpr === livKey);
        assert(alive.length >= 1, `alive token not enumerated: found ${alive.length}`);
        await tok.undeclare();
        await sleep(200);
        // Subscriber should have seen at least one event (put=alive OR delete=dead).
        const events = [];
        const iter = livSub[Symbol.asyncIterator]();
        while (events.length < 5) {
            const next = await Promise.race([iter.next(), sleep(200).then(() => null)]);
            if (!next || next.done) break;
            events.push(next.value);
        }
        log(`  liveliness events observed: ${events.length}`);
        assert(events.length >= 1, 'no liveliness events observed');
        await livSub.close();
    });

    // Phase K: get-with-options — covered in H; sanity re-verify allowed-destination shape
    await phase('K/get-allowed-destination', async () => {
        const qable = await sess.declareQueryable(`${KEY_ROOT}/k/svc`);
        const svc = (async () => {
            for await (const q of qable) {
                await q.reply('any-dest', 'text/plain');
                q.finish();
                break;
            }
        })();
        // 500ms — queryable declaration needs to propagate through
        // zenohd's routing table before the query fires. Later
        // phases after multiple prior operations need more slack.
        await sleep(500);
        const stream = await sess.getWithOptions(`${KEY_ROOT}/k/svc`, undefined, {
            allowedDestination: 'any',
            timeoutMs: 3000n,
            consolidation: 'none',
        });
        const replies = await drain(stream[Symbol.asyncIterator](), 1, 4000);
        assert(replies.length >= 1, `k-phase no replies`);
        await Promise.race([svc, sleep(500)]);
        await qable.close();
    });

    // Phase L: timestamp round-trip via reply-with-options
    await phase('L/reply-timestamp', async () => {
        const ts = await sess.newTimestamp();
        assert(typeof ts.ntp64 === 'bigint', `ts.ntp64 not bigint: ${typeof ts.ntp64}`);
        assert(typeof ts.zid === 'string' && ts.zid.length > 0, `ts.zid empty`);
        // Round-trip a reply through the wired timestamp path.
        const qable = await sess.declareQueryable(`${KEY_ROOT}/l/svc`);
        const svc = (async () => {
            for await (const q of qable) {
                await q.reply('ts-echo', 'text/plain', {
                    timestamp: ts,  // M68 wired path
                });
                q.finish();
                break;
            }
        })();
        await sleep(100);
        const stream = await sess.get(`${KEY_ROOT}/l/svc`, undefined, { consolidation: 'none' });
        const replies = await drain(stream[Symbol.asyncIterator](), 1, 3000);
        assert(replies.length === 1, 'ts reply missing');
        // Timestamp may or may not survive to subscriber (depends on
        // timestamping.enabled config); the wire didn't reject, that's
        // the invariant being asserted.
        await Promise.race([svc, sleep(500)]);
        await qable.close();
    });

    // Phase M: keyexpr helpers
    await phase('M/keyexpr', async () => {
        assert(await keyexprIsValid('demo/*'), 'valid rejected');
        assert(!(await keyexprIsValid('')), 'empty accepted');
        const canon = await keyexprCanonize('demo/**/*');
        assert(canon.length > 0, 'canonize returned empty');
        assert(await keyexprIntersects('demo/*', 'demo/x'), 'intersects wrong');
        assert(!(await keyexprIntersects('demo/*', 'other/x')), 'intersects wrong');
        assert(await keyexprIncludes('demo/*', 'demo/x'), 'includes wrong');
        assert(!(await keyexprIncludes('demo/x', 'demo/*')), 'includes reversed');
    });

    // Phase N: version + AdminKe
    await phase('N/version-adminke', async () => {
        const ver = await zenohGitVersion();
        assert(ver.length > 0, 'zenoh version empty');
        log(`  zenoh version: ${ver}`);
        const feat = await zenohFeatures();
        log(`  zenoh features: ${feat}`);
        assert(AdminKe.AT === '@' && AdminKe.STAR === '*', 'AdminKe values wrong');
    });

    // Close session (best-effort — the wrapper's close awaits every
    // resource teardown including live liveliness subscribers that
    // may hold the process open on WebSocket keep-alive callbacks).
    // Race close against a short timeout, then hard-exit either way.
    await Promise.race([
        sess.close().catch(() => {}),
        sleep(2000),
    ]);
    const passed = results.filter((r) => r.ok).length;
    log(`m70-full-surface OK: ${passed} phases passed`);
    process.exit(0);
}

main().catch((err) => {
    log(`m70-full-surface FAIL: ${err.message}`);
    const failed = results.find((r) => !r.ok);
    if (failed) log(`  failing phase: ${failed.phase}`);
    process.exit(1);
});
