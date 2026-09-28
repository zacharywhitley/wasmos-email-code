// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Session — top-level entry point wrapping the raw jco session
// namespace with an ergonomic surface (JS-native config, string /
// Uint8Array payloads, ZenohSessionError, AsyncIterable subscriptions).
//
// Milestone 74 — session-split. This file is the CLASS SHELL only.
// Per-concern method impls live in `session-{open,put,declare,
// liveliness,get,info,close,reconnect,guard}.ts`; per-class helpers
// live in `session-helpers.ts`; internal FSM state lives in
// `session-internal.ts` (WeakMap-backed so it stays out of the public
// .d.ts). Public types re-exported from `session-types.ts`. See
// `docs/milestone-74-session-split.md` for the retro.

import type { RawSession, RawPriority, RawReliability, RawLocality, RawQueryTarget } from './raw.js';
import type { SessionConfig, SessionConfigUpdate, RawConfig, QueryConsolidation } from './config.js';
import { AsyncMutex, type MutexPriority } from './async-mutex.js';
import { ZenohSessionError } from './errors.js';
import { Subscription, type SubscriptionOptions } from './subscription.js';
import { Publisher } from './publisher.js';
import { LivelinessToken } from './liveliness.js';
import { Querier } from './querier.js';
import { Queryable, type QueryableOptions } from './queryable.js';
import { ReplyStream, type ReplyStreamOptions } from './reply-stream.js';

import type {
    ConcurrencyCollisionHandler,
    CongestionControl,
    DisconnectHandler,
    OpenOptions,
    PutBackoffOptions,
    PutStats,
    ReconnectHandler,
    ReplayHandler,
    SessionInfo,
    SessionGate,
    SessionState,
    Timestamp,
} from './session-types.js';

import { installState, getState } from './session-internal.js';
import { openRawSession } from './session-open.js';
import {
    decidePumpDefault,
    normalizeStrictConcurrency,
} from './session-helpers.js';
import {
    deleteImpl,
    putBackoffImpl,
    putImpl,
    putStatsImpl,
    putWithAckBackoffImpl,
    putWithAckImpl,
    putWithOptionsImpl,
    resetPutStatsAtEpochImpl,
    resetPutStatsImpl,
    updateConfigImpl,
} from './session-put.js';
import {
    declareKeyexprImpl,
    declarePublisherImpl,
    declareQuerierImpl,
    declareQueryableImpl,
    subscribeImpl,
} from './session-declare.js';
import {
    livelinessDeclareSubscriberImpl,
    livelinessDeclareTokenImpl,
    livelinessGetImpl,
} from './session-liveliness.js';
import { getImpl, getWithOptionsImpl } from './session-get.js';
import {
    getConfigImpl,
    infoImpl,
    newTimestampImpl,
    zidImpl,
} from './session-info.js';
import {
    closeAsyncImpl,
    closeImpl,
    closeWithAckImpl,
} from './session-close.js';
import {
    drainReplayImpl,
    handleDisconnectImpl,
    hookDisconnectImpl,
    startPumpImpl,
} from './session-reconnect.js';
import { runGuardedImpl } from './session-guard.js';

// Public type re-exports so `import { Session, OpenOptions, ... } from
// '@tegmentum/zenoh-wasm'` stays byte-identical to pre-M74 shape.
export type {
    ConcurrencyCollisionHandler,
    ConcurrencyCollisionInfo,
    CongestionControl,
    DisconnectHandler,
    OpenOptions,
    PutBackoffOptions,
    PutStats,
    ReconnectConfig,
    ReconnectHandler,
    ReplayHandler,
    ReplayQueryableConfig,
    SessionGate,
    SessionInfo,
    Timestamp,
    WebSocketBindingChoice,
} from './session-types.js';

/**
 * A live Zenoh session. Create via `Session.open(config)`; publish
 * with `put`; subscribe with `subscribe`; tear down with `close`.
 * All methods are async — the underlying wasm is JSPI-suspending.
 *
 * @example
 * ```ts
 * import { Session } from '@tegmentum/zenoh-wasm';
 *
 * const sess = await Session.open({
 *     mode: 'client',
 *     connect: { endpoints: ['ext/ws://127.0.0.1:7447'] },
 * });
 *
 * const sub = await sess.subscribe('demo/**');
 * await sess.put('demo/hello', 'world');
 *
 * for await (const sample of sub) {
 *     console.log(sample.keyExpr, new TextDecoder().decode(sample.payload));
 *     break;
 * }
 *
 * await sub.close();
 * await sess.close();
 * ```
 */
export class Session implements SessionGate {
    /** @internal — kept for advanced consumers that need to reach the raw shape. */
    raw: RawSession;

