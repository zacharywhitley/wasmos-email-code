// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 20 — `SqliteReplayStorage`, a persistent `ReplayStorage`
// backed by SQLite. Ships as an OPT-IN companion — the wrapper
// declares neither `better-sqlite3` nor `node:sqlite` as a hard
// dependency so consumers who don't need durable replay don't pay the
// binary / native-module cost.
//
// # Runtime detection
//
// Two backend flavors, resolved automatically at first-use:
//
//   1. `node:sqlite` — Node 22.5+ built-in. Zero-install; used
//      preferentially when present. The API is synchronous and
//      mirrors better-sqlite3's shape.
//   2. `better-sqlite3` — npm module. Peer-optional; used when
//      `node:sqlite` is unavailable AND the module resolves.
//
// If NEITHER is present, the constructor is a no-op but the first
// `save` / `loadSince` / `latestSeq` call throws with a clear
// remediation message.
//
// Consumers import via the `./storage/sqlite` subpath:
//
// ```ts
// import { SqliteReplayStorage } from '@tegmentum/zenoh-wasm/storage/sqlite';
//
// const replay = new BoundedReplayQueryable(sess, {
//     keyPrefix: 'sys/replay',
//     storage: new SqliteReplayStorage('/tmp/replay.db'),
// });
// ```
//
// # Schema
//
// Single table `samples`:
//   * `seq INTEGER PRIMARY KEY` — the sample sequence number (fits
//     into a 64-bit signed int for realistic session lifetimes; a
//     wraparound would require ~9 exabytes of samples).
//   * `key_expr TEXT NOT NULL`
//   * `payload BLOB NOT NULL`
//   * `encoding TEXT NOT NULL DEFAULT ''`
//   * `timestamp_ns INTEGER` (nullable — some publishers omit)
//   * `source_id TEXT`, `source_sn INTEGER` (nullable — locally-
//     generated samples have no `sourceInfo`)
//   * `saved_at INTEGER NOT NULL` — wall-clock ms for TTL bookkeeping.
//
// Index on `saved_at` for TTL reclamation cursors. Primary key is
// already indexed for `loadSince` cursor scans.
//
// # Transactions
//
// Each `save` is a single `INSERT OR REPLACE` inside a `BEGIN`/`COMMIT`.
// When both `ttlMs` and `maxSamples` are configured, the same
// transaction reclaims stale rows and trims to the sample cap. All
// backend calls are synchronous (both `node:sqlite` and better-sqlite3
// are synchronous under the hood) but the interface returns Promises
// so the async contract in `ReplayStorage` is honored.
//
// # Persistence
//
// `latestSeq()` seeds from `MAX(seq)` on the first call so a
// `BoundedReplayQueryable` restart resumes numbering from where the
// previous instance left off (M20 punts the automatic seed at
// `start()` to a consumer opt-in; see the M20 doc's "what M21 would
// need").

import type { Sample } from './sample.js';
import type { ReplayStorage } from './replay-queryable.js';

/**
 * Milestone 20 — configuration for `SqliteReplayStorage`.
 */
export interface SqliteReplayStorageOptions {
    /**
     * Database file path. Passed through to `sqlite.open(path)`.
     * `:memory:` opens an in-process anonymous database (useful for
     * tests). Default: `:memory:` — the persistent variant should be
     * explicit.
     */
    path?: string;
    /**
     * Table name. Default `'samples'`. Reserved for cross-tenant
     * sharing of a single .db file.
     */
    tableName?: string;
    /**
     * Maximum sample count. Enforced at write time via a bulk delete
     * of the oldest-by-seq excess rows. `undefined` = unbounded.
     */
    maxSamples?: number;
    /**
     * Milestone 20 — TTL for age-based eviction. Same semantics as
     * `InMemoryReplayStorageOptions.ttlMs`.
     */
    ttlMs?: number;
    /**
     * Custom clock. See `InMemoryReplayStorageOptions.now`.
     */
    now?: () => number;
    /**
     * Which backend to use. `'auto'` (default) prefers `node:sqlite`
     * (Node 22.5+) and falls back to `better-sqlite3`. Explicit values
     * pin a backend — useful when a consumer wants deterministic
     * failure if their preferred backend isn't installed.
     */
    backend?: 'auto' | 'node' | 'better-sqlite3';
    /**
     * WAL mode. Default `true` — SQLite's write-ahead log gives
     * concurrent readers a clean view while a writer commits. Set
     * `false` for tests against `:memory:` (WAL isn't meaningful for
     * memory databases and some shims warn).
     */
    wal?: boolean;
}

const DEFAULT_TABLE_NAME = 'samples';

