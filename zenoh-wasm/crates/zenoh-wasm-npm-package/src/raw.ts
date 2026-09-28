// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Raw jco surface — the *unwrapped* API from the transpiled
// session-component + ws-browser-component composition. Consumers
// should NOT reach for this directly; use the `Session` class from
// `./session` instead. It is exported at the package root as `raw`
// for advanced users who want to bypass the wrapper (e.g. to
// integrate with a bespoke async runtime or drive the guest from a
// non-standard host).
//
// The composed .wasm ships under `runtime/wasm/session.js` alongside
// this compiled module (both live inside the published package). The
// import path resolves to `../runtime/wasm/session.js` from
// `dist/raw.js` at runtime — package-published layout is
// `dist/` and `runtime/` as siblings.
//
// Lazy import: the composed .wasm is ~7 MiB and the JSPI runtime
// takes ~20 ms to warm up on first import. Deferring it until
// `Session.open()` (rather than at package import) keeps the "hello
// world" surface fast and gives consumers a chance to install the
// `ws` binding before the raw module reaches for globalThis.WebSocket.
//
// Every raw method returns a Promise because jco's --async-mode jspi
// wraps every export in `WebAssembly.promising`. The wrapper awaits
// on every call.

// Types mirrored from runtime/wasm/session.d.ts (jco-generated). We
// duplicate them here rather than re-exporting because the jco .d.ts
// exposes types with `private constructor()` (no way to construct one
// from outside the WIT resource path) which TS handles poorly in
// re-export chains.

/** Raw jco-side put-stats snapshot (Milestone 17-bc, extended in
 * Milestone 18-upstream with the `dropped` counter sourced from
 * upstream patch 0026's `Face::push_drops`). Shape mirrors the WIT
 * `put-stats` record. `lastPutTimestampNs` is `undefined` when no
 * successful `put` has happened yet on this session.
 *
 * Field semantics come straight from `wit/session.wit`'s
 * `put-stats` doc-comment — see there (and
 * docs/milestone-18-upstream-router-drop.md) for what `dropped`
 * does and does NOT count (client-side outbound transport drops;
 * NOT router-side re-broadcast drops).
 */