    /** @internal — construct via `Session.open`. */
    private constructor(raw: RawSession, snapshot: { config: SessionConfig | RawConfig; options: OpenOptions }) {
        this.raw = raw;
        // M74 — internal state is stashed in a module-scoped WeakMap
        // so it stays out of the public .d.ts. See
        // `session-internal.ts` for the state carrier.
        installState(this, {
            state: 'open',
            snapshot,
            subscriptions: new Set(),
            disconnectHandlers: [],
            reconnectHandlers: [],
            replayHandlers: [],
            replayCursor: snapshot.options.reconnect?.replayQueryable?.initialCursor ?? '0',
            reconnectInFlight: null,
            wasmMutex: new AsyncMutex(),
            debugConcurrency: snapshot.options.debugConcurrency === true,
            collisionHandler: snapshot.options.onConcurrencyCollision ?? null,
            // M19 — normalize strictConcurrency to the internal 3-state
            // enum. Boolean values map to the pre-M19 shape:
            //   * true  → 'all' (existing behaviour: every contested acquire
            //     throws, including pump-vs-consumer collisions).
            //   * false → 'off'.
            // String values map through 1:1.
            strictConcurrencyMode: normalizeStrictConcurrency(snapshot.options.strictConcurrency),
            adaptiveBackoffMaxMs: snapshot.options.adaptiveBackoffMaxMs,
            pumpInterval: null,
            pumpInFlight: false,
            warnedNoPutStats: false,
            warnedNoResetPutStats: false,
            warnedNoResetPutStatsAtEpoch: false,
            warnedNoUpdateConfig: false,
            warnedNoPutWithOptions: false,
        });
    }

    /**
     * Open a new Zenoh session.
     *
     * The `config` argument is either a `SessionConfig` object
     * (typical) or `{ configJson5: '...' }` (escape hatch for
     * hand-crafted JSON5 with comments etc.).
     *
     * For each `ext/<url>` endpoint in `connect.endpoints`, this
     * function opens a WebSocket to `<url>`, awaits its `open`
     * event, and registers it with the vendored host-impl so the
     * guest's `link-network::connect(url)` call returns it. If any
     * endpoint fails to open within the timeout, the whole `open`
     * fails.
     *
     * @throws ZenohSessionError with `.tag === 'connect-failed'` on
     * transport failures, `.tag === 'config-parse'` on config
     * errors, `.tag === 'other'` on anything else.
     */
    static async open(
        config: SessionConfig | RawConfig,
        options: OpenOptions = {},
    ): Promise<Session> {
        const { raw, sockets } = await openRawSession(config, options);
        const session = new Session(raw, { config, options });
        // If reconnect is enabled, hook the WebSocket close events on
        // the underlying preconnected sockets so we can transition
        // OPEN -> DISCONNECTED without the consumer polling. One hook
        // per registered WebSocket (one per ext/ endpoint).
        if (options.reconnect?.enabled) {
            hookDisconnectImpl(session, sockets);
        }
        // M14: start the persistent Application-scheduler pump if the
        // caller / mode heuristic wants it. M16-c auto-enabled it for
        // client and peer; M26 extends the default to router mode.
        // See docs/milestone-14-net-zruntime-pump.md,
        // docs/milestone-16c-wake-polish.md §"Auto-enable pump" and
        // docs/milestone-26-wasm-router.md §"pump-default flip" for
        // the full rationale (moved out of the class shell in M74).
        if (decidePumpDefault(config, options)) {
            startPumpImpl(session);
        }
        return session;
    }

    /**
     * Publish `payload` on `keyExpr`. Strings are UTF-8 encoded via
     * TextEncoder. Returns once the message enters the local send
     * queue; does NOT wait for peer acknowledgement (matches upstream
     * Zenoh's `session.put(...).await` semantics).
     *
     * Reconnect (M8): when reconnect is enabled and the session is
     * in `DISCONNECTED` / `RECONNECTING` state, `put` throws
     * `ZenohSessionError('other', 'disconnected: <reason>')` — the
     * consumer decides whether to retry. Rationale: buffering
     * would ossify a policy (max buffer size, order guarantee,
     * duplicate handling) before we have real-consumer evidence.
     */
    put(keyExpr: string, payload: Uint8Array | string): Promise<void> {
        return putImpl(this, keyExpr, payload);
    }

    /**
     * Milestone 30-wit-observability — companion to `put` with a
     * per-call `congestionControl` override. Enables a probe to
     * force the transport-layer `BlockFirst` `wait_before_drop`
     * path (which charges `putStats().dropsByReason.timeout` on
     * expiry, patch 0046 / M29-widen-schedule).
     *
     * Passing `options.congestionControl = undefined` (or omitting
     * `options` entirely) is equivalent to `put(keyExpr, payload)`
     * — upstream applies its own default
     * (`CongestionControl::Drop` for Push). Callers who want the
     * default should prefer `put` (one fewer WIT parameter, no
     * option-variant marshalling cost).
     *
     * Fallback: pre-M30 raw runtimes don't expose
     * `putWithOptions` on the WIT surface. The wrapper feature-
     * detects and falls back to a warn-once no-op that still
     * dispatches through the plain `put`, dropping the
     * congestion-control override. Consumers writing forward-
     * compatible code can call this in a loop without a runtime
     * exception on older artifacts.
     *
     * @example
     * ```ts
     * // Force the BlockFirst timeout path (probes only — most
     * // consumers should stick with the default `put`).
     * await sess.putWithOptions('demo/hi', 'msg', {
     *     congestionControl: { blockFirst: 100 },
     * });
     * const stats = await sess.putStats();
     * if (stats.dropsByReason.timeout > 0n) {
     *     console.log(`observed ${stats.dropsByReason.timeout} timeout drops`);
     * }
     * ```
     */
    putWithOptions(
        keyExpr: string,
        payload: Uint8Array | string,
        options?: {
            congestionControl?: CongestionControl;
            /** Milestone 46 — attach opaque user bytes to this put. */
            attachment?: Uint8Array;
            /** Milestone 47 — QoS priority for this put. */
            priority?: RawPriority;
            /** Milestone 47 — reliability class for this put. */
            reliability?: RawReliability;
            /** Milestone 47 — express flag (bypass batcher). */
            express?: boolean;
            /** Milestone 47 — encoding mime-ish string. */
            encoding?: string;
        },
    ): Promise<void> {
        return putWithOptionsImpl(this, keyExpr, payload, options);
    }

