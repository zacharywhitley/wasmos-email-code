// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 31 — wasm probe for the canonical BlockFirst transport-
// side deadline path.
//
// M30-wit-observability's `m30-timeout-wasm-probe.mjs` observed
// `putStats().dropsByReason.timeout > 0` via the accidental "no
// matching subscriber + BlockFirst waits on a saturated fanout queue"
// path (200/200 timeouts on loopback). This M31 probe attempts the
// distinct, canonical path called out in the M30 landing doc's
// M31-followup:
//
//   * a matching subscriber EXISTS on the wire;
//   * the subscriber's local receive path is throttled;
//   * the publisher's own transmission pipeline saturates because
//     the outbound WebSocket to zenohd cannot drain (either because
//     zenohd back-pressures or because the queue config makes the
//     saturation window trivial to reach);
//   * BlockFirst's `wait_before_drop` deadline expires on the
//     `block_first_waiters` permit at
//     `TransportUnicastUniversal::internal_schedule_outcome`, and
//     the `SendOutcome::Timeout -> DropReason::Timeout` mapping
//     (patch 0046 / M29-widen-schedule) charges
//     `putStats().dropsByReason.timeout`.
//
// This is Option A from the M31 brief, adapted to avoid the M24-
// faceclosed nested `block_on` hazard: rather than two wasm sessions
// in one process, the probe spawns ITSELF as a child Node process for
// the subscriber role. Parent = publisher; child = slow subscriber.
// Each process owns one wasm module — no shared runtime, no cross-
// session `block_on` reentry.
//
// # Distinguishing methodology
//
// The M30 accidental observation fired ONLY because no subscriber
// existed. If the M31 target path is real, adding a live subscriber
// should not REDUCE the timeout rate — and if the subscriber is the
// mechanism (its slow drain propagating backpressure to the
// publisher via zenohd), removing the subscriber should CHANGE the
// timeout rate.
//
// So the probe runs TWO bursts back-to-back:
//
//   Phase 1 (with-sub) — subscriber subprocess is alive and
//                        slow-draining; publisher bursts BURST
//                        BlockFirst puts and records the timeout
//                        delta.
//   Phase 2 (no-sub)   — subscriber subprocess is killed and the
//                        route is drained; publisher bursts BURST
//                        BlockFirst puts and records the timeout
//                        delta.
//
// Comparing the two deltas classifies the observed path:
//
//   * canonical — with-sub timeouts SIGNIFICANTLY EXCEED no-sub
//                 timeouts. The subscriber's presence increases the
//                 pressure on the publisher's pipeline.
//   * fanout    — with-sub timeouts ≈ no-sub timeouts, both non-
//                 zero. Same mechanism as M30 observed: local
//                 pipeline saturation independent of subscriber.
//   * none      — with-sub AND no-sub timeouts are both zero. The
//                 aggressive queue config was insufficient to force
//                 the transport-side deadline path at all.
//
// # Aggressive knobs plumbed through the wasm session config
//
// Both processes open their session with an aggressive queue config
// so the local transmission pipeline is easy to saturate on loopback:
//
//   transport.link.tx.queue.size.*: 1              // minimum: 1 batch
//   transport.link.tx.batch_size: 4096             // smaller batches
//   transport.link.tx.queue.congestion_control.drop.wait_before_drop
//                                       : 100      // 100µs (was 1000µs)
//
// Combined with BURST=500 × 4-KiB messages the pipeline needs to
// enqueue ~2 MiB while only ~4 KiB (queue size 1 × batch 4096) can
// sit in flight per priority.
//
// # Success line
//
//   m31-blockfirst-tx-stall-probe OK:
//     warmupReceived=<w>/5 withSubTimeout=<a>n noSubTimeout=<b>n
//     ratio=<r> path=<canonical|fanout|none>
//
// The probe is best-effort (matches the M24-faceclosed / M30-timeout
// shape) and NEVER fails on `timeout=0`; the observed classification
// is the point.
//
// # Env
//
//   ZENOH_WS_URL             ws:// URL of zenohd (default 7464).
//   M31_KEY                  base keyexpr (default demo/m31/txstall).
//   M31_BURST                burst size per phase (default 500).
//   M31_PAYLOAD_BYTES        per-msg payload (default 4096).
//   M31_WAIT_BEFORE_DROP_US  wait_before_drop µs (default 100).
//   M31_QUEUE_SIZE           per-priority queue batches (default 1).
//   M31_BATCH_SIZE           TX batch size bytes (default 4096).
//   M31_SUB_POLL_SLEEP_MS    subscriber inter-poll sleep (default 200).
//   M31_ROLE                 internal: 'sub' when spawned as subprocess.
//
// Usage:
//   node examples/m31-blockfirst-tx-stall-probe.mjs

