// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. Reconnect state machine and pump
// helpers for `Session`. Extracted from the historical
// `session.ts` so the class shell stays under 1000 lines.

import type { Session } from './session.js';
import type { ReplayQueryableConfig, SubscriptionInternal } from './session-types.js';
import type { ReplyStream } from './reply-stream.js';
import type { WebSocketLike } from './host-impls/websocket-web.js';
import { getState } from './session-internal.js';
import { openRawSession } from './session-open.js';
import { raceWithTimeout, TIMEOUT_SENTINEL } from './session-helpers.js';

const DEFAULT_BACKOFF_MS = 1000;
const DEFAULT_MAX_BACKOFF_MS = 30000;

/**
 * @internal — start the Milestone 14 Application-scheduler pump.
 *
 * `raw.pump(200)` enters `Runtime::block_on(&Application,
 * sleep(200ms))` inside the guest, giving upstream Zenoh's
 * per-link write_loop / read_loop tasks and the KeepAlive
 * tracker background sleep continuous scheduler time. Without
 * this the router closes the transport at t≈10s (lease expiry)
 * and cross-session pub/sub delivers only 1 sample.
 *
 * Milestone 18: routed through `runGuarded` with `'system'`
 * priority so pump ticks reliably slot in ahead of queued
 * consumer calls (put/subscribe/get/nextSample). Pre-M18 used
 * `tryRunExclusive` (skip-if-held) which starved at 100Hz+
 * consumer rates because the mutex was permanently contested.
 * Bounded fairness (see `async-mutex.ts::FAIRNESS_QUOTA`) prevents
 * the pump from permanently blocking a normal-priority caller.
 *
 * A pump tick that lands while the mutex is idle runs
 * immediately; a tick that lands while a real WIT call is in
 * flight queues at the head of the waiter list (system priority)
 * — subsequent normal-priority calls issued during the pump wait
 * are held behind the pump slot.
 *
 * Timing: 200ms park + 500ms interval → 2.5 pumps/sec when
 * uncontested, 300ms gap between parks. The KeepAlive window
 * is 2500ms (upstream's `lease / keep_alive_config = 10000 /
 * 4`), so we get ~5 pumps per KeepAlive window with headroom.
 *
 * Feature-detect: if `raw.pump` is undefined (pre-M14
 * transpiled artifact), don't start the loop. The wrapper
 * silently falls back to pre-M14 behaviour.
 */
export function startPumpImpl(sess: Session): void {
    const st = getState(sess);
    if (typeof sess.raw.pump !== 'function') {
        // Pre-M14 raw session (regen-runtime.sh not yet re-run
        // with the M14 WIT). No pump — cross-session pub/sub
        // reverts to M12/M13's 1/25 sample-delivery ceiling.
        return;
    }
    // M15 (2026-07-31): reduced PARK_MS 200 → 1 to bound pump-call
    // duration when the wake+yield loop is engaged. Rationale: with
    // wake injection at host-impl/websocket.js firing every 800 ms
    // and PortableLink::read absorbing would-block with a
    // tokio::task::yield_now retry, each pump.yield_now() iteration
    // ends up waiting for a full wake window because the scheduler
    // round-robins pump and the read_loop task; a 200-iter pump
    // took ~160 s under M15 conditions (empirical: pub-side put #1
    // stalled 121 s in a first-pass smoke test). PARK_MS=1 caps
    // one pump call at one wake cycle (~800 ms), which is small
    // enough for putters to slot in. INTERVAL_MS unchanged; wake
    // provides the fine-grained scheduling now, so pump only needs
    // to periodically re-enter block_on rather than drive the
    // wheel itself.
    const PARK_MS = 1;
    const INTERVAL_MS = 500;
    st.pumpInterval = setInterval(() => {
        if (st.state === 'closed' || st.state === 'failed') {
            stopPumpImpl(sess);
            return;
        }
        // M18: system priority — pump acquires jump ahead of
        // queued normal-priority consumer calls at hand-off time,
        // ensuring reliable scheduler time even under a 100Hz+
        // batch poll workload. Bounded fairness (FAIRNESS_QUOTA in
        // async-mutex.ts) prevents the pump from starving normal
        // waiters.
        //
        // pumpInFlight guard: pump duration under the M15 wake
        // window is ~800ms empirical, exceeds the 500ms interval.
        // Without this guard, every tick would queue a fresh
        // pump acquire on top of a still-running one, saturating
        // the system-priority queue and normal waiters would only
        // run when the fairness quota bled. Skip ticks that would
        // stack up; the currently-running pump still gives the
        // scheduler its full quota.
        if (st.pumpInFlight) {
            return;
        }
        st.pumpInFlight = true;
        void sess.runGuarded(
            'session.pump',
            async () => {
                try {
                    await sess.raw.pump!(PARK_MS);
                } catch (_e) {
                    // Session closed between the state check
                    // above and the pump reaching wasm, or the
                    // guest surfaced an already-closed error.
                    // Silently absorb — the interval will
                    // self-drain on next tick when state=='closed'.
                }
            },
            'system',
        )
            .catch(() => {
                // runGuarded rethrows fn errors; swallow so a pump
                // failure doesn't produce unhandled rejections in
                // Node.
            })
            .finally(() => {
                st.pumpInFlight = false;
            });
    }, INTERVAL_MS);
}