    /**
     * Milestone 18 — `put` wrapped in a wrapper-side backoff loop.
     * Retries on ABI-level errors and on the (structurally-unlikely)
     * case where `totalPuts` failed to advance. Backoff is
     * exponential with jitter: `initialBackoffMs` (default 100) doubles
     * per attempt up to `maxBackoffMs` (default 5000), with ±25%
     * uniform jitter.
     *
     * What this DOES NOT do (see M17-bc doc §"What upstream Zenoh
     * 1.9.0 exposes"): detect router-side congestion drops. Upstream
     * Zenoh's `Session::put` returns `Ok(())` before the transport
     * pipeline sees the message; there is no `bool sent` back-signal
     * exposed through `Primitives::send_push_consume`. The wrapper's
     * `putErrors` counter increments only on ABI-level failures.
     *
     * Useful for:
     *   * Publishers that want to survive a brief router hiccup
     *     without the consumer having to write the retry loop.
     *   * Reconnecting sessions where `put` may transiently throw
     *     `disconnected` — the backoff smooths those over.
     *
     * NOT useful for:
     *   * Rate-limiting against router-side congestion (need real
     *     drop signal, which upstream doesn't provide).
     *   * Guaranteed delivery (upstream Zenoh is best-effort;
     *     `putBackoff` retries transport failures, not lost frames).
     *
     * @throws ZenohSessionError of the LAST attempt's tag when all
     * attempts fail. The `.raw` field carries the last raw error for
     * diagnostics.
     *
     * @example
     * ```ts
     * await sess.putBackoff('demo/hi', 'msg', {
     *     maxAttempts: 5,
     *     initialBackoffMs: 100,
     *     maxBackoffMs: 5000,
     * });
     * ```
     */
    putBackoff(
        keyExpr: string,
        payload: Uint8Array | string,
        options: PutBackoffOptions = {},
    ): Promise<void> {
        return putBackoffImpl(this, keyExpr, payload, options);
    }

    /**
     * Milestone 18 — application-layer put-with-ack. Publishes a
     * sample AND then issues a `get` against a caller-specified peer
     * key to confirm SOME cooperating peer with a matching queryable
     * observed the put. Resolves on the first `ok` reply within
     * `timeoutMs`; throws `ZenohSessionError('put-ack-timeout', ...)`
     * on timeout.
     *
     * **Requires a cooperating peer.** The peer must have declared a
     * queryable on `peerKey` that emits at least one `ok` reply.
     * Suggested convention: `sys/put-ack/<publisher-zid>` — the peer's
     * queryable includes the received sample's sequence number in
     * its reply payload so the publisher can correlate.
     *
     * Not a wrapper for upstream Zenoh's actual publish-ack (which
     * does not exist — see M16-a friction #4 and M17-bc
     * §"What upstream Zenoh 1.9.0 exposes"). This is an app-layer
     * confirmation protocol modeled on `closeWithAck`.
     *
     * The put and the get are separate, concurrent operations from
     * the router's perspective: the ack does NOT prove the SPECIFIC
     * put was delivered — only that a peer is alive and answering
     * queries. If a stronger guarantee matters, the caller should
     * include a correlation ID in the payload and have the peer
     * echo it back in the reply.
     *
     * Latency floor: one put + one query round-trip (~ 2× network
     * one-way).
     *
     * @throws ZenohSessionError with `.tag === 'put-ack-timeout'` if
     * no reply within `timeoutMs`. Other errors propagate with their
     * original tag.
     *
     * @example
     * ```ts
     * // Publisher side:
     * await sess.putWithAck('demo/hi', 'msg', {
     *     peerKey: 'sys/put-ack/subscriber-1',
     *     timeoutMs: 5000,
     * });
     *
     * // Cooperating subscriber declares:
     * const q = await sess.declareQueryable('sys/put-ack/subscriber-1');
     * for await (const query of q) {
     *     await query.reply('sys/put-ack/subscriber-1', 'ack', 'text/plain');
     *     query.finish();
     * }
     * ```
     */
    putWithAck(
        keyExpr: string,
        payload: Uint8Array | string,
        options: {
            /** Peer's agreed key expression (typically `sys/put-ack/<peer-zid>`). */
            peerKey: string;
            /**
             * Time budget for the ack round-trip, in ms. Default
             * 5000. `0` is treated as the default (no wait-forever
             * mode — a hung peer would leak). Applied AFTER `put`
             * returns; the put itself doesn't have a timeout beyond
             * what upstream Zenoh provides internally.
             */
            timeoutMs?: number;
        },
    ): Promise<{ ackObserved: boolean }> {
        return putWithAckImpl(this, keyExpr, payload, options);
    }

