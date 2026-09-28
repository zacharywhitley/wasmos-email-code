// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Webpack consumer entry point. Same shape as the Vite / esbuild
// siblings — only the build glue differs.

import { Session, payloadAsString } from '@tegmentum/zenoh-wasm';

const params = new URLSearchParams(location.search);
const WS_URL = params.get('ws') || 'ws://127.0.0.1:7447/';
const KEY = 'demo/webpack/echo';
const SEL = 'demo/webpack/**';
const PAYLOAD = 'hello from webpack';

const logEl = document.getElementById('log')!;
const lines: string[] = [];
function log(msg: string): void {
    lines.push(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
    logEl.textContent = lines.join('\n');
    // eslint-disable-next-line no-console
    console.log(lines[lines.length - 1]);
}

async function main(): Promise<void> {
    log(`ws url: ${WS_URL}`);
    if (typeof (WebAssembly as unknown as { Suspending?: unknown }).Suspending !== 'function') {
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

    for await (const sample of sub) {
        const echoed = payloadAsString(sample);
        log(`received sample: key=${sample.keyExpr} payload="${echoed}"`);
        if (echoed !== PAYLOAD) {
            throw new Error(`payload mismatch: expected "${PAYLOAD}", got "${echoed}"`);
        }
        break;
    }

    await sub.close();
    await sess.close();
    log('session closed cleanly');
    document.title = 'OK — webpack roundtrip';

    const status = document.createElement('span');
    status.id = 'status';
    status.textContent = 'ok';
    document.body.appendChild(status);
}

main().catch((err) => {
    log(`FAIL: ${err && err.stack ? err.stack : err}`);
    document.title = `FAIL: ${err}`;
    const status = document.createElement('span');
    status.id = 'status';
    status.textContent = 'fail';
    document.body.appendChild(status);
});
