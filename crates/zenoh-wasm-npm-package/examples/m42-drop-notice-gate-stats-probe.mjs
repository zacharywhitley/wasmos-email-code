// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 42-node-integration-test — Node.js end-to-end probe for
// `Session.dropNoticeGateStats()`.
//
// M38-gate-audit-wit shipped the WIT + wrapper surface exposing the
// M37 per-face DropNotice gate-outcome counter. M39-gate-outcome-widen
// added a fourth arm (`off-per-face-override-zero`) and updated the
// precedence rule. M40-cadence-stats-surface widened the record with
// the live-mutable per-face cadence (`cadenceMs`). All three sit
// behind a shared entry point:
//
//     `Session.dropNoticeGateStats(): Promise<DropNoticeGateStat[]>`
//
// where `DropNoticeGateStat` is
//     { faceId: bigint,
//       outcome: 'on-capable' | 'off-non-capable' | 'off-cadence-zero'
//              | 'off-per-face-override-zero' | 'unknown',
//       outcomeCode: number,
//       cadenceMs: bigint }
//
// Rust-side integration tests (`net::tests::regions::dropnotice`)
// cover the router-side truth. This probe closes the gap on the
// wasm → WIT → jco → JS wrapper chain: nothing else exercises the
// full transpile-and-cross-boundary path from a real Node.js client.
//
// # What the probe verifies
//
//   1. `dropNoticeGateStats()` returns a `DropNoticeGateStat[]` on
//      a live client session against a real zenohd.
//   2. Every entry has the well-formed shape (bigint faceId, string
//      outcome, number outcomeCode, bigint cadenceMs).
//   3. Wrapper projection consistency: `outcome ===
//      outcomeCodeToTag(outcomeCode)` for every entry (i.e., the
//      wrapper's u8-to-string mapper agrees with itself).
//   4. M37/M40 correlation contract: `on-capable ⇒ cadenceMs > 0n`;
//      every `off-*` variant ⇒ `cadenceMs === 0n`.
//   5. Stable ordering: entries are sorted ascending by `faceId`.
//   6. On the empirical single-client baseline against zenohd, the
//      local mini-router carries at least one entry with
//      `outcome === 'off-cadence-zero'` (the local face's ambient
//      default — no wire-flush task spawns for a face with no
//      remote peer to receive OAM_DROP_NOTICE).
//   7. Declaring a subscription does not break the shape or the
//      correlation contract — subsequent snapshots still validate.
//   8. After `session.close()`, `dropNoticeGateStats()` returns `[]`
//      (the closed-session branch in the upstream accessor).
//
// # Why one session, not two
//
// The wasm session component builds on a single-threaded tokio
// runtime driven via `Runtime::block_on`. Opening two concurrent
// `Session` instances in the same Node.js process trips a
// "cannot start a runtime from within a runtime" panic on the
// second session's teardown. Multi-session coverage lives in the
// subprocess-based m11-cross-session / m35-remote-drop-stress
// probes; the M42 goal here is end-to-end wasm → WIT → JS
// exercise of the M38/M39/M40 wrapper surface, which one session
// covers.
//
// # What the probe does NOT verify
//
//   * The `on-capable` arm end-to-end — reaching it requires a
//     remote peer that advertises the M36 `SupportsDropNotice`
//     capability bit AND a non-zero cadence. That combination
//     exercises the wire-flush task spawn, which the router-side
//     Rust integration suite already covers with a mock peer.
//   * The `off-per-face-override-zero` arm — requires the M38
//     per-face override map to be populated via `updateConfig`;
//     covered by the M39-gate-outcome-widen rust tests.
//   * Live retune cadence changes — covered by the M37/M40 rust
//     tests via `TablesLock::update_config`.
//   * DropNotice wire delivery — covered by the M33/M34 probe
//     (`m33-remote-drop-probe.mjs`) and its stress companion.
//
// # Usage
//
//   node examples/m42-drop-notice-gate-stats-probe.mjs
//
// Environment:
//   ZENOH_WS_URL — WebSocket URL of the router (default
//                  ws://127.0.0.1:7454/).
//
// Success line:
//   m42-drop-notice-gate-stats-probe OK: faces=N sessionA=... sessionB=...

