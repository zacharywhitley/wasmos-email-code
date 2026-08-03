// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. `Session.put` family: put,
// putWithOptions, putBackoff, putWithAck, putWithAckBackoff,
// putStats, resetPutStats, resetPutStatsAtEpoch, updateConfig,
// delete. Extracted from the historical `session.ts` so the class
// shell stays under 1000 lines. Each free function takes the
// `Session` as first arg and reads its private state through the
// `session-internal` WeakMap; the class methods delegate here.

import { wrapAsync, wrapSessionError, ZenohSessionError } from './errors.js';
import { serializeConfigUpdate, type SessionConfigUpdate } from './config.js';
import type { Session } from './session.js';
import type {
    CongestionControl,
    PutBackoffOptions,
    PutStats,
} from './session-types.js';
import { getState } from './session-internal.js';
import {
    congestionToRaw,
    guardOpenState,
    raceWithTimeout,
    TIMEOUT_SENTINEL,
} from './session-helpers.js';

/** @internal — see `Session.put`. */
export async function putImpl(
    sess: Session,
    keyExpr: string,
    payload: Uint8Array | string,
): Promise<void> {
    guardOpenState(getState(sess).state);
    const bytes = typeof payload === 'string'
        ? new TextEncoder().encode(payload)
        : payload;
    await sess.runGuarded(
        `session.put(${keyExpr})`,
        async () => wrapAsync(async () => await sess.raw.put(keyExpr, bytes)),
    );
}

/** @internal — see `Session.putWithOptions`. */
export async function putWithOptionsImpl(
    sess: Session,
    keyExpr: string,
    payload: Uint8Array | string,
    options?: {
        congestionControl?: CongestionControl;
        attachment?: Uint8Array;
        priority?: import('./raw.js').RawPriority;
        reliability?: import('./raw.js').RawReliability;
        express?: boolean;
        encoding?: string;
    },
): Promise<void> {
    const st = getState(sess);
    guardOpenState(st.state);
    const bytes = typeof payload === 'string'
        ? new TextEncoder().encode(payload)
        : payload;
    const rawCc = options?.congestionControl !== undefined
        ? congestionToRaw(options.congestionControl)
        : undefined;
    const rawAtt = options?.attachment;
    const rawPri = options?.priority;
    const rawRel = options?.reliability;
    const rawExp = options?.express;
    const rawEnc = options?.encoding;
    // Pre-M30 fallback: no putWithOptions on the raw side. Warn
    // once, then dispatch through plain `put` — that path uses
    // the upstream default (CongestionControl::Drop for Push),
    // matching what the M30 probe expects when it cannot force
    // BlockFirst.
    if (typeof sess.raw.putWithOptions !== 'function') {
        if (!st.warnedNoPutWithOptions) {
            st.warnedNoPutWithOptions = true;
            // eslint-disable-next-line no-console
            console.warn(
                '[zenoh-wasm] Session.putWithOptions: raw runtime is pre-M30; ' +
                'falling back to plain put() and dropping the congestion-control override. ' +
                'Re-run regen-runtime.sh to enable.',
            );
        }
        await sess.runGuarded(
            `session.put(${keyExpr}) [putWithOptions-fallback]`,
            async () => wrapAsync(async () => await sess.raw.put(keyExpr, bytes)),
        );
        return;
    }
    const rawFn = sess.raw.putWithOptions.bind(sess.raw);
    await sess.runGuarded(
        `session.putWithOptions(${keyExpr})`,
        async () => wrapAsync(async () => await rawFn(
            keyExpr, bytes, rawCc, rawAtt, rawPri, rawRel, rawExp, rawEnc,
        )),
    );
}

