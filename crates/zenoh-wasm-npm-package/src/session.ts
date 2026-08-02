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

import { isRawConfig, serializeConfig, serializeConfigUpdate, type SessionConfig, type SessionConfigUpdate, type RawConfig, type QueryConsolidation } from './config.js';
import { loadRaw, type RawSession, type RawCongestionControl } from './raw.js';
import { Subscription, type SubscriptionOptions } from './subscription.js';
import { Queryable, type QueryableOptions } from './queryable.js';
import { ReplyStream, type ReplyStreamOptions } from './reply-stream.js';
import { wrapAsync, wrapSessionError, ZenohSessionError } from './errors.js';
import { AsyncMutex, type MutexPriority } from './async-mutex.js';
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
     * Milestone 10-interim — fail-fast opt-in. When `true` (or
     * `'all'`), a wasm-crossing call that finds the mutex held throws
     * `ZenohSessionError('other', 'strict-concurrency: ...')`
     * immediately instead of queueing behind the current holder.
     * Off by default (queueing is the friendlier failure mode for
     * ordinary consumers). Toggle at runtime via
     * `session.setStrictConcurrency(true)` when reproducing a
     * concurrency bug — the error carries the current holder's
     * label so the offending call site is obvious.
     *
     * Milestone 19 — refined granularity. Values:
     *   * `false` (default) — off.
     *   * `true` / `'all'` — throw on every contested acquire, INCLUDING
     *     collisions with the internal pump. Same as pre-M19 `true`.
     *   * `'consumer'` — throw only when a CONSUMER-priority call
     *     (put / subscribe / get / nextSample / ...) collides with
     *     another consumer-priority call. Pump ticks (`system`
     *     priority) neither trip strict mode NOR trigger it against
     *     a consumer that is holding the mutex. This is the recommended
     *     default for a strict-mode consumer that cares about surfacing
     *     accidental cross-thread consumer contention without noise
     *     from the always-on pump.
     *
     * Symmetry note: in `'all'` mode, a NORMAL consumer call issued
     * while the pump holds the mutex WILL throw. In `'consumer'` mode
     * that same collision is silent — the consumer queues normally
     * behind the pump.
     */
    strictConcurrency?: boolean | 'consumer' | 'all';
    /**
     * Milestone 21 — hook fired whenever a wasm-crossing call queues
     * behind another. Complements `strictConcurrency`: strict mode
     * THROWS on the collision (fail-fast for tests), the callback
     * OBSERVES it (metrics, structured logging, alerting) without
     * changing runtime behavior. Both may be set together; the
     * callback fires BEFORE the strict-mode throw so metrics are
     * captured even when the caller sees the exception.
     *
     * Called synchronously from the acquire path with a small info
     * object describing the queueing call and the current holder. Do
     * NOT block or throw inside the callback — it runs on the hot
     * path of every contested wasm crossing. Errors thrown from the
     * callback are swallowed silently to avoid polluting the caller's
     * error surface with an observability bug.
     *
     * @example
     * ```ts
     * const sess = await Session.open(cfg, {
     *   onConcurrencyCollision: (info) => {
     *     metrics.increment('zenoh.mutex.collision', {
     *       waiter: info.waiterLabel,
     *       holder: info.holderLabel ?? 'unknown',
     *       waiter_priority: info.waiterPriority,
     *       holder_priority: info.holderPriority ?? 'none',
     *     });
     *   },
     * });
     * ```
     */
    onConcurrencyCollision?: ConcurrencyCollisionHandler;
    /**
     * Milestone 19 — adaptive empty-poll backoff cap (in ms) for
     * subscription iterators. Overrides the wrapper's default of
     * 200 ms. See `subscription.ts` `MAX_EMPTY_BACKOFF_MS` for the
     * design rationale — 200 ms is empirically the sweet spot for a
     * 30-100 Hz publisher; consumers with tighter latency budgets or
     * unusual scheduler contention may want a lower cap.
     *
     * Values:
     *   * `undefined` (default) → 200 ms cap, exponential growth from
     *     `pollIntervalMs` (default 5 ms) doubling per empty poll.
     *   * A positive number → adaptive backoff caps at this value.
     *     Small values (10-50 ms) trade CPU for latency; large values
     *     (500+ ms) trade latency for CPU.
     *   * `0` → adaptive backoff disabled — the iterator sleeps
     *     exactly `pollIntervalMs` (default 5 ms) between every empty
     *     poll. This restores the pre-M18 behaviour and is useful for
     *     latency-critical workloads that already have OTHER means of
     *     bounding mutex contention.
     *
     * Applies to every subscription created on this Session (the value
     * is threaded through to `Subscription` at construction time).
     */
    adaptiveBackoffMaxMs?: number;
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
    /**
     * Milestone 18 — replay-on-reconnect via a cooperating queryable.
     *
     * When set, after a successful reconnect the wrapper issues a
     * `session.get(replayQueryable.key + '?since=' + cursor)` against
     * a caller-supplied queryable to backfill samples missed during
     * the disconnect window. The queryable is a CONSUMER concern —
     * the wrapper only wires the trigger and yields the replies to
     * the supplied `onReplay` callback (or ignores them if none).
     *
     * See docs/milestone-18-wrapper-polish.md §"Item 7" for the
     * cooperating-queryable protocol suggestion and a worked
     * example. Unset = no replay (M8 baseline: reconnect re-declares
     * subscriptions but samples missed during the gap stay missed).
     */
    replayQueryable?: ReplayQueryableConfig;
}

/**
 * Milestone 18 — configuration for the "backfill missed samples via
 * a cooperating queryable" recipe.
 *
 * The wrapper posts a `get` on `key?since=<cursor>` (URL-style query
 * suffix) after every successful reconnect. The consumer's queryable
 * on the peer receives the query, decodes the `since` parameter, and
 * replies with each buffered sample as an `ok` reply. The wrapper
 * drains the reply stream, invokes `onReplay` for each reply, and
 * updates the cursor.
 *
 * This is intentionally minimal — the wrapper does NOT persist the
 * cursor across sessions, does NOT parse the query parameter, and
 * does NOT know how the peer serializes its backing store. It only
 * wires the reconnect trigger and drains the resulting reply stream.
 * The two sides need to agree on the query-string format and the
 * reply payload shape.
 */
export interface ReplayQueryableConfig {
    /**
     * Base key expression of the cooperating queryable. The wrapper
     * appends `?since=<cursor>` (URL-style) at query time; the peer's
     * queryable parses the suffix. Example:
     * `'sys/replay/subscriber-1'`.
     */
    key: string;
    /**
     * Field name that indicates the cursor in the query-string. The
     * wrapper stringifies the current cursor as `${cursorFieldName}=
     * <value>`. Default `'seq'`. Named per config so a consumer with
     * a wall-clock replay (`t=1712345678`) or a version cursor
     * (`v=42`) can share the same recipe.
     */
    cursorFieldName?: string;
    /**
     * The initial cursor value — passed on the FIRST reconnect
     * before any replay reply has been observed. Default `'0'`.
     */
    initialCursor?: string;
    /**
     * Timeout for the whole replay flow, in ms. Applied to
     * `nextReply()`; when the peer stops emitting replies the
     * wrapper drains no further and returns. Default 5000.
     */
    timeoutMs?: number;
    /**
     * Consumer hook invoked once per replay reply. Both `ok` and
     * `err` reply variants are surfaced; consumers typically care
     * about `ok`. Return the next cursor value (as a string) — the
     * wrapper uses it for the NEXT reconnect's `?since=` suffix. If
     * the handler returns `undefined`, the cursor is unchanged.
     *
     * NB: called sequentially per reply, so a slow handler serializes
     * the drain. Not called under the Session's per-instance mutex —
     * the handler is free to invoke other Session methods (`put`,
     * `subscribe`, another `get`) without deadlocking.
     */
    onReplay?: (reply: import('./reply-stream.js').Reply) => string | undefined | Promise<string | undefined>;
}

/**
 * Milestone 18 — hook invoked when the wrapper finishes a replay
 * drain after reconnect. `info.count` is the number of replies
 * observed; `info.cursor` is the cursor value the wrapper will use
 * on the NEXT reconnect's query.
 */
export type ReplayHandler = (info: { attempt: number; count: number; cursor: string }) => void;

/**
 * Milestone 21 — payload for `onConcurrencyCollision`. Describes one
 * contested acquire of the per-Session mutex.
 *
 * Fields:
 *   * `waiterLabel` — human-readable label from the queuing caller
 *     (e.g. `'session.put(demo/hello)'`, `'subscription.nextSample'`).
 *   * `holderLabel` — the label of the currently-running caller, or
 *     `null` if the mutex was just handed off in the same microtask.
 *   * `waiterPriority` / `holderPriority` — `'system'` (pump) vs
 *     `'normal'` (consumer). Useful for filtering out pump-vs-
 *     consumer collisions from consumer-vs-consumer noise, mirroring
 *     the `'consumer'` strict-concurrency mode.
 *   * `timestampMs` — wall-clock ms at collision observation, useful
 *     for correlating with sampled logs.
 */
export interface ConcurrencyCollisionInfo {
    waiterLabel: string;
    holderLabel: string | null;
    waiterPriority: MutexPriority;
    holderPriority: MutexPriority | null;
    timestampMs: number;
}

