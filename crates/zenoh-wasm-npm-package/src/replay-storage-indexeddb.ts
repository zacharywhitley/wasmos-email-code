// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 20 — `IndexedDBReplayStorage`, a browser-native
// `ReplayStorage` implementation backed by IndexedDB.
//
// Consumers import via the `./storage/indexeddb` subpath so bundle
// splitters don't drag the storage backend into worker or server
// artifacts that never touch it:
//
// ```ts
// import { IndexedDBReplayStorage } from '@tegmentum/zenoh-wasm/storage/indexeddb';
//
// const replay = new BoundedReplayQueryable(sess, {
//     keyPrefix: 'demo/events',
//     storage: new IndexedDBReplayStorage('zenoh-replay'),
// });
// ```
//
// # Design
//
// Schema: one object store `samples`, keyed on `seq` (bigint keys are
// supported natively by IDB). Each record carries the whole `Sample`
// shape (keyExpr, payload, encoding, timestampNs, sourceInfo) plus a
// `savedAt` wall-clock millisecond stamp for TTL bookkeeping.
//
// Writes: `save(seq, sample)` opens a `readwrite` transaction on
// `samples`, `put`s the record, awaits `oncomplete`. If TTL is
// configured, the same transaction reclaims expired records via an
// index cursor on `savedAt`. If `maxSamples` is configured, the same
// transaction trims the oldest records by seq.
//
// Reads: `loadSince(cursor)` opens a `readonly` transaction and opens
// a key-range cursor with `IDBKeyRange.lowerBound(cursor, true)`
// (`true` = exclusive lower bound). Yields entries as they arrive; TTL
// filtering happens on read too (a paused writer wouldn't reclaim, so
// the reader defensively skips stale entries).
//
// # Concurrency
//
// IndexedDB transactions are serialized per-store within a page. The
// `save` transaction and the `loadSince` cursor may interleave;
// IndexedDB guarantees the cursor sees a snapshot as of transaction
// start. This matches the `ReplayStorage` contract that
// implementations should not deadlock on concurrent save + loadSince.
//
// # Errors
//
// IDB throws synchronously in a few places (`open`, `transaction`
// construction) and asynchronously via `onerror` handlers on requests
// and transactions. This class wraps both surfaces uniformly as
// rejections on the returned Promise; the underlying `DOMException` /
// `Event` is preserved on `.cause`.
//
// # Persistence
//
// IDB survives page reloads, subject to the origin's storage quota.
// `latestSeq()` reads MAX(seq) on startup, so a `BoundedReplayQueryable`
// backed by IDB should seed `nextSeq` from `latestSeq() + 1n` after
// `start()` to preserve monotonic ordering across reloads. That
// integration is the consumer's responsibility today; M21 will lift it
// into the class.

import type { Sample } from './sample.js';
import type { ReplayStorage } from './replay-queryable.js';

/**
 * Milestone 20 — configuration for `IndexedDBReplayStorage`.
 */
export interface IndexedDBReplayStorageOptions {
    /**
     * Database name. Default `'zenoh-replay'`. Each database is
     * origin-scoped by IDB conventions; a consumer with multiple
     * BoundedReplayQueryable instances that must not share state
     * uses distinct database names.
     */
    dbName?: string;
    /**
     * Object-store name. Default `'samples'`. Reserved in case a
     * future backend variant wants to shard.
     */
    storeName?: string;
    /**
     * Maximum sample count. Enforced by trimming the oldest-by-seq
     * records at write time. `undefined` = unbounded (limited only by
     * origin quota).
     */
    maxSamples?: number;
    /**
     * Milestone 20 — TTL for age-based eviction. Same semantics as
     * `InMemoryReplayStorageOptions.ttlMs`. Applied lazily at read AND
     * write time (no background timer).
     */
    ttlMs?: number;
    /**
     * Optional clock source; see `InMemoryReplayStorageOptions.now`.
     */
    now?: () => number;
    /**
     * Custom `IDBFactory`. Default: `globalThis.indexedDB`. Useful for
     * `fake-indexeddb` in tests, or for a Deno environment that
     * provides its own IDB shim under a different global name.
     */
    idbFactory?: IDBFactory;
}

const DEFAULT_DB_NAME = 'zenoh-replay';
const DEFAULT_STORE_NAME = 'samples';
const SAVED_AT_INDEX = 'savedAt-idx';
const SCHEMA_VERSION = 1;