/** @internal — see `Session.putBackoff`. */
export async function putBackoffImpl(
    sess: Session,
    keyExpr: string,
    payload: Uint8Array | string,
    options: PutBackoffOptions = {},
): Promise<void> {
    const maxAttempts = options.maxAttempts ?? 5;
    const initialBackoffMs = options.initialBackoffMs ?? 100;
    const maxBackoffMs = options.maxBackoffMs ?? 5000;
    if (maxAttempts < 1) {
        throw new ZenohSessionError(
            'other',
            `putBackoff: maxAttempts=${maxAttempts} must be >= 1`,
            null,
        );
    }

    let currentBackoffMs = initialBackoffMs;
    let lastError: unknown;

    for (let attempt = 1; attempt <= maxAttempts; attempt++) {
        if (options.onAttempt) {
            try {
                options.onAttempt({
                    attempt,
                    backoffMs: attempt === 1 ? 0 : currentBackoffMs,
                    lastError,
                });
            } catch { /* swallow diagnostic-hook exceptions */ }
        }

        // Snapshot totalPuts BEFORE and AFTER so we can detect the
        // (structurally-unlikely) case where put returned success
        // but the counter didn't advance — that's a strong signal
        // that the wrapper's `put` and the counter path have
        // diverged, and treating it as "did not deliver" avoids
        // silent data loss if that ever happens.
        const beforeStats = await sess.putStats();
        try {
            await sess.put(keyExpr, payload);
            const afterStats = await sess.putStats();
            const advanced = afterStats.totalPuts > beforeStats.totalPuts;
            const erroredMore = afterStats.putErrors > beforeStats.putErrors;
            if (advanced && !erroredMore) {
                return; // success
            }
            // Counters say something went wrong even though put()
            // didn't throw — treat as retryable.
            lastError = new ZenohSessionError(
                'other',
                `putBackoff: stats did not advance after put (before=${beforeStats.totalPuts} after=${afterStats.totalPuts} errBefore=${beforeStats.putErrors} errAfter=${afterStats.putErrors})`,
                null,
            );
        } catch (e) {
            lastError = e;
        }

        if (attempt >= maxAttempts) break;
        // Exponential + ±25% jitter to spread retries when multiple
        // publishers hit the same wall simultaneously.
        const jitter = (Math.random() - 0.5) * 0.5 * currentBackoffMs;
        const sleepMs = Math.max(1, Math.floor(currentBackoffMs + jitter));
        await new Promise((r) => setTimeout(r, sleepMs));
        currentBackoffMs = Math.min(currentBackoffMs * 2, maxBackoffMs);
    }

    // All attempts exhausted — rethrow the last error, wrapped
    // uniformly as a session error.
    if (lastError instanceof ZenohSessionError) throw lastError;
    throw wrapSessionError(lastError);
}

/** @internal — see `Session.putWithAck`. */
export async function putWithAckImpl(
    sess: Session,
    keyExpr: string,
    payload: Uint8Array | string,
    options: {
        peerKey: string;
        timeoutMs?: number;
    },
): Promise<{ ackObserved: boolean }> {
    guardOpenState(getState(sess).state);
    const timeoutMs = options.timeoutMs && options.timeoutMs > 0
        ? options.timeoutMs
        : 5000;

    // Step 1: emit the put. Any error here propagates as-is —
    // ack-timeout is a distinct condition (put succeeded, no
    // peer answered).
    await sess.put(keyExpr, payload);

    // Step 2: query the peer. Modelled on closeWithAck's shape
    // (see that method's implementation for the reply-stream
    // draining rationale).
    const replies = await sess.get(options.peerKey, undefined, {
        consolidation: 'none',
    });
    try {
        const deadline = Date.now() + timeoutMs;
        for (;;) {
            const remaining = deadline - Date.now();
            if (remaining <= 0) {
                throw new ZenohSessionError(
                    'put-ack-timeout',
                    `no reply on ${options.peerKey} within ${timeoutMs}ms`,
                    null,
                );
            }
            const reply = await raceWithTimeout(
                replies.nextReply(),
                remaining,
            );
            if (reply === TIMEOUT_SENTINEL) {
                throw new ZenohSessionError(
                    'put-ack-timeout',
                    `no reply on ${options.peerKey} within ${timeoutMs}ms`,
                    null,
                );
            }
            if (!reply) {
                // Poll returned undefined — try again briefly to
                // avoid a tight loop.
                await new Promise((r) => setTimeout(r, 5));
                continue;
            }
            if (reply.ok) {
                return { ackObserved: true };
            }
            // err reply: peer said no but is alive; keep waiting.
        }
    } finally {
        try { await replies.close(); } catch { /* ignore */ }
    }
}