/**
 * @internal — clear the pump interval. Idempotent. Called from
 * `close` / `closeAsync` and from the pump callback when the
 * state has transitioned to closed/failed under us.
 */
export function stopPumpImpl(sess: Session): void {
    const st = getState(sess);
    if (st.pumpInterval !== null) {
        clearInterval(st.pumpInterval);
        st.pumpInterval = null;
    }
}

/**
 * @internal — Milestone 18 — drain a replay-on-reconnect flow.
 * Issues `session.get(cfg.key + '?<cursorField>=<cursor>')`,
 * walks replies through `cfg.onReplay`, updates the internal
 * cursor from the handler's return value, and fires each
 * registered `onReplayComplete` handler on completion.
 *
 * The drain runs until:
 *   * The reply stream reports `undefined` (peer's queryable
 *     finished emitting).
 *   * A single `nextReply` call exceeds `cfg.timeoutMs` (default
 *     5000ms). This is a per-reply timeout, not a total budget —
 *     a peer that trickles replies every few seconds still
 *     completes.
 *
 * Errors from `get` propagate; errors inside `onReplay` are
 * caught and logged (never let a consumer bug break the drain).
 */
export async function drainReplayImpl(
    sess: Session,
    cfg: ReplayQueryableConfig,
    attempt: number,
): Promise<{ count: number; cursor: string }> {
    const st = getState(sess);
    const cursorField = cfg.cursorFieldName ?? 'seq';
    const timeoutMs = cfg.timeoutMs && cfg.timeoutMs > 0 ? cfg.timeoutMs : 5000;
    // URL-style suffix; keeps the wire shape simple and
    // easy to parse on the peer side. The peer's queryable
    // gets a query with `parameters()` returning
    // `<cursorField>=<cursor>` — the value can be any string.
    const querySelector = `${cfg.key}?${cursorField}=${encodeURIComponent(st.replayCursor)}`;
    let count = 0;
    let replies: ReplyStream | null = null;
    try {
        replies = await sess.get(querySelector, undefined, {
            consolidation: 'none',
        });
        // Deadline-based drain. `nextReply()` returns undefined
        // for an empty poll (stream open, no reply buffered) —
        // that is DIFFERENT from a "stream drained" signal (which
        // upstream Zenoh's ReplyStream doesn't emit cleanly on
        // wasm; the stream stays open until close()). So we
        // treat undefined as "wait, try again" and exit only on
        // the overall deadline OR when the drain has been quiet
        // long enough (no new replies for `quietMs`).
        //
        // The two thresholds:
        //   * overall `deadline`: hard cap on total drain time.
        //   * `quietMs`: after ONE non-empty reply has arrived,
        //     shorter timeout for the next; this lets the drain
        //     wrap up promptly once the peer stops emitting.
        const deadline = Date.now() + timeoutMs;
        const quietMs = Math.min(1500, Math.floor(timeoutMs / 2));
        let lastReplyAt = Date.now();
        for (;;) {
            const now = Date.now();
            if (now >= deadline) break;
            if (count > 0 && (now - lastReplyAt) >= quietMs) break;
            const waitBudget = Math.min(deadline - now, 500);
            const reply = await raceWithTimeout(
                replies.nextReply(),
                waitBudget,
            );
            if (reply === TIMEOUT_SENTINEL) {
                // Poll cycle exhausted. Loop; the outer deadline
                // + quietMs check will exit if we've been idle
                // long enough.
                continue;
            }
            if (!reply) {
                // Empty poll on the reply stream — brief sleep
                // then try again. Same shape as ReplyStream's
                // async iterator uses.
                await new Promise((r) => setTimeout(r, 25));
                continue;
            }
            count++;
            lastReplyAt = Date.now();
            if (cfg.onReplay) {
                try {
                    const next = await cfg.onReplay(reply);
                    if (typeof next === 'string' && next.length > 0) {
                        st.replayCursor = next;
                    }
                } catch (e) {
                    // eslint-disable-next-line no-console
                    console.warn(
                        `[zenoh-wasm] replay onReplay handler threw: ${(e as Error).message ?? e}`,
                    );
                }
            }
        }
    } finally {
        if (replies) {
            try { await replies.close(); } catch { /* ignore */ }
        }
    }
    const result = { count, cursor: st.replayCursor };
    st.replayHandlers.forEach((h) => {
        try { h({ attempt, count: result.count, cursor: result.cursor }); } catch { /* ignore */ }
    });
    return result;
}

/**
 * @internal — hook a `close` listener on each currently-open
 * WebSocket so the state machine can transition OPEN -> DISCONNECTED
 * when the transport drops.
 */