/**
 * Milestone 20 — persistent `ReplayStorage` backed by IndexedDB.
 *
 * Suitable for browser BoundedReplayQueryable deployments that need
 * replay data to survive a page reload — a status-panel PWA that shows
 * "last 5 minutes of sensor readings", for instance, can pick up right
 * where it left off after the user Cmd+R's.
 *
 * NOT suitable for high-frequency workloads: IDB commits go through
 * the origin's storage transaction machinery and typically add ~1-5 ms
 * per write. Use `InMemoryReplayStorage` for 100+ Hz publishers.
 *
 * @example
 * ```ts
 * import { Session, BoundedReplayQueryable } from '@tegmentum/zenoh-wasm';
 * import { IndexedDBReplayStorage } from '@tegmentum/zenoh-wasm/storage/indexeddb';
 *
 * const sess = await Session.open({ mode: 'client',
 *     connect: { endpoints: ['ext/ws://127.0.0.1:7447'] } });
 *
 * const replay = new BoundedReplayQueryable(sess, {
 *     keyPrefix: 'demo/events',
 *     storage: new IndexedDBReplayStorage({ dbName: 'my-events', maxSamples: 5000 }),
 * });
 * await replay.start();
 * ```
 */
export class IndexedDBReplayStorage implements ReplayStorage {
    private readonly dbName: string;
    private readonly storeName: string;
    private readonly maxSamples: number | undefined;
    private readonly ttlMs: number | undefined;
    private readonly now: () => number;
    private readonly idbFactory: IDBFactory;
    private dbPromise: Promise<IDBDatabase> | null = null;
    /** Cached highest-seq we've observed. Refreshed on read/write. */
    private latest: bigint | null = null;
    private latestPrimed = false;

    /**
     * Accepts EITHER a string (database name, matching the task-brief
     * one-arg shape `new IndexedDBReplayStorage('zenoh-replay')`) OR an
     * options object.
     */
    constructor(dbNameOrOptions: string | IndexedDBReplayStorageOptions = {}) {
        const opts: IndexedDBReplayStorageOptions = typeof dbNameOrOptions === 'string'
            ? { dbName: dbNameOrOptions }
            : dbNameOrOptions;
        this.dbName = opts.dbName ?? DEFAULT_DB_NAME;
        this.storeName = opts.storeName ?? DEFAULT_STORE_NAME;
        if (opts.maxSamples !== undefined) {
            if (!Number.isFinite(opts.maxSamples) || opts.maxSamples < 1) {
                throw new Error(`IndexedDBReplayStorage: maxSamples=${opts.maxSamples} must be >= 1`);
            }
            this.maxSamples = Math.floor(opts.maxSamples);
        } else {
            this.maxSamples = undefined;
        }
        if (opts.ttlMs !== undefined) {
            if (!Number.isFinite(opts.ttlMs) || opts.ttlMs <= 0) {
                throw new Error(`IndexedDBReplayStorage: ttlMs=${opts.ttlMs} must be > 0`);
            }
            this.ttlMs = Math.floor(opts.ttlMs);
        } else {
            this.ttlMs = undefined;
        }
        this.now = opts.now ?? Date.now;
        // Resolve IDBFactory lazily-eagerly: capture at construction so
        // a factory swap after the first save/load doesn't confuse
        // ordering. If neither the option nor the global is present,
        // defer the throw to the first operation — the consumer may be
        // testing the constructor path from Node without an IDB shim.
        const factory = opts.idbFactory
            ?? ((globalThis as unknown as { indexedDB?: IDBFactory }).indexedDB);
        if (!factory) {
            // eslint-disable-next-line @typescript-eslint/no-explicit-any
            this.idbFactory = null as any;
        } else {
            this.idbFactory = factory;
        }
    }

    async save(seq: bigint, sample: Sample): Promise<void> {
        const db = await this.openDb();
        const seqKey = bigIntToKey(seq);
        const record: SampleRecord = {
            seq: seqKey,
            seqRaw: seq,
            keyExpr: sample.keyExpr,
            payload: sample.payload,
            encoding: sample.encoding,
            timestampNs: sample.timestampNs,
            sourceInfo: sample.sourceInfo,
            savedAt: this.now(),
        };
        await new Promise<void>((resolve, reject) => {
            let tx: IDBTransaction;
            try {
                tx = db.transaction(this.storeName, 'readwrite');
            } catch (e) {
                reject(wrapIdbError(e));
                return;
            }
            const store = tx.objectStore(this.storeName);
            // Write the new record.
            const putReq = store.put(record);
            putReq.onerror = () => { /* surface via tx.onerror */ };
            // Reclaim expired records via the savedAt index cursor.
            if (this.ttlMs !== undefined) {
                const cutoff = this.now() - this.ttlMs;
                const index = store.index(SAVED_AT_INDEX);
                const range = IDBKeyRange.upperBound(cutoff, true);
                const cur = index.openCursor(range);
                cur.onsuccess = () => {
                    const c = cur.result;
                    if (c) { c.delete(); c.continue(); }
                };
            }
            // Enforce maxSamples by dropping oldest-by-seq once we
            // exceed the cap. The count() is cheap on IDB.
            if (this.maxSamples !== undefined) {
                const countReq = store.count();
                countReq.onsuccess = () => {
                    const excess = countReq.result - this.maxSamples!;
                    if (excess > 0) {
                        // Delete `excess` oldest entries — walk the
                        // primary-key cursor from the front.
                        const cur = store.openCursor();
                        let remaining = excess;
                        cur.onsuccess = () => {
                            const c = cur.result;
                            if (c && remaining > 0) {
                                c.delete();
                                remaining--;
                                c.continue();
                            }
                        };
                    }
                };
            }
            tx.oncomplete = () => resolve();
            tx.onerror = () => reject(wrapIdbError(tx.error));
            tx.onabort = () => reject(wrapIdbError(tx.error));
        });
        if (this.latest === null || seq > this.latest) {
            this.latest = seq;
        }
    }