/** @internal — see `Session.putWithAckBackoff`. */
export async function putWithAckBackoffImpl(
    sess: Session,
    keyExpr: string,
    payload: Uint8Array | string,
    options: {
        peerKey: string;
        ackTimeoutMs?: number;
        maxAttempts?: number;
        totalTimeoutMs?: number;
        initialBackoffMs?: number;
        maxBackoffMs?: number;
        onAttempt?: (info: { attempt: number; backoffMs: number; lastError?: unknown }) => void;
    },
): Promise<{ ackObserved: boolean; attempts: number }> {
    guardOpenState(getState(sess).state);
    const ackTimeoutMs = options.ackTimeoutMs && options.ackTimeoutMs > 0
        ? options.ackTimeoutMs
        : 5000;
    const maxAttempts = options.maxAttempts ?? 3;
    const initialBackoffMs = options.initialBackoffMs ?? 100;
    const maxBackoffMs = options.maxBackoffMs ?? 5000;
    // M21 — wall-clock budget. `totalTimeoutMs > 0` engages the
    // deadline; otherwise the loop is bounded only by
    // `maxAttempts` (pre-M21 behaviour).
    const totalTimeoutMs = options.totalTimeoutMs && options.totalTimeoutMs > 0
        ? options.totalTimeoutMs
        : undefined;
    const deadline = totalTimeoutMs !== undefined
        ? Date.now() + totalTimeoutMs
        : undefined;
    if (maxAttempts < 1) {
        throw new ZenohSessionError(
            'other',
            `putWithAckBackoff: maxAttempts=${maxAttempts} must be >= 1`,
            null,
        );
    }

    let currentBackoffMs = initialBackoffMs;
    let lastError: unknown;
    let attempts = 0;
    for (let attempt = 1; attempt <= maxAttempts; attempt++) {
        // M21 — check the wall-clock budget BEFORE launching a
        // fresh attempt. `deadline` is a wall-clock ms stamp; if
        // we've already blown past it (e.g. previous attempt used
        // most of the ackTimeoutMs), bail without starting the
        // next put+get round-trip.
        if (deadline !== undefined && Date.now() >= deadline) {
            break;
        }
        attempts = attempt;
        if (options.onAttempt) {
            try {
                options.onAttempt({
                    attempt,
                    backoffMs: attempt === 1 ? 0 : currentBackoffMs,
                    lastError,
                });
            } catch { /* swallow diagnostic-hook exceptions */ }
        }
        try {
            // Under a wall-clock budget, tighten the per-attempt
            // ack timeout to the smaller of (configured
            // ackTimeoutMs, remaining wall-clock). Avoids a case
            // where the LAST attempt gets to burn the full
            // ackTimeoutMs beyond the caller's deadline.
            const effAckTimeoutMs = deadline !== undefined
                ? Math.max(1, Math.min(ackTimeoutMs, deadline - Date.now()))
                : ackTimeoutMs;
            const res = await sess.putWithAck(keyExpr, payload, {
                peerKey: options.peerKey,
                timeoutMs: effAckTimeoutMs,
            });
            return { ackObserved: res.ackObserved, attempts: attempt };
        } catch (e) {
            lastError = e;
            // Non-timeout, non-transport errors on the FIRST attempt
            // propagate as-is — retrying an invalid-key-expr etc.
            // won't help.
            if (attempt === 1
                && e instanceof ZenohSessionError
                && e.tag !== 'put-ack-timeout'
                && e.tag !== 'other'
                && e.tag !== 'connect-failed'
            ) {
                throw e;
            }
        }
        if (attempt >= maxAttempts) break;
        // M21 — skip the inter-attempt sleep if the deadline
        // already passed (we'd only wake up to bail on the next
        // iteration; save the extra latency).
        if (deadline !== undefined && Date.now() >= deadline) {
            break;
        }
        const jitter = (Math.random() - 0.5) * 0.5 * currentBackoffMs;
        let sleepMs = Math.max(1, Math.floor(currentBackoffMs + jitter));
        // M21 — cap the sleep at the remaining wall-clock so a
        // large `maxBackoffMs` under a tight budget doesn't
        // overshoot the deadline waiting for a retry that will
        // itself be bailed.
        if (deadline !== undefined) {
            const remaining = deadline - Date.now();
            if (remaining <= 0) break;
            sleepMs = Math.max(1, Math.min(sleepMs, remaining));
        }
        await new Promise((r) => setTimeout(r, sleepMs));
        currentBackoffMs = Math.min(currentBackoffMs * 2, maxBackoffMs);
    }

    // All attempts exhausted — throw with the terminal tag. The
    // failure reason is either "ran out of attempts" or "ran out
    // of wall-clock time"; the message tags which.
    const msg = lastError instanceof Error ? lastError.message : String(lastError);
    const reason = deadline !== undefined && Date.now() >= deadline
        ? `wall-clock budget ${totalTimeoutMs}ms exceeded after ${attempts} attempts`
        : `exhausted ${maxAttempts} attempts`;
    throw new ZenohSessionError(
        'put-ack-timeout-final',
        `putWithAckBackoff: ${reason} against ${options.peerKey} (last: ${msg})`,
        lastError,
    );
}

