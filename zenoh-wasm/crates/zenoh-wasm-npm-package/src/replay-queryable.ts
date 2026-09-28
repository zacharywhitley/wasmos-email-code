// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// BoundedReplayQueryable — plug-and-play "cooperating queryable" for
// the M18-wrapper replay-on-reconnect recipe (see
// docs/milestone-18-wrapper-polish.md §"Item 7").
//
// Consumers instantiate this class and it:
//   1. Subscribes to the tracked keys (a wildcarded key expression the
//      caller supplies).
//   2. Keeps the last N samples per key (or globally, depending on
//      `retention` — default global) in a ring buffer.
//   3. Declares a queryable on `keyPrefix + '/**'` that answers
//      `?since=<cursor>` queries by streaming every buffered sample
//      whose sequence number exceeds the supplied cursor.
//
// Storage is pluggable — pass `storage: new InMemoryReplayStorage(N)`
// for the default in-memory ring; consumers can implement
// `ReplayStorage` on top of SQLite / IndexedDB / disk for persistence
// (see the interface JSDoc for the contract).
//
// ## What this class is for
//
// The M18-wrapper `ReplayQueryableConfig` shipped the WIRING (the
// wrapper hooks post-reconnect and drains a `get(...)` reply stream)
// but left the QUERYABLE side of the recipe to the consumer. Writing
// the cooperating queryable is trivial in isolation — a ~15-line loop
// on top of `declareQueryable` — but demoing it requires a subscriber
// + a persistent buffer + a query-parameter parser + a reply loop.
// This class ships that trivial-in-isolation code in a reusable
// package so consumers don't have to reinvent it.
//
// See `examples/replay-queryable-example.mjs` for a worked example.

import type { Session } from './session.js';
import type { Sample } from './sample.js';
import type { Subscription } from './subscription.js';
import type { Queryable } from './queryable.js';

/**
 * Milestone 19 — the interface every replay-buffer implementation must
 * satisfy. `BoundedReplayQueryable` composes this: the queryable side
 * of the recipe (subscribe + declare a queryable + parse cursor + reply
 * per stored sample) is fixed; the storage back-end is pluggable.
 *
 * Default implementation: `InMemoryReplayStorage`. Third-party
 * implementations for SQLite / IndexedDB / disk can plug in — the
 * BoundedReplayQueryable doesn't care where the samples live, only
 * that `save` runs on incoming samples and `loadSince` streams
 * matching samples out on query.
 *
 * Semantics:
 *   * `save` is called sequentially per sample the subscriber observes.
 *     Implementations may batch internally but must preserve monotonic
 *     sequence ordering (the class assigns seq before calling `save`).
 *   * `loadSince(cursor)` yields samples STRICTLY GREATER than
 *     `cursor` in ascending seq order. Cursor `0n` returns everything.
 *   * `latestSeq()` returns the highest seq stored, or `null` if empty.
 *     Cheap; called for observability, not required for correctness.
 *
 * Concurrency: implementations should tolerate `save` being called
 * WHILE `loadSince` is iterating (a query may arrive while a new
 * sample is being processed). The default in-memory implementation
 * snapshots on load-iterator construction; a persistent
 * implementation is free to serve a live view as long as sequence
 * monotonicity holds.
 */
export interface ReplayStorage {
    /**
     * Persist one sample with its assigned seq. Called sequentially
     * per observed sample; `seq` values are monotonic and unique per
     * storage instance.
     *
     * Implementations MAY drop the oldest entry when a size cap is
     * reached (as `InMemoryReplayStorage` does). The class does not
     * observe the cap directly.
     */
    save(seq: bigint, sample: Sample): Promise<void> | void;
    /**
     * Yield every stored sample with seq > `cursor`, in ascending seq
     * order. Called from the queryable's reply loop; the caller
     * fully drains the iterable before closing the query.
     *
     * The yielded object is a `{ seq, sample }` envelope so the caller
     * can advance the client's cursor without re-serializing the sample.
     */
    loadSince(cursor: bigint): AsyncIterable<{ seq: bigint; sample: Sample }>;
    /**
     * Return the highest seq stored, or `null` if empty. Cheap; called
     * for observability and by consumers who want to detect
     * "buffer is empty" without draining.
     */
    latestSeq(): Promise<bigint | null> | bigint | null;
    /**
     * Number of samples currently retained (for observability). May be
     * approximate for large-scale persistent implementations.
     * Optional — omit if the underlying store can't produce it cheaply.
     */
    size?(): Promise<number> | number;
}