export interface RawPutStats {
    totalPuts: bigint;
    putErrors: bigint;
    lastPutTimestampNs?: bigint;
    /** Milestone 18-upstream — count of Push messages dropped at
     * the client-side outbound transport pipeline (transport queue
     * full toward the router). `undefined` when running against a
     * pre-M18 runtime whose WIT `put-stats` record has no
     * `dropped` field. */
    dropped?: bigint;
    /** Milestone 19-upstream — count of Push messages dropped
     * downstream while being fanned-out to more than one destination
     * (router-side re-broadcast case). `undefined` when running
     * against a pre-M19 runtime whose WIT `put-stats` record has no
     * `subscriber-drops` field. Invariant: `subscriberDrops <=
     * dropped`. See docs/milestone-19-upstream-rebroadcast-drop.md. */
    subscriberDrops?: bigint;
    /** Milestone 20-upstream — per-reason drop breakdown. `undefined`
     * when running against a pre-M20 runtime whose WIT `put-stats`
     * record has no `drops-by-reason` field. Slot names match
     * upstream `DropReason` variants (patch 0029). Today only
     * `queueFull` is non-zero; the other slots are reserved for
     * future patches. Invariant when all patches present:
     * `queueFull + faceClosed + unknownSubscriber + timeout + other
     * == dropped`. */
    dropsByReason?: RawDropsByReason;
    /** Milestone 20-upstream — per-subscriber drop breakdown.
     * `undefined` when running against a pre-M20 runtime whose WIT
     * `put-stats` record has no `drops-by-subscriber` field. One
     * entry per destination ZID that has EVER seen at least one
     * drop; subscribers with zero drops elided. Bounded by M23-lru
     * (patch 0031) to 256 entries with LRU eviction; entries
     * evicted since the last `resetPutStats()` do NOT appear here
     * (see `dropsBySubscriberEvicted` for the eviction count).
     * Invariant when all patches present:
     * `sum(entries.count) + drops-attributed-to-evicted-subscribers
     * == dropped`. */
    dropsBySubscriber?: RawDropsBySubscriberEntry[];
    /** Milestone 23-lru — number of destination-ZID entries that
     * have been evicted from the bounded per-subscriber drop map
     * since the last `resetPutStats()` call. The map is capped at
     * 256 entries with an LRU eviction policy (upstream patch
     * 0031). A non-zero value here means the workload's unique-
     * subscriber-with-drops cardinality exceeded the cap; the
     * evicted subscribers' per-ZID counts are LOST for the current
     * observation window (though `dropped` still includes them in
     * aggregate). `undefined` when running against a pre-M23
     * runtime whose WIT `put-stats` record has no
     * `drops-by-subscriber-evicted` field. */
    dropsBySubscriberEvicted?: bigint;
    /** Milestone 23-epoch-reset — cursor stamped by the most recent
     * `resetPutStatsAtEpoch()` call, or `0n` when either that
     * method was never called on this session or only the
     * unstamped `resetPutStats()` variant was used (that variant
     * deliberately leaves this slot alone). `undefined` when
     * running against a pre-M23 runtime whose WIT `put-stats`
     * record has no `reset-epoch` field — the wrapper feature-
     * detects and coerces to `0n` at the boundary so downstream
     * consumers see a stable `bigint` shape. Sourced from upstream
     * patch 0032 (`Face::reset_epoch: AtomicU64` +
     * `Session::reset_epoch()`). See wit/session.wit
     * `put-stats.reset-epoch` for the "0 = unset" convention. */
    resetEpoch?: bigint;
    /** Milestone 30-wit-observability — effective total cap on the
     * source-face `push_drops_by_subscriber` LRU container.
     * Sourced from a new upstream `Primitives::push_drops_by_subscriber_cap`
     * accessor added in M30 (default returns 0; Face overrides
     * with `cap_per_shard * SHARDS`). `undefined` when running
     * against a pre-M30 runtime whose WIT `put-stats` record has
     * no `drops-by-subscriber-cap` field; the wrapper feature-
     * detects and coerces `undefined` to `0n` at the boundary so
     * downstream consumers see a stable `bigint` shape. */
    dropsBySubscriberCap?: bigint;
}

/** Milestone 30-wit-observability — raw jco-side congestion-control
 * variant. Mirrors the WIT `congestion-control` variant. Passed to
 * `RawSession.putWithOptions` as an override for a single put call.
 *
 * The `blockFirst.val` field is documented as a hint (upstream
 * 1.9.0 does not consume it — the wait budget lives on the
 * transport manager as a session-wide config knob). Kept in the
 * shape for a future upstream extension that promotes
 * `wait_before_drop` to a per-put override. */
export type RawCongestionControl =
    | { tag: 'block' }
    | { tag: 'drop' }
    | { tag: 'block-first'; val: number };

/** Milestone 76 — raw jco-side receive-side congestion-control
 * enum. Mirrors the WIT `received-congestion-control` enum: only
 * `block` / `drop` are possible on inbound samples. Upstream's
 * `block-first` transmit variant is Drop-on-timeout at the wire —
 * a BlockFirst-timed-out sample never arrives, and a
 * BlockFirst-delivered sample is byte-identical to a Drop-
 * delivered one — so the receive-side collapses BlockFirst into
 * `'drop'`. M68 audit flagged the M66 overreach (Sample surfaced
 * the transmit-side variant, exposing a `block-first` tag a
 * subscriber could never actually produce); M76 fixes it. */
export type RawReceivedCongestionControl = 'block' | 'drop';

/** Milestone 47 — QoS priority (user-facing subset; omits Control). */
export type RawPriority =
    | 'real-time'
    | 'interactive-high'
    | 'interactive-low'
    | 'data-high'
    | 'data'
    | 'data-low'
    | 'background';

/** Milestone 47 — reliability class. */
export type RawReliability = 'best-effort' | 'reliable';

/** Milestone 48 — raw session-info snapshot. */
export interface RawSessionInfo {
    zid: string;
    routers: string[];
    peers: string[];
}