/** @internal — see `Session.putStats`. */
export async function putStatsImpl(sess: Session): Promise<PutStats> {
    const st = getState(sess);
    if (typeof sess.raw.putStats !== 'function') {
        // Pre-M17-bc runtime — return zeroed counters. Warn once
        // per Session so consumers who upgraded the wrapper but
        // forgot to re-run regen-runtime.sh get a nudge.
        if (!st.warnedNoPutStats) {
            st.warnedNoPutStats = true;
            // eslint-disable-next-line no-console
            console.warn(
                '[zenoh-wasm] Session.putStats: raw runtime is pre-M17-bc; ' +
                'returning zeroed counters. Re-run regen-runtime.sh to enable.',
            );
        }
        return {
            totalPuts: 0n,
            putErrors: 0n,
            lastPutTimestampNs: undefined,
            dropped: 0n,
            subscriberDrops: 0n,
            dropsBySubscriber: new Map(),
            dropsByReason: {
                queueFull: 0n,
                faceClosed: 0n,
                unknownSubscriber: 0n,
                timeout: 0n,
                other: 0n,
            },
            dropsBySubscriberEvicted: 0n,
            // M23 — unset sentinel when the raw side is pre-M17-bc.
            resetEpoch: 0n,
            // M30 — unset sentinel when the raw side is pre-M17-bc.
            dropsBySubscriberCap: 0n,
        };
    }
    // Direct call — the raw method is synchronous (three atomic
    // reads inside the guest); Promise.resolve wraps sync returns
    // transparently so `await` is safe.
    const raw = await sess.raw.putStats();
    // Copy into our wrapper-owned interface so a future divergence
    // between raw and wrapper shapes doesn't leak. Milestone
    // 18-upstream — `dropped` is defaulted to `0n` when the raw
    // shape is pre-M18 (older transpiled artifact whose
    // `RawPutStats` has no `dropped` property). Milestone
    // 19-upstream — same defaulting story for `subscriberDrops`
    // (pre-M19 transpiled artifacts have no `subscriberDrops` /
    // `subscriber-drops` field). Milestone 20-upstream / M21
    // wrapper — same defaulting story for `dropsBySubscriber` and
    // `dropsByReason`; the raw shape may be missing them on
    // pre-M20 transpiled artifacts.
    const rawDropsByReason = raw.dropsByReason;
    const dropsByReason = {
        queueFull: rawDropsByReason?.queueFull ?? 0n,
        faceClosed: rawDropsByReason?.faceClosed ?? 0n,
        unknownSubscriber: rawDropsByReason?.unknownSubscriber ?? 0n,
        timeout: rawDropsByReason?.timeout ?? 0n,
        other: rawDropsByReason?.other ?? 0n,
    };
    const dropsBySubscriber: Map<string, bigint> = new Map();
    if (Array.isArray(raw.dropsBySubscriber)) {
        for (const entry of raw.dropsBySubscriber) {
            if (entry && typeof entry.zid === 'string') {
                dropsBySubscriber.set(entry.zid, entry.count ?? 0n);
            }
        }
    }
    return {
        totalPuts: raw.totalPuts,
        putErrors: raw.putErrors,
        lastPutTimestampNs: raw.lastPutTimestampNs,
        dropped: raw.dropped ?? 0n,
        subscriberDrops: raw.subscriberDrops ?? 0n,
        dropsBySubscriber,
        dropsByReason,
        // Milestone 23-lru — LRU eviction counter on the
        // bounded per-subscriber drop map. `??` defaulting for
        // pre-M23 raw runtimes whose transpiled shape lacks
        // `dropsBySubscriberEvicted`.
        dropsBySubscriberEvicted: raw.dropsBySubscriberEvicted ?? 0n,
        // Milestone 23-epoch-reset — cursor-anchored reset. `0n`
        // when the raw side is pre-M23 OR when neither
        // `resetPutStatsAtEpoch` has been called nor a previous
        // epoch is still stored on the source face. See the
        // wrapper `PutStats.resetEpoch` doc for the "0n = unset"
        // convention.
        resetEpoch: raw.resetEpoch ?? 0n,
        // Milestone 30-wit-observability — effective total cap
        // on the source-face `push_drops_by_subscriber` LRU
        // container. `??` defaulting for pre-M30 raw runtimes
        // whose transpiled shape lacks `dropsBySubscriberCap`.
        dropsBySubscriberCap: raw.dropsBySubscriberCap ?? 0n,
    };
}

