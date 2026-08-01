// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 18-deno — cross-runtime distributed-sub probe.
//
// Superset of server/probe-distributed-sub.mjs: also tallies samples
// per publisher-runtime (node / deno / unknown) and per userId, and
// emits SEPARATE assertions for the M18 e2e script:
//
//   * total >= MIN_SAMPLES
//   * per-runtime samples >= MIN_PER_RUNTIME_SAMPLES for each runtime
//     tag listed in REQUIRED_RUNTIMES (default "node,deno")
//   * tile count (distinct userIds) >= MIN_TILE_COUNT
//
// Sample payload shape (both Node and Deno publishers, verified via
// dpub-* logs):
//   { userId, displayName, sequence, tsMs, runtime? }
//
// The Node publisher (server/publisher-distributed.mjs) does NOT carry
// `runtime` today — we treat missing as 'node' so this probe reads the
// M16-a canonical stream correctly. The Deno publisher stamps
// `runtime: 'deno'` explicitly (see publisher-distributed-deno.ts).
//
// Env (in addition to probe-distributed-sub.mjs):
//   REQUIRED_RUNTIMES         — comma-separated tags (default "node,deno")
//   MIN_PER_RUNTIME_SAMPLES   — minimum per required runtime (default 15)
//   MIN_TILE_COUNT            — minimum distinct userIds (default 3)
//
// Everything else (ROUTER, KEY_SEL, MIN_SAMPLES, OVERALL_TIMEOUT_MS,
// IDLE_TIMEOUT_MS) mirrors probe-distributed-sub.mjs.

import { Session, payloadAsJSON } from '@tegmentum/zenoh-wasm';

const ROUTER = process.env.ROUTER || 'ws://127.0.0.1:7458/';
const KEY_SEL = process.env.KEY_SEL || 'presence/*/beat';
const MIN_SAMPLES = Number(process.env.MIN_SAMPLES || '100');
const OVERALL_TIMEOUT_MS = Number(process.env.OVERALL_TIMEOUT_MS || '90000');
const IDLE_TIMEOUT_MS = Number(process.env.IDLE_TIMEOUT_MS || '45000');
const REQUIRED_RUNTIMES = (process.env.REQUIRED_RUNTIMES || 'node,deno').split(',').map((s) => s.trim()).filter(Boolean);
const MIN_PER_RUNTIME_SAMPLES = Number(process.env.MIN_PER_RUNTIME_SAMPLES || '15');
const MIN_TILE_COUNT = Number(process.env.MIN_TILE_COUNT || '3');

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] [xrt-sub] ${msg}`);
}

async function main() {
    log(`opening session to ${ROUTER}`);
    log(`required runtimes: ${REQUIRED_RUNTIMES.join(', ')} (>=${MIN_PER_RUNTIME_SAMPLES} each), tiles>=${MIN_TILE_COUNT}, total>=${MIN_SAMPLES}`);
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
    const perRuntime = new Map();
    const perUser = new Map();
    (async () => {
        try {
            for await (const sample of sub) {
                received++;
                lastSampleMs = Date.now();
                let beat = null;
                try { beat = payloadAsJSON(sample); } catch { /* keep null */ }
                const rt = (beat && typeof beat.runtime === 'string' && beat.runtime.length > 0)
                    ? beat.runtime
                    : 'node';
                perRuntime.set(rt, (perRuntime.get(rt) || 0) + 1);
                const uid = (beat && beat.userId) || sample.keyExpr;
                perUser.set(uid, (perUser.get(uid) || 0) + 1);
                if (received === 1 || received % 25 === 0 || received === MIN_SAMPLES) {
                    log(`sample #${received} key=${sample.keyExpr} runtime=${rt} seq=${beat ? beat.sequence : '?'}`);
                }
            }
        } catch (e) {
            log(`sub iterator ended: ${e && e.message ? e.message : e}`);
        }
    })();

    while (true) {
        await new Promise((r) => setTimeout(r, 250));
        const enoughTotal = received >= MIN_SAMPLES;
        const enoughPerRt = REQUIRED_RUNTIMES.every((rt) => (perRuntime.get(rt) || 0) >= MIN_PER_RUNTIME_SAMPLES);
        const enoughTiles = perUser.size >= MIN_TILE_COUNT;
        if (enoughTotal && enoughPerRt && enoughTiles) break;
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

    const runtimesSeen = Array.from(perRuntime.entries()).sort();
    const usersSeen = Array.from(perUser.entries()).sort();
    log(`SUMMARY: received=${received} elapsedMs=${Date.now() - start} reconnects=${reconnects} tiles=${perUser.size}`);
    log(`  by-runtime: ${runtimesSeen.map(([k, v]) => `${k}=${v}`).join(', ')}`);
    log(`  by-user:    ${usersSeen.map(([k, v]) => `${k}=${v}`).join(', ')}`);
    try { await sub.close(); } catch { /* */ }
    try { await sess.closeAsync(3000); } catch { /* */ }

    const missing = REQUIRED_RUNTIMES.filter((rt) => (perRuntime.get(rt) || 0) < MIN_PER_RUNTIME_SAMPLES);
    if (missing.length > 0) {
        console.log(`cross-runtime-sub FAIL: required runtimes below threshold: ${missing.join(', ')} (need >=${MIN_PER_RUNTIME_SAMPLES} each)`);
        return 1;
    }
    if (perUser.size < MIN_TILE_COUNT) {
        console.log(`cross-runtime-sub FAIL: tiles=${perUser.size} < MIN_TILE_COUNT=${MIN_TILE_COUNT}`);
        return 1;
    }
    if (received < MIN_SAMPLES) {
        console.log(`cross-runtime-sub FAIL: only ${received}/${MIN_SAMPLES} samples received`);
        return 1;
    }
    const rtDesc = runtimesSeen.map(([k, v]) => `${k}=${v}`).join(' ');
    console.log(`cross-runtime-sub OK: ${received}/${MIN_SAMPLES} samples across ${perUser.size} tiles (${rtDesc}) reconnects=${reconnects}`);
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error(`[xrt-sub] FATAL: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