/** Milestone 21 — see `OpenOptions.onConcurrencyCollision`. */
export type ConcurrencyCollisionHandler = (info: ConcurrencyCollisionInfo) => void;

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
     * Under M19-upstream (patch 0027), `dropped` is the AGGREGATE
     * total — every downstream drop event bumps it, regardless of
     * whether the msg was going to a single dst (pure client-outbound
     * wire congestion) or being fanned out to multiple subscribers
     * (router-side re-broadcast). Use `subscriberDrops` below to
     * isolate the fan-out subset; compute
     * `dropped - subscriberDrops` for the pure single-destination
     * client-outbound subset.
     *
     * Prior to M19, this field also carried the caveat that it did
     * NOT track ROUTER-SIDE re-broadcast drops. That gap is now
     * closed for the LOCAL mini-router (peer mode): a wasm session
     * fanning out to more than one in-runtime destination will see
     * its fan-out drops reflected in `subscriberDrops`. Remote-router
     * fan-out drops (msgs already handed off to the wire) remain
     * silent — see docs/milestone-19-upstream-rebroadcast-drop.md
     * for the exact scope and what still requires an
     * application-level ack channel.
     */
    dropped: bigint;
    /**
     * Milestone 19-upstream — count of Push messages this session
     * originated that were dropped downstream WHILE being fanned-out
     * to more than one destination. Isolates the router-side
     * re-broadcast case (some subscriber's face-out TX pipeline
     * refused a fanned-out copy) from the single-destination
     * client-outbound wire drop that `dropped` alone captures.
     *
     * Sourced from upstream Zenoh patch 0027 (adds
     * `Face::rebroadcast_drops: AtomicU64` and exposes it through
     * `Primitives::rebroadcast_drop_count()`). `0n` when running
     * against a pre-M19 runtime whose `put-stats` WIT record has
     * no `subscriber-drops` field.
     *
     * Invariant: `subscriberDrops <= dropped`. Callers can derive
     * `dropped - subscriberDrops` for the pure single-destination
     * client-outbound subset.
     *
     * Scope caveats: only counts fan-out drops that happen INSIDE
     * this session's LOCAL mini-router (peer-mode in-process
     * destinations). Fan-out drops that happen on a REMOTE router
     * after the wire hand-off remain silent — the publisher's
     * counter has no way to observe them without an
     * application-level ack channel. See
     * docs/milestone-19-upstream-rebroadcast-drop.md for the full
     * analysis, including what a per-subscriber breakdown or a
     * drop-reason enum would still require.
     */
    subscriberDrops: bigint;
    /**
     * Milestone 20-upstream / Milestone 21 wrapper — per-recipient
     * drop breakdown. Keys are the destination face's ZID (lowercase
     * hex); values are the drop count charged to that subscriber
     * since the last `resetPutStats` (or since session open). An
     * empty `Map` here on a modern runtime means every fanned-out
     * copy has been accepted so far; entries with zero counts are
     * ELIDED by the underlying store (patch 0029's
     * `push_drops_per_subscriber` DashMap only inserts on the first
     * drop for that ZID).
     *
     * Sourced from upstream Zenoh patch 0029
     * (`Face::push_drops_per_subscriber: DashMap<ZenohIdProto,
     * AtomicU64>`). On pre-M20 raw runtimes the field is an empty
     * `Map`; the wrapper feature-detects and coerces `undefined` /
     * `null` at the raw boundary to `new Map()` for a stable
     * downstream shape.
     *
     * Invariant when all patches present:
     * `sum(entries.values()) == subscriberDrops`.
     */
    dropsBySubscriber: Map<string, bigint>;
    /**
     * Milestone 20-upstream / Milestone 21 wrapper — per-reason
     * breakdown of dropped puts, enriched by M22-upstream
     * (patch 0030). Slot names track upstream's `DropReason` enum.
     *
     * After M22-upstream three slots can be non-zero:
     * - `queueFull`: destination transport queue rejected
     *   (fire-and-forget congestion drop).
     * - `faceClosed`: destination transport's weak arc failed to
     *   upgrade at send time (the underlying transport was closed
     *   between route capture and send). Also charged when a
     *   namespace-wrapped destination's namespace filter rejects
     *   the message.
     * - `other`: interceptor chain rejected the message before it
     *   reached the transport (ACL / QoS policy drop). Also the
     *   catch-all for future variants.
     *
     * The remaining two slots — `unknownSubscriber` and `timeout` —
     * remain reserved. `unknownSubscriber` is not a drop in Zenoh's
     * push model (publishing to a keyexpr with no subscribers is a
     * routing no-op, not a drop). `timeout` has no natural bump
     * site under the current fire-and-forget send shape and is
     * currently collapsed into `queueFull` at the transport layer.
     *
     * On pre-M20 raw runtimes every slot is `0n`; on pre-M22 raw
     * runtimes only `queueFull` is non-zero. Consumers wanting
     * `queueFull != 0 => congestion signal, faceClosed != 0 =>
     * teardown-race, other != 0 => policy-drop` semantics get
     * exactly that on modern runtimes and a benign always-zero
     * shape on older ones.
     *
     * Invariant when all patches present:
     * `queueFull + faceClosed + unknownSubscriber + timeout + other
     * == dropped`.
     */
    dropsByReason: {
        /** Transport-queue full (fire-and-forget congestion drop). */
        queueFull: bigint;
        /** Destination transport arc dropped between route capture and send; or namespace filter reject. */
        faceClosed: bigint;
        /** Reserved: not a drop in Zenoh's push model. */
        unknownSubscriber: bigint;
        /** Reserved: no natural bump site under fire-and-forget send. */
        timeout: bigint;
        /** Interceptor / ACL rejected before transport; also catch-all. */
        other: bigint;
    };
    /**
     * Milestone 23-lru — number of destination-ZID entries that
     * have been evicted from the bounded per-subscriber drop map
     * since the last `resetPutStats()` (or since session open).
     *
     * Upstream patch 0031 caps the per-subscriber drop map at 256
     * entries with an LRU (least-recently-incremented) eviction
     * policy so a churny workload with unbounded unique subscriber
     * ZIDs can't grow the router-side map without bound. A non-
     * zero value here means:
     *
     *   * The workload's unique-subscriber-with-drops cardinality
     *     exceeded the 256-entry cap since the last reset.
     *   * Per-subscriber drop counts for the evicted subscribers
     *     are LOST for the current observation window — they will
     *     not appear in `dropsBySubscriber`.
     *   * The aggregate `dropped` counter STILL includes drops
     *     attributed to evicted subscribers, so:
     *     `sum(dropsBySubscriber.values()) +
     *      drops-attributed-to-evicted-subscribers == dropped`.
     *     The second term is unobservable per-ZID; you only see
     *     it in the aggregate.
     *
     * Consumers observing a rising `dropsBySubscriberEvicted` know
     * the cap is too low for the workload and can plan the M24
     * followup (configurable cap or per-shard cap). `0n` on a
     * pre-M23 runtime whose raw shape has no
     * `dropsBySubscriberEvicted` property.
     */
    dropsBySubscriberEvicted: bigint;

    /**
     * Milestone 23-epoch-reset — cursor stamped by the most recent
     * `Session.resetPutStatsAtEpoch(epoch)` call, or `0n` when
     * either that method was never called on this session or
     * only the plain unstamped `Session.resetPutStats()` variant
     * was used (that variant deliberately leaves this slot
     * alone, so a consumer that mixes both variants sees a `0n`
     * snapshot for the plain reset).
     *
     * Sourced from upstream Zenoh patch 0032 (adds
     * `Face::reset_epoch: AtomicU64` + `Session::reset_epoch()`).
     * `0n` on pre-M23 raw runtimes; the wrapper feature-detects
     * and coerces `undefined` at the raw boundary to `0n` for a
     * stable downstream shape.
     *
     * ## Consumer usage
     *
     * Callers pair `resetEpoch` with the drop counters
     * (`dropped`, `dropsByReason.*`, `dropsBySubscriber`) to
     * distinguish "42 drops since session open" from "42 drops
     * since epoch N." Typical shape: at the start of a workload
     * phase, call `resetPutStatsAtEpoch(epochN)`; on every
     * subsequent `putStats()` snapshot, check `resetEpoch` to
     * confirm the counters are being read against the expected
     * baseline (a rolling-restart scenario, a peer reconnect,
     * or a concurrent consumer that also issues its own resets
     * can otherwise surprise a caller that assumes its
     * `resetPutStats` was the last one).
     *
     * ## `0n` sentinel
     *
     * `0n` is the "unset" sentinel — callers that need to
     * distinguish "epoch 0 was explicitly stamped" from "no
     * epoch was ever stamped" MUST NOT use `0n` as a live epoch
     * (same convention `lastPutTimestampNs` uses for
     * `undefined`).
     */
    resetEpoch: bigint;

    /**
     * Milestone 30-wit-observability — effective total cap on
     * this session's source-face `push_drops_by_subscriber` LRU
     * container. Reflects any live `Session.updateConfig({
     * observability: { dropsBySubscriberCap: N }})` call that
     * has happened since session open (via patch 0044 /
     * M28-live-config-hook + patch 0040 / `resize_cap`).
     *
     * Sourced from a new upstream
     * `Primitives::push_drops_by_subscriber_cap` accessor (default
     * returns 0; `Face` overrides with `cap_per_shard * SHARDS`).
     * Sets the ceiling for `dropsBySubscriber.size` — once the
     * per-subscriber map fills to this many unique ZIDs, further
     * fresh drop-victims trigger LRU eviction and bump
     * `dropsBySubscriberEvicted`.
     *
     * ## Rounding
     *
     * The reported value can differ slightly from the value
     * passed to `updateConfig` because the total cap is rounded
     * up to a per-shard multiple via `cap.div_ceil(SHARDS) *
     * SHARDS` (SHARDS = 16). Examples:
     *   * `updateConfig(500)` reports back `512n` (16 × 32).
     *   * `updateConfig(512)` reports back `512n` (unchanged).
     *   * `updateConfig(1000)` reports back `1008n` (16 × 63).
     *
     * See the `BoundedDropsBySubscriber` type-level doc in
     * `upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`
     * for the rounding rationale.
     *
     * ## Consumer usage
     *
     * Probes verifying an `updateConfig` cap flip observe this
     * field directly rather than trying to trigger a real
     * eviction storm to see `dropsBySubscriberEvicted` move — the
     * cap update is applied synchronously by
     * `TablesLock::update_config`, but eviction only fires on
     * actual overflow (which a benign put+subscribe workload
     * won't produce).
     *
     * ## Fallback
     *
     * `0n` on pre-M30 raw runtimes whose transpiled shape lacks
     * `dropsBySubscriberCap` — the wrapper feature-detects and
     * coerces `undefined` to `0n` at the boundary. Consumers can
     * distinguish "cap not exposed" from "cap explicitly 0" via
     * version detection at the wrapper layer.
     */
    dropsBySubscriberCap: bigint;

    /**
     * Milestone 33-dropnotice — REMOTE-router aggregate of
     * downstream drops observed for THIS publisher's face on the
     * router it connects to, sourced from `DropNotice` frames the
     * router flushes to this session via the M33 receiver plumbing.
     *
     * Distinct from `dropped` (M18/M19/M22 — this session's
     * LOCAL mini-router drops): `remoteDropped` closes the
     * "remote-router drops invisible to publisher" gap that has
     * been documented since M17-bc. See the M32 remote-router
     * design doc (`docs/milestone-32-remote-router-design.md`) for
     * the four-option enumeration and Option B recommendation,
     * and `docs/milestone-33-dropnotice.md` for the M33 landing.
     *
     * ## When it's zero
     *
     * `remoteDropped` reads `0n` in ALL of these situations:
     *   * The session is talking to a pre-M33 router (no
     *     DropNotice frames ever arrive).
     *   * The remote router has not seen any drops on this
     *     publisher's face since session open.
     *   * The M33 landed the aggregator + callback + Session
     *     counters but the actual on-wire DropNotice frame
     *     delivery (M34) is not yet installed on this
     *     deployment's routers.
     *
     * The wrapper cannot distinguish those cases at this
     * accessor level — a probe can call `remoteDropNoticeCount`
     * (below) to check whether the delivery pipeline is alive.
     *
     * ## Reset
     *
     * `resetPutStats` and `resetPutStatsAtEpoch` also clear
     * `remoteDropped` (and its `remoteDropsByReason` breakdown +
     * the `remoteDropNoticeCount` counter). This keeps "reset
     * every drop counter" symmetric between local and remote
     * attribution — a consumer that has just re-anchored their
     * observation window doesn't need to remember to zero the
     * remote counters separately.
     *
     * ## Fallback
     *
     * `0n` on pre-M33 raw runtimes whose transpiled shape lacks
     * `remoteDropped` — the wrapper feature-detects and coerces
     * `undefined` to `0n` at the boundary.
     */
    remoteDropped: bigint;

    /**
     * Milestone 33-dropnotice — per-reason breakdown of the
     * running `remoteDropped` total. Same slot order and
     * semantics as `dropsByReason` above (M20 / DropReason
     * discriminant order): `queueFull`, `faceClosed`,
     * `unknownSubscriber`, `timeout`, `other`. Stack them
     * side-by-side to visualize "how much of my downstream
     * congestion is coming from THIS session vs. from the
     * remote fan-out."
     *
     * Zero on every slot when `remoteDropped == 0n`. Reset by
     * `resetPutStats` alongside the other drop counters.
     */
    remoteDropsByReason: {
        queueFull: bigint;
        faceClosed: bigint;
        unknownSubscriber: bigint;
        timeout: bigint;
        other: bigint;
    };

    /**
     * Milestone 33-dropnotice — number of DropNotice frames the
     * session has successfully applied to `remoteDropped` /
     * `remoteDropsByReason` since session open (or since the most
     * recent `resetPutStats`).
     *
     * Diagnostic-only field. Because the router-side aggregator
     * elides zero-delta notices (see M32 design doc §Performance
     * overhead), a nonzero `remoteDropNoticeCount` implies at
     * least one drop was carried across the wire — the counter
     * lets a probe confirm the notice pipeline is alive even
     * when `remoteDropped` happens to be zero (rare).
     *
     * Reset alongside the counters. Zero on pre-M33 raw
     * runtimes.
     */
    remoteDropNoticeCount: bigint;
}