/** Milestone 53 — HLC timestamp record. */
export interface RawTimestamp {
    ntp64: bigint;
    zid: string;
}

/** Milestone 49 — QueryTarget for get. */
export type RawQueryTarget = 'best-matching' | 'all' | 'all-complete';

/** Milestone 56 — Locality (allowed-origin for sub/queryable). */
export type RawLocality = 'session-local' | 'remote' | 'any';

/** Milestone 50 — raw liveliness token. */
export interface RawLivelinessToken {
    undeclare(): Promise<void>;
}

/** Milestone 20-upstream — raw jco-side per-reason drop breakdown.
 * Shape mirrors the WIT `drops-by-reason` record; slot order matches
 * upstream `DropReason` enum discriminants (0=QueueFull, 1=FaceClosed,
 * 2=UnknownSubscriber, 3=Timeout, 4=Other). */
export interface RawDropsByReason {
    queueFull: bigint;
    faceClosed: bigint;
    unknownSubscriber: bigint;
    timeout: bigint;
    other: bigint;
}

/** Milestone 20-upstream — one entry of the raw jco-side
 * per-subscriber drop breakdown. `zid` is the destination face's
 * ZID as lowercase hex; `count` is the drop count charged to that
 * subscriber, monotonic until the consumer calls
 * `Session.resetPutStats()`. */
export interface RawDropsBySubscriberEntry {
    zid: string;
    count: bigint;
}