/**
 * Milestone 20 — persistent `ReplayStorage` backed by SQLite. See
 * this file's header comment for schema + backend selection.
 *
 * @example
 * ```ts
 * import { Session, BoundedReplayQueryable } from '@tegmentum/zenoh-wasm';
 * import { SqliteReplayStorage } from '@tegmentum/zenoh-wasm/storage/sqlite';
 *
 * const sess = await Session.open({ mode: 'client',
 *     connect: { endpoints: ['ext/ws://127.0.0.1:7447'] } });
 *
 * const replay = new BoundedReplayQueryable(sess, {
 *     keyPrefix: 'sys/replay',
 *     storage: new SqliteReplayStorage('./replay.db'),
 * });
 * await replay.start();
 * ```
 */
export class SqliteReplayStorage implements ReplayStorage {
    private readonly path: string;
    private readonly tableName: string;
    private readonly maxSamples: number | undefined;
    private readonly ttlMs: number | undefined;
    private readonly now: () => number;
    private readonly backendChoice: 'auto' | 'node' | 'better-sqlite3';
    private readonly wal: boolean;
    /** Cached highest-seq value. Refreshed on read/write. */
    private latest: bigint | null = null;
    private latestPrimed = false;
    /** @internal — the resolved DB handle. `null` until first use. */
    private db: SqliteBackendHandle | null = null;

    /**
     * Accepts EITHER a string (database path, matching the task-brief
     * one-arg shape `new SqliteReplayStorage('/tmp/replay.db')`) OR an
     * options object.
     */
    constructor(pathOrOptions: string | SqliteReplayStorageOptions = ':memory:') {
        const opts: SqliteReplayStorageOptions = typeof pathOrOptions === 'string'
            ? { path: pathOrOptions }
            : pathOrOptions;
        this.path = opts.path ?? ':memory:';
        this.tableName = opts.tableName ?? DEFAULT_TABLE_NAME;
        if (opts.maxSamples !== undefined) {
            if (!Number.isFinite(opts.maxSamples) || opts.maxSamples < 1) {
                throw new Error(`SqliteReplayStorage: maxSamples=${opts.maxSamples} must be >= 1`);
            }
            this.maxSamples = Math.floor(opts.maxSamples);
        } else {
            this.maxSamples = undefined;
        }
        if (opts.ttlMs !== undefined) {
            if (!Number.isFinite(opts.ttlMs) || opts.ttlMs <= 0) {
                throw new Error(`SqliteReplayStorage: ttlMs=${opts.ttlMs} must be > 0`);
            }
            this.ttlMs = Math.floor(opts.ttlMs);
        } else {
            this.ttlMs = undefined;
        }
        this.now = opts.now ?? Date.now;
        this.backendChoice = opts.backend ?? 'auto';
        this.wal = opts.wal ?? (this.path !== ':memory:');
    }

    async save(seq: bigint, sample: Sample): Promise<void> {
        const db = await this.ensureDb();
        const savedAt = this.now();
        const cutoff = this.ttlMs !== undefined ? savedAt - this.ttlMs : null;
        db.transact(() => {
            db.stmts.insert.run({
                $seq: seq,
                $key: sample.keyExpr,
                $payload: sample.payload,
                $encoding: sample.encoding ?? '',
                $timestampNs: sample.timestampNs ?? null,
                $sourceId: sample.sourceInfo?.sourceId ?? null,
                $sourceSn: sample.sourceInfo?.sourceSn ?? null,
                $savedAt: savedAt,
            });
            if (cutoff !== null) {
                db.stmts.reclaimTtl.run({ $cutoff: cutoff });
            }
            if (this.maxSamples !== undefined) {
                db.stmts.trimToCap.run({ $cap: this.maxSamples });
            }
        });
        if (this.latest === null || seq > this.latest) {
            this.latest = seq;
        }
    }

    async *loadSince(cursor: bigint): AsyncIterable<{ seq: bigint; sample: Sample }> {
        const db = await this.ensureDb();
        const cutoff = this.ttlMs !== undefined ? this.now() - this.ttlMs : -Infinity;
        // Snapshot rows into memory so the async iterator's yield
        // boundaries don't hold a live cursor. For a bounded ring this
        // is trivial; unbounded stores should page (M21 concern).
        const rows = db.stmts.selectSince.all({ $cursor: cursor });
        for (const row of rows) {
            // saved_at comes back as BigInt when setReadBigInts is on;
            // coerce for comparison with the Number cutoff. Millisecond
            // wall-clock stamps fit into Number safely.
            const savedAtRaw = row.saved_at;
            const savedAt = typeof savedAtRaw === 'bigint' ? Number(savedAtRaw) : Number(savedAtRaw);
            if (savedAt < cutoff) continue;
            const sample: Sample = {
                keyExpr: row.key_expr as string,
                // Replay-restored samples are always put — the store
                // does not persist delete samples (deletes signal
                // absence and would be redundant on replay).
                kind: 'put',
                payload: row.payload as Uint8Array,
                encoding: (row.encoding as string) ?? '',
            };
            if (row.timestamp_ns !== null && row.timestamp_ns !== undefined) {
                const ts = row.timestamp_ns;
                sample.timestampNs = typeof ts === 'bigint' ? ts : BigInt(ts as number);
            }
            if (row.source_id !== null && row.source_id !== undefined) {
                const sn = row.source_sn;
                sample.sourceInfo = {
                    sourceId: row.source_id as string,
                    sourceSn: typeof sn === 'bigint' ? sn : BigInt(sn ?? 0),
                };
            }
            const seqRaw = row.seq;
            const seq = typeof seqRaw === 'bigint' ? seqRaw : BigInt(seqRaw as number);
            yield { seq, sample };
        }
    }