import { Session, payloadAsString } from '../dist/index.js';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7464/';
const KEY = process.env.M31_KEY || 'demo/m31/txstall';
const BURST = Number(process.env.M31_BURST || 500);
const PAYLOAD_BYTES = Number(process.env.M31_PAYLOAD_BYTES || 4096);
const WAIT_BEFORE_DROP_US = Number(process.env.M31_WAIT_BEFORE_DROP_US || 100);
const QUEUE_SIZE = Number(process.env.M31_QUEUE_SIZE || 1);
const BATCH_SIZE = Number(process.env.M31_BATCH_SIZE || 4096);
const SUB_POLL_SLEEP_MS = Number(process.env.M31_SUB_POLL_SLEEP_MS || 200);
const SUB_STARTUP_MS = Number(process.env.M31_SUB_STARTUP_MS || 800);
const SUB_LIFETIME_MS = Number(process.env.M31_SUB_LIFETIME_MS || 30000);
const WARMUP_COUNT = 5;
const ROLE = process.env.M31_ROLE || 'pub';

function log(msg) {
    const tag = ROLE === 'sub' ? '[sub]' : '[pub]';
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${tag} ${msg}`);
}

function sessionConfig(extra = {}) {
    // Aggressive queue knobs on BOTH ends so the local pipeline is
    // trivial to saturate. Values below are plumbed through
    // `Config::insert_json5` (see open.rs); upstream Zenoh accepts a
    // nested transport block verbatim.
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
// Subscriber role: opens a wasm session, subscribes, and DRAINS
// slowly — a caller-visible sleep between polls creates modest
// downstream backpressure. Prints signal lines the parent parses out
// of stdout to track subscription state.
// -------------------------------------------------------------------
async function runSub() {
    log(`opening subscriber session -> ${WS_URL}`);
    // Pump enabled (default): pub + sub live in DISTINCT processes,
    // so the M24-faceclosed nested-`block_on` hazard that motivated
    // `pump: false` for single-process two-Session probes does not
    // apply here. Auto-pump keeps the RX loop draining messages from
    // the WebSocket even when the JS-side iterator is sleeping
    // between polls.
    const sess = await Session.open(sessionConfig());
    log('subscriber session opened');

    const sub = await sess.subscribe(`${KEY}/**`);
    log(`subscribed to ${KEY}/**`);

    // Prime the pump: give the router a moment to install the
    // subscription route before we announce ready.
    await new Promise(r => setTimeout(r, 200));
    console.log('m31-sub-declared');

    let received = 0;
    let warmupReceived = 0;
    const t0 = Date.now();
    // Slow-drain loop: pull one sample, sleep, repeat. This creates
    // downstream backpressure on zenohd's TX side toward this face.
    while (Date.now() - t0 < SUB_LIFETIME_MS) {
        const sample = await sub.nextSample();
        if (sample) {
            received++;
            // Track warmup separately so the parent can wait for a
            // fully-installed route before starting the burst.
            if (sample.keyExpr.includes('/warmup/')) {
                warmupReceived++;
                console.log(`m31-sub-warmup-received n=${warmupReceived} key=${sample.keyExpr}`);
            }
            if (received === 1 || received % 50 === 0) {
                log(`  sub received #${received} (warmup=${warmupReceived})`);
            }
            // The load-bearing sleep — the whole point of this
            // subscriber is to be slow enough that zenohd's outbound
            // face to us cannot drain at wire speed.
            await new Promise(r => setTimeout(r, SUB_POLL_SLEEP_MS));
        } else {
            await new Promise(r => setTimeout(r, 25));
        }
    }
    console.log(`m31-sub-done received=${received} warmup=${warmupReceived}`);
    try { await sub.close(); } catch { /* ignore */ }
    try { await sess.close(); } catch { /* ignore */ }
}

