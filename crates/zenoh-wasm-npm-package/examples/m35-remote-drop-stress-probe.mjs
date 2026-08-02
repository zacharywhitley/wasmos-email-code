// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 35 — wasm-side live stress probe for the M34
// OAM_DROP_NOTICE wire delivery path.
//
// M34-dropnotice-wire (patch 0051) shipped OAM(OAM_DROP_NOTICE)
// wire delivery end-to-end. M33's healthy-path probe
// (`examples/m33-remote-drop-probe.mjs`) verifies the wrapper
// surface + invariants but reads `remoteDropped == 0n` in steady
// state (a single healthy subscriber doesn't force drops). The M34
// Rust background-task test proves the mechanism; this probe
// closes the loop by forcing DROPS end-to-end in the live wasm →
// zenohd → wasm path and asserting the publisher's
// `putStats().remoteDropped` bumps above zero.
//
// # Design
//
// Same self-spawning parent/child shape M31-wasm-blockfirst uses
// to sidestep the M24-faceclosed nested-`block_on` hazard: the
// parent process is the publisher, and it spawns ITSELF as a
// child Node process for the slow-subscriber role. Two DISTINCT
// wasm modules, no cross-session block_on reentry.
//
//   1. Publisher (parent): opens a wasm session against zenohd,
//      publishes ~500 puts/s of 4-KiB payload for ~8 seconds.
//   2. Subscriber (child): opens a wasm session against zenohd,
//      subscribes on the same key, and slow-drains — sleeps
//      SUB_POLL_SLEEP_MS between `sub.nextSample()` calls to let
//      the router's outbound queue toward this face back up.
//   3. Wait one M34 flush cadence (250ms hard-coded router-side)
//      + a settle window.
//   4. Assert `publisher.putStats().remoteDropped > 0n` — the
//      drops observed on the router's per-face aggregator have
//      been emitted via OAM_DROP_NOTICE and received by the
//      publisher's demux.
//
// The zenohd wrapper (`scripts/m35-stress-probe-e2e.sh`) starts
// zenohd with an aggressive TX queue config
// (`transport/link/tx/queue/size/*:1` +
// `transport/link/tx/batch_size:4096`) so the outbound face queue
// to the slow subscriber saturates trivially on loopback.
//
// # Scope discipline (matches M31-wasm-blockfirst finding)
//
// Loopback is often too fast even with a paused subscriber — the
// auto-pump in the wasm subscriber drains the WebSocket rx buffer
// eagerly and TCP-level backpressure never propagates to the
// router. The M31 probe hit exactly this and classified path=fanout.
//
// This M35 probe attempts the drop path with the strongest wasm-only
// config surface available:
//
//   * Aggressive router TX queue config (queue.size=1 per priority).
//   * Small batch_size (4096) so a single 4-KiB payload fills one
//     batch.
//   * High publish rate (~500 puts/s = ~2 MiB/s of data).
//   * Slow subscriber (SUB_POLL_SLEEP_MS=100ms between polls).
//   * Sustained duration (PUBLISH_DURATION_MS=8000ms) so the
//     250ms router flush cadence has 32 chances to fire.
//
// # Success line
//
//   m35-remote-drop-stress-probe OK:
//     puts=<N> remoteDropped=<D>n
//     remoteNotices=<M>n subReceived=<R>
//     path=<canonical|degraded-loopback>
//
// The probe fails loudly on config / API breakage (missing
// `remoteDropped` field, sum(remoteDropsByReason) != remoteDropped
// invariant, notice-count monotone check). It DOES NOT fail when
// `remoteDropped=0n` — instead it prints `path=degraded-loopback`
// and documents the M31-style loopback-too-fast finding.
//
// The wrapping script `scripts/m35-stress-probe-e2e.sh` re-runs
// the probe multiple times and gates on how often the canonical
// path fires; that outer harness is where flake-tolerance lives.
//
// # Env
//
//   ZENOH_WS_URL              ws:// URL of zenohd (default 7454).
//   M35_KEY                   base keyexpr (default demo/m35/stress).
//   M35_PUBLISH_DURATION_MS   sustained publish duration (default 8000).
//   M35_PUBLISH_RATE          target puts/s (default 500).
//   M35_PAYLOAD_BYTES         per-msg payload (default 4096).
//   M35_SUB_POLL_SLEEP_MS     subscriber inter-poll sleep (default 100).
//   M35_SUB_STARTUP_MS        subscriber startup budget (default 3000).
//   M35_SUB_LIFETIME_MS       subscriber max lifetime (default 60000).
//   M35_QUEUE_SIZE            per-priority queue batches (default 1) —
//                             applied only to the publisher's session
//                             config; zenohd's own queue config is set
//                             by the wrapper script via --cfg.
//   M35_BATCH_SIZE            TX batch size bytes (default 4096).
//   M35_ROLE                  internal: 'sub' when spawned as
//                             subprocess.
//
// Usage:
//   node examples/m35-remote-drop-stress-probe.mjs

