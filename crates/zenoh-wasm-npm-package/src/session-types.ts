// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. All exported types and internal
// state carriers used by `Session` live here so the class shell in
// `session.ts` stays under 1000 lines. See docs/milestone-74-
// session-split.md for the process retro.
//
// Every public type in this file is re-exported through
// `session.ts` so the `import { Session, OpenOptions, ... } from
// '@tegmentum/zenoh-wasm'` path stays byte-identical.

import { type MutexPriority } from './async-mutex.js';
import { type RawSessionInfo, type RawTimestamp } from './raw.js';
import { type WebSocketBinding } from './host-impls/websocket-web.js';
import { type SessionConfig, type RawConfig } from './config.js';

/**
 * Milestone 48 — Wrapper `SessionInfo` type. Identical shape to the
 * raw jco surface; alias for a stable public export from index.ts.
 */
export type SessionInfo = RawSessionInfo;

/**
 * Milestone 53 — HLC timestamp record. Identical shape to the raw
 * jco surface.
 */
export type Timestamp = RawTimestamp;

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
 * @internal — snapshot of the config / options a `Session` needs to
 * re-open itself after a WebSocket disconnect. Kept together so the
 * reconnect state machine has one thing to serialize/rehydrate.
 */
export interface OpenSnapshot {
    config: SessionConfig | RawConfig;
    options: OpenOptions;
}

/** @internal — the state carrier for the `Session` FSM. */
export type SessionState = 'open' | 'disconnected' | 'reconnecting' | 'failed' | 'closed';

/** @internal — extra state we stash on `Subscription` for reconnect. */
export interface SubscriptionInternal {
    __keyExpr?: string;
    __opts?: import('./subscription.js').SubscriptionOptions;
    __replaceRaw?: (raw: import('./raw.js').RawSubscription) => void;
    markClosed?: () => void;
}
