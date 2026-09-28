// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — `session.putWithAckBackoff()` publisher process.
//
// Composition demo: put + query + timeout + exponential-backoff retry.
// If the cooperating peer takes a moment to install its queryable,
// the first attempt times out and the wrapper retries; when the peer
// answers, `putWithAckBackoff` resolves with `attempts` = the number
// of tries.
//
// See put-with-ack-backoff-sub.mjs for the subscriber side.
//
// Success line: `putWithAckBackoff-pub OK: acked=<N>/<TOTAL> maxAttempts=<A>`

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const DATA_KEY = process.env.M19_DATA_KEY || 'demo/m19/pak-data';
const ACK_KEY = process.env.M19_ACK_KEY || 'sys/put-ack/subscriber-1';
const TOTAL = parseInt(process.env.M19_TOTAL || '5', 10);
const ACK_TIMEOUT_MS = parseInt(process.env.M19_ACK_TIMEOUT_MS || '3000', 10);
const MAX_ATTEMPTS = parseInt(process.env.M19_MAX_ATTEMPTS || '3', 10);
const INITIAL_BACKOFF_MS = parseInt(process.env.M19_INITIAL_BACKOFF_MS || '150', 10);
const MAX_BACKOFF_MS = parseInt(process.env.M19_MAX_BACKOFF_MS || '2000', 10);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [pub] ${msg}`);
}

async function main() {
    log(`opening session to ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    log('session opened');

    // Small settle so the sub has a moment to install (mimics real
    // deployments where startup ordering isn't strict).
    await new Promise((r) => setTimeout(r, 400));

    let acked = 0;
    let failed = 0;
    let totalAttempts = 0;
    let maxAttemptsObserved = 0;
    for (let i = 0; i < TOTAL; i++) {
        let attemptsThisPut = 0;
        try {
            const r = await sess.putWithAckBackoff(DATA_KEY, `msg-${i}`, {
                peerKey: ACK_KEY,
                ackTimeoutMs: ACK_TIMEOUT_MS,
                maxAttempts: MAX_ATTEMPTS,
                initialBackoffMs: INITIAL_BACKOFF_MS,
                maxBackoffMs: MAX_BACKOFF_MS,
                onAttempt: (info) => {
                    attemptsThisPut = info.attempt;
                    if (info.attempt > 1) {
                        log(`  put #${i + 1}: attempt ${info.attempt} after ${info.backoffMs}ms backoff (last=${info.lastError?.tag ?? info.lastError?.message ?? 'none'})`);
                    }
                },
            });
            if (r.ackObserved) acked++;
            totalAttempts += r.attempts;
            if (r.attempts > maxAttemptsObserved) {
                maxAttemptsObserved = r.attempts;
            }
            log(`  put #${i + 1}/${TOTAL}: acked after ${r.attempts} attempt(s)`);
        } catch (e) {
            failed++;
            log(`  put #${i + 1}: FINAL FAIL after ${attemptsThisPut} attempts: ${e.tag ?? '?'} — ${e.message ?? e}`);
        }
        await new Promise((r) => setTimeout(r, 150));
    }

    await sess.close();
    log('session closed');

    if (acked === 0) {
        console.log(`putWithAckBackoff-pub FAIL: no acks observed (${failed} failures)`);
        return 1;
    }
    const avgAttempts = (totalAttempts / acked).toFixed(2);
    console.log(`putWithAckBackoff-pub OK: acked=${acked}/${TOTAL} failed=${failed} avgAttempts=${avgAttempts} maxAttempts=${maxAttemptsObserved}`);
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error('putWithAckBackoff-pub FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