/** Raw jco-side session (opaque; wraps a WIT resource handle). */
export interface RawSession {
    put(keyExpr: string, payload: Uint8Array): Promise<void>;
    /**
     * Milestone 30-wit-observability — companion to `put` that
     * accepts a per-call `congestion-control` override.
     *
     * Optional at runtime: pre-M30 transpiled artifacts don't
     * expose it. The wrapper `Session.putWithOptions` feature-
     * detects and falls back to a warn-once no-op that still
     * dispatches through the plain `put` (dropping the
     * `congestion-control` override — matches the pre-M30
     * behaviour where every put used the upstream session
     * default).
     */
    putWithOptions?(
        keyExpr: string,
        payload: Uint8Array,
        congestionControl: RawCongestionControl | undefined,
        /** Milestone 46 — user-attachment bytes, or undefined. */
        attachment: Uint8Array | undefined,
        /** Milestone 47 — QoS priority. */
        priority: RawPriority | undefined,
        /** Milestone 47 — reliability class. */
        reliability: RawReliability | undefined,
        /** Milestone 47 — express flag (bypass batcher). */
        express: boolean | undefined,
        /** Milestone 47 — encoding mime-ish string. */
        encoding: string | undefined,
    ): Promise<void>;
    /**
     * Milestone 17-bc — synchronous snapshot of wrapper-side put
     * counters. Sync at the raw layer because it does no async work
     * (three atomic reads inside the guest); the `Session.putStats()`
     * wrapper still awaits it so a future WIT extension that adds
     * upstream-side queue-depth reads could promote to async
     * without breaking the wrapper.
     *
     * Optional at runtime: older transpiled artifacts (pre-M17-bc)
     * don't expose it; the wrapper feature-detects and reports
     * zeroed counters.
     */
    putStats?(): RawPutStats;
    /**
     * Milestone 20-upstream — zero every put-stats counter on the
     * guest side (patch 0029 `Session::reset_put_stats`). Sync at the
     * raw layer (just clears atomics + drains the per-subscriber
     * DashMap); returns void.
     *
     * Optional at runtime: older transpiled artifacts (pre-M20) don't
     * expose it; the wrapper feature-detects. `Session.resetPutStats`
     * calls the wrapper-side warn-once path in that case.
     */
    resetPutStats?(): void;
    /**
     * Milestone 23-epoch-reset — cursor-anchored variant of
     * `resetPutStats`. Performs the same counter clear AND stamps
     * `epoch` on the guest source face's monotonic reset-cursor
     * slot (patch 0031); the next `putStats()` snapshot's
     * `resetEpoch` field surfaces the stored value back to the
     * caller.
     *
     * Sync at the raw layer for the same reason `resetPutStats`
     * is sync (just an atomic-clear on the counters + one Relaxed
     * store for the epoch); returns void.
     *
     * Optional at runtime: pre-M23 transpiled artifacts don't
     * expose it. The wrapper `Session.resetPutStatsAtEpoch`
     * feature-detects and warns-once when the raw side is missing.
     */
    resetPutStatsAtEpoch?(epoch: bigint): void;
    subscribe(keyExpr: string): Promise<RawSubscription>;
    /** Milestone 56 — subscribe with builder options. */
    subscribeWithOptions?(
        keyExpr: string,
        allowedOrigin: RawLocality | undefined,
    ): Promise<RawSubscription>;
    declareQueryable(keyExpr: string): Promise<RawQueryable>;
    /** Milestone 56 — declare queryable with builder options. */
    declareQueryableWithOptions?(
        keyExpr: string,
        complete: boolean | undefined,
        allowedOrigin: RawLocality | undefined,
    ): Promise<RawQueryable>;
    /**
     * Milestone 44 — declare a publisher on `keyExpr`. Returns a
     * `RawPublisher` for repeat put/delete on that key. Optional at
     * runtime: pre-M44 transpiled artifacts don't expose it; wrapper
     * `Session.declarePublisher` feature-detects and warns-once when
     * the raw side is missing.
     */
    declarePublisher?(keyExpr: string): Promise<RawPublisher>;
    /** Milestone 51 — declare publisher with full builder defaults. */
    declarePublisherWithOptions?(
        keyExpr: string,
        congestionControl: RawCongestionControl | undefined,
        priority: RawPriority | undefined,
        reliability: RawReliability | undefined,
        express: boolean | undefined,
        encoding: string | undefined,
        /** Milestone 57 — restrict publication destination. */
        allowedDestination: RawLocality | undefined,
    ): Promise<RawPublisher>;
    /**
     * Milestone 45 — publish a Delete sample on `keyExpr`. Optional
     * at runtime: pre-M45 transpiled artifacts don't expose it;
     * wrapper `Session.delete` feature-detects and throws if absent.
     */
    delete?(keyExpr: string): Promise<void>;
    /**
     * Milestone 48 — snapshot session identity + connected peers.
     * Optional at runtime for pre-M48 baselines.
     */
    info?(): Promise<RawSessionInfo>;
    /** Milestone 53 — mint a fresh HLC timestamp. */
    newTimestamp?(): Promise<RawTimestamp>;
    /** Milestone 59 — this session's ZenohId. */
    zid?(): Promise<string>;
    /** Milestone 59 — is-closed helper. */
    isClosed?(): boolean;
    /** Milestone 59 — pre-warm compiled keyexpr cache. */
    declareKeyexpr?(keyExpr: string): Promise<string>;
    /** Milestone 61 — read current config as JSON. */
    getConfig?(key: string): Promise<string>;
    /** Milestone 60 — declare querier with builder defaults. */
    declareQuerier?(
        keyExpr: string,
        target: RawQueryTarget | undefined,
        consolidation: RawQueryConsolidation | undefined,
        timeoutMs: bigint | undefined,
        congestionControl: RawCongestionControl | undefined,
        priority: RawPriority | undefined,
        express: boolean | undefined,
        allowedDestination: RawLocality | undefined,
    ): Promise<RawQuerier>;
    /**
     * Milestone 49 — extended get with full builder options.
     * Optional at runtime for pre-M49 baselines.
     */
    getWithOptions?(
        selector: string,
        payload: Uint8Array | undefined,
        consolidation: RawQueryConsolidation,
        target: RawQueryTarget | undefined,
        timeoutMs: bigint | undefined,
        attachment: Uint8Array | undefined,
        priority: RawPriority | undefined,
        congestionControl: RawCongestionControl | undefined,
        express: boolean | undefined,
        encoding: string | undefined,
        /** Milestone 57 — restrict queryable-set the query reaches. */
        allowedDestination: RawLocality | undefined,
    ): Promise<RawReplyStream>;
    /**
     * Milestone 50 — liveliness token / subscriber / get.
     * Optional at runtime for pre-M50 baselines.
     */
    livelinessDeclareToken?(keyExpr: string): Promise<RawLivelinessToken>;
    livelinessDeclareSubscriber?(keyExpr: string): Promise<RawSubscription>;
    livelinessGet?(keyExpr: string, timeoutMs: bigint | undefined): Promise<RawReplyStream>;
    get(
        selector: string,
        payload: Uint8Array | undefined,
        consolidation: RawQueryConsolidation,
    ): Promise<RawReplyStream>;
    close(): Promise<void>;
    /**
     * Milestone 8 — awaitable close.
     * Blocks until the wasm side has committed to close (peer observes
     * via TCP FIN as the transport unwinds). `timeoutMs` = 0 means
     * "no upper bound"; a non-zero value is a caller-side budget that
     * `session-error::other('close-timeout')` surfaces if exceeded.
     *
     * See `docs/milestone-8-cleanup-close-reconnect.md` and
     * `wit/session.wit` `resource session` for the ABI semantics.
     *
     * Optional at runtime: older transpiled artifacts (pre-M8) don't
     * expose it; the wrapper feature-detects and falls back to
     * `close()`.
     */
    closeAsync?(timeoutMs: number): Promise<void>;
    /**
     * Milestone 14 — persistent scheduler pump.
     *
     * Blocks the guest under `Runtime::block_on(&Application,
     * sleep(parkMs))`, giving upstream's per-link write_loop /
     * read_loop tasks and the KeepAlive tracker background sleep
     * real scheduler time. The wrapper calls this via `setInterval`
     * on session open (routed through the M10i mutex with
     * skip-if-held), so raw consumers usually don't touch it.
     *
     * Optional at runtime: pre-M14 transpiled artifacts don't
     * expose it. The wrapper feature-detects and simply doesn't
     * start the pump loop if `raw.pump` is undefined.
     */
    pump?(parkMs: number): Promise<void>;
    /**
     * Milestone 29-wrapper-update-config — apply a runtime config
     * update to this session. The wasm/browser-mode analogue of
     * an admin-space PUT on `@/{zid}/router/config/<path>`.
     * Currently the only live-mutable prefix upstream honours is
     * `observability/**` (patch 0043 / M28-live-config-hook); other
     * prefixes surface an `other(...)` error from
     * `Notifier::insert_json5`.
     *
     * Payload shape mirrors the top-level config tree, e.g.
     * `{ observability: { drops_by_subscriber_cap: 512 } }`. The
     * guest walks to leaves and feeds each `<path/from/root>` +
     * leaf JSON pair to `session.config().insert_json5(...)`.
     *
     * Sync at the raw layer — every underlying `insert_json5` is
     * a lock-guarded write plus a `notify()` flume send; no
     * `.await`, no JSPI-suspend, no `drive(...)` wrapper. Kept as
     * `Promise<void>` at the wrapper boundary so a future WIT
     * extension that promotes it to async (e.g. awaiting the
     * observability-hook subscriber task's completion) can land
     * without a breaking-change to callers.
     *
     * Optional at runtime: pre-M29 transpiled artifacts don't
     * expose it. The wrapper feature-detects and reports a
     * warn-once no-op in `Session.updateConfig`.
     */
    updateConfig?(configJson5: string): void;
}

