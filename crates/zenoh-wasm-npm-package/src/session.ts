// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Session — the top-level entry point. Wraps the raw jco session
// namespace with an ergonomic surface:
//
//   * Config: takes a JS object (SessionConfig), serializes to JSON5
//     via `JSON.stringify` (JSON is a subset of JSON5).
//   * WebSocket wiring: opens a WebSocket per `ext/<url>` endpoint,
//     awaits `open`, calls the vendored host-impl's
//     `registerPreconnected(url, ws)` — consumer never sees this.
//   * Payloads: `put` accepts `string | Uint8Array` (strings are UTF-8
//     encoded via TextEncoder).
//   * Errors: wrapped as `ZenohSessionError` (Error subclass with
//     `.tag`) instead of raw jco `{ tag: '...', val: '...' }` objects.
//   * Async iteration: `subscribe` returns a `Subscription` that
//     implements `AsyncIterable<Sample>`.
//
// The consumer surface deliberately does not expose:
//   * jco transpile flags — the package ships a pre-transpiled artifact.
//   * The raw WIT resource types (Session, Subscription, Link) — those
//     have `private constructor` which is inconvenient in library code.
//   * The `option<sample>` polling loop — the async iterator hides it.
//   * The JSON5 serialization step — the wrapper does it.
//   * The `link-network::connect` semantics — the wrapper preconnects
//     WebSockets and hands them to the guest via registerPreconnected.

import { isRawConfig, serializeConfig, type SessionConfig, type RawConfig, type QueryConsolidation } from './config.js';
import { loadRaw, type RawSession } from './raw.js';
import { Subscription, type SubscriptionOptions } from './subscription.js';
import { Queryable, type QueryableOptions } from './queryable.js';
import { ReplyStream, type ReplyStreamOptions } from './reply-stream.js';
import { wrapAsync, wrapSessionError, ZenohSessionError } from './errors.js';
import { AsyncMutex } from './async-mutex.js';
import { webSocketBinding, type WebSocketBinding, type WebSocketLike } from './host-impls/websocket-web.js';
import { wsPackageBinding } from './host-impls/websocket-ws.js';

/**
 * WebSocket binding selection. `'web'` uses `globalThis.WebSocket`;
 * `'ws'` uses the `ws` npm package (peer optional); `'auto'` picks
 * `web` if `globalThis.WebSocket` is present, else falls back to
 * `ws`. Pass a `WebSocketBinding` object for full custom control
 * (e.g. Deno's socket implementation, a mock for tests).
 */
export type WebSocketBindingChoice = 'auto' | 'web' | 'ws' | WebSocketBinding;

/** Options for `Session.open`. */
export interface OpenOptions {
    /**
     * How to construct the WebSocket for `ext/<url>` endpoints.
     * Default `'auto'`.
     */
    wsBinding?: WebSocketBindingChoice;
    /**
     * Timeout in milliseconds for each preconnect open. Default
     * 10000 (10 seconds). Applied per endpoint independently; total
     * connect budget is `preconnectTimeoutMs * endpoints.length`.
     */
    preconnectTimeoutMs?: number;
    /**
     * Reconnect policy (Milestone 8). When enabled, the Session
     * transitions to a `RECONNECTING` state instead of dying when
     * the underlying WebSocket drops, and previously-declared
     * subscriptions are automatically re-declared after reconnect.
     * Default: disabled (matches pre-M8 behavior — sessions die
     * with the WebSocket, consumers manage retry themselves).
     */
    reconnect?: ReconnectConfig;
    /**
     * Milestone 10-interim — JSPI concurrency diagnostic hook. When
     * `true`, every time a wasm-crossing call has to wait behind
     * another (i.e. the per-Session mutex is contended), the wrapper
     * emits a `console.warn` describing the queued caller and the
     * current holder. Off by default (uncontested queueing is common
     * in real workloads — mixing `session.get()` with a background
     * `for await sub` will trigger it — and the warnings would be
     * noise for consumers not actively debugging concurrency).
     *
     * See `docs/milestone-10-interim-concurrency-guard.md`.
     */
    debugConcurrency?: boolean;
    /**
     * Milestone 10-interim — fail-fast opt-in. When `true`, a
     * wasm-crossing call that finds the mutex held throws
     * `ZenohSessionError('other', 'strict-concurrency: ...')`
     * immediately instead of queueing behind the current holder.
     * Off by default (queueing is the friendlier failure mode for
     * ordinary consumers). Toggle at runtime via
     * `session.setStrictConcurrency(true)` when reproducing a
     * concurrency bug — the error carries the current holder's
     * label so the offending call site is obvious.
     */
    strictConcurrency?: boolean;
    /**
     * Milestone 14 — persistent Application-scheduler pump. Starts
     * a `setInterval` that calls `session.pump(...)` on the raw
     * session to drive upstream Zenoh's TX/RX loops and keep-alive
     * timers between consumer calls.
     *
     * **Default (M16-c): auto-enabled for `client` and `peer` modes**
     * — the only cases where a wasm consumer talks to a router or
     * a peer over a real network. `router` mode defaults OFF (router
     * mode is unusual for wasm consumers and the pump is only
     * strictly required for JSPI-suspending host-side transports).
     *
     * Explicit `pump: false` opts out of the automatic default (e.g.
     * for benchmarks measuring un-pumped baseline). Explicit
     * `pump: true` forces on even when the mode heuristic would have
     * disabled it.
     *
     * M15 shipped the wake-injection glue that lets the pump actually
     * unstick JSPI-suspending recv (see
     * docs/milestone-15-net-zruntime-distributed-pubsub.md); M16-c
     * defaulted it on so a bare `Session.open({ mode: 'client',
     * connect: {...} })` Just Works end-to-end without a mystery
     * opt-in that most consumers forgot. See
     * docs/milestone-16c-wake-polish.md.
     */
    pump?: boolean;
    /**
     * Milestone 16-c — pin the wake-injection interval to a fixed
     * value (in milliseconds) instead of using adaptive tuning.
     *
     * Default: undefined → the host-impl uses adaptive tuning
     * starting at 800ms, bounded [200, 2000]. Extends on quiescent
     * traffic, shrinks on real messages.
     *
     * Set a fixed value only if you have a hard latency budget or
     * are benchmarking a specific cadence. `wakeInterval: 200` cuts
     * worst-case first-sample latency roughly in half at the cost
     * of steady CPU wake-tick load; `wakeInterval: 2000` minimizes
     * that load at the cost of latency.
     *
     * Applies process-wide (the host-impl is a module-level singleton).
     * See docs/milestone-16c-wake-polish.md §"Adaptive wake tuning".
     */
    wakeInterval?: number;
}