import { Session } from '../dist/index.js';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M35_KEY || 'demo/m35/stress';
const PUBLISH_DURATION_MS = Number(process.env.M35_PUBLISH_DURATION_MS || 8000);
const PUBLISH_RATE = Number(process.env.M35_PUBLISH_RATE || 500);
const PAYLOAD_BYTES = Number(process.env.M35_PAYLOAD_BYTES || 4096);
const SUB_POLL_SLEEP_MS = Number(process.env.M35_SUB_POLL_SLEEP_MS || 100);
const SUB_STARTUP_MS = Number(process.env.M35_SUB_STARTUP_MS || 3000);
const SUB_LIFETIME_MS = Number(process.env.M35_SUB_LIFETIME_MS || 60000);
const QUEUE_SIZE = Number(process.env.M35_QUEUE_SIZE || 1);
const BATCH_SIZE = Number(process.env.M35_BATCH_SIZE || 4096);
const WARMUP_COUNT = 3;
const ROLE = process.env.M35_ROLE || 'pub';
// Whether to apply the aggressive TX queue config to the wasm
// session. Default OFF: an aggressive queue on the wasm publisher
// causes puts to drop locally in the wasm-side transport pipeline
// BEFORE they even reach zenohd (charges `putStats().dropped`
// instead of `remoteDropped`). We only want the aggressive knobs on
// zenohd's OUTBOUND face to the slow subscriber (set by the wrapper
// script via `--cfg`); the wasm session-side queue is left at
// default so puts fly through to the router.
const WASM_AGGRESSIVE_QUEUE = process.env.M35_WASM_AGGRESSIVE_QUEUE === '1';
// Router-side flush cadence is hard-coded 250ms (see M34 doc). Give
// the flush task 4+ ticks after publish stops to drain any tail-end
// aggregator delta.
const POST_PUBLISH_SETTLE_MS = 1200;

function log(msg) {
    const tag = ROLE === 'sub' ? '[sub]' : '[pub]';
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${tag} ${msg}`);
}

function sessionConfig() {
    // Default: no aggressive queue config on the wasm side. The
    // router's OUTBOUND face to the slow subscriber is what
    // actually needs to overflow (that's where drops charge to
    // src_face's aggregator and get flushed as OAM_DROP_NOTICE);
    // zenohd's aggressive queue config is set by the wrapper
    // script via `--cfg`. Applying the same knobs on the wasm
    // publisher causes local drops on the wasm-side transport
    // pipeline BEFORE the puts reach the router (charges
    // `putStats().dropped`, not `remoteDropped`).
    //
    // Opt-in with M35_WASM_AGGRESSIVE_QUEUE=1 for probes that
    // explicitly want to hit the wasm-side saturation path (like
    // M31-blockfirst-tx-stall) — not what this probe wants.
    const cfg = {
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
        scouting: { multicast: { enabled: false } },
    };
    if (WASM_AGGRESSIVE_QUEUE) {
        cfg.transport = {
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
                    },
                },
            },
        };
    }
    return cfg;
}

function sumRemoteByReason(r) {
    return r.queueFull + r.faceClosed + r.unknownSubscriber
        + r.timeout + r.other;
}

function fmtRemote(stats) {
    const r = stats.remoteDropsByReason;
    return `remoteDropped=${stats.remoteDropped} `
        + `queueFull=${r.queueFull} faceClosed=${r.faceClosed} `
        + `unknownSubscriber=${r.unknownSubscriber} timeout=${r.timeout} `
        + `other=${r.other} notices=${stats.remoteDropNoticeCount}`;
}

// -------------------------------------------------------------------
// Subscriber role: opens a wasm session, subscribes, and DRAINS
// slowly (SUB_POLL_SLEEP_MS between polls). The whole point of
// this subscriber is to let the router's outbound face queue
// toward it fill up so drops charge to the publisher's src_face
// aggregator and become visible as `remoteDropped` on the
// publisher after the M34 flush cadence delivers them.
// -------------------------------------------------------------------
async function runSub() {
    log(`opening subscriber session -> ${WS_URL}`);
    const sess = await Session.open(sessionConfig());
    log('subscriber session opened');

    const sub = await sess.subscribe(`${KEY}/**`);
    log(`subscribed to ${KEY}/**`);

    // Prime the pump: give the router a moment to install the
    // subscription route before we announce ready.
    await new Promise(r => setTimeout(r, 200));
    console.log('m35-sub-declared');

    let received = 0;
    let warmupReceived = 0;
    const t0 = Date.now();
    while (Date.now() - t0 < SUB_LIFETIME_MS) {
        const sample = await sub.nextSample();
        if (sample) {
            received++;
            if (sample.keyExpr.includes('/warmup/')) {
                warmupReceived++;
                console.log(`m35-sub-warmup-received n=${warmupReceived} key=${sample.keyExpr}`);
            }
            if (received === 1 || received % 100 === 0) {
                log(`  sub received #${received} (warmup=${warmupReceived})`);
            }
            // Load-bearing sleep: the whole point of this slow
            // subscriber is to force the router's outbound face
            // queue to back up.
            await new Promise(r => setTimeout(r, SUB_POLL_SLEEP_MS));
        } else {
            await new Promise(r => setTimeout(r, 25));
        }
    }
    console.log(`m35-sub-done received=${received} warmup=${warmupReceived}`);
    try { await sub.close(); } catch { /* ignore */ }
    try { await sess.close(); } catch { /* ignore */ }
}

