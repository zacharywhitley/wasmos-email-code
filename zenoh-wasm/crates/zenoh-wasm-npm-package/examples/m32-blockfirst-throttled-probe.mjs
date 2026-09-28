// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 32 — canonical BlockFirst TX-drain probe via throttled
// loopback interface.
//
// M31 (docs/milestone-31-wasm-blockfirst.md) shipped the with-sub /
// no-sub two-phase methodology and observed `path=fanout` (ratio=1.00)
// on unthrottled loopback: the publisher-local pipeline saturates so
// fast on loopback that subscriber-mediated backpressure is invisible.
// The M32 follow-up notes:
//
//   > Under `tc netem` (Linux) or `pfctl`+`dnctl` (macOS) throttled
//   > loopback with a low bandwidth cap between publisher and zenohd,
//   > the publisher's outbound WebSocket fills AT THE KERNEL level,
//   > propagating backpressure to the transmission pipeline BEFORE
//   > the local queue-1 saturation kicks in. The Phase 1 / Phase 2
//   > ratio should flip if the downstream-TX-stall path is real.
//
// This probe is the M31 probe's structural twin — same self-spawning
// parent/child shape, same aggressive TX queue config, same two-phase
// burst comparison — but tuned for the throttled case:
//
//   * The default `M32_BURST` is smaller (100) so the burst completes
//     within the M32 probe timeout budget even under a 100 Kbit/s cap
//     (100 × 4-KiB messages = 400 KiB payload ~= 32 s at 100 Kbit/s).
//   * The path classification prints `envThrottled=<yes|no>` so the
//     wrapping harness records WHICH transport regime yielded the
//     result. A `throttled + canonical` outcome is the goal; a
//     `throttled + fanout` outcome documents that even at kernel-level
//     backpressure the local pipeline still dominates.
//   * The ratio threshold for canonical is unchanged from M31 (1.25).
//     A stronger threshold would risk false negatives when the burst
//     size is small and phase-2 timeouts are noisy.
//
// The probe DOES NOT set up the throttle itself — that requires root
// and is the wrapping script's responsibility
// (`scripts/m32-throttle-probe-e2e.sh`). Only the reporting is
// throttle-aware.
//
// # Env (in addition to those M31 accepts under M31_*)
//
//   M32_BURST                burst size per phase (default 100).
//   M32_PAYLOAD_BYTES        per-msg payload (default 4096).
//   M32_WAIT_BEFORE_DROP_US  wait_before_drop µs (default 100).
//   M32_QUEUE_SIZE           per-priority queue batches (default 1).
//   M32_BATCH_SIZE           TX batch size bytes (default 4096).
//   M32_SUB_POLL_SLEEP_MS    subscriber inter-poll sleep (default 200).
//   M32_SUB_STARTUP_MS       subscriber startup budget (default 3000).
//   M32_SUB_LIFETIME_MS      subscriber max lifetime (default 120000).
//   M32_ENV_THROTTLED        outer harness signals whether the loopback
//                            interface is currently throttled ("1" =
//                            yes, anything else = no). Reported in the
//                            success line for provenance; does NOT
//                            change probe behaviour.
//   M32_THROTTLE_DESC        free-form description of throttle
//                            configuration (e.g. "pfctl+dnctl
//                            bw=100Kbit/s delay=50ms"). Echoed in the
//                            success line for provenance.
//   M32_ROLE                 internal: 'sub' when spawned as
//                            subprocess.
//   ZENOH_WS_URL             ws:// URL of zenohd (default 7464).
//   M32_KEY                  base keyexpr (default demo/m32/throttle).
//
// # Success line
//
//   m32-blockfirst-throttled-probe OK:
//     envThrottled=<yes|no> throttle="<desc>"
//     warmupReceived=<w>/5 withSubTimeout=<a>n noSubTimeout=<b>n
//     ratio=<r> path=<canonical|fanout|none>
//
// Usage:
//   node examples/m32-blockfirst-throttled-probe.mjs