/**
 * Milestone 30-wit-observability — per-put congestion-control
 * override, accepted by `Session.putWithOptions`. Mirrors upstream
 * `zenoh_protocol::core::CongestionControl` (see the
 * `CongestionControl::DEFAULT_PUSH` doc-comment upstream for the
 * per-variant story):
 *
 *   * `'block'` — publisher waits when the downstream queue is
 *     full. No drop, no timeout — highest latency under
 *     congestion but the sample always makes it out.
 *   * `'drop'` — upstream default for Push traffic; publisher
 *     discards the sample if the queue is full. Charges
 *     `putStats().dropsByReason.queueFull`.
 *   * `{ blockFirst: waitBeforeDropMs }` — publisher waits up to
 *     a transport-layer `wait_before_drop` deadline, then drops
 *     if the queue is still full. Timeout drops charge
 *     `putStats().dropsByReason.timeout` (patch 0046,
 *     M29-widen-schedule).
 *
 * The `blockFirst` field is documented as a hint. Upstream 1.9.0
 * does NOT consume it — the wait budget lives on the transport
 * manager as a session-wide config knob
 * (`qos.publication.congestion_control.drop.wait_before_drop`).
 * Passing a value here is forward-compat for a future upstream
 * extension that promotes `wait_before_drop` to a per-put
 * override; today the wire behaviour is identical for every
 * positive value. Callers who want a specific wait deadline
 * should configure it on the zenohd side.
 */
export type CongestionControl =
    | 'block'
    | 'drop'
    | { blockFirst: number };

/**
 * Milestone 38-gate-audit-wit + M40-cadence-stats-surface (patch
 * 0061) — DropNotice wire-flush gate-outcome AND per-face cadence
 * for a single face on this session's local mini-router. Returned
 * as an array by `Session.dropNoticeGateStats()`.
 *
 * The `outcome` string is the wrapper's ergonomic projection of the
 * upstream four-way `u8` (patches 0054 M37-gate-audit + 0058
 * M39-gate-outcome-widen):
 *
 *   * `'on-capable'` — wire-flush task WAS spawned (resolved cadence
 *     Some AND peer advertised the M36 `SupportsDropNotice` bit).
 *   * `'off-non-capable'` — peer did NOT advertise capability. The
 *     router silently suppresses OAM emit for this face because the
 *     peer would drop the unknown OAM id. HIGHEST precedence per
 *     M39 — peer incapability trumps every cadence knob.
 *   * `'off-cadence-zero'` — the operator set
 *     `observability.drop_notice_cadence_ms = 0` (global disable)
 *     AND no per-face override applies. Ambient default off.
 *   * `'off-per-face-override-zero'` (M39-gate-outcome-widen, patch
 *     0058) — a per-face override in
 *     `observability.drop_notice_face_cadence_overrides` explicitly
 *     set this face's cadence to 0. Distinguishes an operator's
 *     targeted per-face silence from the `off-cadence-zero` blanket
 *     disable so dashboards can label "chatty face silenced"
 *     separately from "observability disabled". Wins over
 *     `off-cadence-zero` (more specific > general); loses to
 *     `off-non-capable`.
 *   * `'unknown'` — a numeric outcome the wrapper does not
 *     recognize. Emitted for forward-compat with a hypothetical
 *     future upstream patch that widens the encoding again; probes
 *     that need the raw byte should peek at `outcomeCode`.
 *
 * `outcomeCode` is the raw `u8` verbatim — kept alongside the
 * ergonomic tag so a downstream metrics exporter can label its
 * time-series with the numeric encoding without re-parsing the
 * string.
 *
 * `cadenceMs` (M40-cadence-stats-surface, patch 0061) — the CURRENT
 * wire-flush cadence for this face in milliseconds. `0n` is the
 * "no wire-flush task is running" M37 sentinel — surfaced verbatim
 * for every off-variant AND for the pre-M35 case where cadence was
 * never populated. Positive values are the tick cadence the running
 * task uses; a live `updateConfig` retune between two consecutive
 * snapshots shows up here within one tick. Correlates with
 * `outcome`: an `on-capable` face MUST have `cadenceMs > 0n`; every
 * off-variant MUST have `cadenceMs === 0n`. Dashboards can plot
 * cadence-over-time per face without a second WIT call.
 *
 * See docs/milestone-37-gate-audit.md for the router-side counter
 * story, docs/milestone-38-gate-audit-wit.md for the WIT wrapper
 * design, and docs/milestone-40-cadence-stats-surface.md for the
 * cadence-widening rationale + ABI-break note.
 */