/**
 * Milestone 21 — options for `InMemoryReplayStorage`. Accepts EITHER a
 * bare `maxSamples` count (pre-M21 shorthand: `new
 * InMemoryReplayStorage(1000)`) OR an options object with `maxSamples`
 * + `ttlMs` + `now`.
 */
export interface InMemoryReplayStorageOptions {
    /**
     * Ring buffer capacity. When reached, the next `save` evicts the
     * oldest entry (FIFO). Default 1000. Must be >= 1.
     */
    maxSamples?: number;
    /**
     * Milestone 21 — age-based eviction, in ms. When set (positive),
     * every `save` AND every `loadSince` skips (and, on save, evicts)
     * entries whose `savedAt` is older than `now() - ttlMs`.
     *
     * Applied LAZILY on read (`loadSince` filters `age > ttlMs` out
     * of the yielded snapshot) so a paused writer doesn't leave
     * stale samples visible; also applied on write so long-idle
     * writers don't hold expired storage. Undefined = no TTL
     * (matches pre-M21 behaviour — samples live until size-based
     * eviction).
     */
    ttlMs?: number;
    /**
     * Milestone 21 — clock source. Default `Date.now`. Tests pass a
     * mockable clock so TTL-eviction assertions don't depend on wall
     * time.
     */
    now?: () => number;
}

/**
 * Default in-memory `ReplayStorage`. A single ring buffer of the last
 * `maxSamples` samples across ALL keys the BoundedReplayQueryable is
 * subscribed to. Cheap, zero-dependency, safe for demo + small-scale
 * production; not durable across process restarts.
 *
 * Overflow semantics: when the buffer reaches `maxSamples`, the next
 * `save` evicts the oldest entry (FIFO). No per-key retention — a
 * high-rate key can flush lower-rate keys out of the buffer. For
 * per-key retention, use `PerKeyInMemoryReplayStorage`.
 *
 * Milestone 21 — TTL eviction: when `ttlMs` is set, `save` also
 * evicts entries whose age is greater than the TTL, and `loadSince`
 * filters expired entries out of the yielded snapshot so a paused
 * writer doesn't leave stale samples visible to readers.
 *
 * Concurrency: `loadSince` snapshots the array at call time; new
 * `save` calls during iteration do NOT surface in the current
 * iteration (avoids readers observing "the buffer grew while I was
 * mid-iteration" oddities). Simple mutex-free — the storage class is
 * used from JS single-threaded contexts under the BoundedReplayQueryable's
 * own async orchestration.
 */
export class InMemoryReplayStorage implements ReplayStorage {
    private readonly maxSamples: number;
    private readonly ttlMs: number | undefined;
    private readonly now: () => number;
    private buffer: Array<{ seq: bigint; sample: Sample; savedAt: number }> = [];
    private latest: bigint | null = null;

    /**
     * Accepts EITHER a bare `maxSamples` count (matches the pre-M21
     * one-arg shape `new InMemoryReplayStorage(1000)`) OR an options
     * object with `maxSamples` + `ttlMs` + `now`.
     */
    constructor(maxSamplesOrOptions: number | InMemoryReplayStorageOptions = 1000) {
        const opts: InMemoryReplayStorageOptions = typeof maxSamplesOrOptions === 'number'
            ? { maxSamples: maxSamplesOrOptions }
            : maxSamplesOrOptions;
        const maxSamples = opts.maxSamples ?? 1000;
        if (!Number.isFinite(maxSamples) || maxSamples < 1) {
            throw new Error(`InMemoryReplayStorage: maxSamples=${maxSamples} must be >= 1`);
        }
        this.maxSamples = Math.floor(maxSamples);
        if (opts.ttlMs !== undefined) {
            if (!Number.isFinite(opts.ttlMs) || opts.ttlMs <= 0) {
                throw new Error(`InMemoryReplayStorage: ttlMs=${opts.ttlMs} must be > 0`);
            }
            this.ttlMs = Math.floor(opts.ttlMs);
        } else {
            this.ttlMs = undefined;
        }
        this.now = opts.now ?? Date.now;
    }