import { Session } from '../dist/index.js';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7464/';
const KEY = process.env.M32_KEY || 'demo/m32/throttle';
const BURST = Number(process.env.M32_BURST || 100);
const PAYLOAD_BYTES = Number(process.env.M32_PAYLOAD_BYTES || 4096);
const WAIT_BEFORE_DROP_US = Number(process.env.M32_WAIT_BEFORE_DROP_US || 100);
const QUEUE_SIZE = Number(process.env.M32_QUEUE_SIZE || 1);
const BATCH_SIZE = Number(process.env.M32_BATCH_SIZE || 4096);
const SUB_POLL_SLEEP_MS = Number(process.env.M32_SUB_POLL_SLEEP_MS || 200);
const SUB_STARTUP_MS = Number(process.env.M32_SUB_STARTUP_MS || 3000);
const SUB_LIFETIME_MS = Number(process.env.M32_SUB_LIFETIME_MS || 120000);
const WARMUP_COUNT = 5;
const ROLE = process.env.M32_ROLE || 'pub';
const ENV_THROTTLED = process.env.M32_ENV_THROTTLED === '1' ? 'yes' : 'no';
const THROTTLE_DESC = process.env.M32_THROTTLE_DESC || 'none';
// Router settle after subscriber is killed: a throttled interface adds
// latency to the ws-close + subscription-undeclare cascade. Bump above
// the M31 700 ms default when we're announcing throttled mode.
const SETTLE_AFTER_KILL_MS = Number(
    process.env.M32_SETTLE_AFTER_KILL_MS ||
    (ENV_THROTTLED === 'yes' ? 2000 : 700)
);

function log(msg) {
    const tag = ROLE === 'sub' ? '[sub]' : '[pub]';
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${tag} ${msg}`);
}

function sessionConfig(extra = {}) {
    // Aggressive queue knobs — same as M31. The point of M32 is NOT to
    // change the local pipeline knobs, but to change the TRANSPORT
    // environment (throttled kernel-level backpressure vs unthrottled
    // loopback).
    return {
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
        scouting: { multicast: { enabled: false } },
        transport: {
            link: {
                tx: {
                    batch_size: BATCH_SIZE,
                    queue: {
                        size: {
                            control: QUEUE_SIZE,
                            real_time: QUEUE_SIZE,
                            interactive_high: QUEUE_SIZE,
                            interactive_low: QUEUE_SIZE,
                            data_high: QUEUE_SIZE,
                            data: QUEUE_SIZE,
                            data_low: QUEUE_SIZE,
                            background: QUEUE_SIZE,
                        },
                        congestion_control: {
                            drop: {
                                wait_before_drop: WAIT_BEFORE_DROP_US,
                                max_wait_before_drop_fragments: 50000,
                            },
                        },
                    },
                },
            },
        },
        ...extra,
    };
}

// -------------------------------------------------------------------
// Subscriber role — same shape as M31's runSub, but with the extended
// startup budget to survive the throttled initial handshake.
// -------------------------------------------------------------------
async function runSub() {
    log(`opening subscriber session -> ${WS_URL} (envThrottled=${ENV_THROTTLED})`);
    const sess = await Session.open(sessionConfig());
    log('subscriber session opened');

    const sub = await sess.subscribe(`${KEY}/**`);
    log(`subscribed to ${KEY}/**`);

    // Prime the pump: give the router a moment to install the
    // subscription route before we announce ready. Under throttle this
    // takes longer; bump the initial wait proportionally.
    await new Promise(r => setTimeout(r, ENV_THROTTLED === 'yes' ? 600 : 200));
    console.log('m32-sub-declared');

    let received = 0;
    let warmupReceived = 0;
    const t0 = Date.now();
    while (Date.now() - t0 < SUB_LIFETIME_MS) {
        const sample = await sub.nextSample();
        if (sample) {
            received++;
            if (sample.keyExpr.includes('/warmup/')) {
                warmupReceived++;
                console.log(`m32-sub-warmup-received n=${warmupReceived} key=${sample.keyExpr}`);
            }
            if (received === 1 || received % 25 === 0) {
                log(`  sub received #${received} (warmup=${warmupReceived})`);
            }
            await new Promise(r => setTimeout(r, SUB_POLL_SLEEP_MS));
        } else {
            await new Promise(r => setTimeout(r, 25));
        }
    }
    console.log(`m32-sub-done received=${received} warmup=${warmupReceived}`);
    try { await sub.close(); } catch { /* ignore */ }
    try { await sess.close(); } catch { /* ignore */ }
}