export interface DropNoticeGateStat {
    faceId: bigint;
    outcome:
        | 'on-capable'
        | 'off-non-capable'
        | 'off-cadence-zero'
        | 'off-per-face-override-zero'
        | 'unknown';
    outcomeCode: number;
    cadenceMs: bigint;
}

/**
 * Milestone 42-face-cadence-history (patch 0062) — one entry of the
 * bounded per-face cadence-transition history ring, surfaced by
 * `Session.dropNoticeCadenceHistory(faceId)`. Companion to
 * `DropNoticeGateStat.cadenceMs` (M40): that field carries the
 * CURRENT per-face cadence; this record represents ONE of the past
 * transitions the router has stamped for a face, so operators can
 * reconstruct a cadence flap even if no scraper was polling at the
 * flap instant.
 *
 * Rationale: `dropNoticeGateStats().cadenceMs` alone is insufficient
 * for post-hoc diagnosis — a face whose cadence went
 * `250 → 500 → 250` inside the polling gap looks identical to a face
 * that never moved. The history ring reconstructs the transition
 * sequence.
 *
 * `timestampMs` — milliseconds since the Unix epoch at the moment
 * the transition was recorded on the router. Same wall-clock anchor
 * `PutStats.lastPutTimestampNs` uses one layer up (nanoseconds
 * there vs milliseconds here — the ring's ms resolution is fine for
 * cadence-transition granularity; retunes are operator-scale
 * events, not sub-ms events). A pathological pre-1970 router clock
 * surfaces as `0n` verbatim rather than throwing.
 *
 * `cadenceMs` — the cadence written into the router's per-face
 * atomic at this transition. `0n` mirrors the M37 "no wire-flush
 * task running" sentinel; any positive value is the ms tick cadence
 * the running task uses. Adjacent equal-cadence entries are
 * legitimate — a `0 → 0` `updateConfig` walk still records the
 * operator's intent.
 *
 * Entries in the returned array are ordered oldest-first. The
 * ring's cap (16 at time of writing) is a router implementation
 * detail — the wrapper reports whatever the accessor returned
 * without asserting on the exact bound. Older transitions drop off
 * the oldest end as new transitions push in.
 *
 * See docs/milestone-42-face-cadence-history.md for the full
 * design story, including the write-hook rationale and the
 * "always-off face returns empty history" honesty note.
 */
export interface CadenceHistoryEntry {
    timestampMs: bigint;
    cadenceMs: bigint;
}

/**
 * Milestone 18 — options for `Session.putBackoff`. Delivered-once
 * put with a wrapper-side backoff loop that treats plateauing
 * `totalPuts` OR a rising `putErrors` counter as a backpressure
 * signal.
 *
 * The primitive is deliberately conservative: it does NOT try to
 * infer router-side congestion drop rates (upstream Zenoh 1.9.0 does
 * not surface those to `Session::put`; see M16-a friction #4). What
 * it detects is:
 *
 *   * A wrapper-side error that raised through `put` — treated as
 *     "backpressure at the ABI" (session closed mid-flight, transport
 *     manager error, etc.), retried after a backoff.
 *   * A single `put` returning success while `totalPuts` didn't
 *     advance — this cannot happen structurally (the counter is
 *     incremented in the wrapper before dispatch) but the check is
 *     kept as a defensive tripwire in case a future implementation
 *     changes the ordering.
 *
 * The consumer surface is close to what an application would write
 * itself; the value of shipping it in the wrapper is (a) it uses the
 * "canonical" backoff shape (exp 100 → 5000ms, jittered) so consumers
 * don't reinvent it and (b) it gives a single place to change if a
 * future WIT extension provides a real per-put drop signal.
 */
export interface PutBackoffOptions {
    /**
     * Maximum total attempts before giving up. Default 5. The FIRST
     * attempt counts (i.e., `maxAttempts: 1` is "try once, don't
     * retry"). Set to `Infinity` for unbounded retry.
     */
    maxAttempts?: number;
    /**
     * Initial backoff delay in milliseconds. Doubles on each
     * consecutive failure (capped at `maxBackoffMs`). Default 100.
     */
    initialBackoffMs?: number;
    /**
     * Maximum backoff delay in milliseconds. Default 5000.
     */
    maxBackoffMs?: number;
    /**
     * Optional per-attempt hook, invoked BEFORE each attempt (attempt
     * index 1..maxAttempts). Useful for logging / observability. Not
     * awaited — errors are swallowed. On the first attempt
     * `lastError` is `undefined`; on subsequent attempts it holds the
     * previous attempt's rejection.
     */
    onAttempt?: (info: { attempt: number; backoffMs: number; lastError?: unknown }) => void;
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
     *
     * Milestone 18 — optional `priority` band (default `'normal'`).
     * Consumer resource classes should almost always use the default;
     * `'system'` is reserved for the internal pump (see
     * `docs/milestone-18-wrapper-polish.md`).
     */
    runGuarded<T>(label: string, fn: () => Promise<T>, priority?: MutexPriority): Promise<T>;
    /**
     * Milestone 19 — Session-level default for the subscription
     * iterator's adaptive-backoff cap (in ms). Resource classes that
     * do adaptive polling (currently just `Subscription`) fall back
     * to this when their own per-instance option is unset.
     * `undefined` uses the module-level default (200 ms); `0`
     * disables adaptive backoff.
     */
    readonly adaptiveBackoffMaxMs?: number;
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
    private replayHandlers: ReplayHandler[] = [];
    /**
     * @internal — M18 replay cursor. Persists across reconnects;
     * updated by `onReplay` callback return values. Initial value
     * comes from `ReplayQueryableConfig.initialCursor` (default '0').
     */
    private replayCursor: string = '0';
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
     * @internal — M21 — mirror of `options.onConcurrencyCollision`
     * after `open`. Fired from `runGuarded` on every contested
     * acquire; may also be set at runtime via
     * `setConcurrencyCollisionHandler`. `null` when no handler is
     * installed (the hot path skips the whole notification block).
     */
    private collisionHandler: ConcurrencyCollisionHandler | null = null;
    /**
     * @internal — mirror of `options.strictConcurrency` after `open`.
     * Mutable at runtime via `setStrictConcurrency`.
     *
     * Milestone 19 — refined into a 3-state enum. `'off'` disables;
     * `'all'` catches every contested acquire (including pump-vs-
     * consumer collisions, matching pre-M19 `true`); `'consumer'` only
     * catches consumer-vs-consumer contention and lets pump
     * collisions pass silently. See `strictConcurrency` on
     * `OpenOptions` for the design rationale.
     */
    private strictConcurrencyMode: 'off' | 'consumer' | 'all' = 'off';
    /**
     * @internal — M19 — override for the adaptive-backoff cap on
     * subscription iterators (in ms). `undefined` uses the default
     * (`MAX_EMPTY_BACKOFF_MS` = 200); `0` disables adaptive backoff;
     * a positive number caps the exponent at that value.
     *
     * Publicly readable via the `adaptiveBackoffMaxMs` getter so
     * `Subscription` (through the `SessionGate` interface) can pull
     * the Session-level default at construction time.
     */
    private _adaptiveBackoffMaxMs?: number;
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
     * @internal — M18 pump-in-flight guard. True while a pump acquire
     * is either queued or actively running. Prevents `setInterval`
     * ticks that fire faster than one pump can complete from stacking
     * up in the system-priority queue and starving normal waiters
     * beyond the fairness-quota bleed point. The pump duration is
     * bounded by the wake window (~800ms empirical) which exceeds the
     * 500ms interval — without this guard, every tick queues a fresh
     * pump and consumer calls only run when the fairness quota bleeds.
     */
    private pumpInFlight = false;
    /**
     * @internal — M17-bc — one-shot flag so a `putStats()` caller on
     * a pre-M17-bc raw runtime gets exactly one warning instead of
     * flooding the console on every poll.
     */
    private warnedNoPutStats = false;
    /**
     * @internal — M21 wrapper — one-shot flag so a `resetPutStats()`
     * caller on a pre-M20-upstream raw runtime gets exactly one
     * warning instead of flooding the console.
     */
    private warnedNoResetPutStats = false;
    /**
     * @internal — M23 wrapper — one-shot flag so a
     * `resetPutStatsAtEpoch()` caller on a pre-M23 raw runtime
     * gets exactly one warning instead of flooding the console.
     * Independent of `warnedNoResetPutStats` — the two methods
     * degrade separately.
     */
    private warnedNoResetPutStatsAtEpoch = false;
    /**
     * @internal — M29 wrapper — one-shot flag so an
     * `updateConfig()` caller on a pre-M29 raw runtime gets
     * exactly one warning instead of flooding the console.
     * Independent of the other reset-stats warn-once flags —
     * `updateConfig` degrades separately (a pre-M29 raw runtime
     * may still have every M20-through-M23 method).
     */
    private warnedNoUpdateConfig = false;
    /**
     * @internal — M30 wrapper — one-shot flag so a
     * `putWithOptions()` caller on a pre-M30 raw runtime gets
     * exactly one warning instead of flooding the console.
     * Independent of every other warn-once flag — `putWithOptions`
     * degrades separately (pre-M30 raw runtimes still have every
     * other M20/M23/M29 method; only the per-call CongestionControl
     * override is missing).
     */
    private warnedNoPutWithOptions = false;
    /**
     * @internal — M38 wrapper — one-shot flag so a
     * `dropNoticeGateStats()` caller on a pre-M38 raw runtime gets
     * exactly one warning instead of flooding the console.
     * Independent of every other warn-once flag — pre-M38 raw
     * runtimes still have every other M20/M23/M29/M30/M33 method;
     * only the gate-audit accessor is missing.
     */
    private warnedNoDropNoticeGateStats = false;
    /**
     * @internal — M42 wrapper — one-shot flag so a
     * `dropNoticeCadenceHistory()` caller on a pre-M42 raw runtime
     * gets exactly one warning instead of flooding the console.
     * Independent of every other warn-once flag — pre-M42 raw
     * runtimes still have every other M20/M23/M29/M30/M33/M38/M40
     * method; only the per-face cadence history accessor is missing.
     */
    private warnedNoDropNoticeCadenceHistory = false;