// -------------------------------------------------------------------
// Publisher role: spawns the subscriber subprocess, waits for warmup
// route to install, runs Phase 1 (with-sub) burst, kills the sub,
// runs Phase 2 (no-sub) burst, classifies path.
// -------------------------------------------------------------------
async function runPub() {
    const scriptPath = fileURLToPath(import.meta.url);
    log(`spawning subscriber subprocess: ${scriptPath}`);
    const child = spawn(process.execPath, [scriptPath], {
        env: { ...process.env, M31_ROLE: 'sub' },
        stdio: ['ignore', 'pipe', 'inherit'],
    });

    // Track subscriber lifecycle from its stdout log lines.
    let subDeclared = false;
    let subWarmupReceived = 0;
    let subExited = false;
    child.stdout.on('data', (buf) => {
        const s = buf.toString();
        process.stdout.write(s);
        for (const line of s.split('\n')) {
            if (line.includes('m31-sub-declared')) subDeclared = true;
            const m = line.match(/m31-sub-warmup-received n=(\d+)/);
            if (m) subWarmupReceived = Math.max(subWarmupReceived, Number(m[1]));
        }
    });
    child.on('exit', () => { subExited = true; });

    const killChild = () => {
        try { child.kill('SIGTERM'); } catch { /* ignore */ }
    };
    process.on('SIGINT', () => { killChild(); process.exit(130); });
    process.on('SIGTERM', () => { killChild(); process.exit(143); });

    // Wait for the subscriber to be declared upstream.
    const declaredDeadline = Date.now() + SUB_STARTUP_MS + 5000;
    while (!subDeclared && Date.now() < declaredDeadline) {
        await new Promise(r => setTimeout(r, 50));
    }
    if (!subDeclared) {
        killChild();
        throw new Error('subscriber failed to declare within budget');
    }
    // Additional settle so the router's routing tables converge.
    await new Promise(r => setTimeout(r, 300));

    log(`opening publisher session -> ${WS_URL}`);
    // Pump enabled (default) — see runSub() for the rationale.
    const pubSess = await Session.open(sessionConfig());
    log('publisher session opened');

    let withSubTimeout = 0n;
    let noSubTimeout = 0n;
    let withSubQueueFull = 0n;
    let noSubQueueFull = 0n;

    try {
        // ---- warmup: prove the fanout route is live ----
        log(`warmup: publishing ${WARMUP_COUNT} samples (route health-check)`);
        for (let i = 0; i < WARMUP_COUNT; i++) {
            await pubSess.put(`${KEY}/warmup/${i}`, `w-${i}`);
            await new Promise(r => setTimeout(r, 100));
        }
        // Wait for subscriber to receive at least the first warmup.
        // Do NOT wait for all N — the whole point of the slow-drain
        // sub is that it lags. As long as at least 1 lands, we've
        // proven the route.
        const firstDeadline = Date.now() + 5000;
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
        await new Promise(r => setTimeout(r, 500));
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
        // Give zenohd a moment to notice the transport close and
        // undeclare the subscription so phase 2 is truly no-sub.
        // 700ms empirically covers the ws-close + subscription
        // undeclare cascade on loopback.
        await new Promise(r => setTimeout(r, 700));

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
        await new Promise(r => setTimeout(r, 500));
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
    // If both phases observe similar timeout counts, the mechanism
    // is not subscriber-mediated — it's local pipeline saturation on
    // the publisher, same as M30 observed. If the with-sub phase
    // shows a MATERIALLY higher timeout count than no-sub (>=25%
    // more), the subscriber's presence contributed to additional
    // pressure, consistent with the canonical downstream-TX-stall
    // interpretation.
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
        // Compare using Number for the ratio print.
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
        `m31-blockfirst-tx-stall-probe OK: ` +
        `warmupReceived=${subWarmupReceived}/${WARMUP_COUNT} ` +
        `withSubTimeout=${withSubTimeout}n noSubTimeout=${noSubTimeout}n ` +
        `ratio=${ratio} path=${path}`,
    );

    if (path === 'none') {
        log('INFO: canonical BlockFirst TX-drain path did not fire on loopback with the ' +
            'aggressive queue config. Matches the M31 scope-discipline finding: the ' +
            'transport-side timeout IS wired end-to-end (M29 unit + M30 native both ' +
            'verify), but the specific "TX-drain-timeout with a real subscriber" path ' +
            'is only exercisable on a non-loopback transport OR with more aggressive ' +
            'queue manipulation than the current config surface allows.');
    } else if (path === 'canonical') {
        log('OK: with-sub timeout rate materially exceeded no-sub timeout rate. The ' +
            'subscriber\'s presence contributed to additional pressure on the publisher ' +
            'pipeline — consistent with the canonical downstream-TX-stall interpretation.');
    } else {
        log('INFO: with-sub and no-sub timeout rates are comparable. The observed ' +
            'timeouts fire from the publisher\'s local pipeline saturation independent ' +
            'of subscriber presence — the same mechanism the M30-wit-observability ' +
            'probe accidentally hit. The distinct "downstream face TX pipeline can\'t ' +
            'drain" path is NOT distinctly reachable from wasm on loopback at the ' +
            'current config surface.');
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
    const role = process.env.M31_ROLE || 'pub';
    console.error(`m31-blockfirst-tx-stall-probe [${role}] FAILED: ${err.stack ?? err}`);
    process.exit(1);
});