    save(seq: bigint, sample: Sample): void {
        const savedAt = this.now();
        // M21 — TTL sweep BEFORE size trim so an expired ring doesn't
        // count against the new sample's size budget. The buffer is
        // seq-ascending which correlates with savedAt-ascending under
        // the M21 clock assumption (monotonic `now`), so a prefix
        // scan finds all stale entries.
        if (this.ttlMs !== undefined) {
            const cutoff = savedAt - this.ttlMs;
            let staleCount = 0;
            for (const entry of this.buffer) {
                if (entry.savedAt >= cutoff) break;
                staleCount++;
            }
            if (staleCount > 0) {
                this.buffer.splice(0, staleCount);
            }
        }
        // Push and evict-oldest on overflow. O(1) amortized with
        // small-window shift; Array.shift is O(N) but for N ~= 1000
        // this is nanoseconds per insert. A ring-buffer index would
        // be a micro-optimization not worth the complexity here.
        this.buffer.push({ seq, sample, savedAt });
        if (this.buffer.length > this.maxSamples) {
            this.buffer.shift();
        }
        this.latest = seq;
    }

    async *loadSince(cursor: bigint): AsyncIterable<{ seq: bigint; sample: Sample }> {
        // M21 — lazy TTL filter on read too, so a paused writer
        // doesn't leave stale samples visible to a reader.
        const cutoff = this.ttlMs !== undefined
            ? this.now() - this.ttlMs
            : -Infinity;
        // Snapshot the buffer so concurrent `save` calls don't
        // perturb the iteration order.
        const snap = this.buffer.slice();
        for (const entry of snap) {
            if (entry.seq <= cursor) continue;
            if (entry.savedAt < cutoff) continue;
            yield { seq: entry.seq, sample: entry.sample };
        }
    }

    latestSeq(): bigint | null {
        return this.latest;
    }

    size(): number {
        return this.buffer.length;
    }
}

/**
 * Milestone 21 — options for `PerKeyInMemoryReplayStorage`.
 */
export interface PerKeyInMemoryReplayStorageOptions {
    /**
     * Ring buffer capacity PER key. Distinct keys get independent
     * FIFO rings — a high-rate `demo/live` key cannot evict entries
     * for a lower-rate `demo/config` key. Default 100.
     */
    maxSamplesPerKey?: number;
    /**
     * Milestone 21 — age-based eviction, in ms. Same semantics as
     * `InMemoryReplayStorageOptions.ttlMs`. Undefined = no TTL.
     */
    ttlMs?: number;
    /**
     * Clock source. Default `Date.now`. Tests pass a mockable clock.
     */
    now?: () => number;
}

/**
 * Milestone 21 — per-key in-memory `ReplayStorage`. Retains up to
 * `maxSamplesPerKey` samples PER key expression (unlike
 * `InMemoryReplayStorage`, which shares one global ring across keys).
 * Prevents high-rate keys from flushing lower-rate keys out of the
 * buffer — useful when a session multiplexes multiple logical streams
 * over the same replay window.
 *
 * Overflow (per key): FIFO — the oldest entry for that key evicts
 * when the key's ring reaches its cap. Total memory scales with
 * `distinct_keys * maxSamplesPerKey`.
 *
 * Milestone 21 — TTL eviction: same shape as `InMemoryReplayStorage`.
 * On `save`, expired entries within THAT KEY's ring are trimmed
 * first; on `loadSince`, expired entries are filtered from the
 * yielded snapshot.
 *
 * Ordering: `loadSince` yields entries in ascending SEQ order across
 * ALL keys (the class merges each key's ring into a single sorted
 * output). This matches `InMemoryReplayStorage`'s ordering so a
 * subscriber consuming `?since=<seq>` sees the same monotonic seq
 * stream regardless of which storage the queryable is backed by.
 *
 * Concurrency: same as `InMemoryReplayStorage` — snapshots on read;
 * no locks; single-threaded JS friendly.
 *
 * @example
 * ```ts
 * import { BoundedReplayQueryable, PerKeyInMemoryReplayStorage } from '@tegmentum/zenoh-wasm';
 *
 * const replay = new BoundedReplayQueryable(sess, {
 *   keyPrefix: 'sys/replay',
 *   storage: new PerKeyInMemoryReplayStorage({ maxSamplesPerKey: 100, ttlMs: 60_000 }),
 * });
 * ```
 */
export class PerKeyInMemoryReplayStorage implements ReplayStorage {
    private readonly maxSamplesPerKey: number;
    private readonly ttlMs: number | undefined;
    private readonly now: () => number;
    private buffers: Map<string, Array<{ seq: bigint; sample: Sample; savedAt: number }>> = new Map();
    private latest: bigint | null = null;
    /**
     * @internal — running total, kept accurate across save/evict.
     * O(1) `size()` without walking the Map.
     */
    private totalCount = 0;

