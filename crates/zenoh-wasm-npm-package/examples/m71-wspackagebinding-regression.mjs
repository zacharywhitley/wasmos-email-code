// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 71 — regression test for the wsPackageBinding bug fixed
// in M70 (commit bc25ad6).
//
// The bug: wsPackageBinding.connect() read globalThis.WebSocket at
// call time instead of using the imported ws-package ctor. On
// Node 22+ where globalThis.WebSocket already exists (undici's
// built-in), the ws-package binding silently returned a built-in
// WebSocket — undermining the reason the caller chose 'ws' in the
// first place. Node's undici WebSocket has a `#onSocketClose`
// TypeError race against zenoh's ws-transport handshake, so this
// bug meant `wsBinding: 'ws'` opened broken connections on Node
// 22+ despite the caller's explicit opt-in to the ws package.
//
// This test locks the fix in:
//   1. Set a sentinel value as globalThis.WebSocket
//   2. Call wsPackageBinding.prepare() + connect(url)
//   3. Assert connect() did NOT return the sentinel
//   4. Assert the returned instance IS an instance of the ws
//      package's WebSocket class
//
// Runs pure — no zenohd, no network. Just the wrapper's binding
// behaviour. Success line: `m71-wspackagebinding OK`.

import { wsPackageBinding } from '../dist/index.js';
import { WebSocket as WsPackageWebSocket } from 'ws';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function assert(cond, msg) {
    if (!cond) {
        throw new Error(`assertion failed: ${msg}`);
    }
}

// Sentinel — anything unmistakably not-a-real-WebSocket. Prior to
// M70's fix, wsPackageBinding.connect() returned an instance of
// globalThis.WebSocket, so returning the sentinel class would prove
// the buggy code path. After the fix, the cached ws-package ctor
// wins and this sentinel is never used.
class SentinelWebSocket {
    constructor(url) {
        this.url = url;
        throw new Error(
            'sentinel WebSocket constructor called — wsPackageBinding.connect() ' +
                'is still reading globalThis.WebSocket instead of using the cached ' +
                'ws-package ctor. The M70 bugfix regressed.',
        );
    }
}

async function main() {
    log('M71 regression test — wsPackageBinding uses ws-package ctor');

    // Install sentinel BEFORE prepare(). The fixed code caches the
    // ws-package ctor at prepare() time (before the sentinel would
    // matter anyway); still install it first for defense in depth.
    const originalWs = globalThis.WebSocket;
    globalThis.WebSocket = SentinelWebSocket;
    log('  installed SentinelWebSocket as globalThis.WebSocket');

    try {
        await wsPackageBinding.prepare();
        log('  prepare() completed');

        // Now install the sentinel AGAIN in case prepare() overwrote
        // globalThis.WebSocket. The pre-M70 buggy code path read
        // globalThis.WebSocket at connect() time — a sentinel installed
        // here would blow up.
        globalThis.WebSocket = SentinelWebSocket;
        log('  re-installed SentinelWebSocket after prepare()');

        // connect() to a nonexistent host so no network activity
        // happens. All we care about is which class the wrapper
        // instantiated. If it's the ws-package ctor, `ws.close()`
        // works without throwing SentinelWebSocket's ctor error.
        const url = 'ws://127.0.0.1:1/';
        let ws;
        try {
            ws = wsPackageBinding.connect(url);
        } catch (e) {
            throw new Error(
                `wsPackageBinding.connect() threw — likely constructed SentinelWebSocket. ` +
                    `Underlying error: ${e.message}`,
            );
        }
        log('  connect() returned without ctor error');

        assert(
            !(ws instanceof SentinelWebSocket),
            'connect() returned a SentinelWebSocket instance — bug regressed',
        );
        assert(
            ws instanceof WsPackageWebSocket,
            `connect() returned a ${ws?.constructor?.name}, expected ws-package WebSocket`,
        );
        log(`  returned instance is ws-package WebSocket (constructor: ${ws.constructor.name})`);

        // Absorb the async 'error' event that fires when the connect
        // to port 1 fails — `ws` emits it as an EventEmitter error
        // which crashes Node when unhandled. We don't care about the
        // error; we already asserted the returned instance is a
        // ws-package WebSocket, which was the whole point.
        ws.on('error', () => {});
        try { ws.close(); } catch { /* ignore */ }

        log('m71-wspackagebinding OK');
    } finally {
        // Restore original global if any.
        if (originalWs !== undefined) {
            globalThis.WebSocket = originalWs;
        } else {
            delete globalThis.WebSocket;
        }
    }
    // Hard-exit so any straggling socket/timer doesn't hold the
    // process open. The assertion already passed by this point.
    process.exit(0);
}

main().catch((err) => {
    console.error(`m71-wspackagebinding FAIL: ${err.message}`);
    process.exit(1);
});