    async latestSeq(): Promise<bigint | null> {
        if (this.latestPrimed) return this.latest;
        const db = await this.ensureDb();
        const row = db.stmts.selectLatest.get();
        this.latestPrimed = true;
        if (!row || row.max_seq === null || row.max_seq === undefined) {
            this.latest = null;
            return null;
        }
        const raw = row.max_seq;
        this.latest = typeof raw === 'bigint' ? raw : BigInt(raw as number);
        return this.latest;
    }

    async size(): Promise<number> {
        const db = await this.ensureDb();
        const row = db.stmts.selectCount.get();
        return Number(row?.n ?? 0);
    }

    /**
     * Milestone 20 — release the DB handle. Idempotent. Reopens on
     * demand if `save` / `loadSince` is called again.
     */
    async close(): Promise<void> {
        if (this.db) {
            try { this.db.close(); } catch { /* ignore */ }
            this.db = null;
        }
    }

    private async ensureDb(): Promise<SqliteBackendHandle> {
        if (this.db) return this.db;
        this.db = await openBackend(this.path, this.tableName, this.backendChoice, this.wal);
        return this.db;
    }
}

// ---------------------------------------------------------------
// Backend abstraction
//
// Both `node:sqlite` and `better-sqlite3` expose a similar surface —
// synchronous `prepare(sql)` returning a statement with `.run()` /
// `.get()` / `.all()`, plus a `transaction(fn)` helper. We normalize
// to one interface so the storage class can be backend-agnostic.
// ---------------------------------------------------------------

/** @internal — prepared statements the backend caches for reuse. */
interface PreparedStatements {
    insert: SqliteStatement;
    reclaimTtl: SqliteStatement;
    trimToCap: SqliteStatement;
    selectSince: SqliteStatement;
    selectLatest: SqliteStatement;
    selectCount: SqliteStatement;
}

/** @internal — the normalized statement surface (both backends). */
interface SqliteStatement {
    run(params?: Record<string, unknown>): void;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    get(params?: Record<string, unknown>): any;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    all(params?: Record<string, unknown>): any[];
}

/** @internal — the normalized DB handle surface. */
interface SqliteBackendHandle {
    stmts: PreparedStatements;
    transact: (fn: () => void) => void;
    close: () => void;
}

async function openBackend(
    path: string,
    tableName: string,
    choice: 'auto' | 'node' | 'better-sqlite3',
    wal: boolean,
): Promise<SqliteBackendHandle> {
    const preferNode = choice === 'auto' || choice === 'node';
    if (preferNode) {
        try {
            return await openNodeSqlite(path, tableName, wal);
        } catch (nodeErr) {
            if (choice === 'node') throw nodeErr;
            // fall through to better-sqlite3
        }
    }
    if (choice === 'auto' || choice === 'better-sqlite3') {
        try {
            return await openBetterSqlite(path, tableName, wal);
        } catch (bsErr) {
            throw new Error(
                'SqliteReplayStorage: neither `node:sqlite` (Node ≥22.5) nor ' +
                '`better-sqlite3` (peer dep) is available. Install one, e.g. ' +
                '`npm install better-sqlite3`. Underlying: ' +
                (bsErr instanceof Error ? bsErr.message : String(bsErr)),
            );
        }
    }
    throw new Error(`SqliteReplayStorage: unknown backend "${choice}"`);
}

async function openNodeSqlite(
    path: string,
    tableName: string,
    wal: boolean,
): Promise<SqliteBackendHandle> {
    // Node 22.5+ built-in. Under an --experimental-sqlite-flag guard
    // in some 22.x releases; the module import itself throws if the
    // interpreter doesn't ship it.
    //
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const mod = (await import('node:sqlite' as any)) as {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        DatabaseSync: any;
    };
    const db = new mod.DatabaseSync(path);
    setupSchema(
        (sql) => { db.exec(sql); },
        tableName,
        wal && path !== ':memory:',
    );
    const stmts = prepareStatements(
        (sql) => normalizeStmt(db.prepare(sql), 'node'),
        tableName,
    );
    return {
        stmts,
        transact: (fn: () => void) => {
            // node:sqlite doesn't have a built-in transaction helper —
            // roll one with exec.
            db.exec('BEGIN');
            try {
                fn();
                db.exec('COMMIT');
            } catch (e) {
                try { db.exec('ROLLBACK'); } catch { /* ignore */ }
                throw e;
            }
        },
        close: () => { db.close(); },
    };
}