    constructor(options: PerKeyInMemoryReplayStorageOptions = {}) {
        const maxSamplesPerKey = options.maxSamplesPerKey ?? 100;
        if (!Number.isFinite(maxSamplesPerKey) || maxSamplesPerKey < 1) {
            throw new Error(
                `PerKeyInMemoryReplayStorage: maxSamplesPerKey=${maxSamplesPerKey} must be >= 1`,
            );
        }
        this.maxSamplesPerKey = Math.floor(maxSamplesPerKey);
        if (options.ttlMs !== undefined) {
            if (!Number.isFinite(options.ttlMs) || options.ttlMs <= 0) {
                throw new Error(
                    `PerKeyInMemoryReplayStorage: ttlMs=${options.ttlMs} must be > 0`,
                );
            }
            this.ttlMs = Math.floor(options.ttlMs);
        } else {
            this.ttlMs = undefined;
        }
        this.now = options.now ?? Date.now;
    }

    save(seq: bigint, sample: Sample): void {
        const savedAt = this.now();
        const key = sample.keyExpr;
        let ring = this.buffers.get(key);
        if (!ring) {
            ring = [];
            this.buffers.set(key, ring);
        }
        // TTL sweep (this key's ring only). Same prefix-scan as
        // InMemoryReplayStorage — savedAt is monotonic within a
        // single storage instance because `now()` never runs
        // backwards in practice.
        if (this.ttlMs !== undefined) {
            const cutoff = savedAt - this.ttlMs;
            let staleCount = 0;
            for (const entry of ring) {
                if (entry.savedAt >= cutoff) break;
                staleCount++;
            }
            if (staleCount > 0) {
                ring.splice(0, staleCount);
                this.totalCount -= staleCount;
            }
        }
        ring.push({ seq, sample, savedAt });
        this.totalCount++;
        if (ring.length > this.maxSamplesPerKey) {
            ring.shift();
            this.totalCount--;
        }
        // latest is the global max seq — a monotonically-increasing
        // caller-supplied value, so we only need to track upward.
        if (this.latest === null || seq > this.latest) {
            this.latest = seq;
        }
    }

    async *loadSince(cursor: bigint): AsyncIterable<{ seq: bigint; sample: Sample }> {
        const cutoff = this.ttlMs !== undefined
            ? this.now() - this.ttlMs
            : -Infinity;
        // Merge every key's snapshot into a single seq-ordered
        // output. For small K (distinct keys) and small N (samples
        // per key) a straight collect-and-sort is simpler than a
        // K-way merge and doesn't measurably differ on realistic
        // buffer sizes (K <= 100, N <= 1000).
        const collected: Array<{ seq: bigint; sample: Sample }> = [];
        for (const ring of this.buffers.values()) {
            for (const entry of ring) {
                if (entry.seq <= cursor) continue;
                if (entry.savedAt < cutoff) continue;
                collected.push({ seq: entry.seq, sample: entry.sample });
            }
        }
        collected.sort((a, b) => {
            if (a.seq < b.seq) return -1;
            if (a.seq > b.seq) return 1;
            return 0;
        });
        for (const entry of collected) {
            yield entry;
        }
    }

    latestSeq(): bigint | null {
        return this.latest;
    }

    size(): number {
        return this.totalCount;
    }

    /**
     * Milestone 21 — number of distinct keys currently retained.
     * Useful for observability ("this storage is tracking N logical
     * streams right now"). Exposed as a getter (not a method) so
     * a bare `storage.keyCount` access reads the current count.
     */
    get keyCount(): number {
        return this.buffers.size;
    }
}