    /**
     * Milestone 19 — `putWithAck` composed with an exponential-backoff
     * retry loop. Each attempt runs the full put + query round-trip;
     * if the ack does not arrive within `ackTimeoutMs`, the wrapper
     * sleeps `currentBackoffMs` (with ±25% jitter) and retries the
     * whole flow. After `maxAttempts` exhausted retries the wrapper
     * throws `ZenohSessionError('put-ack-timeout-final', ...)`.
     *
     * This is a straightforward composition of the M18-wrapper primitives
     * `putWithAck` and `putBackoff` — kept as its own method because
     * the composition is common enough that consumers should not have to
     * hand-write the retry loop (the M18 doc flagged this friction as
     * the #2 M19 followup).
     *
     * Errors from `put` other than `put-ack-timeout` propagate on the
     * FIRST attempt (a config-parse / invalid-key-expr won't get better
     * by retrying). Errors from `get` under the peer's queryable
     * (transport-level) are also treated as retryable.
     *
     * @throws ZenohSessionError with `.tag === 'put-ack-timeout-final'`
     * when all attempts exhaust the timeout budget. The final `.raw`
     * field carries the last inner error.
     *
     * @example
     * ```ts
     * await sess.putWithAckBackoff('demo/hi', 'msg', {
     *     peerKey: 'sys/put-ack/subscriber-1',
     *     ackTimeoutMs: 5000,
     *     maxAttempts: 3,
     *     initialBackoffMs: 100,
     *     maxBackoffMs: 5000,
     * });
     * ```
     */
    putWithAckBackoff(
        keyExpr: string,
        payload: Uint8Array | string,
        options: {
            /** Peer's agreed key expression (typically `sys/put-ack/<peer-zid>`). */
            peerKey: string;
            /** Per-attempt ack timeout (ms). Default 5000. */
            ackTimeoutMs?: number;
            /** Maximum total attempts. Default 3. */
            maxAttempts?: number;
            /**
             * Milestone 21 — total wall-clock budget across ALL
             * attempts, in ms. When set (positive), the loop exits
             * with `put-ack-timeout-final` the moment the accumulated
             * wall-clock exceeds this budget — takes precedence over
             * `maxAttempts`. Useful for a "give up after 10 s
             * regardless of how many retries fit" policy.
             *
             * The check happens BEFORE launching the next attempt
             * and BEFORE the inter-attempt backoff sleep — the
             * in-flight attempt is allowed to complete (bounded by
             * `ackTimeoutMs`) but no new attempt starts once the
             * budget is exceeded.
             *
             * Undefined / `0` / negative → no wall-clock budget;
             * attempts are bounded only by `maxAttempts`.
             */
            totalTimeoutMs?: number;
            /** Initial backoff delay between retries (ms). Default 100. */
            initialBackoffMs?: number;
            /** Maximum backoff delay (ms). Default 5000. */
            maxBackoffMs?: number;
            /**
             * Optional per-attempt hook. Not awaited; errors swallowed.
             * `lastError` is undefined on attempt 1.
             */
            onAttempt?: (info: { attempt: number; backoffMs: number; lastError?: unknown }) => void;
        },
    ): Promise<{ ackObserved: boolean; attempts: number }> {
        return putWithAckBackoffImpl(this, keyExpr, payload, options);
    }

    /**
     * Milestone 17-bc — read the current publisher-side stats
     * snapshot for this session. Cheap: three atomic reads on the
     * guest, no mutex, no async work — but the wrapper still
     * `awaits` internally so a future WIT extension that adds
     * upstream-side queue-depth reads could promote to async
     * without breaking callers.
     *
     * When the raw session does NOT expose `putStats` (pre-M17-bc
     * transpiled artifact), returns a zeroed snapshot with a
     * warning-once. This lets consumers write forward-compatible
     * code that polls `putStats()` in a loop without a runtime
     * exception.
     *
     * Not routed through the per-session mutex — the counters are
     * atomic on the guest side; taking the mutex would artificially
     * serialize the poll behind any in-flight `put`, which is
     * exactly the state a caller polling `putStats` wants to
     * observe.
     *
     * @example
     * ```ts
     * const before = await sess.putStats();
     * // ... fire N puts
     * const after = await sess.putStats();
     * const delta = after.totalPuts - before.totalPuts;
     * const errRate = Number(after.putErrors - before.putErrors) / Number(delta);
     * console.log(`errRate=${errRate.toFixed(3)} over ${delta} puts`);
     * ```
     */
    putStats(): Promise<PutStats> {
        return putStatsImpl(this);
    }

    /**
     * Milestone 20-upstream / Milestone 21 wrapper — zero the
     * guest-side drop counters (`dropped`, `subscriberDrops`, every
     * slot of `dropsByReason`, and every entry of `dropsBySubscriber`).
     *
     * See the historical `session.ts` (pre-M74) for the full docblock
     * covering race semantics, recommended usage, and the
     * relationship with `resetPutStatsAtEpoch`. Behaviour is unchanged
     * — this method delegates to the free `resetPutStatsImpl` helper
     * in `session-put.ts`.
     *
     * @example
     * ```ts
     * // Application-epoch reset pattern:
     * const before = await sess.putStats();
     * await runWorkloadPhase();
     * const after = await sess.putStats();
     * const dropsThisPhase = after.dropped - before.dropped;
     * await sess.resetPutStats();
     * // Next phase starts with dropped=0 (modulo the race window).
     * ```
     */
    resetPutStats(): Promise<void> {
        return resetPutStatsImpl(this);
    }

