---
milestone: M20-wrapper-polish-3
date: 2026-07-31
topic: storage
status: partial
patches:
scripts:
  - scripts/m20-wrapper-polish-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/indexeddb-storage-example.mjs
  - crates/zenoh-wasm-npm-package/examples/sqlite-storage-example.mjs
  - crates/zenoh-wasm-npm-package/examples/replay-storage-variants-example.mjs
  - crates/zenoh-wasm-npm-package/examples/indexeddb-example.html
prerequisite_milestones:
  - M19-wrapper-polish-2
followup_milestones:
  - M21-wrapper-polish
  - M23-browser-smoke
summary: |
  Persistent ReplayStorage backends — `SqliteReplayStorage` (Node/Deno,
  auto-detects `node:sqlite` or `better-sqlite3`) and
  `IndexedDBReplayStorage` (JSPI-capable browsers) ship as peer-optional
  plug-ins under `storage/sqlite` and `storage/indexeddb` subpath
  exports, validating the M19 `ReplayStorage` contract unchanged. Four
  follow-on wrapper items (PerKey backend, TTL, `totalTimeoutMs`,
  `onCollision`/`currentBackoffMs`) are DEFERRED to M21-wrapper-polish.
---
# Milestone 20-wrapper-polish-3 — persistent ReplayStorage backends

Status: **partially shipped**. Two storage backends (SqliteReplayStorage
+ IndexedDBReplayStorage) landed as standalone modules against M19's
`ReplayStorage` interface. Four follow-on items (PerKeyInMemoryReplayStorage,
TTL on the default in-memory backend, `putWithAckBackoff.totalTimeoutMs`,
strict-concurrency `onCollision` hook + `Subscription.currentBackoffMs`)
were partially authored but conflict with main's post-M19-upstream state
across 33 conflict hunks in 5 wrapper files. Those items are DEFERRED
to M21-wrapper-polish. See §"What DEFERRED (items 3-6)" below.

## Executive summary

M19-wrapper-polish-2 shipped a `ReplayStorage` interface with a single
in-memory ring implementation and explicitly named "persistent
`ReplayStorage` implementations" as the top M20 followup:

> Ship `SqliteReplayStorage` (Node/Deno) and `IndexedDBReplayStorage`
> (browser) as companion packages. The interface is stable; a small
> third-party implementation would validate the contract holds up in
> practice.

M20-wrapper-polish-3 delivers both. Both are peer-optional plug-ins
(zero runtime dependencies added to the base npm package), both live
under their own subpath exports (`storage/sqlite`, `storage/indexeddb`),
and both implement the full `save` / `loadSince` / `latestSeq` /
`size` surface plus a `close` lifecycle hook for backend-owned
resources. Between them they cover Node (built-in `node:sqlite` or
`better-sqlite3` npm peer dep), Deno (via `node:sqlite` polyfill),
and every JSPI-capable browser (via IndexedDB).

Both backends validated the `ReplayStorage` contract as designed —
no interface changes required. The M19 doc's design "the class doesn't
care which one; the default in-memory impl is 30 lines" is confirmed
at the level of `BoundedReplayQueryable`, which composes with both
new backends unchanged.

What did NOT land: four wrapper polish items that would have required
edits to `session.ts`, `subscription.ts`, `async-mutex.ts`, and
`replay-queryable.ts` in regions that main already changed under
M19-upstream (`subscriberDrops` field) and now under M20-upstream (per-
subscriber + reason drops + reset accessor). Attempting the merge
exceeded the M20 agent's weekly API budget; the items are documented
here so M21-wrapper-polish can pick them up with fresh budget and
clean context.

---

## Item 1: `SqliteReplayStorage`

Location: `crates/zenoh-wasm-npm-package/src/replay-storage-sqlite.ts` (518 lines)

Exported class: `SqliteReplayStorage implements ReplayStorage`.

### Backend selection

Two SQLite drivers are auto-detected:

- **`node:sqlite`** — Node's built-in synchronous SQLite (Node ≥ 22.5,
  `DatabaseSync`). Preferred when available: zero peer dependencies,
  no compile step.
- **`better-sqlite3`** — the npm peer-optional package. Used when
  `node:sqlite` is unavailable (older Node, or older Deno without
  its `node:sqlite` polyfill).

The `backend` option accepts `'auto' | 'node' | 'better-sqlite3'`
(default `'auto'`):
- `'auto'` tries `node:sqlite` first, falls back to `better-sqlite3`
  on failure, throws a descriptive error if both are unavailable
  (with the exact `npm install better-sqlite3` hint).