/** Raw jco-side subscription. */
export interface RawSubscription {
    nextSample(): Promise<RawSample | undefined>;
    /**
     * Milestone 17-bc — drain up to `maxCount` currently-buffered
     * samples in a single WIT call. Returns immediately with whatever
     * is ready right now; NEVER waits for more.
     *
     * Optional at runtime: pre-M17-bc transpiled artifacts don't
     * expose it. The wrapper feature-detects and falls back to
     * looping `nextSample()` (which gives up the throughput win but
     * keeps the wrapper's async iterator working).
     */
    nextSampleBatch?(maxCount: number): Promise<RawSample[]>;
    close(): Promise<void>;
}

/**
 * Milestone 45 — raw jco-side sample-kind enum. Mirrors the WIT
 * `enum sample-kind { put, delete }`.
 */
export type RawSampleKind = 'put' | 'delete';

/** Raw jco-side sample. */
export interface RawSample {
    keyExpr: string;
    /** Milestone 45 — put vs delete distinction. */
    kind: RawSampleKind;
    payload: Uint8Array;
    encoding: string;
    timestampNs?: bigint;
    sourceInfo?: { sourceId: string; sourceSn: bigint };
    /** Milestone 46 — user-attachment bytes, if any. */
    attachment?: Uint8Array;
    /** Milestone 66 — inbound QoS: express flag. */
    express: boolean;
    /** Milestone 66 — inbound QoS: priority class. */
    priority: RawPriority;
    /** Milestone 66 — inbound QoS: congestion-control policy.
     * Milestone 76 — narrowed to the 2-value receive-side enum
     * (BlockFirst collapses to `'drop'`; see the
     * `RawReceivedCongestionControl` type's doc-comment). */
    congestionControl: RawReceivedCongestionControl;
}