/**
 * Reconnect policy passed to `Session.open`. Milestone 8 — cleanup
 * corner cases from M5..M7.
 *
 * The policy governs what happens when the underlying WebSocket to
 * `ext/<url>` drops (or the initial connect fails). With `enabled:
 * true`, `Session.open` returns a `Session` whose `put` / `subscribe`
 * / `close` calls first check the internal state machine:
 *
 *   * `OPEN`      — steady state; calls hit the raw session directly.
 *   * `DISCONNECTED` — WebSocket close event fired; the wrapper is
 *     about to enter RECONNECTING. `put` throws
 *     `ZenohSessionError('other', 'disconnected')`; `subscribe`
 *     buffers the key-expression for post-reconnect re-declare.
 *   * `RECONNECTING` — one reconnect attempt is in flight
 *     (`Session.open` again, then re-declare each subscription).
 *   * `FAILED` — max retries exhausted; the wrapper is permanently
 *     dead. `put` / `subscribe` throw `already-closed`.
 *
 * Subscription async iterators keep yielding when the underlying
 * raw subscription re-materializes after reconnect — the wrapper
 * swaps the raw handle inside the `Subscription` opaque instance
 * (the consumer sees a continuous stream, modulo the gap during
 * disconnect).
 *
 * See docs/milestone-8-cleanup-close-reconnect.md for the state
 * machine diagram.
 */
export interface ReconnectConfig {
    /** Master switch. Default `false`. */
    enabled: boolean;
    /**
     * Maximum consecutive reconnect attempts. `Infinity` means
     * "retry forever". Default `Infinity`.
     */
    maxRetries?: number;
    /**
     * Initial backoff delay in milliseconds. Doubles on each
     * consecutive failure (capped at `maxBackoffMs`). Default 1000.
     */
    backoffMs?: number;
    /**
     * Maximum backoff delay in milliseconds. Default 30000.
     */
    maxBackoffMs?: number;
}

/** Handler invoked when the session transitions to DISCONNECTED. */
export type DisconnectHandler = (info: { attempt: number; reason: string }) => void;
/** Handler invoked after a successful reconnect. */
export type ReconnectHandler = (info: { attempt: number; keyExprs: string[] }) => void;

/**
 * Milestone 17-bc — publisher-side observability snapshot returned
 * from `Session.putStats()`.
 *
 * Fields:
 *   * `totalPuts` — every `put(...)` that reached this session since
 *     open, whether or not it succeeded.
 *   * `putErrors` — subset of `totalPuts` whose promise rejected
 *     (session closed, invalid-key-expr, transport-manager error).
 *     Does NOT include router-side congestion drops — those are
 *     silent from the publisher (M16-a friction #4; upstream Zenoh
 *     1.9.0 does not surface them to `Session::put`'s caller).
 *   * `lastPutTimestampNs` — wall-clock nanoseconds since the Unix
 *     epoch at the most recent successful `put`, or `undefined` if
 *     none has happened yet. Useful for detecting "puts have stopped
 *     flowing" without diffing `totalPuts` across an application
 *     timer.
 *
 * See `docs/milestone-17bc-backpressure-batch.md` for the design
 * rationale — this is a poll-based observability primitive, not a
 * true back-pressure loop; a real "put_with_ack" API is deferred
 * pending upstream Zenoh support for per-put drop signalling.
 */
export interface PutStats {
    /** Every `put` call that reached the session since open. */
    totalPuts: bigint;
    /** Subset of `totalPuts` whose promise rejected. */
    putErrors: bigint;
    /**
     * Wall-clock nanoseconds since Unix epoch at the most recent
     * successful `put`. `undefined` when no successful `put` yet.
     */
    lastPutTimestampNs?: bigint;
    /**
     * Milestone 18-upstream — count of Push messages dropped at
     * this session's CLIENT-SIDE outbound transport pipeline
     * (the wasm session's own WebSocket / external link TX queue
     * to the router filled up and refused the message).
     *
     * Sourced from upstream Zenoh patch 0026 (adds
     * `Face::push_drops: AtomicU64` and exposes it through
     * `Primitives::push_drop_count()`). `0n` when running against
     * a pre-M18 runtime whose `put-stats` WIT record has no
     * `dropped` field.
     *
     * This does NOT track ROUTER-SIDE re-broadcast drops (which
     * happen after the router has accepted our Push, when it
     * re-fans out to subscribers whose faces are congested).
     * Those are still silent to the publisher without an
     * application-level ack channel; see
     * docs/milestone-18-upstream-router-drop.md for the
     * distinction and what per-key breakdowns would need.
     */
    dropped: bigint;
}