    /**
     * Milestone 23-epoch-reset — cursor-anchored variant of
     * `resetPutStats`. Performs the same counter clear (see the
     * `resetPutStats` doc for the exhaustive list of what
     * clears vs. what is preserved and the race semantics) AND
     * stamps `epoch` on the source face's monotonic reset-cursor
     * slot. Subsequent `putStats()` snapshots surface the stored
     * value back through `PutStats.resetEpoch`.
     *
     * @param epoch The application-supplied epoch. Passed as
     * `bigint` for cursor-safety (JS `number` is 53-bit safe);
     * a `number` argument is coerced via `BigInt(Math.trunc(...))`
     * for the common `Date.now()` case.
     *
     * @example
     * ```ts
     * // Wall-clock-anchored reset:
     * const epoch = Date.now();
     * await sess.resetPutStatsAtEpoch(epoch);
     * // ... run workload phase ...
     * const stats = await sess.putStats();
     * if (stats.resetEpoch !== BigInt(epoch)) {
     *     throw new Error('a concurrent consumer re-reset us');
     * }
     * console.log(`dropped=${stats.dropped} since epoch=${epoch}`);
     * ```
     */
    resetPutStatsAtEpoch(epoch: bigint | number): Promise<void> {
        return resetPutStatsAtEpochImpl(this, epoch);
    }

    /**
     * Milestone 29-wrapper-update-config — apply a runtime config
     * update to this session. See historical `session.ts` (pre-M74)
     * for the full docblock on supported prefixes, payload shape,
     * runtime routing, propagation timing, and the pre-M29 fallback.
     *
     * @example
     * ```ts
     * // Widen the per-subscriber drop LRU cap from the default
     * // 256 to 512 without tearing down the session.
     * await sess.updateConfig({
     *     observability: { dropsBySubscriberCap: 512 },
     * });
     * ```
     */
    updateConfig(update: SessionConfigUpdate): Promise<void> {
        return updateConfigImpl(this, update);
    }

    /**
     * Declare a subscription on `keyExpr` (a possibly-wildcarded
     * selector, e.g. `demo/**`). Returns a `Subscription` — see
     * `Subscription` for the async-iterable API.
     *
     * Reconnect (M8): the wrapper remembers the key-expression and
     * options for each subscription; on reconnect the subscription
     * is re-declared automatically and the async iterator keeps
     * yielding (samples during the gap are lost — Zenoh's own model
     * doesn't guarantee delivery through disconnects).
     */
    subscribe(
        keyExpr: string,
        opts?: SubscriptionOptions & {
            /** Milestone 56 — restrict to session-local / remote / any. */
            allowedOrigin?: RawLocality;
        },
    ): Promise<Subscription> {
        return subscribeImpl(this, keyExpr, opts);
    }

    /**
     * Declare a queryable on `keyExpr`. Returns a `Queryable` that
     * implements `AsyncIterable<Query>`; iterate to receive queries
     * matching the key expression and reply via `query.reply(...)`.
     *
     * Milestone 56 — optional `complete` (this queryable serves the
     * full key-set — participates in `AllComplete` routing) and
     * `allowedOrigin` (session-local / remote / any).
     */
    declareQueryable(
        keyExpr: string,
        opts?: QueryableOptions & {
            complete?: boolean;
            allowedOrigin?: RawLocality;
        },
    ): Promise<Queryable> {
        return declareQueryableImpl(this, keyExpr, opts);
    }

    /**
     * Milestone 60 — declare a querier on `keyExpr`. Publisher's
     * read-side analog: caches key + query defaults for cheaper
     * repeat gets on the same key.
     */
    declareQuerier(
        keyExpr: string,
        options?: {
            target?: RawQueryTarget;
            consolidation?: QueryConsolidation;
            timeoutMs?: bigint;
            congestionControl?: CongestionControl;
            priority?: RawPriority;
            express?: boolean;
            allowedDestination?: RawLocality;
        },
    ): Promise<Querier> {
        return declareQuerierImpl(this, keyExpr, options);
    }

    /**
     * Milestone 50 — declare a liveliness token on `keyExpr`. Token
     * lifetime signals this session's aliveness on the key; dropping
     * the returned token (or calling `undeclare()`) publishes a
     * Delete sample to liveliness subscribers.
     */
    livelinessDeclareToken(keyExpr: string): Promise<LivelinessToken> {
        return livelinessDeclareTokenImpl(this, keyExpr);
    }

    /**
     * Milestone 50 — declare a liveliness subscriber on `keyExpr`.
     * Returns a `Subscription` yielding `Sample` events; use
     * `sample.kind` (`'put'` = token alive, `'delete'` = token dead)
     * to distinguish.
     */
    livelinessDeclareSubscriber(keyExpr: string): Promise<Subscription> {
        return livelinessDeclareSubscriberImpl(this, keyExpr);
    }

    /**
     * Milestone 50 — query currently-alive liveliness tokens matching
     * `keyExpr`. Returns a `ReplyStream` where each reply's key-expr
     * identifies an alive token.
     */
    livelinessGet(keyExpr: string, timeoutMs?: bigint): Promise<ReplyStream> {
        return livelinessGetImpl(this, keyExpr, timeoutMs);
    }