import { Session } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function fmtStat(s) {
    return `{ faceId=${s.faceId} outcome='${s.outcome}' code=${s.outcomeCode} cadenceMs=${s.cadenceMs} }`;
}

function fmtStats(stats) {
    if (stats.length === 0) return '[]';
    return '[\n  ' + stats.map(fmtStat).join(',\n  ') + '\n]';
}

// Mirror `outcomeCodeToTag` in src/session.ts so the probe can
// independently re-check the wrapper's projection.
function outcomeCodeToTag(code) {
    switch (code) {
        case 0: return 'on-capable';
        case 1: return 'off-non-capable';
        case 2: return 'off-cadence-zero';
        case 3: return 'off-per-face-override-zero';
        default: return 'unknown';
    }
}

const KNOWN_OUTCOMES = new Set([
    'on-capable',
    'off-non-capable',
    'off-cadence-zero',
    'off-per-face-override-zero',
    'unknown',
]);

function assertWellFormed(stats, stageLabel) {
    if (!Array.isArray(stats)) {
        throw new Error(`${stageLabel}: expected Array; got ${typeof stats}`);
    }
    for (let i = 0; i < stats.length; i++) {
        const s = stats[i];
        if (typeof s !== 'object' || s === null) {
            throw new Error(`${stageLabel}[${i}]: expected object; got ${typeof s}`);
        }
        if (typeof s.faceId !== 'bigint') {
            throw new Error(`${stageLabel}[${i}]: faceId not bigint (got ${typeof s.faceId})`);
        }
        if (typeof s.outcome !== 'string' || !KNOWN_OUTCOMES.has(s.outcome)) {
            throw new Error(`${stageLabel}[${i}]: outcome missing / unknown tag '${s.outcome}'`);
        }
        if (typeof s.outcomeCode !== 'number' || !Number.isInteger(s.outcomeCode)) {
            throw new Error(`${stageLabel}[${i}]: outcomeCode not an integer (got ${s.outcomeCode})`);
        }
        if (typeof s.cadenceMs !== 'bigint') {
            throw new Error(`${stageLabel}[${i}]: cadenceMs not bigint (got ${typeof s.cadenceMs})`);
        }
        // Wrapper projection consistency: the string tag must be the
        // mapping of the numeric code. If they disagree the wrapper's
        // outcomeCodeToTag has drifted from the code sites that store it.
        const expectedTag = outcomeCodeToTag(s.outcomeCode);
        if (s.outcome !== expectedTag) {
            throw new Error(
                `${stageLabel}[${i}]: outcome/outcomeCode mismatch ` +
                `(outcome='${s.outcome}' but code ${s.outcomeCode} => '${expectedTag}')`,
            );
        }
        // M37/M40 correlation contract.
        if (s.outcome === 'on-capable') {
            if (s.cadenceMs <= 0n) {
                throw new Error(
                    `${stageLabel}[${i}]: on-capable face must have cadenceMs > 0n (got ${s.cadenceMs})`,
                );
            }
        } else if (s.outcome.startsWith('off-')) {
            if (s.cadenceMs !== 0n) {
                throw new Error(
                    `${stageLabel}[${i}]: ${s.outcome} face must have cadenceMs === 0n (got ${s.cadenceMs})`,
                );
            }
        }
    }
    // Sort-by-faceId contract (M38 accessor guarantee — stable
    // ordering for diagnostic diff / probes).
    for (let i = 1; i < stats.length; i++) {
        if (stats[i - 1].faceId >= stats[i].faceId) {
            throw new Error(
                `${stageLabel}: not sorted ascending by faceId ` +
                `(entry ${i - 1} faceId=${stats[i - 1].faceId} >= entry ${i} faceId=${stats[i].faceId})`,
            );
        }
    }
}