// -------------------------------------------------------------------
// Publisher role.
// -------------------------------------------------------------------
async function runPub() {
    const scriptPath = fileURLToPath(import.meta.url);
    log(`spawning subscriber subprocess: ${scriptPath}`);
    log(`envThrottled=${ENV_THROTTLED} throttle="${THROTTLE_DESC}"`);
    const child = spawn(process.execPath, [scriptPath], {
        env: { ...process.env, M32_ROLE: 'sub' },
        stdio: ['ignore', 'pipe', 'inherit'],
    });

    let subDeclared = false;
    let subWarmupReceived = 0;
    let subExited = false;
    child.stdout.on('data', (buf) => {
        const s = buf.toString();
        process.stdout.write(s);
        for (const line of s.split('\n')) {
            if (line.includes('m32-sub-declared')) subDeclared = true;
            const m = line.match(/m32-sub-warmup-received n=(\d+)/);
            if (m) subWarmupReceived = Math.max(subWarmupReceived, Number(m[1]));
        }
    });
    child.on('exit', () => { subExited = true; });

    const killChild = () => {
        try { child.kill('SIGTERM'); } catch { /* ignore */ }
    };
    process.on('SIGINT', () => { killChild(); process.exit(130); });
    process.on('SIGTERM', () => { killChild(); process.exit(143); });

    // Wait for the subscriber to be declared upstream. Throttle adds
    // WS handshake + init latency; SUB_STARTUP_MS default is 3s (vs
    // 800ms in M31) so a 100 Kbit/s + 50 ms delay loopback still fits.
    const declaredDeadline = Date.now() + SUB_STARTUP_MS + 5000;
    while (!subDeclared && Date.now() < declaredDeadline) {
        await new Promise(r => setTimeout(r, 50));
    }
    if (!subDeclared) {
        killChild();
        throw new Error('subscriber failed to declare within budget');
    }
    // Additional settle so the router's routing tables converge.
    await new Promise(r => setTimeout(r, ENV_THROTTLED === 'yes' ? 800 : 300));

    log(`opening publisher session -> ${WS_URL}`);
    const pubSess = await Session.open(sessionConfig());
    log('publisher session opened');

    let withSubTimeout = 0n;
    let noSubTimeout = 0n;
    let withSubQueueFull = 0n;
    let noSubQueueFull = 0n;

    try {
        // ---- warmup ----
        log(`warmup: publishing ${WARMUP_COUNT} samples (route health-check)`);
        for (let i = 0; i < WARMUP_COUNT; i++) {
            await pubSess.put(`${KEY}/warmup/${i}`, `w-${i}`);
            await new Promise(r => setTimeout(r, ENV_THROTTLED === 'yes' ? 300 : 100));
        }
        const firstDeadline = Date.now() + (ENV_THROTTLED === 'yes' ? 15000 : 5000);
        while (subWarmupReceived < 1 && Date.now() < firstDeadline) {
            await new Promise(r => setTimeout(r, 50));
        }
        if (subWarmupReceived < 1) {
            log('WARN: subscriber never reported receiving any warmup sample');
        } else {
            log(`subscriber received ${subWarmupReceived}/${WARMUP_COUNT} warmups (fanout route is live)`);
        }

        // ---- phase 1: with-sub BlockFirst burst ----
        try { await pubSess.resetPutStats(); } catch { /* ignore */ }
        const p1Before = await pubSess.putStats();
        log(`phase 1 baseline (with-sub): totalPuts=${p1Before.totalPuts} timeout=${p1Before.dropsByReason.timeout} queueFull=${p1Before.dropsByReason.queueFull}`);
        const payload = new Uint8Array(PAYLOAD_BYTES).fill(0xEE);
        log(`phase 1: ${BURST} × ${PAYLOAD_BYTES}-byte BlockFirst puts (wait_before_drop=${WAIT_BEFORE_DROP_US}µs, queue_size=${QUEUE_SIZE})`);
        const p1Start = Date.now();
        for (let i = 0; i < BURST; i++) {
            try {
                await pubSess.putWithOptions(`${KEY}/phase1/${i}`, payload, {
                    congestionControl: { blockFirst: WAIT_BEFORE_DROP_US / 1000 | 0 },
                });
            } catch (e) {
                log(`WARN: phase 1 put ${i} threw: ${e?.message ?? e}`);
                break;
            }
        }
        const p1Ms = Date.now() - p1Start;
        await new Promise(r => setTimeout(r, ENV_THROTTLED === 'yes' ? 1500 : 500));
        const p1After = await pubSess.putStats();
        withSubTimeout = p1After.dropsByReason.timeout - p1Before.dropsByReason.timeout;
        withSubQueueFull = p1After.dropsByReason.queueFull - p1Before.dropsByReason.queueFull;
        log(`phase 1 delta (with-sub): ${p1Ms}ms, timeout=${withSubTimeout} queueFull=${withSubQueueFull}`);

        // ---- kill subscriber and let the route drain ----
        log('killing subscriber subprocess');
        killChild();
        const exitDeadline = Date.now() + 4000;
        while (!subExited && Date.now() < exitDeadline) {
            await new Promise(r => setTimeout(r, 50));
        }
        // Longer settle under throttle for the ws-close + undeclare
        // cascade.
        await new Promise(r => setTimeout(r, SETTLE_AFTER_KILL_MS));

        // ---- phase 2: no-sub BlockFirst burst ----
        try { await pubSess.resetPutStats(); } catch { /* ignore */ }
        const p2Before = await pubSess.putStats();
        log(`phase 2 baseline (no-sub): totalPuts=${p2Before.totalPuts} timeout=${p2Before.dropsByReason.timeout} queueFull=${p2Before.dropsByReason.queueFull}`);
        log(`phase 2: ${BURST} × ${PAYLOAD_BYTES}-byte BlockFirst puts (subscriber gone)`);
        const p2Start = Date.now();
        for (let i = 0; i < BURST; i++) {
            try {
                await pubSess.putWithOptions(`${KEY}/phase2/${i}`, payload, {
                    congestionControl: { blockFirst: WAIT_BEFORE_DROP_US / 1000 | 0 },
                });
            } catch (e) {
                log(`WARN: phase 2 put ${i} threw: ${e?.message ?? e}`);
                break;
            }
        }
        const p2Ms = Date.now() - p2Start;
        await new Promise(r => setTimeout(r, ENV_THROTTLED === 'yes' ? 1500 : 500));
        const p2After = await pubSess.putStats();
        noSubTimeout = p2After.dropsByReason.timeout - p2Before.dropsByReason.timeout;
        noSubQueueFull = p2After.dropsByReason.queueFull - p2Before.dropsByReason.queueFull;
        log(`phase 2 delta (no-sub):   ${p2Ms}ms, timeout=${noSubTimeout} queueFull=${noSubQueueFull}`);
    } finally {
        try { await pubSess.close(); } catch { /* ignore */ }
        killChild();
    }

    // ---- path classification ----
    //
    // Same threshold as M31 (1.25) so results are directly
    // comparable across the throttled / unthrottled regimes.
    let path;
    const bothZero = withSubTimeout === 0n && noSubTimeout === 0n;
    const withSubOnly = withSubTimeout > 0n && noSubTimeout === 0n;
    let ratio;
    if (bothZero) {
        path = 'none';
        ratio = 'n/a';
    } else if (noSubTimeout === 0n) {
        path = withSubOnly ? 'canonical' : 'none';
        ratio = 'inf';
    } else {
        const ws = Number(withSubTimeout);
        const ns = Number(noSubTimeout);
        const r = ns > 0 ? ws / ns : Infinity;
        ratio = r.toFixed(2);
        if (r >= 1.25) {
            path = 'canonical';
        } else {
            path = 'fanout';
        }
    }

    console.log(
        `m32-blockfirst-throttled-probe OK: ` +
        `envThrottled=${ENV_THROTTLED} throttle="${THROTTLE_DESC}" ` +
        `warmupReceived=${subWarmupReceived}/${WARMUP_COUNT} ` +
        `withSubTimeout=${withSubTimeout}n noSubTimeout=${noSubTimeout}n ` +
        `ratio=${ratio} path=${path}`,
    );

    if (path === 'none') {
        log('INFO: neither with-sub nor no-sub burst charged any timeout. ' +
            'The aggressive queue config was insufficient to force the ' +
            'transport-side deadline path in this environment. Consider a ' +
            'smaller QUEUE_SIZE, smaller BATCH_SIZE, or a larger BURST.');
    } else if (path === 'canonical') {
        log(`OK: canonical path REACHED under envThrottled=${ENV_THROTTLED}. ` +
            'with-sub timeout rate materially exceeded no-sub timeout rate — ' +
            'the subscriber\'s presence contributed additional pressure on ' +
            'the publisher pipeline, consistent with the canonical downstream-' +
            'TX-stall interpretation from the M22 patch-0046 wiring.');
    } else {
        log(`INFO: with-sub and no-sub timeout rates comparable ` +
            `(ratio=${ratio}) under envThrottled=${ENV_THROTTLED}. The ` +
            'observed timeouts fire from publisher-local pipeline saturation ' +
            'independent of subscriber presence — the M31 finding still ' +
            'stands in this regime.');
    }
}

async function main() {
    if (ROLE === 'sub') {
        await runSub();
    } else {
        await runPub();
    }
}

main().catch((err) => {
    const role = process.env.M32_ROLE || 'pub';
    console.error(`m32-blockfirst-throttled-probe [${role}] FAILED: ${err.stack ?? err}`);
    process.exit(1);
});