    /**
     * Milestone 49 — extended `get` with full builder options: target,
     * timeout, attachment, priority, congestion-control, express,
     * encoding. Falls back to the plain `get` shape when the raw
     * baseline predates M49.
     *
     * @example
     * ```ts
     * const stream = await sess.getWithOptions('demo/**', undefined, {
     *     target: 'all',
     *     timeoutMs: 5000n,
     * });
     * ```
     */
    getWithOptions(
        selector: string,
        payload?: Uint8Array | string,
        options?: {
            consolidation?: QueryConsolidation;
            target?: RawQueryTarget;
            timeoutMs?: bigint;
            attachment?: Uint8Array;
            priority?: RawPriority;
            congestionControl?: CongestionControl;
            express?: boolean;
            encoding?: string;
            /** Milestone 57 — restrict queryable-set the query reaches. */
            allowedDestination?: RawLocality;
        } & ReplyStreamOptions,
    ): Promise<ReplyStream> {
        return getWithOptionsImpl(this, selector, payload, options);
    }

    /**
     * Milestone 59 — this session's own ZenohId (hex-encoded).
     * Cheaper than `info().zid` when only the id is needed.
     */
    zid(): Promise<string> {
        return zidImpl(this);
    }

    /**
     * Milestone 61 — read current session config as JSON. Empty
     * `key` returns the whole config; a dotted-path (e.g.
     * `"transport.link.tls"`) returns the subtree at that key.
     */
    getConfig(key = ''): Promise<string> {
        return getConfigImpl(this, key);
    }

    /**
     * Milestone 59 — declare a compiled key expression to pre-warm
     * the upstream KE cache. Returns the concrete key-expression
     * string upstream will use for subsequent operations.
     */
    declareKeyexpr(keyExpr: string): Promise<string> {
        return declareKeyexprImpl(this, keyExpr);
    }

    /**
     * Milestone 53 — mint a fresh HLC timestamp from this session's
     * Hybrid Logical Clock. Requires the runtime's `timestamping.enabled`
     * to be true; otherwise the returned timestamp reflects UNIX_EPOCH.
     */
    newTimestamp(): Promise<Timestamp> {
        return newTimestampImpl(this);
    }

    /**
     * Milestone 48 — snapshot this session's identity + connected
     * peers. Returns the session ZenohId (hex-encoded), the list of
     * connected routers, and the list of connected peers.
     *
     * @example
     * ```ts
     * const info = await sess.info();
     * console.log(`I am ${info.zid}; routers=${info.routers.length}, peers=${info.peers.length}`);
     * ```
     */
    info(): Promise<SessionInfo> {
        return infoImpl(this);
    }

    /**
     * Milestone 45 — publish a Delete sample on `keyExpr`. Subscribers
     * on matching keys observe it as a `Sample` with `kind: 'delete'`
     * and an empty payload. Semantically distinct from a `put` with
     * empty payload — Delete signals absence, not "empty value".
     *
     * @example
     * ```ts
     * await sess.delete('demo/config/legacy');
     * ```
     */
    delete(keyExpr: string): Promise<void> {
        return deleteImpl(this, keyExpr);
    }

    /**
     * Milestone 44 — declare a publisher on `keyExpr`. Returns a
     * `Publisher` for repeat `put` / `delete` on that key. Cheaper
     * than repeated `session.put(keyExpr, ...)` because upstream
     * caches the resolved WireExpr on the Publisher.
     *
     * Feature-detects: pre-M44 transpiled artifacts don't expose
     * `declarePublisher` on the raw layer; this method throws a
     * clear error in that case rather than silently failing.
     *
     * @example
     * ```ts
     * const pub = await sess.declarePublisher('demo/telemetry');
     * await pub.put(new TextEncoder().encode('hello'));
     * await pub.undeclare();
     * ```
     */
    declarePublisher(
        keyExpr: string,
        options?: {
            congestionControl?: CongestionControl;
            priority?: RawPriority;
            reliability?: RawReliability;
            express?: boolean;
            encoding?: string;
            /** Milestone 57 — restrict publication destination. */
            allowedDestination?: RawLocality;
        },
    ): Promise<Publisher> {
        return declarePublisherImpl(this, keyExpr, options);
    }

    /**
     * Issue a query. Returns a `ReplyStream` yielding each matching
     * queryable's reply (or reply-error). See M7-get design doc §6
     * for the consolidation-quirk workaround (`'none'` for
     * single-session round-trips).
     */
    get(
        selector: string,
        payload?: Uint8Array | string,
        options?: {
            consolidation?: QueryConsolidation;
        } & ReplyStreamOptions,
    ): Promise<ReplyStream> {
        return getImpl(this, selector, payload, options);
    }

    /**
     * Fast-path close. Idempotent. Returns after the guest has
     * scheduled close (matches pre-M8 fire-and-forget semantics from
     * milestone-5-p4-session-component.md §6). Peer-side close-ack
     * may arrive later.
     *
     * For "peer definitely observed close" semantics, use
     * `closeAsync(timeoutMs)` instead (M8 addition).
     */
    close(): Promise<void> {
        return closeImpl(this);
    }