/** Options for `BoundedReplayQueryable`. */
export interface BoundedReplayQueryableOptions {
    /**
     * Key expression to subscribe to and to serve replay from. The
     * queryable is declared on `keyPrefix + '/**'` (so `?since=<seq>`
     * queries can specify a subselector); the subscriber uses
     * `keyPrefix + '/**'` too.
     *
     * Example: `keyPrefix: 'sys/replay'` → subscribes to
     * `sys/replay/**`, declares queryable on `sys/replay/**`.
     * A consumer publishing on `sys/replay/demo/event` gets both live
     * delivery (via the sub) and replay coverage.
     *
     * Alternative: pass `subscribeKey` and `queryableKey` separately
     * (see the two-key constructor variant if you want to serve replay
     * on a different key than the tracked one). This single-key
     * shorthand covers the 90% case.
     */
    keyPrefix: string;
    /**
     * Storage backend. Default: `new InMemoryReplayStorage(maxSamples)`
     * where `maxSamples` defaults to 1000. Pass a custom
     * implementation for persistence or per-key retention.
     */
    storage?: ReplayStorage;
    /**
     * When using the default in-memory storage, the ring buffer's
     * `maxSamples`. Ignored if `storage` is supplied. Default 1000.
     */
    maxSamples?: number;
    /**
     * Cursor field name in the incoming query's `?<field>=<cursor>`
     * parameter. Default `'seq'` — matches the wrapper's default in
     * `ReplayQueryableConfig`.
     */
    cursorFieldName?: string;
    /**
     * MIME type used on replies. Default `'application/octet-stream'`
     * — replies carry the exact payload of the buffered sample. If
     * consumers want a wrapper envelope (`{ seq, payload }`), set
     * `encoding: 'application/json'` and provide a `formatReply`
     * callback.
     */
    encoding?: string;
    /**
     * Optional reply formatter. When set, the queryable serializes the
     * caller's return value as the reply payload instead of the raw
     * sample payload. Useful for including seq in the reply so the
     * subscriber's `onReplay` handler can advance its cursor without
     * needing a side channel.
     *
     * Default (unset): reply body IS the sample payload as-is. The
     * subscriber's `onReplay` handler must know how to interpret it
     * (e.g. the payload IS a JSON blob with a `seq` field).
     */
    formatReply?: (entry: { seq: bigint; sample: Sample }) => Uint8Array | string;
}

/**
 * Milestone 19 — the pre-built cooperating queryable for the M18
 * replay-on-reconnect recipe. Instantiate, call `start()`, and it does
 * everything the M18 doc §"Item 7" §"Cooperating-queryable protocol"
 * describes.
 *
 * @example
 * ```ts
 * import { Session, BoundedReplayQueryable } from '@tegmentum/zenoh-wasm';
 *
 * const sess = await Session.open({
 *     mode: 'client',
 *     connect: { endpoints: ['ext/ws://127.0.0.1:7447'] },
 * });
 *
 * const replay = new BoundedReplayQueryable(sess, {
 *     keyPrefix: 'demo/events',
 *     maxSamples: 1000,
 *     formatReply: (e) => JSON.stringify({
 *         seq: e.seq.toString(),
 *         payload: new TextDecoder().decode(e.sample.payload),
 *     }),
 * });
 * await replay.start();
 *
 * // Publish freely — the class observes and buffers each sample.
 * await sess.put('demo/events/user-1', 'hello');
 * await sess.put('demo/events/user-2', 'world');
 *
 * // Later, the subscriber issues a get on `demo/events/**?seq=<cursor>`
 * // and receives one reply per buffered sample past that seq. When
 * // the subscriber is done:
 * await replay.close();
 * ```
 */
export class BoundedReplayQueryable {
    private readonly sess: Session;
    private readonly opts: Required<Pick<BoundedReplayQueryableOptions,
        'keyPrefix' | 'cursorFieldName' | 'encoding'>>
        & { storage: ReplayStorage; formatReply?: BoundedReplayQueryableOptions['formatReply'] };
    private nextSeq: bigint = 1n;
    private sub: Subscription | null = null;
    private queryable: Queryable | null = null;
    private started = false;
    private closed = false;
    private subLoop: Promise<void> | null = null;
    private qLoop: Promise<void> | null = null;

    constructor(sess: Session, options: BoundedReplayQueryableOptions) {
        this.sess = sess;
        const storage = options.storage ?? new InMemoryReplayStorage(options.maxSamples ?? 1000);
        this.opts = {
            keyPrefix: options.keyPrefix,
            cursorFieldName: options.cursorFieldName ?? 'seq',
            encoding: options.encoding ?? 'application/octet-stream',
            storage,
            formatReply: options.formatReply,
        };
    }

    /** True after `start()` has attached both subscriber and queryable. */
    get isStarted(): boolean { return this.started; }
    /** True after `close()` has torn both down. */
    get isClosed(): boolean { return this.closed; }
    /** Accessor for the underlying storage (for tests / observability). */
    get storage(): ReplayStorage { return this.opts.storage; }