/**
 * Raw jco-side query.
 *
 * Accessor methods (`keyExpr`, `parameters`, `payload`, `encoding`)
 * are synchronous — the WIT methods have no `.await` and do no async
 * work on the guest side, so jco emits them as sync methods
 * returning the value directly. The wrapper's `Query.fromRaw` still
 * `Promise.all`s them (`Promise.all` transparently wraps sync values
 * in resolved promises) so a future WIT extension could promote any
 * of them to async without breaking the wrapper.
 *
 * `reply` and `replyError` ARE Promise-returning — they hit
 * `.await` on the guest side (upstream `Query::reply(...).await`) so
 * `regen-runtime.sh` includes them in `--async-exports`. `finish` is
 * sync (upstream `Query::Drop` is synchronous).
 */
export interface RawQuery {
    keyExpr(): string;
    parameters(): string;
    payload(): Uint8Array | undefined;
    encoding(): string | undefined;
    reply(keyExpr: string, payload: Uint8Array, encoding: string): Promise<void>;
    /** Milestone 52 — reply with builder options.
     *  M68 — dropped deprecated priority + cc (upstream deprecated
     *  those on ReplyBuilder; replies inherit query's). Timestamp
     *  changed from `bigint` nanos to `RawTimestamp` record (round-
     *  trippable via `newTimestamp()`). */
    replyWithOptions?(
        keyExpr: string,
        payload: Uint8Array,
        encoding: string | undefined,
        attachment: Uint8Array | undefined,
        express: boolean | undefined,
        timestamp: RawTimestamp | undefined,
    ): Promise<void>;
    /** Milestone 52 — reply with a Delete sample. */
    replyDel?(keyExpr: string, attachment: Uint8Array | undefined): Promise<void>;
    replyError(message: string): Promise<void>;
    /** Milestone 52 — reply-error with explicit encoding. */
    replyErrorWithEncoding?(message: string, encoding: string | undefined): Promise<void>;
    finish(): void;
}

/** Raw jco-side queryable. */
export interface RawQueryable {
    nextQuery(): Promise<RawQuery | undefined>;
    close(): Promise<void>;
}

/**
 * Milestone 44 — raw jco-side publisher. Mirrors the WIT `resource
 * publisher` shape: `put(payload)` / `delete()` / `undeclare()`.
 * Publisher-scoped builder options (congestion-control, priority,
 * express, reliability, encoding, allowed-destination) are followup
 * milestones.
 */
/** Milestone 60 — raw jco-side querier. */
export interface RawQuerier {
    /** Milestone 62 — this querier's key expression. */
    keyExpr?(): string;
    /** Milestone 62 — this querier's EntityGlobalId as "zid/eid". */
    id?(): string;
    get(payload: Uint8Array | undefined): Promise<RawReplyStream>;
    matchingStatus(): Promise<boolean>;
    /** Milestone 67 — streamed matching-status listener. */
    declareMatchingListener?(): Promise<RawMatchingListener>;
    undeclare(): Promise<void>;
}

/** Milestone 67 — raw jco-side matching-listener. */
export interface RawMatchingListener {
    nextStatus(): boolean | undefined;
    undeclare(): Promise<void>;
}