    /**
     * Milestone 8 — awaitable close. Wraps the WIT `close-async`
     * method: blocks until the wasm side has committed to close.
     * The peer observes close via the TCP FIN as the transport
     * unwinds during Drop (same as `close()`), but the CALLER
     * receives a guarantee that the wasm-side cleanup has run
     * before this method returns.
     *
     * @param timeoutMs Upper bound in milliseconds. 0 (default) =
     * no upper bound; the WIT export takes upstream Zenoh's own
     * 10s budget. Non-zero surfaces as
     * `ZenohSessionError('other', 'close-timeout')` when exceeded.
     *
     * Falls back to `close()` if the runtime doesn't expose the
     * `close-async` binding (e.g. pre-M8 transpiled artifact).
     */
    closeAsync(timeoutMs = 0): Promise<void> {
        return closeAsyncImpl(this, timeoutMs);
    }

    /**
     * Milestone 9 — application-layer close-ack goodbye.
     *
     * Performs a two-party query/reply handshake against a cooperating
     * peer BEFORE closing the local session. The handshake gives the
     * caller a "peer definitely observed my shutdown intent" guarantee
     * that `close()` / `closeAsync()` alone cannot provide. See the
     * historical `session.ts` (pre-M74) or `session-close.ts` for the
     * full protocol description; the code lives in
     * `closeWithAckImpl` in `session-close.ts`.
     *
     * @throws ZenohSessionError with `.tag === 'close-ack-timeout'`
     * if no reply arrives within `timeoutMs`. Any other error from
     * `get()` / `nextReply()` propagates with its own tag.
     */
    closeWithAck(options: {
        /** Peer's agreed key expression (typically `sys/close-ack/<peer-zid>`). */
        peerKey: string;
        /**
         * Total time budget for the ack round-trip. Default 5000 ms.
         * `0` is treated as the default (no "wait forever" mode —
         * hung peers would leak the session).
         */
        timeoutMs?: number;
        /**
         * Payload sent as the query. Default: a random 16-byte token
         * (crypto.getRandomValues where available, Math.random
         * fallback). Callers who want a reproducible correlation ID
         * pass their own value.
         */
        payload?: Uint8Array | string;
        /**
         * Timeout passed to `closeAsync` after the ack is observed.
         * Default: same as `timeoutMs`. Set explicitly if your close
         * budget is different from your ack budget.
         */
        closeTimeoutMs?: number;
    }): Promise<{ ackObserved: boolean }> {
        return closeWithAckImpl(this, options);
    }

    /** True after `close()` / `closeAsync()` has torn the session down. */
    get isClosed(): boolean {
        return getState(this).state === 'closed';
    }

    /**
     * Register a handler invoked whenever the session transitions
     * to `DISCONNECTED` (WebSocket dropped or peer became
     * unreachable). Returns an unsubscribe function.
     */
    onDisconnect(handler: DisconnectHandler): () => void {
        const st = getState(this);
        st.disconnectHandlers.push(handler);
        return () => {
            st.disconnectHandlers = st.disconnectHandlers.filter((h) => h !== handler);
        };
    }

    /**
     * Register a handler invoked whenever a reconnect completes
     * successfully. `info.keyExprs` lists the subscriptions that
     * were re-declared. Returns an unsubscribe function.
     */
    onReconnect(handler: ReconnectHandler): () => void {
        const st = getState(this);
        st.reconnectHandlers.push(handler);
        return () => {
            st.reconnectHandlers = st.reconnectHandlers.filter((h) => h !== handler);
        };
    }

    /**
     * Milestone 18 — register a handler invoked once per completed
     * replay drain (post-reconnect via `ReconnectConfig.replayQueryable`).
     * `info.count` = number of replies observed; `info.cursor` = the
     * cursor value the wrapper will pass into the NEXT reconnect's
     * `?since=` query suffix. Returns an unsubscribe function.
     *
     * The per-reply hook is `ReplayQueryableConfig.onReplay`. This
     * `onReplayComplete` fires ONCE after each drain, useful for
     * "replay finished, flip UI back to live" transitions.
     */
    onReplayComplete(handler: ReplayHandler): () => void {
        const st = getState(this);
        st.replayHandlers.push(handler);
        return () => {
            st.replayHandlers = st.replayHandlers.filter((h) => h !== handler);
        };
    }

    /**
     * Milestone 18 — current replay cursor (see
     * `ReplayQueryableConfig`). Read-only for consumers; the wrapper
     * updates it from `onReplay` return values.
     */
    get replayCursorValue(): string {
        return getState(this).replayCursor;
    }

    /**
     * Milestone 18 — force a replay drain against the configured
     * `replayQueryable`. Same shape as the automatic drain that
     * fires post-reconnect. Useful for consumers that want to
     * bootstrap by explicitly issuing the first backfill at startup,
     * OR to manually re-trigger replay after fixing a peer.
     *
     * Throws `ZenohSessionError('other', 'no replayQueryable')` if
     * the session was opened without a `replayQueryable` config.
     */
    runReplay(attempt: number = 0): Promise<{ count: number; cursor: string }> {
        const cfg = getState(this).snapshot.options.reconnect?.replayQueryable;
        if (!cfg) {
            throw new ZenohSessionError(
                'other',
                'runReplay: session was opened without replayQueryable config',
                null,
            );
        }
        return drainReplayImpl(this, cfg, attempt);
    }