const DEFAULT_PRECONNECT_TIMEOUT_MS = 10000;
const DEFAULT_BACKOFF_MS = 1000;
const DEFAULT_MAX_BACKOFF_MS = 30000;

type SessionState = 'open' | 'disconnected' | 'reconnecting' | 'failed' | 'closed';

/**
 * @internal — snapshot of the config / options a `Session` needs to
 * re-open itself after a WebSocket disconnect. Kept together so the
 * reconnect state machine has one thing to serialize/rehydrate.
 */
interface OpenSnapshot {
    config: SessionConfig | RawConfig;
    options: OpenOptions;
}

/**
 * @internal — the object we hand to `Subscription`, `Queryable`,
 * `ReplyStream`, `Query` so those resources can serialize their own
 * `nextX` / `reply` / `close` calls through the parent Session's
 * mutex without a circular import on `Session` itself.
 *
 * `runGuarded` is the single entry point — it accepts the async
 * closure the resource wants to run and a label describing the
 * caller for the diagnostic hook. Every wasm-crossing call in the
 * wrapper flows through this method.
 */
export interface SessionGate {
    /**
     * Serialize `fn` behind the Session's per-instance mutex. The
     * `label` string surfaces in the `debugConcurrency` warning /
     * `strictConcurrency` error message; keep it short and
     * caller-recognizable (e.g. `'sub.nextSample'`).
     */
    runGuarded<T>(label: string, fn: () => Promise<T>): Promise<T>;
}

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
    private state: SessionState = 'open';
    private snapshot: OpenSnapshot;
    /** @internal — subscriptions live here so the reconnect state machine can re-declare each on reopen. */
    private readonly subscriptions: Set<Subscription> = new Set();
    private disconnectHandlers: DisconnectHandler[] = [];
    private reconnectHandlers: ReconnectHandler[] = [];
    private reconnectInFlight: Promise<void> | null = null;
    /**
     * @internal — per-Session async mutex serializing every wasm
     * crossing (see docs/milestone-10-interim-concurrency-guard.md).
     * All raw.* calls flow through `runGuarded`, which acquires this.
     */
    private readonly wasmMutex = new AsyncMutex();
    /** @internal — mirror of `options.debugConcurrency` after `open`. */
    private debugConcurrency = false;
    /**
     * @internal — mirror of `options.strictConcurrency` after `open`.
     * Mutable at runtime via `setStrictConcurrency`.
     */
    private strictConcurrency = false;
    /**
     * @internal — M14 pump handle. `setInterval` returned handle
     * for the persistent Application-scheduler pump. Cleared on
     * close so we don't leak the interval past session teardown.
     * Null when the raw session doesn't expose `pump` (pre-M14
     * transpiled artifact) — the wrapper simply doesn't start the
     * loop in that case, and cross-session throughput reverts to
     * the pre-M14 behaviour (M12/M13's 1/25).
     */
    private pumpInterval: ReturnType<typeof setInterval> | null = null;
    /**
     * @internal — M17-bc — one-shot flag so a `putStats()` caller on
     * a pre-M17-bc raw runtime gets exactly one warning instead of
     * flooding the console on every poll.
     */
    private warnedNoPutStats = false;

    /** @internal — construct via `Session.open`. */
    private constructor(raw: RawSession, snapshot: OpenSnapshot) {
        this.raw = raw;
        this.snapshot = snapshot;
        this.debugConcurrency = snapshot.options.debugConcurrency === true;
        this.strictConcurrency = snapshot.options.strictConcurrency === true;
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
        // OPEN -> DISCONNECTED without the consumer polling. We wire
        // hooks on ALL currently-registered WebSockets (there's one
        // per ext/ endpoint).
        if (options.reconnect?.enabled) {
            session.hookDisconnect(sockets);
        }
        // Milestone 14 — warmup pump.
        //
        // The FIRST `Runtime::block_on(&Application, sleep(N))` after
        // Session.open parks ~10s regardless of N. This is the orphan
        // Sleep from `tokio::time::timeout(10s, open_link_future)` in
        // upstream `unicast/manager.rs::open_transport_unicast`:
        // even under Runtime::block_on-based `open`, some inner
        // Sleep chain leaves a 10s-absolute wheel entry that the
        // first Pending-outer park latches onto. See
        // docs/milestone-14-net-zruntime-pump.md §"Warmup rationale".
        //
        // Absorbing that 10s stall HERE (inside Session.open) instead
        // of letting it happen inside the user's first put/subscribe:
        //   * Session.open takes ~10s (bad UX but explicit).
        //   * All subsequent WIT calls are fast.
        //   * The persistent pump loop, started AFTER warmup, finds
        //     a clean wheel and each tick parks exactly park_ms.
        //   * Router-side lease is now measured from AFTER the
        //     warmup — the persistent pump keeps sending
        //     KeepAlives, so router never closes the transport at
        //     the 10s mark (which is what killed sample delivery
        //     in M12/M13).
        // Milestone 14 — start the persistent Application-scheduler
        // pump. See wit/session.wit `session.pump(park-ms)` and
        // docs/milestone-14-net-zruntime-pump.md.
        //
        // Deliberately NO synchronous warmup pump: while the FIRST
        // Runtime::block_on with a Pending outer parks ~10s (see
        // §"Empirical: orphan-Sleep stall persists"), moving that
        // stall into Session.open would delay session creation by
        // 10s AND still not deliver samples cross-session (router
        // closes both transports at the 10s lease mark). Keeping
        // the stall in the pump path lets Session.open return fast
        // and gives future consumers a session object they can use
        // for INTRA-session workloads (which work) even while
        // cross-session TX is blocked.
        // M16-c: pump auto-enable.
        //
        // Post-M15, the wake+yield+pump combo is what makes distributed
        // pub/sub work on wasm. Forcing consumers to opt into `pump:
        // true` was a leftover safety valve from M14's exploratory
        // shape and became a footgun the moment M15 shipped. The
        // default is now:
        //
        //   * mode='client' → pump ON (the common case; talks to
        //     a router that KeepAlives every 2.5s).
        //   * mode='peer'  → pump ON (WebRTC-router / peer-mode
        //     scenarios per M9 patch 0021 findings; same
        //     JSPI-suspending recv shape).
        //   * mode='router' → pump OFF (router-in-wasm is unusual;
        //     if someone builds a router on wasm they'll be doing
        //     their own scheduling. Explicit `pump: true` opts in).
        //   * mode unset → treat as client-ish; upstream default is
        //     'peer' but for the wasm consumer surface, the observed
        //     failure mode of leaving pump off is worse than the
        //     observed cost of leaving it on (~0.1% CPU idle per the
        //     M15 measurement). Default ON.
        //
        // Explicit `pump: false` still disables. Explicit `pump: true`
        // still enables even in router mode. See
        // docs/milestone-16c-wake-polish.md §"Auto-enable pump".
        const wantPump = decidePumpDefault(config, options);
        if (wantPump) {
            session.startPump();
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
    async put(keyExpr: string, payload: Uint8Array | string): Promise<void> {
        this.guardOpen();
        const bytes = typeof payload === 'string'
            ? new TextEncoder().encode(payload)
            : payload;
        await this.runGuarded(
            `session.put(${keyExpr})`,
            async () => wrapAsync(async () => await this.raw.put(keyExpr, bytes)),
        );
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
    async putStats(): Promise<PutStats> {
        if (typeof this.raw.putStats !== 'function') {
            // Pre-M17-bc runtime — return zeroed counters. Warn once
            // per Session so consumers who upgraded the wrapper but
            // forgot to re-run regen-runtime.sh get a nudge.
            if (!this.warnedNoPutStats) {
                this.warnedNoPutStats = true;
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
            };
        }
        // Direct call — the raw method is synchronous (three atomic
        // reads inside the guest); Promise.resolve wraps sync returns
        // transparently so `await` is safe.
        const raw = await this.raw.putStats();
        // Copy into our wrapper-owned interface so a future divergence
        // between raw and wrapper shapes doesn't leak. Milestone
        // 18-upstream — `dropped` is defaulted to `0n` when the raw
        // shape is pre-M18 (older transpiled artifact whose
        // `RawPutStats` has no `dropped` property).
        return {
            totalPuts: raw.totalPuts,
            putErrors: raw.putErrors,
            lastPutTimestampNs: raw.lastPutTimestampNs,
            dropped: raw.dropped ?? 0n,
        };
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
    async subscribe(keyExpr: string, opts?: SubscriptionOptions): Promise<Subscription> {
        this.guardOpen();
        const rawSub = await this.runGuarded(
            `session.subscribe(${keyExpr})`,
            async () => wrapAsync(async () => await this.raw.subscribe(keyExpr)),
        );
        const sub = new Subscription(rawSub, opts, this);
        // Remember key-expr + options for post-reconnect re-declare.
        (sub as unknown as SubscriptionInternal).__keyExpr = keyExpr;
        (sub as unknown as SubscriptionInternal).__opts = opts;
        this.subscriptions.add(sub);
        return sub;
    }

    /**
     * Declare a queryable on `keyExpr`. Returns a `Queryable` that
     * implements `AsyncIterable<Query>`; iterate to receive queries
     * matching the key expression and reply via `query.reply(...)`.
     */
    async declareQueryable(keyExpr: string, opts?: QueryableOptions): Promise<Queryable> {
        this.guardOpen();
        const rawQ = await this.runGuarded(
            `session.declareQueryable(${keyExpr})`,
            async () => wrapAsync(async () => await this.raw.declareQueryable(keyExpr)),
        );
        return new Queryable(rawQ, opts, this);
    }

    /**
     * Issue a query. Returns a `ReplyStream` yielding each matching
     * queryable's reply (or reply-error). See M7-get design doc §6
     * for the consolidation-quirk workaround (`'none'` for
     * single-session round-trips).
     */
    async get(
        selector: string,
        payload?: Uint8Array | string,
        options?: {
            consolidation?: QueryConsolidation;
        } & ReplyStreamOptions,
    ): Promise<ReplyStream> {
        this.guardOpen();
        const payloadBytes = payload === undefined
            ? undefined
            : typeof payload === 'string'
                ? new TextEncoder().encode(payload)
                : payload;
        const mode = options?.consolidation ?? 'auto';
        const rawStream = await this.runGuarded(
            `session.get(${selector})`,
            async () => wrapAsync(async () => await this.raw.get(selector, payloadBytes, { mode })),
        );
        const streamOpts: ReplyStreamOptions = {};
        if (options?.pollIntervalMs !== undefined) {
            streamOpts.pollIntervalMs = options.pollIntervalMs;
        }
        return new ReplyStream(rawStream, streamOpts, this);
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
    async close(): Promise<void> {
        if (this.state === 'closed') return;
        this.state = 'closed';
        // M14 — stop the pump loop first so the interval doesn't
        // fire a `raw.pump(...)` against a torn-down session.
        this.stopPump();
        this.subscriptions.forEach((s) => (s as unknown as SubscriptionInternal).markClosed?.());
        this.subscriptions.clear();
        // Route through the mutex so a pending nextSample/nextQuery
        // on the same session doesn't stomp on the close call.
        await this.runGuarded(
            'session.close',
            async () => wrapAsync(async () => await this.raw.close()),
        );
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
    async closeAsync(timeoutMs = 0): Promise<void> {
        if (this.state === 'closed') return;
        this.state = 'closed';
        // M14 — stop the pump loop first (see close() note above).
        this.stopPump();
        this.subscriptions.forEach((s) => (s as unknown as SubscriptionInternal).markClosed?.());
        this.subscriptions.clear();
        if (typeof this.raw.closeAsync === 'function') {
            const rawFn = this.raw.closeAsync.bind(this.raw);
            await this.runGuarded(
                `session.closeAsync(${timeoutMs})`,
                async () => wrapAsync(async () => await rawFn(timeoutMs)),
            );
        } else {
            await this.runGuarded(
                'session.close (closeAsync-fallback)',
                async () => wrapAsync(async () => await this.raw.close()),
            );
        }
    }

    /**
     * Milestone 9 — application-layer close-ack goodbye.
     *
     * Performs a two-party query/reply handshake against a cooperating
     * peer BEFORE closing the local session. The handshake gives the
     * caller a "peer definitely observed my shutdown intent" guarantee
     * that `close()` / `closeAsync()` alone cannot provide — those
     * unwind the local transport and rely on the peer noticing via
     * TCP FIN or lease-expiry timeout (see
     * `docs/milestone-8-cleanup-close-reconnect.md` §"What close-async
     * actually observes").
     *
     * Protocol (query/reply variant — chosen over pub/sub for its
     * built-in timeout and two-party scoping; see
     * `docs/milestone-9-close-ack.md` for the trade-off):
     *
     *   1. Issue `session.get(peerKey, payload, { consolidation:
     *      'none' })`. `payload` defaults to a random 16-byte token
     *      (uniqueness helps correlate this exchange in traces).
     *   2. Wait up to `timeoutMs` (default 5000 ms) for the FIRST `ok`
     *      reply on the returned reply stream.
     *   3. On reply → call `closeAsync(closeTimeoutMs)` and return
     *      `{ ackObserved: true }`.
     *   4. On timeout → throw `ZenohSessionError('close-ack-timeout',
     *      ...)`. The local session is NOT closed on timeout (caller
     *      can retry, escalate, or fall back to `closeAsync`).
     *
     * The COOPERATING PEER must have declared a queryable on
     * `peerKey` that produces at least one `ok` reply. A reasonable
     * convention: `sys/close-ack/<zid>` — each side declares a
     * queryable on `sys/close-ack/<their-own-zid>` at startup and
     * echoes a token or version stamp back. Deployments where the
     * two sides don't know each other cannot use this API; a real
     * consumer would wire this into their app-level directory /
     * discovery layer.
     *
     * Latency floor: one query round-trip. Extra WIT calls beyond
     * a plain `closeAsync()`: `get()` + `nextReply()` + reply-stream
     * teardown — roughly one round-trip on the wire.
     *
     * @throws ZenohSessionError with `.tag === 'close-ack-timeout'`
     * if no reply arrives within `timeoutMs`. Any other error from
     * `get()` / `nextReply()` propagates with its own tag.
     */
    async closeWithAck(options: {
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
        this.guardOpen();
        const timeoutMs = options.timeoutMs && options.timeoutMs > 0
            ? options.timeoutMs
            : 5000;
        const closeTimeoutMs = options.closeTimeoutMs ?? timeoutMs;
        const payload = options.payload ?? randomAckToken();

        // Issue the query. consolidation: 'none' — we want the raw
        // reply from any single matching queryable, no consolidation
        // step (see docs/milestone-7-get-queryable.md §6).
        const replies = await this.get(options.peerKey, payload, {
            consolidation: 'none',
        });

        // Race nextReply() against the timer. First `ok` reply wins.
        // `err` replies reset the loop — the peer's queryable
        // rejected this specific query but is still alive.
        try {
            const deadline = Date.now() + timeoutMs;
            for (;;) {
                const remaining = deadline - Date.now();
                if (remaining <= 0) {
                    throw new ZenohSessionError(
                        'close-ack-timeout',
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
                        'close-ack-timeout',
                        `no reply on ${options.peerKey} within ${timeoutMs}ms`,
                        null,
                    );
                }
                if (!reply) {
                    // Empty poll — reply stream not yet closed but no
                    // reply buffered. Yield to the event loop briefly
                    // so we don't spin.
                    await new Promise((r) => setTimeout(r, 5));
                    continue;
                }
                if (reply.ok) {
                    // Peer confirmed reachable — close and return.
                    break;
                }
                // `err` reply: peer's queryable rejected. Keep
                // waiting for a subsequent `ok` (some deployments
                // may reply-error briefly during a graceful drain
                // then follow with a final ok).
            }
        } finally {
            // Always drain the reply stream — the underlying resource
            // must be dropped even on timeout to avoid leaking.
            try { await replies.close(); } catch { /* ignore */ }
        }

        await this.closeAsync(closeTimeoutMs);
        return { ackObserved: true };
    }

    /** True after `close()` / `closeAsync()` has torn the session down. */
    get isClosed(): boolean {
        return this.state === 'closed';
    }

    /**
     * Register a handler invoked whenever the session transitions
     * to `DISCONNECTED` (WebSocket dropped or peer became
     * unreachable). Returns an unsubscribe function.
     */
    onDisconnect(handler: DisconnectHandler): () => void {
        this.disconnectHandlers.push(handler);
        return () => {
            this.disconnectHandlers = this.disconnectHandlers.filter((h) => h !== handler);
        };
    }

    /**
     * Register a handler invoked whenever a reconnect completes
     * successfully. `info.keyExprs` lists the subscriptions that
     * were re-declared. Returns an unsubscribe function.
     */
    onReconnect(handler: ReconnectHandler): () => void {
        this.reconnectHandlers.push(handler);
        return () => {
            this.reconnectHandlers = this.reconnectHandlers.filter((h) => h !== handler);
        };
    }

    /** Current state — exposed for advanced consumers building state indicators. */
    get connectionState(): SessionState {
        return this.state;
    }

    /**
     * Milestone 10-interim — toggle fail-fast concurrency at runtime.
     * When `on = true`, subsequent wasm-crossing calls that find the
     * mutex held throw immediately instead of queueing. Useful for
     * repro'ing a concurrency bug without restarting the process;
     * flip back to `false` to restore normal serialized behavior.
     *
     * Also flips `debugConcurrency` on when strict mode is turned on
     * — a strict-mode consumer almost always wants the diagnostic
     * warning too (they'd otherwise see the throw without the "who
     * was holding it" context).
     */
    setStrictConcurrency(on: boolean): void {
        this.strictConcurrency = on;
        if (on) this.debugConcurrency = true;
    }

    /** Whether strict-concurrency mode is currently active. */
    get isStrictConcurrency(): boolean {
        return this.strictConcurrency;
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
    async runGuarded<T>(label: string, fn: () => Promise<T>): Promise<T> {
        // Fast fail-fast path: strict mode + mutex already busy.
        if (this.strictConcurrency && this.wasmMutex.busy) {
            throw new ZenohSessionError(
                'other',
                `strict-concurrency: ${label} rejected — mutex held by ${this.wasmMutex.currentLabel ?? '(unknown)'}`,
                null,
            );
        }
        const onQueued = this.debugConcurrency
            ? (holderLabel: string | null) => {
                // Single line, prefixed for easy grep; use console.warn
                // (not error — the queue-then-run behavior is correct,
                // just informative).
                // eslint-disable-next-line no-console
                console.warn(
                    `[zenoh-wasm] concurrent call queued: ${label} waiting for ${holderLabel ?? '(unknown)'} to complete`,
                );
            }
            : undefined;
        return this.wasmMutex.runExclusive(fn, onQueued, label);
    }

    // ---- private ----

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
     * Routed through `wasmMutex.tryRunExclusive` (skip-if-held)
     * so pump ticks that land while a real WIT call is in flight
     * simply skip — the pump is periodic and next tick will find
     * the mutex idle. This prevents pump ticks from starving
     * consumer calls or piling up behind a slow put.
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
    private startPump(): void {
        if (typeof this.raw.pump !== 'function') {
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
        this.pumpInterval = setInterval(() => {
            if (this.state === 'closed' || this.state === 'failed') {
                this.stopPump();
                return;
            }
            // tryRunExclusive returns undefined if the mutex is
            // held — the pump silently skips this tick.
            void this.wasmMutex
                .tryRunExclusive(
                    async () => {
                        try {
                            await this.raw.pump!(PARK_MS);
                        } catch (_e) {
                            // Session closed between the state check
                            // above and the pump reaching wasm, or the
                            // guest surfaced an already-closed error.
                            // Silently absorb — the interval will
                            // self-drain on next tick when state=='closed'.
                        }
                    },
                    'session.pump',
                )
                .catch(() => {
                    // runExclusive itself never rejects in the tryRun
                    // path, but defensive: swallow to avoid unhandled
                    // rejections in Node.
                });
        }, INTERVAL_MS);
    }

    /**
     * @internal — clear the pump interval. Idempotent. Called from
     * `close` / `closeAsync` and from the pump callback when the
     * state has transitioned to closed/failed under us.
     */
    private stopPump(): void {
        if (this.pumpInterval !== null) {
            clearInterval(this.pumpInterval);
            this.pumpInterval = null;
        }
    }

    private guardOpen(): void {
        if (this.state === 'closed' || this.state === 'failed') {
            throw new ZenohSessionError(
                'already-closed',
                `session ${this.state}`,
                null,
            );
        }
        if (this.state === 'disconnected' || this.state === 'reconnecting') {
            throw new ZenohSessionError(
                'other',
                `disconnected (state=${this.state}); waiting for reconnect`,
                null,
            );
        }
    }

    /**
     * @internal — hook a `close` listener on each currently-open
     * WebSocket so the state machine can transition OPEN -> DISCONNECTED
     * when the transport drops.
     */
    private hookDisconnect(sockets: Array<{ url: string; ws: WebSocketLike }>): void {
        for (const { url, ws } of sockets) {
            const onClose = (ev: unknown) => {
                const reason = (ev && typeof ev === 'object' && 'reason' in ev)
                    ? String((ev as { reason?: unknown }).reason ?? 'ws-close')
                    : 'ws-close';
                this.handleDisconnect(url, reason);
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
    private handleDisconnect(url: string, reason: string): void {
        if (this.state === 'closed' || this.state === 'failed') return;
        if (this.state === 'reconnecting') return; // already handling
        this.state = 'disconnected';
        this.disconnectHandlers.forEach((h) => {
            try { h({ attempt: 0, reason: `${url}: ${reason}` }); } catch { /* ignore */ }
        });
        if (this.reconnectInFlight === null) {
            this.reconnectInFlight = this.reconnectLoop().finally(() => {
                this.reconnectInFlight = null;
            });
        }
    }

    private async reconnectLoop(): Promise<void> {
        const cfg = this.snapshot.options.reconnect;
        if (!cfg?.enabled) {
            this.state = 'failed';
            return;
        }
        const maxRetries = cfg.maxRetries ?? Infinity;
        let delay = cfg.backoffMs ?? DEFAULT_BACKOFF_MS;
        const maxDelay = cfg.maxBackoffMs ?? DEFAULT_MAX_BACKOFF_MS;

        for (let attempt = 1; attempt <= maxRetries; attempt++) {
            if (this.state === 'closed') return;
            this.state = 'reconnecting';
            await new Promise((r) => setTimeout(r, delay));
            try {
                const { raw, sockets } = await openRawSession(this.snapshot.config, this.snapshot.options);
                // Swap the raw session; re-declare subscriptions.
                this.raw = raw;
                // M14 — restart the pump against the fresh raw
                // session. The old pump interval was pinned to the
                // torn-down raw instance; stop it and start a new
                // one so the fresh session's Application scheduler
                // gets drained too.
                this.stopPump();
                this.startPump();
                const keyExprs: string[] = [];
                for (const sub of this.subscriptions) {
                    const internal = sub as unknown as SubscriptionInternal;
                    const keyExpr = internal.__keyExpr;
                    if (!keyExpr) continue;
                    try {
                        const rawSub = await this.runGuarded(
                            `session.subscribe(${keyExpr}) [reconnect]`,
                            async () => await this.raw.subscribe(keyExpr),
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
                this.state = 'open';
                this.hookDisconnect(sockets);
                this.reconnectHandlers.forEach((h) => {
                    try { h({ attempt, keyExprs }); } catch { /* ignore */ }
                });
                return;
            } catch (_e) {
                // Backoff before next attempt.
                delay = Math.min(delay * 2, maxDelay);
                if (attempt >= maxRetries) {
                    this.state = 'failed';
                    return;
                }
                this.state = 'disconnected';
            }
        }
        this.state = 'failed';
    }

    /** @internal — for tests: trigger the reconnect flow manually. */
    _triggerReconnect(reason = 'test-trigger'): void {
        this.handleDisconnect('test', reason);
    }
}

/** @internal — extra state we stash on `Subscription` for reconnect. */
interface SubscriptionInternal {
    __keyExpr?: string;
    __opts?: SubscriptionOptions;
    __replaceRaw?: (raw: import('./raw.js').RawSubscription) => void;
    markClosed?: () => void;
}

// ---- helpers ----

/**
 * @internal — resolve the effective pump-default for a given
 * `Session.open` invocation. See the M16-c comment inside
 * `Session.open` for the rationale table.
 *
 *   * explicit `pump === false` → OFF (opt-out wins).
 *   * explicit `pump === true`  → ON  (opt-in wins).
 *   * router mode + unset       → OFF (unusual for wasm consumers).
 *   * client / peer / unset     → ON  (the common case).
 */
function decidePumpDefault(
    config: SessionConfig | RawConfig,
    options: OpenOptions,
): boolean {
    if (options.pump === true) return true;
    if (options.pump === false) return false;
    // Auto-detect from mode.
    let mode: string | undefined;
    if (isRawConfig(config)) {
        try {
            const parsed = JSON.parse(config.configJson5) as { mode?: string };
            mode = parsed.mode;
        } catch {
            mode = undefined;
        }
    } else {
        mode = config.mode;
    }
    return mode !== 'router';
}

/**
 * @internal — apply a consumer-supplied `wakeInterval` to the
 * host-impl before we open any sockets. The host-impl is a
 * module-level singleton (one per process), so this pins the
 * interval for every subsequently-constructed Socket regardless of
 * which Session created it. Idempotent when called with the same
 * value; ignored when `wakeInterval` is undefined.
 */
async function applyWakeInterval(options: OpenOptions): Promise<void> {
    if (options.wakeInterval === undefined) return;
    if (
        !Number.isFinite(options.wakeInterval)
        || options.wakeInterval <= 0
    ) {
        throw new ZenohSessionError(
            'other',
            `bad wakeInterval ${options.wakeInterval} (must be a positive number)`,
            null,
        );
    }
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const mod = (await import('../runtime/host-impl/websocket.js' as any)) as {
        setFixedWakeIntervalMs(ms: number): void;
    };
    mod.setFixedWakeIntervalMs(options.wakeInterval);
}

/**
 * @internal — the raw session-open flow, factored out so both
 * `Session.open` and the reconnect state machine can share it.
 *
 * Returns both the RawSession and the list of underlying WebSockets
 * (one per ext/ endpoint). The Session wrapper needs the WebSocket
 * references to hook `close` listeners for the reconnect state
 * machine — the host-impl consumes them (removes them from its
 * preconnected map) after `Socket.connect(url)` runs, so we need to
 * capture the references BEFORE the guest reaches for them.
 */
async function openRawSession(
    config: SessionConfig | RawConfig,
    options: OpenOptions,
): Promise<{ raw: RawSession; sockets: Array<{ url: string; ws: WebSocketLike }> }> {
    const configJson5 = isRawConfig(config) ? config.configJson5 : serializeConfig(config);
    const binding = await resolveBinding(options.wsBinding ?? 'auto');
    await binding.prepare();

    // Apply consumer-supplied wake-interval override before any
    // Socket construction — the host-impl reads the module-level
    // WAKE_FIXED_MS at Socket ctor time.
    await applyWakeInterval(options);

    const endpoints = getExtEndpoints(config);
    const preconnectTimeoutMs = options.preconnectTimeoutMs ?? DEFAULT_PRECONNECT_TIMEOUT_MS;
    const raw = await loadRaw();

    const opened: Array<{ url: string; ws: WebSocketLike }> = [];
    try {
        for (const url of endpoints) {
            const ws = binding.connect(url);
            (ws as WebSocketLike).binaryType = 'arraybuffer';
            await waitForOpen(ws, url, preconnectTimeoutMs);
            await registerWithHostImpl(url, ws);
            opened.push({ url, ws });
        }
    } catch (e) {
        for (const { ws } of opened) {
            try { ws.close(1000); } catch { /* ignore */ }
        }
        throw new ZenohSessionError(
            'connect-failed',
            `preconnect failed: ${(e as Error).message ?? String(e)}`,
            e,
        );
    }

    try {
        const rawSession = await raw.open(configJson5);
        return { raw: rawSession, sockets: opened };
    } catch (e) {
        for (const { ws } of opened) {
            try { ws.close(1000); } catch { /* ignore */ }
        }
        throw wrapSessionError(e);
    }
}

async function resolveBinding(choice: WebSocketBindingChoice): Promise<WebSocketBinding> {
    if (typeof choice === 'object') return choice;
    if (choice === 'web') return webSocketBinding;
    if (choice === 'ws') return wsPackageBinding;
    // auto: pick web if globalThis.WebSocket, else ws
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    if (typeof (globalThis as any).WebSocket === 'function') return webSocketBinding;
    return wsPackageBinding;
}

function getExtEndpoints(config: SessionConfig | RawConfig): string[] {
    if (isRawConfig(config)) {
        // Best-effort JSON parse to find ext/ endpoints. Non-fatal
        // if the JSON5 has features (comments etc.) that JSON.parse
        // rejects — we just skip preconnect in that case, and the
        // consumer must call `registerPreconnected` themselves.
        try {
            const parsed = JSON.parse(config.configJson5) as SessionConfig;
            return getExtEndpoints(parsed);
        } catch {
            return [];
        }
    }
    const raw = config.connect?.endpoints ?? [];
    return raw
        .filter((e): e is string => typeof e === 'string')
        .filter((e) => e.startsWith('ext/'))
        .map((e) => e.slice('ext/'.length));
}

function waitForOpen(ws: WebSocketLike, url: string, timeoutMs: number): Promise<void> {
    return new Promise((resolve, reject) => {
        // eslint-disable-next-line prefer-const
        let onOpen: (evt: unknown) => void;
        // eslint-disable-next-line prefer-const
        let onError: (evt: unknown) => void;
        const timer = setTimeout(() => {
            ws.removeEventListener('open', onOpen);
            ws.removeEventListener('error', onError);
            try { ws.close(); } catch { /* ignore */ }
            reject(new Error(`WebSocket open to ${url} timed out after ${timeoutMs} ms`));
        }, timeoutMs);
        onOpen = () => {
            clearTimeout(timer);
            ws.removeEventListener('error', onError);
            resolve();
        };
        onError = (e: unknown) => {
            clearTimeout(timer);
            ws.removeEventListener('open', onOpen);
            const detail = (e && typeof e === 'object' && 'message' in e)
                ? (e as { message?: string }).message
                : (e && typeof e === 'object' && 'type' in e)
                    ? (e as { type?: string }).type
                    : 'unknown';
            reject(new Error(`WebSocket open to ${url} failed: ${detail}`));
        };
        ws.addEventListener('open', onOpen, { once: true });
        ws.addEventListener('error', onError, { once: true });
    });
}

/**
 * @internal — sentinel used by `raceWithTimeout` to distinguish
 * "the timer fired" from "the promise resolved with undefined".
 */
const TIMEOUT_SENTINEL: unique symbol = Symbol('close-ack-timeout');

/**
 * @internal — race a promise against a timer. Returns the promise's
 * resolved value if it wins, or `TIMEOUT_SENTINEL` if the timer wins.
 * Never rejects (a rejecting inner promise propagates via the
 * returned promise's rejection).
 *
 * NB: the loser is NOT cancelled — jco's raw poll methods can't be
 * cancelled anyway. On timeout, the abandoned nextReply() continues
 * running in the background until the reply stream is closed by the
 * caller (which happens in the `finally` block of closeWithAck).
 */
function raceWithTimeout<T>(
    p: Promise<T>,
    timeoutMs: number,
): Promise<T | typeof TIMEOUT_SENTINEL> {
    return new Promise((resolve, reject) => {
        let settled = false;
        const timer = setTimeout(() => {
            if (settled) return;
            settled = true;
            resolve(TIMEOUT_SENTINEL);
        }, timeoutMs);
        p.then(
            (v) => {
                if (settled) return;
                settled = true;
                clearTimeout(timer);
                resolve(v);
            },
            (e) => {
                if (settled) return;
                settled = true;
                clearTimeout(timer);
                reject(e);
            },
        );
    });
}

/**
 * @internal — generate a 16-byte random token for the default
 * close-ack payload. Prefers `crypto.getRandomValues` (available in
 * Node ≥ 19 as `globalThis.crypto`, browsers, Deno); falls back to
 * `Math.random` for hosts without WebCrypto.
 */
function randomAckToken(): Uint8Array {
    const buf = new Uint8Array(16);
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const cryptoObj = (globalThis as any).crypto;
    if (cryptoObj && typeof cryptoObj.getRandomValues === 'function') {
        cryptoObj.getRandomValues(buf);
    } else {
        for (let i = 0; i < buf.length; i++) {
            buf[i] = Math.floor(Math.random() * 256);
        }
    }
    return buf;
}

async function registerWithHostImpl(url: string, ws: WebSocketLike): Promise<void> {
    // Lazy-import — same package-layout invariant as loadRaw().
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const mod = (await import('../runtime/host-impl/websocket.js' as any)) as {
        registerPreconnected(url: string, ws: WebSocketLike): void;
    };
    mod.registerPreconnected(url, ws);
}