export interface RawPublisher {
    /** Milestone 62 — this publisher's key expression. */
    keyExpr?(): string;
    /** Milestone 62 — this publisher's EntityGlobalId as "zid/eid". */
    id?(): string;
    put(payload: Uint8Array): Promise<void>;
    /** Milestone 54 — matching status snapshot. */
    matchingStatus?(): Promise<boolean>;
    /** Milestone 67 — streamed matching-status listener. */
    declareMatchingListener?(): Promise<RawMatchingListener>;
    /** Milestone 51 — per-call attachment + encoding overrides. */
    putWithOptions?(
        payload: Uint8Array,
        attachment: Uint8Array | undefined,
        encoding: string | undefined,
    ): Promise<void>;
    delete(): Promise<void>;
    /** Milestone 51 — per-call attachment on delete. */
    deleteWithOptions?(attachment: Uint8Array | undefined): Promise<void>;
    undeclare(): Promise<void>;
}

/** Raw jco-side reply stream. */
export interface RawReplyStream {
    nextReply(): Promise<RawReplyResult | undefined>;
    close(): Promise<void>;
}

/** Raw jco-side query-consolidation record. */
export interface RawQueryConsolidation {
    mode: string;
}

/** Milestone 58 — raw jco-side reply-error record. */
export interface RawReplyErr {
    payload: Uint8Array;
    encoding: string;
    message: string;
}

/** Raw jco-side reply-result variant. Exactly one of the two tags.
 * Milestone 58 — `err` widened from bare `string` to `RawReplyErr`.
 * Milestone 75 — `ok` now carries `RawSample` directly. Was previously
 * a distinct `reply` record duplicating every field of `sample` (plus
 * M46's `attachment`); the collapse eliminates the duplication and
 * lets subscribers on the reply stream use the same helpers as
 * subscribers on `Subscription.nextSample`. */
export type RawReplyResult =
    | { tag: 'ok'; val: RawSample }
    | { tag: 'err'; val: RawReplyErr };

/** Raw jco-side session namespace (from `session.js`). */
export interface RawSessionNamespace {
    open(configJson5: string): Promise<RawSession>;
    /** Milestone 55 — KeyExpr helpers (pure). */
    keyexprIsValid?(key: string): boolean;
    keyexprCanonize?(key: string): string;
    keyexprIntersects?(a: string, b: string): boolean;
    keyexprIncludes?(a: string, b: string): boolean;
    // Milestone 68 — scope-cleanup removed the M64 scout stub +
    // WhatAmI/Hello types. Upstream is wasm-gated.
    /** Milestone 65 — upstream Zenoh version constants. */
    zenohGitVersion?(): string;
    zenohFeatures?(): string;
}

let _cached: RawSessionNamespace | undefined;

/**
 * Lazy-import the jco-transpiled session module. Cached after first
 * call. The import path is package-layout-relative:
 * `dist/raw.js` → `../runtime/wasm/session.js`.
 *
 * Import failure modes:
 *   * `WebAssembly.Suspending is not a constructor` — JSPI unavailable.
 *     Node ≥ 22.4 has JSPI stable; older Node needs
 *     --experimental-wasm-jspi. Browsers: Chrome 137+, Firefox 141+
 *     with a pref, Safari not yet.
 *   * `Cannot find package '@bytecodealliance/preview2-shim'` — the
 *     WASI polyfill is a required runtime dep (declared in this
 *     package's package.json).
 *   * `Socket is not exported from ../host-impl/websocket.js` — the
 *     package's vendored host-impl was not preserved during install.
 */
export async function loadRaw(): Promise<RawSessionNamespace> {
    if (_cached) return _cached;
    // The static import path is a package-published layout invariant:
    // `dist/raw.js` sits next to `runtime/wasm/session.js` via `..`.
    // Vitest / Node ESM both resolve this. Bundlers (Vite, Webpack)
    // that want to tree-shake / rewrite must be told about the .wasm
    // sibling files; see the README's "bundler integration" section.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const mod = (await import('../runtime/wasm/session.js' as any)) as {
        session: RawSessionNamespace;
    };
    _cached = mod.session;
    return _cached;
}