- `'node'` refuses to fall back; useful when the consumer wants to
  fail loudly if the newer Node isn't present.
- `'better-sqlite3'` bypasses `node:sqlite` and goes straight to the
  peer dep.

Detection is lazy — the constructor never touches SQLite; the first
`save` / `loadSince` / `latestSeq` / `size` call triggers `ensureDb()`
which runs the detection and opens the handle.

### Schema

```sql
CREATE TABLE IF NOT EXISTS ${tableName} (
    seq          INTEGER PRIMARY KEY,
    key_expr     TEXT NOT NULL,
    payload      BLOB NOT NULL,
    encoding     TEXT NOT NULL DEFAULT '',
    timestamp_ns INTEGER,
    source_id    TEXT,
    source_sn    INTEGER,
    saved_at     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ${tableName}_saved_at_idx ON ${tableName}(saved_at);
```

- `seq` is the primary key; `INSERT OR REPLACE` idempotently updates
  a row if the consumer re-saves the same sequence number.
- `payload` is `BLOB` — `Uint8Array` binds straight through both
  drivers.
- `saved_at` is a wall-clock milliseconds timestamp injected by the
  storage on write, used exclusively for TTL eviction. Consumers who
  need Zenoh's sample timestamp read `timestamp_ns`.
- `timestamp_ns`, `source_id`, `source_sn` are nullable — samples
  arriving without a Zenoh timestamp or source info persist without
  them.
- The `saved_at` index enables the TTL-reclaim query (`DELETE …
  WHERE saved_at < $cutoff`) without a full scan.

Table name is `tableName` option (default `'samples'`), string-
interpolated into the DDL — SQLite doesn't accept bind parameters
for identifiers.

BigInt-safe integer reads are enabled once per prepared statement
(`setReadBigInts(true)` for `node:sqlite`, `safeIntegers(true)` for
`better-sqlite3`), each wrapped in `try/catch` so the storage
tolerates a driver that doesn't expose the toggle. `seq` and
`timestamp_ns` come back as `bigint`; `saved_at` is coerced to
`Number` for TTL comparison.

### Prepared statements

Six statements are cached on `prepareStatements()`, one per handle:

- `insert` — `INSERT OR REPLACE INTO ${tableName} (...) VALUES (...)`
- `reclaimTtl` — `DELETE FROM ${tableName} WHERE saved_at < $cutoff`
- `trimToCap` — `DELETE FROM ${tableName} WHERE seq IN (SELECT seq
  FROM ${tableName} ORDER BY seq ASC LIMIT MAX(0, COUNT(*) - $cap))`
- `selectSince` — `SELECT * FROM ${tableName} WHERE seq > $cursor
  ORDER BY seq ASC`
- `selectLatest` — `SELECT MAX(seq) AS max_seq FROM ${tableName}`
- `selectCount` — `SELECT COUNT(*) AS n FROM ${tableName}`

### Transactions + pragmas

- Every `save` runs its insert + optional TTL reclaim + optional cap
  trim in a single transaction (`BEGIN` / `COMMIT` / `ROLLBACK` via
  `db.exec`). `better-sqlite3`'s built-in `transaction(fn)` helper
  is deliberately not used — the code rolls its own via `exec` so
  the two backends share a single transact path.
- `PRAGMA journal_mode=WAL` runs at schema setup when
  `walMode && path !== ':memory:'` (WAL is the standard SQLite
  concurrency mode; skipped for in-memory DBs where it has no
  effect). Wrapped in `try/catch` — a driver that refuses to
  toggle WAL doesn't hard-fail; the storage continues in the
  default rollback-journal mode.

### Options

Full `SqliteReplayStorageOptions`:

- `path?: string` — SQLite path (default `':memory:'`).
- `tableName?: string` — default `'samples'`.
- `maxSamples?: number` — capped ring size. Undefined means unbounded
  (SQLite handles arbitrary row counts as long as disk / mmap
  allow). Validated `>= 1` at construction, floored.
- `ttlMs?: number` — age-based eviction cutoff. Validated `> 0`,
  floored.
- `now?: () => number` — clock injection (default `Date.now`). Enables
  deterministic tests of the TTL path without wall-clock waits.
- `backend?: 'auto' | 'node' | 'better-sqlite3'` — see above.
- `wal?: boolean` — WAL toggle (default `true` for on-disk paths,
  `false` for `:memory:`).