async function openClientSession(label) {
    log(`opening session ${label} -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
    });
    // Small settle window so the local mini-router has registered
    // the router-connection face before we snapshot.
    await new Promise((r) => setTimeout(r, 400));
    return sess;
}

async function main() {
    // ---- Stage 1: fresh single session ----
    const sess = await openClientSession('A');
    try {
        const s1 = await sess.dropNoticeGateStats();
        log(`stage 1 (fresh session): ${fmtStats(s1)}`);
        assertWellFormed(s1, 'stage 1');
        if (s1.length === 0) {
            throw new Error(
                'stage 1: expected at least one face on a live client session; ' +
                'got empty list — either the M40 accessor is misbehaving or the ' +
                'wasm baseline is stale',
            );
        }
        // Empirical baseline observation: a wasm client against
        // stock zenohd has the local mini-router carrying at least
        // one face with `off-cadence-zero` (the ambient default —
        // no wire-flush task spawned because the local face has no
        // remote peer to receive OAM_DROP_NOTICE). If a future
        // upstream change ever spawns a wire-flush task for the
        // local face this expectation would need to relax; the
        // correlation contract in assertWellFormed would still hold.
        const cadenceZero = s1.filter((s) => s.outcome === 'off-cadence-zero');
        if (cadenceZero.length === 0) {
            throw new Error(
                `stage 1: expected at least one 'off-cadence-zero' entry ` +
                `(the local face's ambient default); saw outcomes: ` +
                s1.map((s) => s.outcome).join(', '),
            );
        }

        // ---- Stage 2: declaring a subscription doesn't perturb ----
        const sub = await sess.subscribe('demo/m42/**');
        await new Promise((r) => setTimeout(r, 200));
        const s2 = await sess.dropNoticeGateStats();
        log(`stage 2 (after subscribe): ${fmtStats(s2)}`);
        assertWellFormed(s2, 'stage 2');
        if (s2.length < s1.length) {
            throw new Error(
                `stage 2: face count decreased after subscribe ` +
                `(before=${s1.length} after=${s2.length}) — unexpected`,
            );
        }
        await sub.close();

        // ---- Stage 3: repeatable snapshots (accessor is idempotent) ----
        const s3 = await sess.dropNoticeGateStats();
        log(`stage 3 (repeat snapshot): ${fmtStats(s3)}`);
        assertWellFormed(s3, 'stage 3');
        if (s3.length !== s2.length) {
            throw new Error(
                `stage 3: snapshot length drifted (s2=${s2.length} s3=${s3.length}) — ` +
                `expected accessor to be idempotent across quiescent calls`,
            );
        }
        // Face-id + outcome + cadence should be identical across
        // consecutive quiescent snapshots (no config change, no
        // face churn between the two calls). This catches a raw-
        // layer bug where the accessor might non-determinstically
        // reorder / duplicate / drop entries.
        for (let i = 0; i < s3.length; i++) {
            if (s3[i].faceId !== s2[i].faceId
                || s3[i].outcome !== s2[i].outcome
                || s3[i].outcomeCode !== s2[i].outcomeCode
                || s3[i].cadenceMs !== s2[i].cadenceMs) {
                throw new Error(
                    `stage 3: quiescent snapshot drift at index ${i}: ` +
                    `s2=${fmtStat(s2[i])} vs s3=${fmtStat(s3[i])}`,
                );
            }
        }

        // ---- Stage 4: close session; accessor now returns [] ----
        log('stage 4: closing session');
        await sess.close();

        const s4 = await sess.dropNoticeGateStats();
        log(`stage 4 (after close): ${fmtStats(s4)}`);
        if (!Array.isArray(s4) || s4.length !== 0) {
            throw new Error(
                `stage 4: closed session must return []; got length=${s4?.length}`,
            );
        }

        console.log(
            `m42-drop-notice-gate-stats-probe OK: faces=${s1.length} ` +
            `entries=${s1.map((s) => `${s.faceId}:${s.outcome}(${s.cadenceMs}ms)`).join(',')}`,
        );
    } catch (e) {
        // Best-effort cleanup on failure.
        try { await sess.close(); } catch (_) { /* swallow */ }
        throw e;
    }
}

main().catch((e) => {
    console.error('m42-drop-notice-gate-stats-probe FAIL:', e);
    process.exit(1);
});
