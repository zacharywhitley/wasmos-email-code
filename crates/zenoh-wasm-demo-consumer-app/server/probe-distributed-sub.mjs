// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 16-a — distributed-sub probe subscriber.
//
// Non-browser subscriber used by scripts/m16a-distributed-demo-e2e.sh
// when SKIP_BROWSER=1 (CI / headless smoke) — mirrors the browser
// page's config: subscribes to `presence/*/beat`, enables reconnect
// and pump, and accumulates samples until MIN_SAMPLES or a wall-clock
// timeout. Unlike the M11 example, this one tolerates zenohd churn
// via the wrapper's reconnect state machine.
//
// Env:
//   ROUTER            — ws://host:port/ (default 127.0.0.1:7456)
//   MIN_SAMPLES       — bail out early once this many are received
//   OVERALL_TIMEOUT_MS — hard wall-clock cap (default 90000)
//   IDLE_TIMEOUT_MS   — bail if no sample seen for this long (default 45000)
//   KEY_SEL           — subscription selector (default presence/*/beat)

import { Session, payloadAsJSON } from '@tegmentum/zenoh-wasm';

const ROUTER = process.env.ROUTER || 'ws://127.0.0.1:7456/';
const KEY_SEL = process.env.KEY_SEL || 'presence/*/beat';
const MIN_SAMPLES = Number(process.env.MIN_SAMPLES || '100');
const OVERALL_TIMEOUT_MS = Number(process.env.OVERALL_TIMEOUT_MS || '90000');
const IDLE_TIMEOUT_MS = Number(process.env.IDLE_TIMEOUT_MS || '45000');

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [dsub] ${msg}`);
}

async function main() {
    log(`opening session to ${ROUTER}`);
    const sess = await Session.open(
        {
            mode: 'client',
            connect: { endpoints: [`ext/${ROUTER}`] },
        },
        {
            pump: true,
            reconnect: {
                enabled: true,
                maxRetries: 60,
                backoffMs: 500,
                maxBackoffMs: 5000,
            },
        },
    );
    log('session opened');

    let reconnects = 0;
    sess.onDisconnect((info) => log(`onDisconnect ${JSON.stringify(info)}`));
    sess.onReconnect((info) => { reconnects++; log(`onReconnect attempt=${info.attempt}`); });

    const sub = await sess.subscribe(KEY_SEL);
    log(`subscribed ${KEY_SEL}`);

    const start = Date.now();
    let received = 0;
    let lastSampleMs = start;
    (async () => {
        try {
            for await (const sample of sub) {
                received++;
                lastSampleMs = Date.now();
                if (received === 1 || received % 25 === 0 || received === MIN_SAMPLES) {
                    let seq = '?';
                    try { seq = String(payloadAsJSON(sample).sequence); } catch { /* */ }
                    log(`sample #${received} key=${sample.keyExpr} seq=${seq}`);
                }
            }
        } catch (e) {
            log(`sub iterator ended: ${e && e.message ? e.message : e}`);
        }
    })();

    while (true) {
        await new Promise((r) => setTimeout(r, 250));
        if (received >= MIN_SAMPLES) break;
        const idle = Date.now() - lastSampleMs;
        const elapsed = Date.now() - start;
        if (elapsed > OVERALL_TIMEOUT_MS) {
            log(`OVERALL timeout at ${elapsed}ms — received=${received}`);
            break;
        }
        if (idle > IDLE_TIMEOUT_MS) {
            log(`IDLE timeout: no sample for ${idle}ms — received=${received}`);
            break;
        }
    }

    log(`SUMMARY: received=${received} elapsedMs=${Date.now() - start} reconnects=${reconnects}`);
    try { await sub.close(); } catch { /* */ }
    try { await sess.closeAsync(3000); } catch { /* */ }
    if (received >= MIN_SAMPLES) {
        console.log(`distributed-sub OK: ${received}/${MIN_SAMPLES} samples received (reconnects=${reconnects})`);
        return 0;
    }
    console.log(`distributed-sub FAIL: only ${received}/${MIN_SAMPLES} samples received`);
    return 1;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error(`[dsub] FATAL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