export function hookDisconnectImpl(
    sess: Session,
    sockets: Array<{ url: string; ws: WebSocketLike }>,
): void {
    for (const { url, ws } of sockets) {
        const onClose = (ev: unknown) => {
            const reason = (ev && typeof ev === 'object' && 'reason' in ev)
                ? String((ev as { reason?: unknown }).reason ?? 'ws-close')
                : 'ws-close';
            handleDisconnectImpl(sess, url, reason);
        };
        // Once-only: the wrapper opens a fresh WebSocket per reconnect,
        // so we don't need to unregister this handler explicitly.
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        (ws as any).addEventListener?.('close', onClose, { once: true });
    }
}

/**
 * @internal — invoked by the ws close listener OR by tests via
 * `_triggerReconnect()`. Transitions the state machine and
 * launches the reconnect loop if not already in flight.
 */
export function handleDisconnectImpl(sess: Session, url: string, reason: string): void {
    const st = getState(sess);
    if (st.state === 'closed' || st.state === 'failed') return;
    if (st.state === 'reconnecting') return; // already handling
    st.state = 'disconnected';
    st.disconnectHandlers.forEach((h) => {
        try { h({ attempt: 0, reason: `${url}: ${reason}` }); } catch { /* ignore */ }
    });
    if (st.reconnectInFlight === null) {
        st.reconnectInFlight = reconnectLoopImpl(sess).finally(() => {
            st.reconnectInFlight = null;
        });
    }
}

async function reconnectLoopImpl(sess: Session): Promise<void> {
    const st = getState(sess);
    const cfg = st.snapshot.options.reconnect;
    if (!cfg?.enabled) {
        st.state = 'failed';
        return;
    }
    const maxRetries = cfg.maxRetries ?? Infinity;
    let delay = cfg.backoffMs ?? DEFAULT_BACKOFF_MS;
    const maxDelay = cfg.maxBackoffMs ?? DEFAULT_MAX_BACKOFF_MS;

    for (let attempt = 1; attempt <= maxRetries; attempt++) {
        if (st.state === 'closed') return;
        st.state = 'reconnecting';
        await new Promise((r) => setTimeout(r, delay));
        // M18: stop the pump BEFORE opening the new raw session.
        // openRawSession runs outside the per-session mutex (it
        // has no `sess.raw` to guard yet), so a still-running
        // pump can call `raw.pump()` on the OLD raw session
        // concurrently with `raw.open()` for the new one — two
        // guest calls on the same wasm instance's tokio runtime
        // triggers upstream's "Cannot start a runtime from
        // within a runtime" panic. Stopping the pump first
        // serializes them cleanly. Pre-M18 this race also
        // existed but was rarely hit because tryRunExclusive
        // often skipped the tick.
        stopPumpImpl(sess);
        try {
            const { raw, sockets } = await openRawSession(st.snapshot.config, st.snapshot.options);
            // Swap the raw session; re-declare subscriptions.
            sess.raw = raw;
            // M14 — start the fresh pump against the new raw
            // session. It's an interval-driven loop; safe to
            // (re)start here because stopPump above cleared any
            // prior handle.
            startPumpImpl(sess);
            const keyExprs: string[] = [];
            for (const sub of st.subscriptions) {
                const internal = sub as unknown as SubscriptionInternal;
                const keyExpr = internal.__keyExpr;
                if (!keyExpr) continue;
                try {
                    const rawSub = await sess.runGuarded(
                        `session.subscribe(${keyExpr}) [reconnect]`,
                        async () => await sess.raw.subscribe(keyExpr),
                    );
                    internal.__replaceRaw?.(rawSub);
                    keyExprs.push(keyExpr);
                } catch (_e2) {
                    // If a re-subscribe fails, the sub stays
                    // marked broken; consumer sees errors on
                    // next iterator poll.
                    internal.markClosed?.();
                }
            }
            st.state = 'open';
            hookDisconnectImpl(sess, sockets);
            st.reconnectHandlers.forEach((h) => {
                try { h({ attempt, keyExprs }); } catch { /* ignore */ }
            });
            // M18: fire replay-on-reconnect if configured.
            // Deliberately AFTER `state = 'open'` so the replay
            // itself can use `get` without hitting `guardOpen`.
            // Runs synchronously with reconnect completion so the
            // consumer sees "replay done" before other work
            // resumes; a consumer that wants replay in the
            // background can wire onReplay to enqueue work
            // instead of blocking on it.
            const replayCfg = st.snapshot.options.reconnect?.replayQueryable;
            if (replayCfg) {
                try {
                    await drainReplayImpl(sess, replayCfg, attempt);
                } catch (e) {
                    // eslint-disable-next-line no-console
                    console.warn(
                        `[zenoh-wasm] replay-on-reconnect failed: ${(e as Error).message ?? e}`,
                    );
                }
            }
            return;
        } catch (_e) {
            // Backoff before next attempt.
            delay = Math.min(delay * 2, maxDelay);
            if (attempt >= maxRetries) {
                st.state = 'failed';
                return;
            }
            st.state = 'disconnected';
        }
    }
    st.state = 'failed';
}