async function openBetterSqlite(
    path: string,
    tableName: string,
    wal: boolean,
): Promise<SqliteBackendHandle> {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const mod = (await import('better-sqlite3' as any)) as {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        default: any;
    };
    const Database = mod.default;
    const db = new Database(path);
    setupSchema((sql) => { db.exec(sql); }, tableName, wal && path !== ':memory:');
    const stmts = prepareStatements(
        (sql) => normalizeStmt(db.prepare(sql), 'better'),
        tableName,
    );
    // better-sqlite3 has a `transaction(fn)` helper — use it for
    // marginally better perf, but for uniformity we roll our own via
    // exec (matches the node:sqlite flavor exactly).
    return {
        stmts,
        transact: (fn: () => void) => {
            db.exec('BEGIN');
            try {
                fn();
                db.exec('COMMIT');
            } catch (e) {
                try { db.exec('ROLLBACK'); } catch { /* ignore */ }
                throw e;
            }
        },
        close: () => { db.close(); },
    };
}

/** @internal — normalize a backend's prepared-statement shape. */
function normalizeStmt(
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    raw: any,
    flavor: 'node' | 'better',
): SqliteStatement {
    // Both backends accept a params object with `$foo` bind names in
    // the SQL text. Enable BigInt-safe reads once at prep time so
    // `seq` (INTEGER, potentially > 2^53) round-trips as a BigInt.
    //
    //   * node:sqlite: `Statement.setReadBigInts(true)`
    //   * better-sqlite3: `Statement.safeIntegers(true)`
    //
    // Both are idempotent; setting them here avoids the toggle every
    // time we call run/get/all.
    if (flavor === 'node' && typeof raw.setReadBigInts === 'function') {
        try { raw.setReadBigInts(true); } catch { /* ignore */ }
    }
    if (flavor === 'better' && typeof raw.safeIntegers === 'function') {
        try { raw.safeIntegers(true); } catch { /* ignore */ }
    }
    return {
        run: (params: Record<string, unknown> = {}) => {
            raw.run(params);
        },
        get: (params: Record<string, unknown> = {}) => {
            return raw.get(params);
        },
        all: (params: Record<string, unknown> = {}) => {
            return raw.all(params);
        },
    };
}

/** @internal — create the schema on first open. Idempotent. */
function setupSchema(
    exec: (sql: string) => void,
    tableName: string,
    walMode: boolean,
): void {
    if (walMode) {
        try { exec("PRAGMA journal_mode=WAL"); } catch { /* ignore */ }
    }
    exec(`
        CREATE TABLE IF NOT EXISTS ${tableName} (
            seq          INTEGER PRIMARY KEY,
            key_expr     TEXT NOT NULL,
            payload      BLOB NOT NULL,
            encoding     TEXT NOT NULL DEFAULT '',
            timestamp_ns INTEGER,
            source_id    TEXT,
            source_sn    INTEGER,
            saved_at     INTEGER NOT NULL
        )
    `);
    exec(`
        CREATE INDEX IF NOT EXISTS ${tableName}_saved_at_idx ON ${tableName}(saved_at)
    `);
}

/** @internal — prepare the workload's statements once per DB handle. */
function prepareStatements(
    prepare: (sql: string) => SqliteStatement,
    tableName: string,
): PreparedStatements {
    return {
        insert: prepare(`
            INSERT OR REPLACE INTO ${tableName}
                (seq, key_expr, payload, encoding, timestamp_ns, source_id, source_sn, saved_at)
            VALUES ($seq, $key, $payload, $encoding, $timestampNs, $sourceId, $sourceSn, $savedAt)
        `),
        reclaimTtl: prepare(`DELETE FROM ${tableName} WHERE saved_at < $cutoff`),
        trimToCap: prepare(`
            DELETE FROM ${tableName}
             WHERE seq IN (
                SELECT seq FROM ${tableName}
                 ORDER BY seq ASC
                 LIMIT MAX(0, (SELECT COUNT(*) FROM ${tableName}) - $cap)
             )
        `),
        selectSince: prepare(`
            SELECT seq, key_expr, payload, encoding, timestamp_ns,
                   source_id, source_sn, saved_at
              FROM ${tableName}
             WHERE seq > $cursor
             ORDER BY seq ASC
        `),
        selectLatest: prepare(`SELECT MAX(seq) AS max_seq FROM ${tableName}`),
        selectCount: prepare(`SELECT COUNT(*) AS n FROM ${tableName}`),
    };
}