    /**
     * Attach the subscription + queryable. Idempotent — subsequent
     * calls after the first are no-ops (a second `start` on an already-
     * started instance returns immediately without re-declaring).
     *
     * The subscribe key + queryable key are `keyPrefix + '/**'` (a
     * wildcard). Both attach synchronously; the internal loops run in
     * the background.
     */
    async start(): Promise<void> {
        if (this.started || this.closed) return;
        this.started = true;
        const key = `${this.opts.keyPrefix}/**`;

        this.sub = await this.sess.subscribe(key);
        this.queryable = await this.sess.declareQueryable(key);

        // Subscriber loop — observes each sample, assigns a seq,
        // persists via storage. Runs in the background; errors are
        // logged but never propagate.
        this.subLoop = (async () => {
            try {
                for await (const sample of this.sub!) {
                    if (this.closed) break;
                    const seq = this.nextSeq++;
                    try {
                        await this.opts.storage.save(seq, sample);
                    } catch (e) {
                        // eslint-disable-next-line no-console
                        console.warn(`[BoundedReplayQueryable] storage.save threw: ${(e as Error).message ?? e}`);
                    }
                }
            } catch (e) {
                if (!this.closed) {
                    // eslint-disable-next-line no-console
                    console.warn(`[BoundedReplayQueryable] subscriber loop err: ${(e as Error).message ?? e}`);
                }
            }
        })();

        // Queryable loop — parses ?<field>=<cursor> from each query
        // and streams every stored sample with seq > cursor. Runs
        // sequentially — one query at a time — because the storage's
        // async iterator is per-call and we don't want two concurrent
        // iterations to interleave replies (which would confuse the
        // subscriber's cursor advancement).
        this.qLoop = (async () => {
            try {
                for await (const query of this.queryable!) {
                    if (this.closed) break;
                    try {
                        const params = query.parameters ?? '';
                        const cursor = parseCursor(params, this.opts.cursorFieldName);
                        let replied = 0;
                        for await (const entry of this.opts.storage.loadSince(cursor)) {
                            if (this.closed) break;
                            const body = this.opts.formatReply
                                ? this.opts.formatReply(entry)
                                : entry.sample.payload;
                            await query.reply(body, this.opts.encoding);
                            replied++;
                        }
                        // Best-effort trace; consumers can wire their
                        // own onQuery hook if they need per-query
                        // observability. Kept quiet by default.
                        void replied;
                    } catch (e) {
                        // eslint-disable-next-line no-console
                        console.warn(`[BoundedReplayQueryable] query handling err: ${(e as Error).message ?? e}`);
                    } finally {
                        query.finish();
                    }
                }
            } catch (e) {
                if (!this.closed) {
                    // eslint-disable-next-line no-console
                    console.warn(`[BoundedReplayQueryable] queryable loop err: ${(e as Error).message ?? e}`);
                }
            }
        })();
    }

    /**
     * Tear down the subscription and queryable. Idempotent; safe to
     * call more than once. Waits for both background loops to observe
     * the closed flag and exit (bounded by their next poll cycle).
     */
    async close(): Promise<void> {
        if (this.closed) return;
        this.closed = true;
        // Close the sub + queryable — the loops observe `closed` on
        // their next iteration and exit. Order matters: closing the
        // resource surfaces `undefined` from the iterator's next poll,
        // making the loop exit deterministically.
        try { if (this.sub) await this.sub.close(); } catch { /* ignore */ }
        try { if (this.queryable) await this.queryable.close(); } catch { /* ignore */ }
        // Wait for the background loops to observe close. Bounded by
        // one poll interval; safe to await.
        try { if (this.subLoop) await this.subLoop; } catch { /* ignore */ }
        try { if (this.qLoop) await this.qLoop; } catch { /* ignore */ }
    }

    /**
     * The highest seq the buffer has observed, or `null` if empty.
     * Useful for tests and for consumers driving a status readout.
     */
    async latestSeq(): Promise<bigint | null> {
        return await Promise.resolve(this.opts.storage.latestSeq());
    }
}

/**
 * @internal — parse a `<field>=<value>` cursor out of a URL-style
 * `parameters` string. Returns the parsed bigint, or `0n` if the
 * field is absent or unparseable. Matches the M18 wrapper's default
 * `?since=<cursor>` shape.
 */
function parseCursor(params: string, field: string): bigint {
    if (!params) return 0n;
    // Match `field=<value>`; value may be url-encoded.
    const re = new RegExp(`(?:^|&)${escapeRegExp(field)}=([^&]+)`);
    const m = re.exec(params);
    if (!m) return 0n;
    try {
        return BigInt(decodeURIComponent(m[1]));
    } catch {
        return 0n;
    }
}

function escapeRegExp(s: string): string {
    return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}