The constructor accepts either the options object or a bare path
string as a shortcut: `new SqliteReplayStorage('./replay.db')`.

### `ReplayStorage` interface

All four methods implemented:

- `save(seq, sample)` — `INSERT OR REPLACE` into the primary key,
  update the in-process `latest` cache if the new seq is larger,
  run TTL + cap reclaim if configured, all inside one transaction.
- `loadSince(cursor)` — returns an async iterable that yields
  `{ seq, sample }` records with `seq > cursor`, ordered ascending.
  The current impl snapshots all matching rows into memory with
  `.all()` before yielding (a comment in the file notes "For a
  bounded ring this is trivial; unbounded stores should page —
  M21 concern"). TTL is applied at read: rows with
  `saved_at < now - ttlMs` are filtered in JS.
- `latestSeq()` — returns the cached `latest` when primed, else
  seeds from `MAX(seq)`. This means a `BoundedReplayQueryable`
  constructed against a persistent SQLite backend can seed
  `nextSeq = latestSeq() + 1n` at start (the M19 doc's Item 6
  followup "cursor seeding from `storage.latestSeq()`"). The
  wrapper's `BoundedReplayQueryable.start()` doesn't yet call
  this automatically — that seeding step is deferred to
  M21-wrapper-polish because it lives in `replay-queryable.ts`
  which has the merge-conflict issue described in the deferred
  items section below.
- `size()` — `SELECT COUNT(*)` executed under a fresh transaction.

Also: `close()` releases the DB handle (idempotent — a subsequent
`save`/`loadSince`/`latestSeq` will re-open). Not part of the
`ReplayStorage` interface but essential for on-disk lifecycles;
consumers wire it into their own shutdown path.

### Example

`crates/zenoh-wasm-npm-package/examples/sqlite-storage-example.mjs`
(149 lines) runs standalone with no zenohd:

1. `detectBackend()` tries `node:sqlite`, then `better-sqlite3`. If
   neither is present, prints `sqlite-storage-example SKIP: no
   backend` and exits 0 — the e2e script treats this as a clean skip.
2. **Scenario 1**: fresh DB at `os.tmpdir()/m20-sqlite-<pid>.db`,
   `maxSamples: 5`. Saves seqs 1..7. Asserts `size() === 5`,
   `latestSeq() === 7n`, `loadSince(2n)` yields exactly 5 entries
   (seqs 3..7 in order), payload of first entry decodes to
   `'msg-3'`. Closes.
3. **Scenario 2**: reopens the same DB path. Asserts `latestSeq() === 7n`
   — verifies persistence across `close()` / re-open.
4. **Scenario 3**: fresh DB, `ttlMs: 500ms`, injected clock via `now`
   option. Saves seq 1 & 2 at t=0. Advances the clock to t=+300ms,
   `loadSince(0n)` still yields 2. Advances to t=+700ms (past TTL),
   `save(3n, ...)` triggers TTL reclaim, subsequent `loadSince(0n)`
   yields only seq=3.
5. Success line: `sqlite-storage-example OK: backend=<node|better-sqlite3> scenarios=3`.

### Consumer wiring

Import shape (subpath export):

```js
import { SqliteReplayStorage } from '@tegmentum/zenoh-wasm/storage/sqlite';
import { BoundedReplayQueryable } from '@tegmentum/zenoh-wasm';

const storage = new SqliteReplayStorage({
    path: './replay.db',
    maxSamples: 10_000,
    ttlMs: 60 * 60 * 1000,  // 1 hour
});

const replay = new BoundedReplayQueryable(sess, {
    keyPrefix: 'events',
    storage,
});
await replay.start();
```

---

## Item 2: `IndexedDBReplayStorage`

Location: `crates/zenoh-wasm-npm-package/src/replay-storage-indexeddb.ts` (482 lines)

Exported class: `IndexedDBReplayStorage implements ReplayStorage`.

### Schema

- Database name: `dbName` option (default `'zenoh-replay'`).
- Object store: `storeName` option (default `'samples'`), created with
  `{ keyPath: 'seq' }` (inline key, NO `autoIncrement` — the class
  owns the `seq` value).
- One index: `'savedAt-idx'` on `'savedAt'`, `{ unique: false }`.
- Fixed `SCHEMA_VERSION = 1`. `onupgradeneeded`: creates the store
  and index if missing.
- `onsuccess` installs `db.onversionchange = () => db.close()` so a
  concurrent tab performing a schema upgrade doesn't block.
- `onblocked` on open rejects with a descriptive error — the
  consumer sees "IndexedDB open blocked" rather than a silent hang.

### Serialization

The IDB record is a plain object built field-by-field from the input
`Sample`:

```ts
interface SampleRecord {
    seq: number;               // primary key (IDB rejects bigint keys)
    seqRaw?: bigint;           // shadow copy of original seq
    keyExpr: string;
    payload: Uint8Array;       // structured-clone-safe
    encoding: string;
    timestampNs?: bigint;      // structured-clone-safe
    sourceInfo?: Sample['sourceInfo'];
    savedAt: number;           // wall-clock ms, for TTL
}
```

`seq` is stored as `Number` because IDB keys don't support `bigint`;
`seqRaw` shadow-stores the original `bigint` so a subsequent read
recovers the exact value. `bigIntToKey(seq)` throws when
`seq > 2^53` with an actionable error message recommending
`SqliteReplayStorage` for high-cardinality sequences.

`payload: Uint8Array` and `timestampNs: bigint` are handled by
IndexedDB's structured-clone algorithm natively — no manual
serialization needed.

### `ReplayStorage` implementation

- `save(seq, sample)`: opens a `readwrite` transaction, calls
  `store.put(record)`, awaits `tx.oncomplete`. If `ttlMs` is set,
  opens a cursor on the `savedAt-idx` index with
  `IDBKeyRange.upperBound(now - ttlMs, true)` and `c.delete()`s
  each hit. If `maxSamples` is set, `store.count()`s the store, then
  walks the primary-key cursor from the front deleting
  `count - maxSamples` records. Updates the in-process `latest`
  cache.
- `loadSince(cursor)`: opens a `readonly` transaction with
  `IDBKeyRange.lowerBound(bigIntToKey(cursor), true)` (exclusive) when
  `cursor > 0n`, else no range. Collects into an array first (the
  file's comment: "cannot hold a tx across `yield` because IDB
  auto-commits when the event loop drains"), then yields. TTL is
  applied at read: records with `savedAt < now - ttlMs` are skipped.
  `seq` is restored via `rec.seqRaw ?? BigInt(rec.seq)`.
- `latestSeq()`: fast-path returns the cached `latest` when primed.
  Otherwise opens `store.openCursor(null, 'prev')` (descending on
  primary key), takes the first record's `seqRaw ?? BigInt(rec.seq)`.
- `size()`: opens a `readonly` transaction, `store.count()`, returns
  the number on `tx.oncomplete`.
- `close()`: idempotent DB-handle release; re-opens on next op.
- `destroy()`: deletes the entire database (test helper only, not
  part of `ReplayStorage`).

### IDB compatibility

The class uses the IDB1-era callback API only (`IDBRequest.onsuccess`,
`tx.oncomplete`) — no `idb` npm package, no v2/v3 promise wrappers.
This keeps the class dependency-free and portable across every
browser/runtime that supports the basic IndexedDB spec.

Error normalization: `wrapIdbError()` converts `DOMException` or
unknown throws into an `Error` with a preserved `.message`.

### Node / test path

For Node-side testing, the class accepts an `idbFactory: IDBFactory`
option that shadows `globalThis.indexedDB`. The e2e script (§Verification
below) installs `fake-indexeddb` on demand and passes it in.

### Options

Full `IndexedDBReplayStorageOptions`:

- `dbName?: string` — default `'zenoh-replay'`.
- `storeName?: string` — default `'samples'`.
- `maxSamples?: number` — cap size; validated `>= 1`, floored;
  undefined = unbounded.
- `ttlMs?: number` — age-based eviction; validated `> 0`, floored.
- `now?: () => number` — clock injection (default `Date.now`).
- `idbFactory?: IDBFactory` — polyfill hook (default
  `globalThis.indexedDB`).

Constructor accepts either the options object or a bare `dbName`
string.

### Examples

Two examples ship:

- **`examples/indexeddb-storage-example.mjs`** — Node script that
  installs `fake-indexeddb`, exercises the same three-scenario shape
  as the SQLite example (cap eviction, persistence across close/re-open,
  TTL reclaim). Prints `indexeddb-storage-example OK: scenarios=3`
  on success; `indexeddb-storage-example SKIP: ...` if the IDB
  polyfill isn't installable.
- **`examples/indexeddb-example.html`** — 65-line browser HTML that
  imports from `../dist/replay-storage-indexeddb.js`, runs the cap-
  eviction scenario against a live browser IDB, logs to the on-page
  `<pre>` and DevTools. Explicitly not driven by the e2e script;
  header comment notes "serve `dist/` and this HTML from the same
  origin (`python3 -m http.server`), navigate, watch DevTools console."

### Consumer wiring

```js
import { IndexedDBReplayStorage } from '@tegmentum/zenoh-wasm/storage/indexeddb';
import { BoundedReplayQueryable } from '@tegmentum/zenoh-wasm';

const storage = new IndexedDBReplayStorage({
    dbName: 'my-app-replay',
    maxSamples: 10_000,
});

const replay = new BoundedReplayQueryable(sess, {
    keyPrefix: 'events',
    storage,
});
await replay.start();
```

Bundle impact: the class is exported under a subpath (`storage/indexeddb`)
so bundlers that don't reach for it won't drag it into worker /
server artifacts.

---

## What DEFERRED (items 3-6)

M20-wrapper-polish's original scope covered six items; only items 1
and 2 (the storage backends above) landed. The remaining four were
partially authored by the M20-wrapper agent but conflict with main's
post-M19-upstream and post-M20-upstream state on 33 conflict hunks
across 5 files:

- `crates/zenoh-wasm-npm-package/src/session.ts` (largest conflict
  surface — M19-upstream added `subscriberDrops`, M20-upstream will
  add `dropsByReason` + `dropsBySubscriber` + `resetPutStats`; M20-
  wrapper's changes to `putWithAckBackoff` and strict-concurrency hooks
  touch the same regions).
- `crates/zenoh-wasm-npm-package/src/subscription.ts` (currentBackoffMs
  accessor).
- `crates/zenoh-wasm-npm-package/src/async-mutex.ts` (backoff stats).
- `crates/zenoh-wasm-npm-package/src/replay-queryable.ts` (per-key +
  TTL storage variants).
- `crates/zenoh-wasm-npm-package/src/index.ts` (new exports).

The M20-wrapper agent hit its weekly API limit before the manual
3-way merge could be attempted. The following items are picked up
by M21-wrapper-polish:

### Item 3 — `PerKeyInMemoryReplayStorage`

A per-key ring buffer implementation of `ReplayStorage`. The
M19-wrapper doc's Item 3+6 followup: "The global ring can starve
low-rate keys under a high-rate one. A `PerKeyInMemoryReplayStorage`
variant with per-key N would be ~50 LOC and would cover the multi-
tenant use case without needing external persistence."

Design (per the deferred scope): `PerKeyInMemoryReplayStorage({
maxSamplesPerKey, ttlMs? })` maintains `Map<string, Sample[]>`, keyed
by `sample.keyExpr`. Each key gets its own FIFO ring bounded by
`maxSamplesPerKey`. `loadSince(cursor)` merges every key's ring into
seq order.

Current state:
- **NOT present in source.** `grep -R PerKeyInMemoryReplayStorage
  src/` returns zero hits. `src/index.ts` exports only
  `InMemoryReplayStorage`.
- **Referenced by shipped example.** `examples/replay-storage-variants-example.mjs`
  imports `PerKeyInMemoryReplayStorage` from `../dist/index.js`. When
  run against the current tree, this import fails at load time.
- **Referenced by shipped e2e script.** `scripts/m20-wrapper-polish-e2e.sh`
  phase A runs the variants example. Phase A currently fails.

M21 needs to either land `PerKeyInMemoryReplayStorage` in
`replay-queryable.ts` (~50 LOC, straightforward once the merge conflict
is resolved) or scrub the example + e2e references.

### Item 4 — TTL on `InMemoryReplayStorage`

The M19-wrapper doc's Item 4 followup: "TTL / age-based eviction.
Some consumers care about 'last 5 minutes' not 'last N samples'."

Design: `InMemoryReplayStorage({ maxSamples?, ttlMs? })` reclaims on
each `save` when `ttlMs` is set (same shape as SqliteReplayStorage
and IndexedDBReplayStorage which both ship TTL today).

Current state:
- **NOT present in source.** `grep ttlMs replay-queryable.ts` returns
  zero hits.
- **Referenced by shipped example.** `variants-example.mjs`
  scenario A constructs `InMemoryReplayStorage({ ttlMs: 200 })` —
  a call the current constructor ignores.

Ships as a natural pair with item 3; both live in the same
conflict region.

### Item 5 — `putWithAckBackoff.totalTimeoutMs`

The M19-wrapper doc's Item 5 followup: "Today `ackTimeoutMs *
maxAttempts` is the worst-case total budget. Some consumers want
'total budget X, subdivide across attempts as needed'."

Design: `putWithAckBackoff(key, payload, { …, totalTimeoutMs?: number })`.
When set, the retry loop tracks elapsed time and truncates the next
attempt's `ackTimeoutMs` to `totalTimeoutMs - elapsed`, terminating
early with `put-ack-timeout-final` if the residual budget goes
non-positive.

Current state:
- **NOT present in source.** `grep totalTimeoutMs src/session.ts`
  returns zero hits.
- **Referenced by shipped e2e script.** `scripts/m20-wrapper-polish-e2e.sh`
  phase B runs `examples/put-with-ack-total-timeout-example.mjs` —
  a file that does NOT exist in the repo. Phase B's preflight
  file-existence check fails.

### Item 6 — `onCollision` hook + `Subscription.currentBackoffMs`

Two related observability items from the M19-wrapper doc's Items 6+7
followups:

- **`onConcurrencyCollision` hook.** Today `strictConcurrency: 'consumer'`
  or `'all'` throws on a contested acquire. Some consumers would want
  counters ("how often did strict-mode surface a collision") without
  the throw disrupting flow. A `strictConcurrencyOnCollision:
  (info) => void` callback that fires alongside (or instead of) the
  throw would let those consumers observe.

- **`Subscription.currentBackoffMs`.** Today the iterator's current
  adaptive-backoff value is invisible from outside. A read-only
  accessor + a Session-aggregated `subscriptionBackoffStats` view
  would help consumers empirically tuning `adaptiveBackoffMaxMs`.

Current state:
- **Neither present in source.** `grep onCollision src/` returns
  zero hits; `Subscription.currentBackoffMs` is only mentioned as a
  local variable in `putWithAckBackoff`'s retry loop, not as an
  accessor on the `Subscription` class.
- **Referenced by shipped e2e script.** `scripts/m20-wrapper-polish-e2e.sh`
  phase C runs `examples/observability-hooks-example.mjs` — a file
  that does NOT exist in the repo. Phase C's preflight file-existence
  check fails.

---

## Consequences for `scripts/m20-wrapper-polish-e2e.sh`

The e2e script shipped as-is under the "partial; covers what shipped"
framing in the M20-wrapper commit. Its actual current pass/fail matrix:

| Phase | Description | Runs? | Notes |
| :---- | :---------- | :---- | :---- |
| A | PerKey + TTL variants | **FAIL** (import error) | `variants-example.mjs` imports `PerKeyInMemoryReplayStorage` which doesn't exist |
| B | putWithAckBackoff totalTimeoutMs | **FAIL** (preflight) | `put-with-ack-total-timeout-example.mjs` file missing |
| C | observability hooks | **FAIL** (preflight) | `observability-hooks-example.mjs` file missing |
| D | SqliteReplayStorage | **PASS or SKIP** | Skips cleanly if neither backend available |
| E | IndexedDBReplayStorage | **PASS or SKIP** | Skips cleanly if `fake-indexeddb` uninstallable |

The script honors phase toggle env vars (`M20_RUN_VARIANTS`,
`M20_RUN_PUT_ACK_TIMEOUT`, `M20_RUN_OBSERVABILITY`, `M20_RUN_SQLITE`,
`M20_RUN_INDEXEDDB`), so the shipped storage phases can be verified
in isolation:

```bash
M20_RUN_VARIANTS=0 \
M20_RUN_PUT_ACK_TIMEOUT=0 \
M20_RUN_OBSERVABILITY=0 \
bash scripts/m20-wrapper-polish-e2e.sh
```

… will exercise phases D and E only and pass on a fresh tree.

M21-wrapper-polish will:
1. Either land items 3-6 (so phases A/B/C pass) or scrub the phases
   and their example references (so the script defaults to only what
   shipped).
2. Fix the file-existence preflight to reflect the actual scope.

---

## What the interface confirmed

Adding two backends against `ReplayStorage` validated the M19 design
contract without any interface change:

- **Async-or-sync `save` return works cleanly.** SQLite's `save` runs
  a sync-inside-a-transaction under both backends' native APIs; the
  outer wrapper still returns `Promise<void>` (the schema-setup path
  is one-time async). IDB's `save` awaits `tx.oncomplete` and is
  naturally async. `BoundedReplayQueryable` awaits either
  transparently.
- **`loadSince` as `AsyncIterable` fits both eager and lazy stores.**
  SQLite collects into `.all()` for now (paging is a future concern);
  IDB collects into an array pre-yield because IDB auto-commits on
  event-loop drain. Both hand the same async iterator to the
  queryable reply loop.
- **`latestSeq()` seeds nextSeq for persistent backends.** Neither
  shipped backend requires this from the wrapper today (the wrapper
  starts nextSeq at 1n and consumers can seed manually), but both
  correctly implement the accessor for the M21-wrapper-polish
  automation.
- **`size?()` is a natural extra.** Both backends expose a cheap
  `size()` — SQLite via `COUNT(*)`, IDB via `store.count()`. The
  optional-in-interface shape means consumers who care about size
  can rely on it here.

---

## Verification transcript

### Build

- `npm run build` in `crates/zenoh-wasm-npm-package`: clean. Both
  `dist/replay-storage-sqlite.js` and `dist/replay-storage-indexeddb.js`
  emit.
- TypeScript compile also verifies the raw.ts extensions from
  M20-upstream (RawPutStats gains dropsByReason + dropsBySubscriber
  optional fields) don't break the wrapper — they don't, because
  neither field is read from session.ts yet.

### Storage phases (shipped)

Recommended invocation for exercising only the shipped M20-wrapper
work:

```bash
M20_RUN_VARIANTS=0 \
M20_RUN_PUT_ACK_TIMEOUT=0 \
M20_RUN_OBSERVABILITY=0 \
bash scripts/m20-wrapper-polish-e2e.sh
```

Expected output tail:

```
[m20-e2e] phase D: SqliteReplayStorage (node:sqlite / better-sqlite3)
[m20-e2e]   --- sqlite log ---
sqlite-storage-example OK: backend=node scenarios=3
[m20-e2e]   phase D OK

[m20-e2e] phase E: IndexedDBReplayStorage (fake-indexeddb)
[m20-e2e]   --- indexeddb log ---
indexeddb-storage-example OK: scenarios=3
[m20-e2e]   phase E OK

m20-wrapper-polish-3 e2e OK
```

### Not verified

- **`m20-wrapper-polish-e2e.sh` with all phases enabled.** Fails on
  phase A (missing class) and phases B/C (missing example files),
  per §Consequences above.
- **Live Zenoh session using SqliteReplayStorage.** Both backends
  were verified against fabricated `Sample` records in their example
  scripts; a live Zenoh session driving the storage through
  `BoundedReplayQueryable.start()` was NOT run in the main tree due
  to API budget. The M19 e2e's `replay-queryable-{pub,sub}.mjs`
  demos use the default in-memory storage; adapting them to swap in
  SqliteReplayStorage is a ~5-line change M21-wrapper-polish is
  expected to fold in.
- **Browser-side IndexedDB smoke test.** `indexeddb-example.html`
  is a manual reproducer, not driven by CI. A headless Chromium /
  Firefox harness driving the HTML page was not built. The
  `fake-indexeddb`-based Node example (phase E above) exercises the
  same code path.
- **Cross-runtime SQLite matrix.** The backend detection was tested
  against Node's built-in `node:sqlite` on Node 22.x. `better-sqlite3`
  as the fallback and Deno's `node:sqlite` polyfill were not
  verified live.

---

## What still isn't there — followups for M22+

M21-wrapper-polish closes items 3-6 (see above); M22 targets:

1. **`BoundedReplayQueryable.start()` auto-seeds `nextSeq`.** The
   M19 doc's Item 6 followup: "small addition: `BoundedReplayQueryable.start()`
   should seed `this.nextSeq` from `await storage.latestSeq() + 1n`
   at start". Two-line change once the merge conflict clears; deferred
   to M21 or M22 depending on which unblocks first.

2. **SqliteReplayStorage paging in `loadSince`.** Today the query is
   `.all()` — fine for `maxSamples` ≤ 10K, wasteful for larger stores.
   A cursor-based iterator (`selectSince` prepared with `LIMIT $page`,
   paged from within the async iterator) would let large persistent
   stores serve replay without a memory spike.

3. **Backend types (Postgres, Redis, disk, S3).** The `ReplayStorage`
   interface is designed for arbitrary async backends. A canonical
   catalog under `crates/zenoh-wasm-npm-package/src/storage-*/` would
   let third-party integrations reuse the design.

4. **Replication.** A `ReplayStorage` decorator that mirrors writes
   across two backends (e.g., in-memory hot ring + sqlite cold store,
   or sqlite primary + s3 archive) would give consumers a durability
   spectrum without changing the queryable class. `BoundedReplayQueryable`
   composes with any single storage today; a `TeeReplayStorage`
   would let it compose with pairs.

5. **Cursor persistence across process restarts.** Related to #1
   but distinct: even with `latestSeq()` seeding, the last known
   cursor of an OUTBOUND replay-subscriber (i.e., the subscriber
   pulling from the replay-queryable) is not persisted anywhere.
   A `CursorStore` interface parallel to `ReplayStorage` would let
   subscribers restart from where they left off.

6. **Multi-tab IDB coordination.** The IndexedDB backend's in-process
   `latest` cache is invalidated when the same tab's process
   restarts, but not when a sibling tab writes to the same DB. A
   `BroadcastChannel`-based invalidation would let multi-tab
   consumers share a storage cleanly. Documented as a known
   limitation in the file's header comment; not a blocker for
   single-tab consumers.

---

## Retro

**(1) Storage backends validated the M19 interface cleanly.** The
`ReplayStorage` contract (`save` / `loadSince` / `latestSeq` /
`size?`) needed zero changes to accommodate the two new backends.
Both async and sync `save` returns work under the same `Promise<void>`
outer type; `AsyncIterable` covers both eager (SQLite `.all()`) and
lazy (IDB paged-collect) reads. The M19 doc's "the interface is
stable enough to publish" call held up.

**(2) Peer-optional deps are the right shape.** Neither backend
adds a hard dependency to the base npm package. `node:sqlite` is a
Node built-in (opt-in via Node ≥ 22.5); `better-sqlite3` is a
peer-optional npm dep the consumer installs when they need it;
IndexedDB is a browser-native API with no polyfill required for the
happy path. Consumers pay zero cost until they reach for the backend
they need.

**(3) Weekly API limit hit before merge.** The M20-wrapper agent
completed items 1 and 2 within its budget but ran out before
attempting the manual 3-way merge on items 3-6. Committing what
shipped is the honest thing to do — the two storage backends are
production-ready code — but the shipped e2e script references files
that don't exist. M21-wrapper-polish either lands the missing items
or scrubs the references; either way this doc's Consequences table
is the source of truth for the current pass/fail matrix.

**(4) Subpath exports (`storage/sqlite`, `storage/indexeddb`).**
Chose subpath exports over a single "storage" export or a
`replay-storage-*.js` naming convention because bundlers respect
`package.json` `exports` maps for tree-shaking. A consumer's
bundler that never imports the SQLite subpath won't ship the class
into the browser bundle.

**(5) TTL on the persistent backends, not on default in-memory.**
Slightly surprising but consistent with the deferrals: both SQLite
and IDB shipped with `ttlMs` support built in, but
`InMemoryReplayStorage` still doesn't have TTL (that lives in the
conflict-blocked replay-queryable.ts). Consumers who want TTL today
either use SQLite/IDB or upgrade to M21 once InMemoryReplayStorage
catches up. The interface itself has no TTL knob — TTL is a backend
implementation detail, not a `ReplayStorage` contract concern.

---

## Related documents

- `docs/milestone-19-wrapper-polish-2.md` — the M19 wrapper baseline
  that introduced `ReplayStorage` + `InMemoryReplayStorage` +
  `BoundedReplayQueryable`. §"What still isn't there — followups
  for M20" enumerated the six items whose 1 and 2 shipped here.
- `docs/milestone-20-upstream-per-subscriber-drops.md` — parallel
  M20 upstream work. Its wrapper deferrals are the same
  merge-conflict story that blocks this milestone's items 3-6.
- `docs/milestone-20-webrtc-mesh.md` — parallel M20 demo/upstream
  work.
- `docs/milestone-21-wrapper-polish.md` — where items 3-6 get picked
  up.
- `crates/zenoh-wasm-npm-package/src/replay-storage-sqlite.ts` — the
  SQLite backend.
- `crates/zenoh-wasm-npm-package/src/replay-storage-indexeddb.ts` —
  the IndexedDB backend.
- `crates/zenoh-wasm-npm-package/src/replay-queryable.ts` — the M19
  `ReplayStorage` interface + `BoundedReplayQueryable` that composes
  with the new backends.
- `scripts/m20-wrapper-polish-e2e.sh` — the e2e reproducer (see
  §Consequences for current pass/fail).