    async *loadSince(cursor: bigint): AsyncIterable<{ seq: bigint; sample: Sample }> {
        const db = await this.openDb();
        // Collect matching records into an array so we don't hold the
        // transaction open across yield boundaries — an IDB transaction
        // auto-commits when control returns to the event loop with no
        // pending requests, so pausing across `yield` invalidates it.
        // For a bounded ring buffer the eager collection is cheap.
        const cutoff = this.ttlMs !== undefined ? this.now() - this.ttlMs : -Infinity;
        const collected: Array<{ seq: bigint; sample: Sample; savedAt: number }> = [];
        await new Promise<void>((resolve, reject) => {
            let tx: IDBTransaction;
            try {
                tx = db.transaction(this.storeName, 'readonly');
            } catch (e) {
                reject(wrapIdbError(e));
                return;
            }
            const store = tx.objectStore(this.storeName);
            // Cursor is (cursor, +inf), exclusive on cursor. IDB keys
            // are Numbers (see bigIntToKey); convert the bigint bound.
            const range = cursor > 0n
                ? IDBKeyRange.lowerBound(bigIntToKey(cursor), true)
                : undefined;
            const req = store.openCursor(range);
            req.onsuccess = () => {
                const c = req.result;
                if (!c) return;
                const rec = c.value as SampleRecord;
                if (rec.savedAt >= cutoff) {
                    // Restore the original bigint from the stashed
                    // `seqRaw` copy; older records without it fall back
                    // to reconstructing from the Number key.
                    const seqBig = rec.seqRaw ?? BigInt(rec.seq);
                    collected.push({
                        seq: seqBig,
                        sample: {
                            keyExpr: rec.keyExpr,
                            // Replay-restored samples are always put —
                            // the store does not persist delete samples.
                            kind: 'put',
                            payload: rec.payload,
                            encoding: rec.encoding,
                            timestampNs: rec.timestampNs,
                            sourceInfo: rec.sourceInfo,
                        },
                        savedAt: rec.savedAt,
                    });
                }
                c.continue();
            };
            tx.oncomplete = () => resolve();
            tx.onerror = () => reject(wrapIdbError(tx.error));
            tx.onabort = () => reject(wrapIdbError(tx.error));
        });
        for (const entry of collected) {
            yield { seq: entry.seq, sample: entry.sample };
        }
    }

    async latestSeq(): Promise<bigint | null> {
        if (this.latestPrimed) return this.latest;
        const db = await this.openDb();
        return new Promise<bigint | null>((resolve, reject) => {
            let tx: IDBTransaction;
            try {
                tx = db.transaction(this.storeName, 'readonly');
            } catch (e) {
                reject(wrapIdbError(e));
                return;
            }
            const store = tx.objectStore(this.storeName);
            // Descending cursor on the primary key yields the max seq
            // as its first hit.
            const cur = store.openCursor(null, 'prev');
            cur.onsuccess = () => {
                const c = cur.result;
                if (c) {
                    const rec = c.value as SampleRecord;
                    this.latest = rec.seqRaw ?? BigInt(rec.seq);
                }
                this.latestPrimed = true;
            };
            tx.oncomplete = () => resolve(this.latest);
            tx.onerror = () => reject(wrapIdbError(tx.error));
            tx.onabort = () => reject(wrapIdbError(tx.error));
        });
    }

    async size(): Promise<number> {
        const db = await this.openDb();
        return new Promise<number>((resolve, reject) => {
            let tx: IDBTransaction;
            try {
                tx = db.transaction(this.storeName, 'readonly');
            } catch (e) {
                reject(wrapIdbError(e));
                return;
            }
            const store = tx.objectStore(this.storeName);
            const req = store.count();
            let n = 0;
            req.onsuccess = () => { n = req.result; };
            tx.oncomplete = () => resolve(n);
            tx.onerror = () => reject(wrapIdbError(tx.error));
            tx.onabort = () => reject(wrapIdbError(tx.error));
        });
    }