    /** Current state — exposed for advanced consumers building state indicators. */
    get connectionState(): SessionState {
        return getState(this).state;
    }

    /**
     * Milestone 10-interim — toggle fail-fast concurrency at runtime.
     * When `on = true` (or `'all'` / `'consumer'`), subsequent wasm-
     * crossing calls that find the mutex held throw immediately
     * instead of queueing. Useful for repro'ing a concurrency bug
     * without restarting the process; flip back to `false` to restore
     * normal serialized behavior.
     *
     * Also flips `debugConcurrency` on when strict mode is turned on
     * — a strict-mode consumer almost always wants the diagnostic
     * warning too (they'd otherwise see the throw without the "who
     * was holding it" context).
     *
     * Milestone 19 — accepts the same 3-state enum as `OpenOptions.
     * strictConcurrency`:
     *   * `false`             → off
     *   * `true` / `'all'`    → catch every contested acquire
     *   * `'consumer'`        → catch only consumer-vs-consumer
     */
    setStrictConcurrency(on: boolean | 'consumer' | 'all'): void {
        const st = getState(this);
        st.strictConcurrencyMode = normalizeStrictConcurrency(on);
        if (st.strictConcurrencyMode !== 'off') st.debugConcurrency = true;
    }

    /**
     * Whether strict-concurrency mode is currently active. Returns
     * `true` for both `'all'` and `'consumer'` modes; use
     * `strictConcurrencyMode` for the specific mode.
     */
    get isStrictConcurrency(): boolean {
        return getState(this).strictConcurrencyMode !== 'off';
    }

    /**
     * Milestone 19 — the specific strict-concurrency mode currently in
     * effect. `'off'` when disabled; `'all'` catches every contested
     * acquire (including pump-vs-consumer collisions); `'consumer'`
     * catches only consumer-vs-consumer contention.
     */
    get strictConcurrencyLevel(): 'off' | 'consumer' | 'all' {
        return getState(this).strictConcurrencyMode;
    }

    /**
     * Milestone 19 — Session-level adaptive-backoff cap for
     * subscription iterators (in ms). `undefined` uses the module
     * default (200 ms); `0` disables adaptive backoff; a positive
     * number caps the exponent. Exposed on the Session for the
     * `SessionGate` interface so `Subscription` can pull the
     * default at construction time.
     */
    get adaptiveBackoffMaxMs(): number | undefined {
        return getState(this).adaptiveBackoffMaxMs;
    }

    /**
     * Milestone 21 — install (or replace, or clear with `null`) the
     * concurrency-collision observer at runtime. Same signature as
     * `OpenOptions.onConcurrencyCollision`. Useful for late-binding
     * metrics wiring (e.g. Session opened at boot, metrics client
     * initialized asynchronously later) or for A/B-testing observer
     * variants without reopening the Session.
     *
     * @param handler The new handler, or `null` to remove.
     */
    setConcurrencyCollisionHandler(handler: ConcurrencyCollisionHandler | null): void {
        getState(this).collisionHandler = handler;
    }

    /**
     * Milestone 21 — aggregate adaptive-backoff snapshot across every
     * currently-live subscription. Returns `null` when no
     * subscriptions exist. Cheap: iterates the tracked-subscription
     * `Set` and reads the getter on each Subscription. Useful for
     * observability dashboards ("how long is the average sub sleeping
     * between poll cycles?") without instrumenting each sub
     * individually.
     *
     * @example
     * ```ts
     * const s = sess.subscriptionBackoffStats();
     * if (s && s.avg > 100) console.warn(`subs are drifting: avg=${s.avg}ms`);
     * ```
     */
    subscriptionBackoffStats(): { min: number; max: number; avg: number; count: number } | null {
        const subs = getState(this).subscriptions;
        if (subs.size === 0) return null;
        let min = Number.POSITIVE_INFINITY;
        let max = 0;
        let sum = 0;
        let count = 0;
        for (const sub of subs) {
            const backoff = (sub as unknown as { currentBackoffMs?: number }).currentBackoffMs;
            if (typeof backoff !== 'number' || !Number.isFinite(backoff)) continue;
            if (backoff < min) min = backoff;
            if (backoff > max) max = backoff;
            sum += backoff;
            count++;
        }
        if (count === 0) return null;
        return { min, max, avg: sum / count, count };
    }

    /**
     * Milestone 10-interim — internal helper used by every resource
     * class (`Subscription`, `Queryable`, `ReplyStream`, `Query`) to
     * serialize its own wasm-crossing calls through this session's
     * mutex. Also exposed publicly for consumers who reach for
     * `session.raw.*` directly and want to opt into the same guard —
     * they wrap the raw call in `session.runGuarded('my-label', () =>
     * session.raw.foo())` and get the same starvation-safety.
     *
     * @param label A short human-readable label for the call site.
     * Surfaces in `debugConcurrency` warnings and
     * `strictConcurrency` errors.
     * @param fn The async operation to serialize.
     */
    runGuarded<T>(label: string, fn: () => Promise<T>, priority: MutexPriority = 'normal'): Promise<T> {
        return runGuardedImpl(this, label, fn, priority);
    }

    /** @internal — for tests: trigger the reconnect flow manually. */
    _triggerReconnect(reason = 'test-trigger'): void {
        handleDisconnectImpl(this, 'test', reason);
    }
}