/** @internal — see `Session.resetPutStats`. */
export async function resetPutStatsImpl(sess: Session): Promise<void> {
    const st = getState(sess);
    if (typeof sess.raw.resetPutStats !== 'function') {
        if (!st.warnedNoResetPutStats) {
            st.warnedNoResetPutStats = true;
            // eslint-disable-next-line no-console
            console.warn(
                '[zenoh-wasm] Session.resetPutStats: raw runtime is pre-M20-upstream; ' +
                'no-op. Re-run regen-runtime.sh to enable.',
            );
        }
        return;
    }
    // resetPutStats is sync at the raw layer — the guest just
    // clears its atomics + drains the per-subscriber DashMap.
    // Await for future-proofing so a WIT extension that promotes
    // it to async doesn't break callers.
    await Promise.resolve(sess.raw.resetPutStats());
}

/** @internal — see `Session.resetPutStatsAtEpoch`. */
export async function resetPutStatsAtEpochImpl(
    sess: Session,
    epoch: bigint | number,
): Promise<void> {
    const st = getState(sess);
    if (typeof sess.raw.resetPutStatsAtEpoch !== 'function') {
        if (!st.warnedNoResetPutStatsAtEpoch) {
            st.warnedNoResetPutStatsAtEpoch = true;
            // eslint-disable-next-line no-console
            console.warn(
                '[zenoh-wasm] Session.resetPutStatsAtEpoch: raw runtime is pre-M23; ' +
                'no-op. Re-run regen-runtime.sh to enable.',
            );
        }
        return;
    }
    // Coerce number → bigint at the boundary. Values above
    // Number.MAX_SAFE_INTEGER lose precision here but are
    // stamped as-is; the guest doesn't validate the epoch.
    const epochBig = typeof epoch === 'bigint'
        ? epoch
        : BigInt(Math.trunc(epoch));
    await Promise.resolve(sess.raw.resetPutStatsAtEpoch(epochBig));
}

/** @internal — see `Session.updateConfig`. */
export async function updateConfigImpl(
    sess: Session,
    update: SessionConfigUpdate,
): Promise<void> {
    const st = getState(sess);
    if (typeof sess.raw.updateConfig !== 'function') {
        if (!st.warnedNoUpdateConfig) {
            st.warnedNoUpdateConfig = true;
            // eslint-disable-next-line no-console
            console.warn(
                '[zenoh-wasm] Session.updateConfig: raw runtime is pre-M29; ' +
                'no-op. Re-run regen-runtime.sh to enable.',
            );
        }
        return;
    }
    guardOpenState(st.state);
    const wire = serializeConfigUpdate(update);
    // Empty payload → skip the WIT crossing entirely. `{}` on the
    // guest side is a no-op that returns Ok(()) already; the
    // short-circuit here saves the mutex acquire + the wasm hop.
    if (wire === '{}') {
        return;
    }
    const rawFn = sess.raw.updateConfig.bind(sess.raw);
    await sess.runGuarded(
        `session.updateConfig`,
        async () => wrapAsync(async () => await Promise.resolve(rawFn(wire))),
    );
}

/** @internal — see `Session.delete`. */
export async function deleteImpl(sess: Session, keyExpr: string): Promise<void> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.delete !== 'function') {
        throw new Error(
            'session.delete unavailable — the loaded wasm baseline predates M45. ' +
            'Rebuild the runtime via crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh.',
        );
    }
    return sess.runGuarded(`session.delete(${keyExpr})`, async () =>
        wrapAsync(async () => await sess.raw.delete!(keyExpr)),
    );
}