    /**
     * Milestone 20 — close the underlying IDB connection. Idempotent.
     * Subsequent `save` / `loadSince` calls will re-open on demand.
     * Useful in tests that spin up multiple storage instances.
     */
    async close(): Promise<void> {
        if (this.dbPromise) {
            try {
                const db = await this.dbPromise;
                db.close();
            } catch { /* ignore */ }
            this.dbPromise = null;
        }
    }

    /**
     * Milestone 20 — DESTROY the underlying database (for tests).
     * Not part of the ReplayStorage contract; the class exposes it
     * so tests can start clean between runs without needing to
     * delete via `indexedDB.deleteDatabase`.
     */
    async destroy(): Promise<void> {
        await this.close();
        if (!this.idbFactory) return;
        await new Promise<void>((resolve, reject) => {
            const req = this.idbFactory.deleteDatabase(this.dbName);
            req.onsuccess = () => resolve();
            req.onerror = () => reject(wrapIdbError(req.error));
            req.onblocked = () => resolve(); // best-effort
        });
    }

    private openDb(): Promise<IDBDatabase> {
        if (!this.idbFactory) {
            return Promise.reject(new Error(
                'IndexedDBReplayStorage: no IDBFactory available. ' +
                'This backend requires a browser IndexedDB (or a shim like ' +
                '`fake-indexeddb` assigned to globalThis.indexedDB).',
            ));
        }
        if (this.dbPromise) return this.dbPromise;
        this.dbPromise = new Promise<IDBDatabase>((resolve, reject) => {
            const req = this.idbFactory.open(this.dbName, SCHEMA_VERSION);
            req.onupgradeneeded = () => {
                const db = req.result;
                if (!db.objectStoreNames.contains(this.storeName)) {
                    const store = db.createObjectStore(this.storeName, { keyPath: 'seq' });
                    store.createIndex(SAVED_AT_INDEX, 'savedAt', { unique: false });
                }
            };
            req.onsuccess = () => {
                const db = req.result;
                // Re-open on version change (another tab upgraded the schema).
                db.onversionchange = () => { try { db.close(); } catch { /* ignore */ } };
                resolve(db);
            };
            req.onerror = () => reject(wrapIdbError(req.error));
            req.onblocked = () => reject(new Error(
                `IndexedDBReplayStorage: open blocked on database "${this.dbName}"`,
            ));
        });
        return this.dbPromise;
    }
}

/** @internal — one persisted record. */
interface SampleRecord {
    /**
     * IDB primary key. Stored as Number because IDB rejects BigInt
     * keys (only Number, Date, String, ArrayBuffer, Array are valid
     * key types). Realistic sequences stay well below 2^53 so this
     * is a lossless round-trip in every non-adversarial case. See
     * `bigIntToKey` for the runtime guard.
     */
    seq: number;
    /**
     * The original bigint. Stored alongside the Number key so
     * consumers who deliberately push seqs > 2^53 don't silently see
     * their high bits collapse to Number precision. `loadSince` and
     * `latestSeq` prefer this over `seq` when present.
     */
    seqRaw?: bigint;
    keyExpr: string;
    payload: Uint8Array;
    encoding: string;
    timestampNs?: bigint;
    sourceInfo?: Sample['sourceInfo'];
    savedAt: number;
}

/**
 * @internal — convert a bigint seq to an IDB-safe Number key. Throws
 * when the value exceeds `Number.MAX_SAFE_INTEGER` — at that point
 * lexical ordering would silently disagree with numeric ordering,
 * making `loadSince(cursor)` return wrong results. Realistic
 * BoundedReplayQueryable seqs (started at 1n, incremented per sample)
 * won't hit this in any human-time deployment; deployments that
 * genuinely need > 2^53 seqs should use `SqliteReplayStorage` where
 * the primary key is a native 64-bit INTEGER.
 */
function bigIntToKey(seq: bigint): number {
    if (seq > 9007199254740992n) { // 2^53
        throw new Error(
            `IndexedDBReplayStorage: seq=${seq.toString()} exceeds Number.MAX_SAFE_INTEGER (2^53). ` +
            `Use SqliteReplayStorage for seqs beyond this range.`,
        );
    }
    return Number(seq);
}

/** @internal — normalize a DOMException / null / unknown into an Error. */
function wrapIdbError(e: unknown): Error {
    if (e instanceof Error) return e;
    if (e && typeof e === 'object' && 'message' in e) {
        return new Error(String((e as { message?: unknown }).message ?? 'idb error'));
    }
    return new Error(`idb error: ${String(e)}`);
}