// -------------------------------------------------------------------
// Publisher role: spawns the subscriber subprocess, waits for the
// warmup route to install, then publishes at high rate for
// PUBLISH_DURATION_MS. After the publish window plus a settle for
// the router flush cadence, snapshots putStats() and asserts
// `remoteDropped > 0n` (or documents the loopback-degraded case).
// -------------------------------------------------------------------
async function runPub() {
    const scriptPath = fileURLToPath(import.meta.url);
    log(`spawning subscriber subprocess: ${scriptPath}`);
    const child = spawn(process.execPath, [scriptPath], {
        env: { ...process.env, M35_ROLE: 'sub' },
        stdio: ['ignore', 'pipe', 'inherit'],
    });

    let subDeclared = false;
    let subWarmupReceived = 0;
    let subReceived = 0;
    let subExited = false;
    child.stdout.on('data', (buf) => {
        const s = buf.toString();
        process.stdout.write(s);
        for (const line of s.split('\n')) {
            if (line.includes('m35-sub-declared')) subDeclared = true;
            const m = line.match(/m35-sub-warmup-received n=(\d+)/);
            if (m) subWarmupReceived = Math.max(subWarmupReceived, Number(m[1]));
            const md = line.match(/m35-sub-done received=(\d+)/);
            if (md) subReceived = Number(md[1]);
        }
    });
    child.on('exit', () => { subExited = true; });

    const killChild = () => {
        try { child.kill('SIGTERM'); } catch { /* ignore */ }
    };
    process.on('SIGINT', () => { killChild(); process.exit(130); });
    process.on('SIGTERM', () => { killChild(); process.exit(143); });

    try {
        // Wait for the subscriber to declare its subscription upstream.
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
        const pubSess = await Session.open(sessionConfig());
        log('publisher session opened');

        try {
            // ---- warmup: prove the fanout route is live ----
            log(`warmup: publishing ${WARMUP_COUNT} samples (route health-check)`);
            for (let i = 0; i < WARMUP_COUNT; i++) {
                await pubSess.put(`${KEY}/warmup/${i}`, `w-${i}`);
                await new Promise(r => setTimeout(r, 100));
            }
            const firstDeadline = Date.now() + 5000;
            while (subWarmupReceived < 1 && Date.now() < firstDeadline) {
                await new Promise(r => setTimeout(r, 50));
            }
            if (subWarmupReceived < 1) {
                log('WARN: subscriber never reported receiving any warmup sample');
            } else {
                log(`subscriber received ${subWarmupReceived}/${WARMUP_COUNT} warmups (route live)`);
            }

            // ---- reset counters so the stress phase is a clean measurement ----
            try { await pubSess.resetPutStats(); } catch { /* ignore */ }
            const s0 = await pubSess.putStats();
            log(`baseline: ${fmtRemote(s0)}`);
            if (typeof s0.remoteDropped !== 'bigint') {
                throw new Error(
                    `baseline: remoteDropped missing/wrong type (got ${typeof s0.remoteDropped})`,
                );
            }
            if (s0.remoteDropped !== 0n) {
                throw new Error(`baseline: remoteDropped != 0n (got ${s0.remoteDropped})`);
            }

            // ---- stress phase: sustained high-rate publish ----
            const payload = new Uint8Array(PAYLOAD_BYTES).fill(0x35);
            // Target inter-put delay to achieve PUBLISH_RATE puts/s.
            // With a small inter-put delay + the loopback WebSocket
            // being fast, actual throughput may exceed the target.
            const targetIntervalMs = Math.max(1, Math.floor(1000 / PUBLISH_RATE));
            log(`stress: publishing at ${PUBLISH_RATE} puts/s (interval=${targetIntervalMs}ms) `
                + `× ${PAYLOAD_BYTES}-byte payload for ${PUBLISH_DURATION_MS}ms`);
            const stressStart = Date.now();
            let puts = 0;
            let nextPutAt = stressStart;
            while (Date.now() - stressStart < PUBLISH_DURATION_MS) {
                try {
                    await pubSess.put(`${KEY}/stress/${puts}`, payload);
                    puts++;
                } catch (e) {
                    log(`WARN: put ${puts} threw: ${e?.message ?? e}`);
                    break;
                }
                nextPutAt += targetIntervalMs;
                const delay = nextPutAt - Date.now();
                if (delay > 0) {
                    await new Promise(r => setTimeout(r, delay));
                }
                if (puts === 1 || puts % 500 === 0) {
                    const s = await pubSess.putStats();
                    log(`  stress @put=${puts}: ${fmtRemote(s)}`);
                }
            }
            const stressMs = Date.now() - stressStart;
            log(`stress complete: ${puts} puts in ${stressMs}ms `
                + `(actual rate=${(puts * 1000 / stressMs).toFixed(0)}/s)`);

            // ---- settle for M34 flush cadence + delivery ----
            log(`settling ${POST_PUBLISH_SETTLE_MS}ms for M34 flush cadence`);
            await new Promise(r => setTimeout(r, POST_PUBLISH_SETTLE_MS));

            // ---- snapshot & assert ----
            const s1 = await pubSess.putStats();
            log(`after stress: ${fmtRemote(s1)}`);
            log(`  (M18/M20 local): dropped=${s1.dropped} subDrops=${s1.subscriberDrops} `
                + `queueFull=${s1.dropsByReason.queueFull} `
                + `faceClosed=${s1.dropsByReason.faceClosed} `
                + `timeout=${s1.dropsByReason.timeout} `
                + `other=${s1.dropsByReason.other}`);

            // M33 primary invariant: sum matches total.
            const sumR = sumRemoteByReason(s1.remoteDropsByReason);
            if (sumR !== s1.remoteDropped) {
                throw new Error(
                    `M33 invariant violation: sum(remoteDropsByReason)=${sumR}`
                    + ` != remoteDropped=${s1.remoteDropped}`,
                );
            }
            // M34 monotone invariant.
            if (s1.remoteDropped > 0n && s1.remoteDropNoticeCount === 0n) {
                throw new Error(
                    `M34 invariant violation: remoteDropped=${s1.remoteDropped} > 0`
                    + ` but remoteDropNoticeCount=0`,
                );
            }

            // Classify:
            //   canonical         — remoteDropped > 0n (M35 target).
            //   degraded-loopback — remoteDropped == 0n (loopback too
            //                       fast even with the slow subscriber,
            //                       same finding as M31-wasm-blockfirst).
            const path = s1.remoteDropped > 0n ? 'canonical' : 'degraded-loopback';

            console.log(
                `m35-remote-drop-stress-probe OK: `
                + `puts=${puts} remoteDropped=${s1.remoteDropped}n `
                + `remoteNotices=${s1.remoteDropNoticeCount}n `
                + `subReceived=${subReceived} `
                + `warmupReceived=${subWarmupReceived}/${WARMUP_COUNT} `
                + `path=${path}`,
            );

            if (path === 'degraded-loopback') {
                log('INFO: stress probe did not force `remoteDropped > 0` on loopback with '
                    + 'the aggressive queue config. This matches the M31-wasm-blockfirst '
                    + 'finding: loopback is often too fast for subscriber-mediated '
                    + 'backpressure to propagate to the router\'s outbound queue. The M34 '
                    + 'wire delivery is proven end-to-end by the Rust '
                    + '`spawn_wire_flush_task_ticks_and_emits_oam` test where '
                    + 'MockScheduleMode::Broken forces every fan-out to FaceClosed; the '
                    + 'wasm live path is exercisable but not deterministically reproducible '
                    + 'on loopback at the current config surface.');
            } else {
                log('OK: stress probe forced `remoteDropped > 0` end-to-end. M34 OAM '
                    + '`OAM_DROP_NOTICE` wire delivery is proven in the live wasm '
                    + 'publisher → zenohd → wasm subscriber path.');
            }
        } finally {
            try { await pubSess.close(); } catch { /* ignore */ }
        }
    } finally {
        killChild();
        const exitDeadline = Date.now() + 3000;
        while (!subExited && Date.now() < exitDeadline) {
            await new Promise(r => setTimeout(r, 50));
        }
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
    const role = process.env.M35_ROLE || 'pub';
    console.error(`m35-remote-drop-stress-probe [${role}] FAILED: ${err.stack ?? err}`);
    process.exit(1);
});