    /** @internal — construct via `Session.open`. */
    private constructor(raw: RawSession, snapshot: OpenSnapshot) {
        this.raw = raw;
        this.snapshot = snapshot;
        this.debugConcurrency = snapshot.options.debugConcurrency === true;
        // M19 — normalize strictConcurrency to the internal 3-state
        // enum. Boolean values map to the pre-M19 shape:
        //   * true  → 'all' (existing behaviour: every contested acquire
        //     throws, including pump-vs-consumer collisions).
        //   * false → 'off'.
        // String values map through 1:1.
        this.strictConcurrencyMode = normalizeStrictConcurrency(snapshot.options.strictConcurrency);
        this._adaptiveBackoffMaxMs = snapshot.options.adaptiveBackoffMaxMs;
        this.collisionHandler = snapshot.options.onConcurrencyCollision ?? null;
        // M18: seed the replay cursor from config if provided.
        const rq = snapshot.options.reconnect?.replayQueryable;
        if (rq?.initialCursor !== undefined) {
            this.replayCursor = rq.initialCursor;
        }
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
        //   * mode='router' → pump ON (M26 flip — patch 0038 promotes
        //     wasm router mode to first-class for Chord multi-hop
        //     routing; router HAT's linkstate flooder + tree
        //     computation worker need Application driven the same
        //     way peer HAT does. Pre-M26 this defaulted OFF; the
        //     old behaviour is available via explicit `pump: false`).
        //   * mode unset → treat as client-ish; upstream default is
        //     'peer' but for the wasm consumer surface, the observed
        //     failure mode of leaving pump off is worse than the
        //     observed cost of leaving it on (~0.1% CPU idle per the
        //     M15 measurement). Default ON.
        //
        // Explicit `pump: false` still disables. Explicit `pump: true`
        // still enables. See docs/milestone-16c-wake-polish.md
        // §"Auto-enable pump" and docs/milestone-26-wasm-router.md
        // §"pump-default flip" for the M26 rationale.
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
    async putWithOptions(
        keyExpr: string,
        payload: Uint8Array | string,
        options?: { congestionControl?: CongestionControl },
    ): Promise<void> {
        this.guardOpen();
        const bytes = typeof payload === 'string'
            ? new TextEncoder().encode(payload)
            : payload;
        const rawCc = options?.congestionControl !== undefined
            ? congestionToRaw(options.congestionControl)
            : undefined;
        // Pre-M30 fallback: no putWithOptions on the raw side. Warn
        // once, then dispatch through plain `put` — that path uses
        // the upstream default (CongestionControl::Drop for Push),
        // matching what the M30 probe expects when it cannot force
        // BlockFirst.
        if (typeof this.raw.putWithOptions !== 'function') {
            if (!this.warnedNoPutWithOptions) {
                this.warnedNoPutWithOptions = true;
                // eslint-disable-next-line no-console
                console.warn(
                    '[zenoh-wasm] Session.putWithOptions: raw runtime is pre-M30; ' +
                    'falling back to plain put() and dropping the congestion-control override. ' +
                    'Re-run regen-runtime.sh to enable.',
                );
            }
            await this.runGuarded(
                `session.put(${keyExpr}) [putWithOptions-fallback]`,
                async () => wrapAsync(async () => await this.raw.put(keyExpr, bytes)),
            );
            return;
        }
        const rawFn = this.raw.putWithOptions.bind(this.raw);
        await this.runGuarded(
            `session.putWithOptions(${keyExpr})`,
            async () => wrapAsync(async () => await rawFn(keyExpr, bytes, rawCc)),
        );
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
    async putBackoff(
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
            const beforeStats = await this.putStats();
            try {
                await this.put(keyExpr, payload);
                const afterStats = await this.putStats();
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
    async putWithAck(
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
        this.guardOpen();
        const timeoutMs = options.timeoutMs && options.timeoutMs > 0
            ? options.timeoutMs
            : 5000;

        // Step 1: emit the put. Any error here propagates as-is —
        // ack-timeout is a distinct condition (put succeeded, no
        // peer answered).
        await this.put(keyExpr, payload);

        // Step 2: query the peer. Modelled on closeWithAck's shape
        // (see that method's implementation for the reply-stream
        // draining rationale).
        const replies = await this.get(options.peerKey, undefined, {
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
    async putWithAckBackoff(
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
        this.guardOpen();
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
                const res = await this.putWithAck(keyExpr, payload, {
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
                // M33-dropnotice — unset sentinels when raw side is
                // pre-M17-bc (or, more likely, pre-M33 — see the
                // wrapper `PutStats.remoteDropped` doc for the
                // "zero means" story).
                remoteDropped: 0n,
                remoteDropsByReason: {
                    queueFull: 0n,
                    faceClosed: 0n,
                    unknownSubscriber: 0n,
                    timeout: 0n,
                    other: 0n,
                },
                remoteDropNoticeCount: 0n,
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
            // M33-dropnotice — REMOTE-router drop counters sourced
            // from DropNotice frames applied to the Session's
            // receiver plumbing. `??` defaulting for pre-M33 raw
            // runtimes whose transpiled shape lacks these fields —
            // see the wrapper `PutStats.remoteDropped` doc for the
            // full "zero means" story (fallback path or actual
            // "no drops observed").
            remoteDropped: raw.remoteDropped ?? 0n,
            remoteDropsByReason: (() => {
                const r = raw.remoteDropsByReason;
                return {
                    queueFull: r?.queueFull ?? 0n,
                    faceClosed: r?.faceClosed ?? 0n,
                    unknownSubscriber: r?.unknownSubscriber ?? 0n,
                    timeout: r?.timeout ?? 0n,
                    other: r?.other ?? 0n,
                };
            })(),
            remoteDropNoticeCount: raw.remoteDropNoticeCount ?? 0n,
        };
    }

    /**
     * Milestone 20-upstream / Milestone 21 wrapper — zero the
     * guest-side drop counters (`dropped`, `subscriberDrops`, every
     * slot of `dropsByReason`, and every entry of `dropsBySubscriber`).
     *
     * ## What clears
     *
     * These fields on the NEXT `putStats()` snapshot are zeroed:
     *
     *   * `dropped` — aggregate downstream-drop counter.
     *   * `subscriberDrops` — router-side fan-out drop subset.
     *   * `dropsBySubscriber` — the per-ZID map (drained; consumers
     *     see an empty `Map` until the first fresh drop repopulates
     *     an entry).
     *   * `dropsByReason.queueFull` / `.faceClosed` /
     *     `.unknownSubscriber` / `.timeout` / `.other` — every slot.
     *
     * ## What does NOT clear
     *
     * These are wrapper-owned "since-session-open" counters and are
     * INTENTIONALLY preserved across `resetPutStats` — consumers
     * expect them monotonic across the whole session lifetime:
     *
     *   * `totalPuts` — running lifetime count of `put()` calls.
     *   * `putErrors` — running lifetime count of `put()` rejections.
     *   * `lastPutTimestampNs` — nanoseconds-since-epoch of the most
     *     recent successful `put`.
     *
     * If your metric plot needs a monotonic reset for those too,
     * capture them before `resetPutStats` and subtract on subsequent
     * reads (the wrapper does NOT ship a "clear everything" variant
     * because a monotonic totalPuts is load-bearing for at least
     * `putBackoff`'s advance-detection heuristic).
     *
     * ## Race semantics
     *
     * Reset is NOT atomic with respect to concurrent `put` calls:
     *
     *   * A `put()` in flight while `resetPutStats()` executes may
     *     bump a counter that then reads slightly non-zero on the
     *     next `putStats()` call. The observed non-zero value is
     *     bounded by the number of concurrent puts that straddle
     *     the reset — usually a handful, sometimes zero.
     *   * A `putStats()` call issued between `resetPutStats()`
     *     scheduling and the guest clearing the atomics MAY read
     *     the pre-reset values.
     *   * The wrapper's diff-based helpers (`PutStatsRateReporter`)
     *     clamp negative deltas to zero so a mid-window reset does
     *     not surface as a downward spike on rate plots.
     *
     * These semantics match upstream's `Session::reset_put_stats`
     * contract (patch 0029): the reset is a best-effort observability
     * primitive, not a barrier. A strict atomic snapshot-reset would
     * need a lock over the increment site that would perturb the
     * per-put latency budget the counters were designed to stay out
     * of.
     *
     * ## Recommended usage
     *
     *   * Call `resetPutStats()` at known-quiescent points
     *     (application-controlled epochs, e.g. "end of a workload
     *     phase") to zero the drop counters at a moment when the
     *     race window is empty.
     *   * For windowed rates (drops/sec, per-subscriber drop rate,
     *     per-reason breakdown over the last N ms), use
     *     `PutStatsRateReporter` — it computes deltas between
     *     snapshots without a reset, so mid-window puts are not
     *     racy against a reset that never happens.
     *   * For lifetime totals, keep reading `totalPuts` etc. — they
     *     survive any reset.
     *
     * ## Runtime routing
     *
     * Not routed through the per-session mutex — matches the
     * `putStats()` design decision to keep counter reads/writes
     * outside of any WIT call the caller is trying to observe.
     *
     * Falls back to a warn-once no-op when the raw runtime doesn't
     * expose `resetPutStats` (pre-M20 transpiled artifact). Consumers
     * writing forward-compatible code can call this in a loop without
     * a runtime exception on older artifacts.
     *
     * ## When to use this vs. `resetPutStatsAtEpoch`
     *
     * This plain variant leaves the `putStats().resetEpoch` slot
     * alone — a `putStats()` snapshot taken after `resetPutStats()`
     * returns the same `resetEpoch` value it did before (whatever
     * the last `resetPutStatsAtEpoch()` call stamped, or `0n` if
     * none has been called). Use it when you just need to zero
     * the drop counters without correlating the reset with an
     * application-supplied epoch.
     *
     * When you DO need that correlation — e.g. to prove a
     * `dropped == 42` reading came AFTER a specific workload-phase
     * reset rather than the previous one, or to survive a
     * concurrent consumer that also resets — use
     * `resetPutStatsAtEpoch(epoch)` (M23) instead. That variant
     * stamps `epoch` on the same source-face slot the
     * `resetEpoch` field surfaces, so a subsequent `putStats()`
     * carries the value back and the caller can check for it.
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
    async resetPutStats(): Promise<void> {
        if (typeof this.raw.resetPutStats !== 'function') {
            if (!this.warnedNoResetPutStats) {
                this.warnedNoResetPutStats = true;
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
        await Promise.resolve(this.raw.resetPutStats());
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
     * ## Epoch semantics
     *
     * The `epoch` argument is an opaque `u64` chosen by the
     * caller — wall-clock milliseconds (`Date.now()`), seconds-
     * since-startup, an application-defined logical clock, a
     * workload-phase index — interpreted only by the caller's
     * own diff logic. Monotonically-increasing convention is
     * recommended but not enforced at any layer (upstream, WIT,
     * or wrapper): a caller passing a decreasing epoch stores
     * the smaller value.
     *
     * `0` / `0n` is the "unset" sentinel on the read side; a
     * caller reading `putStats().resetEpoch == 0n` cannot tell
     * from that alone whether "epoch 0 was stamped" or "no
     * epoch was ever stamped." Callers who need the distinction
     * MUST NOT use `0` as a live epoch.
     *
     * ## `number` vs `bigint`
     *
     * Accepts either — a `number` is coerced via `BigInt(...)`
     * so millisecond timestamps from `Date.now()` don't force
     * every caller to spell `BigInt(Date.now())`. Values that
     * lose precision as a JS `number` (beyond
     * `Number.MAX_SAFE_INTEGER`, i.e. year ~285474 AD in
     * milliseconds) MUST be passed as `bigint` — the wrapper
     * does NOT throw on lossy coerce; the guest just stamps the
     * lossily-rounded value.
     *
     * ## Runtime routing + fallback
     *
     * Same routing as `resetPutStats` — not routed through the
     * per-Session mutex; sync at the raw layer. Falls back to a
     * warn-once no-op when the raw runtime doesn't expose
     * `resetPutStatsAtEpoch` (pre-M23 transpiled artifact) so
     * forward-compatible consumers can call this in a loop
     * without a runtime exception on older artifacts. Distinct
     * one-shot warn from the `resetPutStats` fallback — the two
     * methods degrade separately (a pre-M23 raw runtime may
     * still have `resetPutStats` from M20).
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
    async resetPutStatsAtEpoch(epoch: bigint | number): Promise<void> {
        if (typeof this.raw.resetPutStatsAtEpoch !== 'function') {
            if (!this.warnedNoResetPutStatsAtEpoch) {
                this.warnedNoResetPutStatsAtEpoch = true;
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
        await Promise.resolve(this.raw.resetPutStatsAtEpoch(epochBig));
    }

    /**
     * Milestone 29-wrapper-update-config — apply a runtime config
     * update to this session. The wasm/browser-mode analogue of an
     * admin-space PUT on `@/{zid}/router/config/<path>`; the
     * router-side plumbing (M28-live-config-hook, patch 0043) is
     * what turns the notification into a live cap resize on every
     * face's per-subscriber drop LRU.
     *
     * ## Supported prefixes
     *
     * Currently only `observability/**` — upstream's
     * `Notifier::insert_json5` allow-list (widened by patch 0043)
     * still rejects every other top-level prefix. Attempting to
     * update, say, `connect.endpoints` (a load-once field) throws
     * `ZenohSessionError('other', ...)` with the upstream error
     * message — same shape a direct admin-space PUT would see.
     *
     * ## Payload shape
     *
     * The argument is a strongly-typed subset of `SessionConfig`;
     * every field maps 1:1 to the wire-format key the M28 hook
     * expects, so the wrapper does the camelCase → snake_case
     * re-key that `serializeConfig` does for `Session.open` (see
     * `config.ts` `serializeConfig` for the mirror). Passing an
     * empty object is a no-op that returns without touching the
     * raw layer.
     *
     * ## Runtime routing + fallback
     *
     * Routed through the per-Session mutex (`runGuarded`) so the
     * flatten-and-insert loop cannot interleave with a concurrent
     * consumer call on the same session. Falls back to a warn-once
     * no-op when the raw runtime doesn't expose `updateConfig`
     * (pre-M29 transpiled artifact) — forward-compatible consumers
     * can call this in a loop without a runtime exception on
     * older artifacts.
     *
     * ## Propagation timing
     *
     * The observability subscriber task installed by patch 0043
     * runs on `ZRuntime::Net` — the WIT call returns as soon as
     * the notification is queued, NOT after the router-side
     * `TablesLock::update_config` walk completes. Consumers who
     * need to observe the effect (e.g. via `putStats()`) should
     * poll after this returns; the M28 integration test uses a
     * 5-second bounded wait with a 25 ms poll interval as the
     * canonical shape.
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
    async updateConfig(update: SessionConfigUpdate): Promise<void> {
        if (typeof this.raw.updateConfig !== 'function') {
            if (!this.warnedNoUpdateConfig) {
                this.warnedNoUpdateConfig = true;
                // eslint-disable-next-line no-console
                console.warn(
                    '[zenoh-wasm] Session.updateConfig: raw runtime is pre-M29; ' +
                    'no-op. Re-run regen-runtime.sh to enable.',
                );
            }
            return;
        }
        this.guardOpen();
        const wire = serializeConfigUpdate(update);
        // Empty payload → skip the WIT crossing entirely. `{}` on the
        // guest side is a no-op that returns Ok(()) already; the
        // short-circuit here saves the mutex acquire + the wasm hop.
        if (wire === '{}') {
            return;
        }
        const rawFn = this.raw.updateConfig.bind(this.raw);
        await this.runGuarded(
            `session.updateConfig`,
            async () => wrapAsync(async () => await Promise.resolve(rawFn(wire))),
        );
    }

    /**
     * Milestone 38-gate-audit-wit + M39-gate-outcome-widen (patch
     * 0058) — snapshot the four-way DropNotice wire-flush gate-
     * outcome for every face registered on this session's local
     * mini-router.
     * Companion to `Session.updateConfig({ observability: {
     * dropNoticeCadenceMs: ... } })`: `updateConfig` sets the
     * cadence, this accessor lets you observe which faces the
     * cadence-plus-capability gate ended up enabling.
     *
     * ## Typical use
     *
     * A Prometheus scraper polls this every 15s (or a browser
     * probe queries it once during a diagnostic) and labels each
     * gauge with `{ face_id, outcome }`. A rising count in the
     * `off-non-capable` bucket flags peers running a pre-M34
     * upstream that don't advertise the capability bit; a rising
     * count in `off-cadence-zero` flags a global operator disable
     * (`observability.drop_notice_cadence_ms = 0`) or a bug that
     * clamped the cadence to zero; a rising count in
     * `off-per-face-override-zero` (M39) flags a per-face override
     * in `observability.drop_notice_face_cadence_overrides` that
     * targeted specific face zids for silence (e.g., an operator
     * silencing a chatty low-value peer without a global flip).
     *
     * ## Face count
     *
     * The wasm session's local mini-router owns one face per
     * remote transport (typically 1 in client mode, a small
     * handful in peer mode). The returned array length matches
     * that count exactly — it does NOT include a peer router's
     * OWN faces. A wasm consumer has no observability into remote
     * router faces without a separate channel.
     *
     * ## Runtime routing + fallback
     *
     * Not routed through the per-Session mutex — the accessor is
     * a lock-free `AtomicU64::load(Relaxed)` per face on the
     * guest side, so serializing it behind an in-flight `put`
     * would give the caller a stale snapshot at the exact moment
     * they most want a live one. Matches the routing shape of
     * `putStats()`.
     *
     * Falls back to an empty array with a warn-once when the raw
     * runtime doesn't expose `dropNoticeGateStats` (pre-M38
     * transpiled artifact) — forward-compatible consumers can
     * call this in a loop without a runtime exception on older
     * artifacts.
     *
     * ## Closed-session behavior
     *
     * Returns an empty array when the session has been closed
     * (matches the guest's own closed-session branch). A probe
     * that runs across a session teardown does NOT throw — it
     * simply sees a list that used to be nonempty go empty.
     *
     * @example
     * ```ts
     * const stats = await sess.dropNoticeGateStats();
     * for (const s of stats) {
     *     console.log(`face ${s.faceId}: ${s.outcome} (code ${s.outcomeCode})`);
     * }
     * const suppressed = stats.filter(s => s.outcome !== 'on-capable').length;
     * if (suppressed > 0) {
     *     console.warn(`${suppressed} faces have wire-flush suppressed`);
     * }
     * ```
     */
    async dropNoticeGateStats(): Promise<DropNoticeGateStat[]> {
        if (typeof this.raw.dropNoticeGateStats !== 'function') {
            if (!this.warnedNoDropNoticeGateStats) {
                this.warnedNoDropNoticeGateStats = true;
                // eslint-disable-next-line no-console
                console.warn(
                    '[zenoh-wasm] Session.dropNoticeGateStats: raw runtime is pre-M38; ' +
                    'returning empty list. Re-run regen-runtime.sh to enable.',
                );
            }
            return [];
        }
        // Sync at the raw layer (upstream accessor + one atomic per
        // face); wrap with Promise.resolve so a future WIT extension
        // that promotes it to async doesn't break the wrapper.
        const raw = await Promise.resolve(this.raw.dropNoticeGateStats());
        return raw.map((entry) => ({
            faceId: entry.faceId,
            outcome: outcomeCodeToTag(entry.outcome),
            outcomeCode: entry.outcome,
            // Patch 0061 (M40-cadence-stats-surface): surface the
            // per-face cadence atomic the guest reads from the M37
            // slot. `0n` means "no wire-flush task running" for this
            // face — see the DropNoticeGateStat type doc for the
            // correlation contract with `outcome`.
            cadenceMs: entry.cadenceMs,
        }));
    }

    /**
     * Milestone 42-face-cadence-history (patch 0062) — snapshot the
     * bounded per-face cadence-transition history ring for a single
     * face on this session's local mini-router. Companion to
     * `dropNoticeGateStats()`: that accessor surfaces the CURRENT
     * per-face cadence; this one surfaces the HISTORY of past
     * transitions, so operators can observe cadence flap between
     * two `dropNoticeGateStats` snapshots.
     *
     * ## Why the split
     *
     * Polling `dropNoticeGateStats()` at a low rate loses
     * transitions — a face whose cadence went `250 → 500 → 250`
     * inside the polling gap reads identical to a face that never
     * moved. The router keeps a small bounded ring (default cap
     * 16) so post-hoc analysis reconstructs the transition sequence
     * even if no scraper was polling at the flap instant.
     *
     * ## Return shape
     *
     * `Promise<CadenceHistoryEntry[]>`, oldest transition first
     * (front of the router's `VecDeque` first, most recent last).
     * The ring's cap (16 today) is a router implementation detail —
     * the wrapper reports whatever the accessor returned. Older
     * transitions drop off the oldest end as new transitions push
     * in.
     *
     * ## Empty array means one of
     *
     *   * `faceId` doesn't identify a live face on this session's
     *     mini-router (unknown id, or stale id from a torn-down
     *     face).
     *   * The session has been closed.
     *   * The raw runtime is pre-M42 (feature-detected with a
     *     warn-once — the pre-M42 code path returns `[]`).
     *   * The face exists but has never seen a cadence write —
     *     always-off faces
     *     (`off-non-capable`/`off-cadence-zero`/`off-per-face-override-zero`
     *     at creation) start with an empty ring and stay empty
     *     until an `updateConfig` walk changes their target
     *     cadence. An empty array is HONEST — "no transitions
     *     ever happened" is the truth for an always-off face.
     *
     * ## Runtime routing + fallback
     *
     * Not routed through the per-Session mutex — the accessor is a
     * pair of short-hold locks on the guest side (tables read-lock
     * + per-face Mutex on the ring), so serializing it behind an
     * in-flight `put` would give the caller a stale snapshot at
     * the exact moment they most want a live one. Matches the
     * routing shape of `putStats()` and `dropNoticeGateStats()`.
     *
     * @example
     * ```ts
     * const gateStats = await sess.dropNoticeGateStats();
     * for (const s of gateStats) {
     *     const history = await sess.dropNoticeCadenceHistory(s.faceId);
     *     if (history.length > 1) {
     *         const cadences = history.map(h => h.cadenceMs);
     *         console.log(`face ${s.faceId} cadence history: ${cadences.join(' -> ')}`);
     *     }
     * }
     * ```
     */
    async dropNoticeCadenceHistory(faceId: bigint): Promise<CadenceHistoryEntry[]> {
        if (typeof this.raw.dropNoticeCadenceHistory !== 'function') {
            if (!this.warnedNoDropNoticeCadenceHistory) {
                this.warnedNoDropNoticeCadenceHistory = true;
                // eslint-disable-next-line no-console
                console.warn(
                    '[zenoh-wasm] Session.dropNoticeCadenceHistory: raw runtime is pre-M42; ' +
                    'returning empty list. Re-run regen-runtime.sh to enable.',
                );
            }
            return [];
        }
        // Sync at the raw layer (guest accessor is a pair of
        // short-hold locks — tables read-lock + per-face ring
        // mutex); wrap with Promise.resolve so a future WIT
        // extension that promotes it to async doesn't break the
        // wrapper.
        const raw = await Promise.resolve(this.raw.dropNoticeCadenceHistory(faceId));
        return raw.map((entry) => ({
            timestampMs: entry.timestampMs,
            cadenceMs: entry.cadenceMs,
        }));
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
        this.replayHandlers.push(handler);
        return () => {
            this.replayHandlers = this.replayHandlers.filter((h) => h !== handler);
        };
    }

    /**
     * Milestone 18 — current replay cursor (see
     * `ReplayQueryableConfig`). Read-only for consumers; the wrapper
     * updates it from `onReplay` return values.
     */
    get replayCursorValue(): string {
        return this.replayCursor;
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
    async runReplay(attempt: number = 0): Promise<{ count: number; cursor: string }> {
        const cfg = this.snapshot.options.reconnect?.replayQueryable;
        if (!cfg) {
            throw new ZenohSessionError(
                'other',
                'runReplay: session was opened without replayQueryable config',
                null,
            );
        }
        return this.drainReplay(cfg, attempt);
    }

    /** Current state — exposed for advanced consumers building state indicators. */
    get connectionState(): SessionState {
        return this.state;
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
        this.strictConcurrencyMode = normalizeStrictConcurrency(on);
        if (this.strictConcurrencyMode !== 'off') this.debugConcurrency = true;
    }

    /**
     * Whether strict-concurrency mode is currently active. Returns
     * `true` for both `'all'` and `'consumer'` modes; use
     * `strictConcurrencyMode` for the specific mode.
     */
    get isStrictConcurrency(): boolean {
        return this.strictConcurrencyMode !== 'off';
    }

    /**
     * Milestone 19 — the specific strict-concurrency mode currently in
     * effect. `'off'` when disabled; `'all'` catches every contested
     * acquire (including pump-vs-consumer collisions); `'consumer'`
     * catches only consumer-vs-consumer contention.
     */
    get strictConcurrencyLevel(): 'off' | 'consumer' | 'all' {
        return this.strictConcurrencyMode;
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
        return this._adaptiveBackoffMaxMs;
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
        this.collisionHandler = handler;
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
        if (this.subscriptions.size === 0) return null;
        let min = Number.POSITIVE_INFINITY;
        let max = 0;
        let sum = 0;
        let count = 0;
        for (const sub of this.subscriptions) {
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
    async runGuarded<T>(label: string, fn: () => Promise<T>, priority: MutexPriority = 'normal'): Promise<T> {
        // M21 — observability hook. Fires BEFORE any strict-mode
        // throw so metrics are captured even when the caller sees the
        // exception. Deliberately independent of `debugConcurrency`:
        // consumers want structured metrics without the console
        // warnings, and vice versa. Errors from the handler are
        // swallowed to prevent an observability bug from stopping
        // real work.
        if (this.collisionHandler !== null && this.wasmMutex.busy) {
            try {
                this.collisionHandler({
                    waiterLabel: label,
                    holderLabel: this.wasmMutex.currentLabel,
                    waiterPriority: priority,
                    holderPriority: this.wasmMutex.currentPriority,
                    timestampMs: Date.now(),
                });
            } catch { /* swallow observability-hook errors */ }
        }
        // Fast fail-fast path: strict mode + mutex already busy.
        //
        // M18: `system` priority (pump) never throws itself — a strict-
        // mode consumer wants the pump to keep running, otherwise the
        // session would stall on the first strict-mode throw. Strict
        // mode is for surfacing accidental consumer-side concurrency,
        // not for gating the internal scheduler.
        //
        // M19 — three modes:
        //   * 'off'      → skip the check.
        //   * 'all'      → throw whenever a NORMAL caller finds the
        //     mutex held (matches pre-M19 `true` — includes pump-vs-
        //     consumer collisions).
        //   * 'consumer' → throw only if a NORMAL caller finds ANOTHER
        //     NORMAL caller holding the mutex. Consumer-vs-pump
        //     collisions pass through and queue normally.
        // Under both modes, the caller itself must not be `system`
        // priority — system callers never throw.
        if (
            this.strictConcurrencyMode !== 'off'
            && priority !== 'system'
            && this.wasmMutex.busy
        ) {
            // In 'consumer' mode, don't throw if the current holder
            // is a system-priority caller (i.e. the pump).
            const holderIsSystem = this.wasmMutex.currentPriority === 'system';
            const shouldThrow = this.strictConcurrencyMode === 'all'
                || (this.strictConcurrencyMode === 'consumer' && !holderIsSystem);
            if (shouldThrow) {
                throw new ZenohSessionError(
                    'other',
                    `strict-concurrency: ${label} rejected — mutex held by ${this.wasmMutex.currentLabel ?? '(unknown)'}`,
                    null,
                );
            }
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
        return this.wasmMutex.runExclusiveWithPriority(fn, priority, onQueued, label);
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
            if (this.pumpInFlight) {
                return;
            }
            this.pumpInFlight = true;
            void this.runGuarded(
                'session.pump',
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
                'system',
            )
                .catch(() => {
                    // runGuarded rethrows fn errors; swallow so a pump
                    // failure doesn't produce unhandled rejections in
                    // Node.
                })
                .finally(() => {
                    this.pumpInFlight = false;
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
    private async drainReplay(
        cfg: ReplayQueryableConfig,
        attempt: number,
    ): Promise<{ count: number; cursor: string }> {
        const cursorField = cfg.cursorFieldName ?? 'seq';
        const timeoutMs = cfg.timeoutMs && cfg.timeoutMs > 0 ? cfg.timeoutMs : 5000;
        // URL-style suffix; keeps the wire shape simple and
        // easy to parse on the peer side. The peer's queryable
        // gets a query with `parameters()` returning
        // `<cursorField>=<cursor>` — the value can be any string.
        const querySelector = `${cfg.key}?${cursorField}=${encodeURIComponent(this.replayCursor)}`;
        let count = 0;
        let replies: ReplyStream | null = null;
        try {
            replies = await this.get(querySelector, undefined, {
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
                            this.replayCursor = next;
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
        const result = { count, cursor: this.replayCursor };
        this.replayHandlers.forEach((h) => {
            try { h({ attempt, count: result.count, cursor: result.cursor }); } catch { /* ignore */ }
        });
        return result;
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
            // M18: stop the pump BEFORE opening the new raw session.
            // openRawSession runs outside the per-session mutex (it
            // has no `this.raw` to guard yet), so a still-running
            // pump can call `raw.pump()` on the OLD raw session
            // concurrently with `raw.open()` for the new one — two
            // guest calls on the same wasm instance's tokio runtime
            // triggers upstream's "Cannot start a runtime from
            // within a runtime" panic. Stopping the pump first
            // serializes them cleanly. Pre-M18 this race also
            // existed but was rarely hit because tryRunExclusive
            // often skipped the tick.
            this.stopPump();
            try {
                const { raw, sockets } = await openRawSession(this.snapshot.config, this.snapshot.options);
                // Swap the raw session; re-declare subscriptions.
                this.raw = raw;
                // M14 — start the fresh pump against the new raw
                // session. It's an interval-driven loop; safe to
                // (re)start here because stopPump above cleared any
                // prior handle.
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
                // M18: fire replay-on-reconnect if configured.
                // Deliberately AFTER `state = 'open'` so the replay
                // itself can use `get` without hitting `guardOpen`.
                // Runs synchronously with reconnect completion so the
                // consumer sees "replay done" before other work
                // resumes; a consumer that wants replay in the
                // background can wire onReplay to enqueue work
                // instead of blocking on it.
                const replayCfg = this.snapshot.options.reconnect?.replayQueryable;
                if (replayCfg) {
                    try {
                        await this.drainReplay(replayCfg, attempt);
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
 * @internal — normalize the `strictConcurrency` option value into the
 * Session's internal 3-state enum. See `OpenOptions.strictConcurrency`
 * for the design rationale.
 */
function normalizeStrictConcurrency(
    v: boolean | 'consumer' | 'all' | undefined,
): 'off' | 'consumer' | 'all' {
    if (v === true || v === 'all') return 'all';
    if (v === 'consumer') return 'consumer';
    return 'off';
}

/**
 * @internal — resolve the effective pump-default for a given
 * `Session.open` invocation. See the M16-c comment inside
 * `Session.open` for the rationale table.
 *
 *   * explicit `pump === false` → OFF (opt-out wins).
 *   * explicit `pump === true`  → ON  (opt-in wins).
 *   * any mode + unset          → ON  (the common case, and now the
 *                                 default for router mode too — see
 *                                 M26 note below).
 *
 * ## M26 update — router mode defaults pump ON
 *
 * Pre-M26 the heuristic left `mode: 'router'` at OFF on the theory
 * that "router-in-wasm is unusual; if someone builds a router on
 * wasm they'll be doing their own scheduling." Patch 0038 (wasm
 * `WhatAmI::Router`) makes router mode a first-class wasm topology
 * for browser Chord multi-hop routing (docs/milestone-26-wasm-
 * router.md). Router HAT's linkstate flooder + per-region
 * `TreesComputationWorker` are spawned onto `ZRuntime::Net`, which
 * patch 0022's `wasm_default_handover` routes to `Application`;
 * without the pump those tasks enqueue and never poll, and the
 * router-mode session hangs at exactly the same point peer-mode
 * would without its pump. The distinction between peer-mode wasm
 * and router-mode wasm is now cosmetic on the pump axis — both need
 * Application driven by `session.pump`.
 */
function decidePumpDefault(
    config: SessionConfig | RawConfig,
    options: OpenOptions,
): boolean {
    if (options.pump === true) return true;
    if (options.pump === false) return false;
    // Auto-detect from mode. M26: router mode now defaults ON, same
    // as client and peer. See doc comment above for the rationale.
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
    // Any known mode (client / peer / router) defaults ON. Unset →
    // ON (client-ish default). Only an explicit `pump: false` opts
    // out of the pump.
    void mode; // pump default no longer branches on mode after M26
    return true;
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

/**
 * @internal — Milestone 30-wit-observability — coerce the wrapper's
 * `CongestionControl` shape (a plain string OR `{blockFirst: number}`)
 * into the raw jco variant shape (`{tag: 'block'|'drop'|'block-first',
 * val?: number}`).
 *
 * The `blockFirst` value is passed through as-is. Upstream 1.9.0
 * does not consume it (the wait budget lives on the transport
 * manager) but the ABI carries it so a future upstream extension
 * lands without a wrapper bump. `blockFirst` accepts any finite
 * non-negative number; the raw side accepts `u32`, so values above
 * `Number.MAX_SAFE_INTEGER` or negative get clamped to `0` here so
 * they don't overflow the `u32` cast at the WIT boundary.
 */
function congestionToRaw(cc: CongestionControl): RawCongestionControl {
    if (cc === 'block') return { tag: 'block' };
    if (cc === 'drop') return { tag: 'drop' };
    if (typeof cc === 'object' && cc !== null && 'blockFirst' in cc) {
        const v = cc.blockFirst;
        const clamped = Number.isFinite(v) && v >= 0
            ? Math.min(Math.trunc(v), 0xffff_ffff)
            : 0;
        return { tag: 'block-first', val: clamped };
    }
    // Unreachable under the exported type; kept as a defensive
    // fallback so a caller who bypasses TS still gets a sane raw
    // shape rather than an ABI panic.
    return { tag: 'drop' };
}

/**
 * Milestone 38-gate-audit-wit + M39-gate-outcome-widen (patch 0058)
 * — map the upstream four-way u8 into the wrapper's ergonomic string
 * tag. See the `DropNoticeGateStat` type doc for the value story +
 * the M39 precedence rule.
 *
 * Any unrecognized code (a hypothetical future upstream widening or
 * a corrupted byte) resolves to `'unknown'` — the numeric byte is
 * still available on `outcomeCode` for consumers that want to
 * plumb the raw encoding through unchanged.
 */
function outcomeCodeToTag(
    code: number,
):
    | 'on-capable'
    | 'off-non-capable'
    | 'off-cadence-zero'
    | 'off-per-face-override-zero'
    | 'unknown' {
    switch (code) {
        case 0: return 'on-capable';
        case 1: return 'off-non-capable';
        case 2: return 'off-cadence-zero';
        case 3: return 'off-per-face-override-zero';
        default: return 'unknown';
    }
}

async function registerWithHostImpl(url: string, ws: WebSocketLike): Promise<void> {
    // Lazy-import — same package-layout invariant as loadRaw().
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const mod = (await import('../runtime/host-impl/websocket.js' as any)) as {
        registerPreconnected(url: string, ws: WebSocketLike): void;
    };
    mod.registerPreconnected(url, ws);
}
