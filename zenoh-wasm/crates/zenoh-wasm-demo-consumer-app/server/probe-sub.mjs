// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// M9 diagnostic — Node-side subscriber that exercises the same
// cross-session pub/sub the browser page does. If beats arrive here
// but not in the browser, the browser is the bug; if beats fail here
// too, cross-session routing itself is broken. Not part of the demo
// stack — invoked by scripts/m9-demo-app-e2e.sh only if the browser
// path fails, to help isolate.
import { Session, payloadAsString } from '@tegmentum/zenoh-wasm';

const ROUTER = process.env.ROUTER || 'ws://127.0.0.1:7455/';
const DURATION_MS = Number(process.env.DURATION_MS || '8000');
console.log(`[probe-sub] opening session to ${ROUTER}`);
const sess = await Session.open({
    mode: 'client',
    connect: { endpoints: [`ext/${ROUTER}`] },
});
console.log(`[probe-sub] session opened`);
const sub = await sess.subscribe('presence/*/beat');
console.log(`[probe-sub] subscribed presence/*/beat`);

let n = 0;
const started = Date.now();
for await (const sample of sub) {
    n++;
    if (n <= 5 || n % 10 === 0) {
        console.log(`[probe-sub] beat #${n}: key=${sample.keyExpr} payload=${payloadAsString(sample)}`);
    }
    if (Date.now() - started > DURATION_MS) break;
}
console.log(`[probe-sub] TOTAL beats: ${n}`);
await sub.close();
await sess.closeAsync(2000);
console.log(`[probe-sub] closed cleanly`);
process.exit(0);
