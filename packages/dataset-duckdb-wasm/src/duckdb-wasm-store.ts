// Browser-side DuckDB provider for the D-018 Phase-2/3 dataset ABI.
//
// Central design shape:
//
//   `createDuckDbWasmDataset({ sqlSeed, bundle?, ... })`:
//
//     1. Selects a duckdb-wasm bundle (jsdelivr by default; a caller
//        supplies its own for offline / self-hosted deployments).
//     2. Instantiates an `AsyncDuckDB` on a fresh dedicated Worker
//        and opens a single connection.
//     3. Executes each `sqlSeed` statement in order at boot — this is
//        the `CREATE TABLE ... ; INSERT INTO ...` bootstrap the
//        vela-dashboard demo uses to seed its two tables.
//     4. Returns a `DuckDbWasmDataset` implementing the shipped
//        `Dataset` interface (`query` / `subscribe` / `apply`).
//
//   The `subscribe(spec)` verb runs the same poll+diff pattern as the
//   Rust reference in `crates/wasmos-dataset-duckdb`:
//
//     - Execute the query at construction; emit the snapshot as the
//       first `initial` update.
//     - Every `DEFAULT_POLL_INTERVAL_MS` (250 ms — matches the Rust
//       reference's `DEFAULT_POLL_INTERVAL`), re-execute.
//     - Diff against the previously observed snapshot with full-row
//       structural equality — emit a `delta-update` when the diff is
//       non-empty.
//     - `close()` cancels the interval and drops the subscriber; no
//       further updates fire.
//
//   Named-param binding (`$name`) is preprocessed into positional `?`
//   because the duckdb-wasm prepared-statement API surface accepts
//   positional arguments only. Every `$name` reference in the SQL is
//   replaced with `?`; the corresponding value from the
//   `QuerySpec.parameters` (`named` or `positional`) is pushed to the
//   positional bind list in order of appearance. Rich Phase-3 cell
//   types (list / blob / decimal) are marshalled through DuckDB's own
//   JS bindings — a list becomes a JS array of scalars, a blob
//   becomes a Uint8Array, a decimal is serialised to a numeric
//   literal string DuckDB implicitly parses on cast.
//
//   `apply(spec)` supports the same four write ops the JS mock ships
//   (insert / upsert / update / delete) by lowering each op to a
//   DuckDB SQL statement. It computes the DBSP-shaped delta by
//   snapshotting the target table before + after the mutation and
//   diffing — same shape the Rust reference produces.
//
// Not attempted:
//   - No transactional grouping across `apply` calls (matches
//     Rust reference — one apply call is one atomic mutation).
//   - No index / catalog inspection beyond `information_schema.tables`.
//   - No push subscription (a DBSP-native provider is the Phase-3
//     candidate that unlocks push; this provider polls).
//
// Testable shape: the polling loop + parameter binding + diff logic
// live behind `makeDuckDbWasmDatasetFromConnection(conn, opts)` — a
// caller (usually a test) can construct a `DuckDbLikeConnection` mock
// that satisfies the minimal `query` / `prepare` shape and exercise
// the adapter without booting the real wasm module. The
// `createDuckDbWasmDataset` factory boots the real duckdb-wasm and
// delegates to the same adapter.

import type { Dataset, Subscription } from "@wasmos/dataset";
import type {
  ApplyResult,
  ApplySpec,
  Cell,
  ColumnType,
  Column,
  ColumnValue,
  DecimalPayload,
  Delta,
  ParameterValue,
  QueryParams,
  QuerySpec,
  Row,
  ScalarCell,
  ScalarParameter,
  SubscriptionUpdate,
  VizDataset,
} from "@wasmos/dataset";

// ---------------------------------------------------------------------------
// Public config types
// ---------------------------------------------------------------------------

/**
 * Poll cadence for `subscribe` — 250 ms. Chosen to match
 * `crates/wasmos-dataset-duckdb`'s `DEFAULT_POLL_INTERVAL`. Frequent
 * enough that a UI subscriber feels live; sparse enough that a
 * full-table diff on a modest dataset is trivially cheap.
 */
export const DEFAULT_POLL_INTERVAL_MS = 250;

/**
 * A duckdb-wasm bundle shape — the pair of Worker + wasm URLs +
 * (optional) pthread worker URL that `AsyncDuckDB.instantiate`
 * expects. The default factory calls
 * `getJsDelivrBundles() + selectBundle()` to pick this at runtime;
 * callers can inject a pre-selected bundle for offline / self-hosted
 * deployments or to force a specific wasm variant (mvp / eh / coi).
 */
export interface DuckDbWasmBundleShape {
  mainModule: string;
  mainWorker: string;
  pthreadWorker?: string | null | undefined;
}

/**
 * Optional configuration for `createDuckDbWasmDataset`.
 *
 * `sqlSeed` runs at boot before the returned handle is usable — every
 * statement executes in order against the fresh connection. Empty or
 * omitted = no seeding.
 *
 * `bundle` overrides the default jsdelivr bundle selection. Useful
 * for offline / air-gapped deployments and for the demo tests that
 * inject a specific bundle URL.
 *
 * `pollIntervalMs` overrides the subscription poll cadence; defaults
 * to `DEFAULT_POLL_INTERVAL_MS`.
 *
 * `logger` is passed through to duckdb-wasm's constructor. Defaults
 * to a no-op logger.
 */
export interface DuckDbWasmDatasetOptions {
  sqlSeed?: string[];
  bundle?: DuckDbWasmBundleShape;
  pollIntervalMs?: number;
  logger?: DuckDbLikeLogger;
}

/**
 * Minimal logger shape duckdb-wasm accepts. Matches the shape
 * `@duckdb/duckdb-wasm`'s `Logger` interface exposes.
 */
export interface DuckDbLikeLogger {
  log(entry: unknown): void;
}

/**
 * A `Dataset` handle backed by an in-browser DuckDB. Exposes the
 * shipped `Dataset` shape verbatim plus a `close()` hook that tears
 * down the underlying connection + terminates the Worker.
 */
export interface DuckDbWasmDataset extends Dataset {
  /**
   * Close the underlying connection and terminate the Worker. Every
   * live subscription is drained first (each `.next()` resolves to
   * `null`). Idempotent — a second call is a no-op.
   */
  close(): Promise<void>;
}

// ---------------------------------------------------------------------------
// Public factory — boots the real duckdb-wasm and delegates
// ---------------------------------------------------------------------------

/**
 * Boot a duckdb-wasm engine + open a connection + seed it, and
 * return a `Dataset` handle that satisfies the D-018 Phase-2/3
 * `Dataset` interface.
 *
 * Uses a dynamic import so a bundler that ships this package can
 * lazy-load the (~2-4 MB) duckdb-wasm chunk on first
 * `createDuckDbWasmDataset` call rather than at import time.
 */
export async function createDuckDbWasmDataset(
  options: DuckDbWasmDatasetOptions = {},
): Promise<DuckDbWasmDataset> {
  // Lazy-import duckdb-wasm so this file (and any importer) doesn't
  // pull the ~2-4 MB wasm chunk into first paint. A caller who wants
  // eager loading imports duckdb-wasm themselves and passes their
  // own bundle.
  const duckdb = await import("@duckdb/duckdb-wasm");

  const selected = options.bundle
    ? options.bundle
    : await duckdb.selectBundle(duckdb.getJsDelivrBundles());
  if (!selected.mainWorker) {
    throw new Error(
      "createDuckDbWasmDataset: selected duckdb-wasm bundle has no mainWorker URL",
    );
  }
  const bundle: DuckDbWasmBundleShape = {
    mainModule: selected.mainModule,
    mainWorker: selected.mainWorker,
    pthreadWorker: selected.pthreadWorker ?? undefined,
  };

  // A fresh dedicated Worker for the duckdb-wasm main thread — the
  // AsyncDuckDB coordinates against this Worker. Terminating the
  // Worker on `close()` reclaims the wasm memory.
  //
  // Cross-origin Worker construction is refused by browsers, so the
  // default jsdelivr bundle URL (a CDN) cannot be passed straight to
  // `new Worker(url)`. The bundler-agnostic workaround is to wrap
  // the URL in a same-origin Blob URL that `importScripts` the real
  // worker at runtime — same trick the duckdb-wasm docs recommend
  // for cross-origin bundle loading.
  const workerBlobUrl = URL.createObjectURL(
    new Blob([`importScripts("${bundle.mainWorker}");`], {
      type: "application/javascript",
    }),
  );
  const worker = new Worker(workerBlobUrl);

  const logger: DuckDbLikeLogger =
    options.logger ?? { log() { /* no-op */ } };

  // The runtime `AsyncDuckDB` + `ConsoleLogger` are constructor
  // classes on the duckdb-wasm module. The `logger` we pass through
  // duck-types the `Logger` interface (a single `log(entry)` method)
  // — duckdb-wasm accepts any object with that shape.
  const AsyncDuckDBCtor = duckdb.AsyncDuckDB;
  const db = new AsyncDuckDBCtor(logger as unknown as ConstructorParameters<typeof AsyncDuckDBCtor>[0], worker);
  await db.instantiate(bundle.mainModule, bundle.pthreadWorker ?? undefined);
  const conn = await db.connect();

  // Seed the fresh database — every statement executes in order,
  // and a failure surfaces synchronously so a caller doesn't get a
  // half-seeded handle back.
  if (options.sqlSeed && options.sqlSeed.length > 0) {
    for (const stmt of options.sqlSeed) {
      await conn.query(stmt);
    }
  }

  const adapter = makeDuckDbWasmDatasetFromConnection(conn as unknown as DuckDbLikeConnection, {
    pollIntervalMs: options.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS,
  });

  const wrapped: DuckDbWasmDataset = {
    async query(spec) {
      return adapter.query(spec);
    },
    async subscribe(spec) {
      return adapter.subscribe(spec);
    },
    async apply(spec) {
      return adapter.apply(spec);
    },
    async close() {
      await adapter.close();
      try {
        await conn.close();
      } catch {
        // Ignore — the connection may already have been closed by
        // the adapter's teardown path.
      }
      try {
        await db.terminate();
      } catch {
        // Ignore — Worker teardown is best-effort.
      }
      URL.revokeObjectURL(workerBlobUrl);
    },
  };

  return wrapped;
}

// ---------------------------------------------------------------------------
// The mock-friendly connection interface + adapter
// ---------------------------------------------------------------------------

/**
 * The minimal shape the adapter needs from a duckdb-wasm connection.
 * Real `AsyncDuckDBConnection` satisfies this via structural typing;
 * tests inject a mock.
 */
export interface DuckDbLikeConnection {
  query(sql: string): Promise<DuckDbLikeResult>;
  prepare(sql: string): Promise<DuckDbLikePreparedStatement>;
  close?(): Promise<void>;
}

/**
 * Minimal shape for a duckdb-wasm prepared statement handle.
 */
export interface DuckDbLikePreparedStatement {
  query(...args: unknown[]): Promise<DuckDbLikeResult>;
  close(): Promise<void>;
}

/**
 * Minimal shape for a query result. `schema.fields` carries typed
 * column metadata; `toArray()` yields one JS object per row keyed by
 * column name.
 *
 * duckdb-wasm's real return type is `apache-arrow`'s `Table<T>`; the
 * two properties we consume (schema.fields + toArray) are both stable
 * shapes on that class.
 */
export interface DuckDbLikeResult {
  schema: {
    fields: ReadonlyArray<{
      name: string;
      type: { toString(): string } | string;
    }>;
  };
  toArray(): unknown[];
}

/**
 * Adapter options — separates the polling cadence from the boot
 * concerns of `createDuckDbWasmDataset`.
 */
export interface AdapterOptions {
  pollIntervalMs?: number;
}

interface AdapterState {
  closed: boolean;
  subscriptions: Set<InternalSubscription>;
}

interface InternalSubscription {
  cancel(): void;
}

/**
 * Build a `DuckDbWasmDataset` around a caller-supplied connection.
 * The factory does not own the connection lifecycle beyond the
 * subscriptions it opens — `close()` cancels every live poll loop but
 * leaves the underlying connection open (the boot wrapper in
 * `createDuckDbWasmDataset` closes it separately).
 */
export function makeDuckDbWasmDatasetFromConnection(
  conn: DuckDbLikeConnection,
  opts: AdapterOptions = {},
): DuckDbWasmDataset {
  const pollIntervalMs = opts.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS;
  const state: AdapterState = {
    closed: false,
    subscriptions: new Set(),
  };

  async function runQuery(spec: QuerySpec): Promise<VizDataset> {
    if (state.closed) {
      throw new Error("duckdb-wasm dataset closed");
    }
    const { sql, bindings } = lowerParameters(spec);
    if (bindings.length === 0) {
      const res = await conn.query(sql);
      return resultToDataset(res);
    }
    const stmt = await conn.prepare(sql);
    try {
      const res = await stmt.query(...bindings);
      return resultToDataset(res);
    } finally {
      try {
        await stmt.close();
      } catch {
        // Ignore — close is best-effort.
      }
    }
  }

  return {
    async query(spec) {
      return runQuery(spec);
    },
    async subscribe(spec) {
      if (state.closed) {
        throw new Error("duckdb-wasm dataset closed");
      }

      // Fire the initial snapshot upfront. The poll loop starts
      // AFTER the initial has been buffered so a caller that drains
      // through `.next()` always observes `initial` first.
      let previous = await runQuery(spec);

      const pending: SubscriptionUpdate[] = [
        { tag: "initial", val: previous },
      ];
      const waiters: Array<(u: SubscriptionUpdate | null) => void> = [];
      let closed = false;

      function pushUpdate(u: SubscriptionUpdate): void {
        if (closed) return;
        const waiter = waiters.shift();
        if (waiter) waiter(u);
        else pending.push(u);
      }

      const timer = setInterval(async () => {
        if (closed) return;
        try {
          const next = await runQuery(spec);
          const delta = diffDatasets(previous, next);
          previous = next;
          if (delta.positive.length > 0 || delta.negative.length > 0) {
            pushUpdate({ tag: "delta-update", val: delta });
          }
        } catch {
          // Swallow per-poll errors — the Rust reference does the
          // same; a subscription that hits a transient query error
          // simply skips that tick. A caller that wants error
          // visibility polls `query()` directly.
        }
      }, pollIntervalMs);

      const internalSub: InternalSubscription = {
        cancel() {
          if (closed) return;
          closed = true;
          clearInterval(timer);
          state.subscriptions.delete(internalSub);
          for (const w of waiters.splice(0)) w(null);
        },
      };
      state.subscriptions.add(internalSub);

      const subscription: Subscription = {
        async next() {
          if (closed) return null;
          const p = pending.shift();
          if (p) return p;
          return new Promise<SubscriptionUpdate | null>((resolve) => {
            waiters.push(resolve);
          });
        },
        close() {
          internalSub.cancel();
        },
        [Symbol.asyncDispose]: async () => {
          internalSub.cancel();
        },
      };
      return subscription;
    },
    async apply(spec) {
      if (state.closed) {
        throw new Error("duckdb-wasm dataset closed");
      }
      // Snapshot the target table before + after so the delta shape
      // matches what a `subscribe` on the same table would observe.
      const beforeSpec: QuerySpec = {
        sql: `SELECT * FROM ${quoteIdent(spec.table)}`,
        parameters: { tag: "positional", val: [] },
      };
      let before: VizDataset;
      try {
        before = await runQuery(beforeSpec);
      } catch (err) {
        // Distinguish "unknown table" from an underlying execution
        // error so a caller can `switch` on `.name`.
        const message = err instanceof Error ? err.message : String(err);
        const e = new Error(
          `duckdb-wasm apply: cannot read target table ${JSON.stringify(spec.table)}: ${message}`,
        );
        e.name = "DatasetUnknownTableError";
        throw e;
      }
      const affectedRows = await runApplyOp(conn, spec);
      const after = await runQuery(beforeSpec);
      const delta = diffDatasets(before, after);
      return { affectedRows: BigInt(affectedRows), delta };
    },
    async close() {
      if (state.closed) return;
      state.closed = true;
      for (const sub of Array.from(state.subscriptions)) {
        sub.cancel();
      }
      state.subscriptions.clear();
    },
  };
}

// ---------------------------------------------------------------------------
// Parameter lowering — WIT-shape QueryParams → positional bindings
// ---------------------------------------------------------------------------

/**
 * Rewrite `sql` so every `$name` / `?` placeholder becomes a
 * positional `?`, and return the corresponding ordered bind values.
 *
 * DuckDB-wasm's prepared-statement API accepts positional args only
 * — the WIT surface's named-parameter shape is preprocessed here.
 * The SQL scanner is deliberately small: it recognises `$name` /
 * `?` outside of `'` / `"` / `` ` `` string literals + line + block
 * comments. Escaped quotes inside literals (`''`) are respected.
 */
export function lowerParameters(spec: QuerySpec): {
  sql: string;
  bindings: unknown[];
} {
  const namedValues: Map<string, ParameterValue> = new Map();
  const positionalValues: ParameterValue[] = [];
  const params: QueryParams = spec.parameters;
  if (params.tag === "named") {
    for (const np of params.val) namedValues.set(np.name, np.value);
  } else {
    for (const p of params.val) positionalValues.push(p);
  }

  const src = spec.sql;
  let out = "";
  const bindings: unknown[] = [];
  let i = 0;
  let positionalCursor = 0;
  while (i < src.length) {
    const ch = src[i]!;
    // Line comment
    if (ch === "-" && src[i + 1] === "-") {
      const nl = src.indexOf("\n", i);
      const end = nl < 0 ? src.length : nl;
      out += src.slice(i, end);
      i = end;
      continue;
    }
    // Block comment
    if (ch === "/" && src[i + 1] === "*") {
      const close = src.indexOf("*/", i + 2);
      const end = close < 0 ? src.length : close + 2;
      out += src.slice(i, end);
      i = end;
      continue;
    }
    // String literal (', " or `). Respect `''` escaping.
    if (ch === "'" || ch === '"' || ch === "`") {
      const quote = ch;
      let end = i + 1;
      while (end < src.length) {
        if (src[end] === quote) {
          if (src[end + 1] === quote) {
            end += 2;
            continue;
          }
          end += 1;
          break;
        }
        end += 1;
      }
      out += src.slice(i, end);
      i = end;
      continue;
    }
    // Positional `?`
    if (ch === "?") {
      const val = positionalValues[positionalCursor];
      if (val === undefined) {
        throw new Error(
          `duckdb-wasm lowerParameters: missing positional parameter at cursor ${positionalCursor}`,
        );
      }
      bindings.push(parameterToJsValue(val));
      positionalCursor += 1;
      out += "?";
      i += 1;
      continue;
    }
    // Named `$name`
    if (ch === "$") {
      let end = i + 1;
      while (end < src.length && isNameChar(src[end]!)) end += 1;
      if (end > i + 1) {
        const name = src.slice(i + 1, end);
        const val = namedValues.get(name);
        if (val === undefined) {
          throw new Error(
            `duckdb-wasm lowerParameters: missing named parameter $${name}`,
          );
        }
        bindings.push(parameterToJsValue(val));
        out += "?";
        i = end;
        continue;
      }
    }
    out += ch;
    i += 1;
  }
  return { sql: out, bindings };
}

function isNameChar(ch: string): boolean {
  return /[A-Za-z0-9_]/.test(ch);
}

/**
 * Convert a WIT-shape `ParameterValue` into the JS value shape
 * duckdb-wasm's prepared-statement `query(...args)` accepts. Rich
 * Phase-3 types (list / blob / decimal) travel through DuckDB's own
 * JS bindings — a list becomes a JS array, a blob a Uint8Array, a
 * decimal a numeric-literal string (DuckDB implicitly parses).
 */
function parameterToJsValue(p: ParameterValue): unknown {
  switch (p.tag) {
    case "string-value":
      return p.val;
    case "number-value":
      return p.val;
    case "boolean-value":
      return p.val;
    case "temporal-value":
      // DuckDB TIMESTAMP columns accept a BigInt of microseconds
      // since epoch OR a JS Date. The demo carries milliseconds; we
      // wrap in Date so DuckDB parses via its Date coercion.
      return new Date(Number(p.val));
    case "null-value":
      return null;
    case "list-value":
      return p.val.map(scalarParameterToJsValue);
    case "blob-value":
      return Uint8Array.from(p.val);
    case "decimal-value":
      return p.val.value;
  }
}

function scalarParameterToJsValue(p: ScalarParameter): unknown {
  switch (p.tag) {
    case "string-value":
      return p.val;
    case "number-value":
      return p.val;
    case "boolean-value":
      return p.val;
    case "temporal-value":
      return new Date(Number(p.val));
    case "null-value":
      return null;
    case "blob-value":
      return Uint8Array.from(p.val);
    case "decimal-value":
      return p.val.value;
  }
}

// ---------------------------------------------------------------------------
// Arrow → WIT-shape Dataset conversion
// ---------------------------------------------------------------------------

/**
 * Convert a duckdb-wasm result (arrow-shape) into the WIT-shape
 * `Dataset` the D-018 dataset interface returns. Each row's cells
 * are keyed off `schema.fields[i].name`; the column type is picked
 * off the field's arrow `DataType` via a small `toString()` sniff
 * (matches the Rust reference's `arrow_type_to_column_type`).
 */
export function resultToDataset(res: DuckDbLikeResult): VizDataset {
  const columns: Column[] = res.schema.fields.map((f) => ({
    name: f.name,
    type: arrowTypeToColumnType(f.type),
  }));
  const rowsRaw = res.toArray();
  const rows: Row[] = rowsRaw.map((r) => {
    const cells: Cell[] = columns.map((col) => {
      const raw = (r as Record<string, unknown>)[col.name];
      return jsValueToCell(raw, col.type);
    });
    return { cells };
  });
  return { columns, rows };
}

function arrowTypeToColumnType(
  ty: { toString(): string } | string,
): ColumnType {
  const s = typeof ty === "string" ? ty.toLowerCase() : ty.toString().toLowerCase();
  if (s.includes("utf") || s.includes("string") || s.includes("varchar")) {
    return { tag: "string-type" };
  }
  if (s.includes("bool")) {
    return { tag: "boolean-type" };
  }
  if (s.includes("timestamp") || s.includes("date") || s.includes("time")) {
    return { tag: "temporal-type" };
  }
  if (s.includes("decimal")) {
    return { tag: "decimal-type" };
  }
  if (s.includes("binary") || s.includes("blob")) {
    return { tag: "blob-type" };
  }
  if (s.includes("list") || s.includes("array") || s.includes("[")) {
    return { tag: "list-type" };
  }
  // Everything else (int, float, double, decimal-shape numerics that
  // don't say "decimal") maps to number.
  return { tag: "number-type" };
}

function jsValueToCell(raw: unknown, type: ColumnType): Cell {
  if (raw === null || raw === undefined) return { tag: "null-cell" };
  switch (type.tag) {
    case "string-type":
      return { tag: "string-cell", val: String(raw) };
    case "number-type":
      return { tag: "number-cell", val: coerceNumber(raw) };
    case "boolean-type":
      return { tag: "boolean-cell", val: Boolean(raw) };
    case "temporal-type": {
      // duckdb-wasm can return TIMESTAMP columns as either a JS Date,
      // a bigint (nanoseconds/microseconds depending on the arrow
      // subtype), or a number of milliseconds. Normalise to a
      // BigInt of milliseconds since epoch.
      if (raw instanceof Date) {
        return { tag: "temporal-cell", val: BigInt(raw.getTime()) };
      }
      if (typeof raw === "bigint") {
        // Arrow's TIMESTAMP[us] returns bigint microseconds — divide
        // to milliseconds. `bigint / 1000n` truncates towards zero
        // which is the correct rounding for a timestamp.
        return { tag: "temporal-cell", val: raw / 1000n };
      }
      if (typeof raw === "number") {
        return { tag: "temporal-cell", val: BigInt(Math.round(raw)) };
      }
      return { tag: "temporal-cell", val: BigInt(Number(raw)) };
    }
    case "list-type": {
      if (Array.isArray(raw)) {
        return { tag: "list-cell", val: raw.map((el) => jsValueToScalarCell(el)) };
      }
      // Arrow list vectors expose a Vector-like shape with a
      // `toArray()`. Fall back to that.
      const arr = (raw as { toArray?: () => unknown[] }).toArray?.() ?? [];
      return { tag: "list-cell", val: arr.map((el) => jsValueToScalarCell(el)) };
    }
    case "blob-type": {
      if (raw instanceof Uint8Array) {
        return { tag: "blob-cell", val: Array.from(raw) };
      }
      if (Array.isArray(raw)) {
        return { tag: "blob-cell", val: raw.map((v) => Number(v)) };
      }
      return { tag: "blob-cell", val: [] };
    }
    case "decimal-type": {
      // DuckDB DECIMAL(P, S) values arrive as either a BigInt (scaled
      // integer) or a string. We surface the string form because the
      // WIT-shape `DecimalPayload` carries a `value: string`. The
      // precision/scale metadata is not available from `raw` alone —
      // callers who need it read `columns[i].type` and correlate.
      const payload: DecimalPayload = {
        precision: 38,
        scale: 0,
        value: String(raw),
      };
      return { tag: "decimal-cell", val: payload };
    }
  }
}

function jsValueToScalarCell(raw: unknown): ScalarCell {
  if (raw === null || raw === undefined) return { tag: "null-cell" };
  if (typeof raw === "string") return { tag: "string-cell", val: raw };
  if (typeof raw === "boolean") return { tag: "boolean-cell", val: raw };
  if (typeof raw === "bigint") {
    return { tag: "temporal-cell", val: raw };
  }
  if (typeof raw === "number") return { tag: "number-cell", val: raw };
  if (raw instanceof Date) {
    return { tag: "temporal-cell", val: BigInt(raw.getTime()) };
  }
  if (raw instanceof Uint8Array) {
    return { tag: "blob-cell", val: Array.from(raw) };
  }
  return { tag: "string-cell", val: String(raw) };
}

function coerceNumber(raw: unknown): number {
  if (typeof raw === "number") return raw;
  if (typeof raw === "bigint") return Number(raw);
  const n = Number(raw);
  return Number.isFinite(n) ? n : 0;
}

// ---------------------------------------------------------------------------
// Delta computation — DBSP-shaped diff
// ---------------------------------------------------------------------------

/**
 * Diff two datasets into a DBSP-shaped delta. Matches the Rust
 * reference's `diff_snapshots`: full-row structural equality;
 * `positive` = new rows; `negative` = removed rows.
 */
export function diffDatasets(before: VizDataset, after: VizDataset): Delta {
  const positive: Row[] = [];
  const negative: Row[] = [];
  for (const r of after.rows) {
    if (!before.rows.some((b) => rowsEqual(b, r))) positive.push(r);
  }
  for (const r of before.rows) {
    if (!after.rows.some((a) => rowsEqual(a, r))) negative.push(r);
  }
  return { positive, negative };
}

function rowsEqual(a: Row, b: Row): boolean {
  if (a.cells.length !== b.cells.length) return false;
  for (let i = 0; i < a.cells.length; i++) {
    if (!cellsEqual(a.cells[i]!, b.cells[i]!)) return false;
  }
  return true;
}

function cellsEqual(a: Cell, b: Cell): boolean {
  if (a.tag !== b.tag) return false;
  if (a.tag === "null-cell") return true;
  switch (a.tag) {
    case "string-cell":
    case "number-cell":
    case "boolean-cell":
    case "temporal-cell":
      return a.val === (b as typeof a).val;
    case "blob-cell": {
      const other = (b as typeof a).val;
      if (a.val.length !== other.length) return false;
      for (let i = 0; i < a.val.length; i++) {
        if (a.val[i] !== other[i]) return false;
      }
      return true;
    }
    case "decimal-cell": {
      const other = (b as typeof a).val;
      return (
        a.val.precision === other.precision &&
        a.val.scale === other.scale &&
        a.val.value === other.value
      );
    }
    case "list-cell": {
      const other = (b as typeof a).val;
      if (a.val.length !== other.length) return false;
      for (let i = 0; i < a.val.length; i++) {
        const la = a.val[i]!;
        const lb = other[i]!;
        if (la.tag !== lb.tag) return false;
        if (la.tag === "null-cell") continue;
        if (la.tag === "blob-cell") {
          const lbv = (lb as typeof la).val;
          if (la.val.length !== lbv.length) return false;
          for (let j = 0; j < la.val.length; j++) {
            if (la.val[j] !== lbv[j]) return false;
          }
          continue;
        }
        if (la.tag === "decimal-cell") {
          const lbv = (lb as typeof la).val;
          if (
            la.val.precision !== lbv.precision ||
            la.val.scale !== lbv.scale ||
            la.val.value !== lbv.value
          ) {
            return false;
          }
          continue;
        }
        if ((la as { val: unknown }).val !== (lb as { val: unknown }).val) {
          return false;
        }
      }
      return true;
    }
  }
}

// ---------------------------------------------------------------------------
// apply(spec) op lowering
// ---------------------------------------------------------------------------

async function runApplyOp(
  conn: DuckDbLikeConnection,
  spec: ApplySpec,
): Promise<number> {
  const table = quoteIdent(spec.table);
  switch (spec.op.tag) {
    case "insert": {
      const rows = spec.op.val.rows;
      if (rows.length === 0) return 0;
      for (const row of rows) {
        const literals = row.cells.map(cellToSqlLiteral);
        const sql = `INSERT INTO ${table} VALUES (${literals.join(", ")})`;
        await conn.query(sql);
      }
      return rows.length;
    }
    case "upsert": {
      const { rows, keyColumns } = spec.op.val;
      if (rows.length === 0) return 0;
      // duckdb-wasm supports `INSERT INTO ... ON CONFLICT (...) DO
      // UPDATE SET ...`. Column names on the target come from
      // `information_schema.columns`.
      const colNames = await tableColumnNames(conn, spec.table);
      if (colNames.length === 0) {
        throw new Error(`duckdb-wasm apply: unknown table ${spec.table}`);
      }
      const setPairs = colNames
        .filter((c) => !keyColumns.includes(c))
        .map((c) => `${quoteIdent(c)} = EXCLUDED.${quoteIdent(c)}`);
      const cols = colNames.map(quoteIdent).join(", ");
      const conflictCols = keyColumns.map(quoteIdent).join(", ");
      for (const row of rows) {
        const literals = row.cells.map(cellToSqlLiteral);
        const sql = setPairs.length
          ? `INSERT INTO ${table} (${cols}) VALUES (${literals.join(", ")}) ON CONFLICT (${conflictCols}) DO UPDATE SET ${setPairs.join(", ")}`
          : `INSERT INTO ${table} (${cols}) VALUES (${literals.join(", ")}) ON CONFLICT (${conflictCols}) DO NOTHING`;
        await conn.query(sql);
      }
      return rows.length;
    }
    case "update": {
      const { set, where } = spec.op.val;
      if (set.length === 0) {
        throw new Error("duckdb-wasm apply: update SET is empty");
      }
      const assignments = set
        .map((cv: ColumnValue) => `${quoteIdent(cv.name)} = ${parameterToSqlLiteral(cv.value)}`)
        .join(", ");
      const wherePart = where.sql.trim()
        ? ` WHERE ${bakeWhere(where)}`
        : "";
      const beforeCount = await countRows(conn, spec.table, where);
      const sql = `UPDATE ${table} SET ${assignments}${wherePart}`;
      await conn.query(sql);
      return beforeCount;
    }
    case "delete": {
      const { where } = spec.op.val;
      const wherePart = where.sql.trim()
        ? ` WHERE ${bakeWhere(where)}`
        : "";
      const beforeCount = await countRows(conn, spec.table, where);
      const sql = `DELETE FROM ${table}${wherePart}`;
      await conn.query(sql);
      return beforeCount;
    }
  }
}

async function countRows(
  conn: DuckDbLikeConnection,
  table: string,
  where: QuerySpec,
): Promise<number> {
  const wherePart = where.sql.trim()
    ? ` WHERE ${bakeWhere(where)}`
    : "";
  const sql = `SELECT count(*) AS n FROM ${quoteIdent(table)}${wherePart}`;
  const res = await conn.query(sql);
  const rows = res.toArray();
  const first = rows[0] as Record<string, unknown> | undefined;
  if (!first) return 0;
  const n = first["n"] ?? first["N"] ?? Object.values(first)[0];
  return Number(n ?? 0);
}

/**
 * Substitute named/positional parameters into a WHERE fragment as
 * SQL literals. Used by `apply(update)` + `apply(delete)` — the wire
 * shape carries `where.sql` + `where.parameters` and we want the
 * mutation to run as a single self-contained SQL statement (rather
 * than a prepared UPDATE that carries params through duckdb's own
 * bind path, because DuckDB's `INSERT ... ON CONFLICT ...` prepared
 * form is not currently well-supported through the wasm bindings).
 */
function bakeWhere(spec: QuerySpec): string {
  const named = new Map<string, ParameterValue>();
  const positional: ParameterValue[] = [];
  if (spec.parameters.tag === "named") {
    for (const np of spec.parameters.val) named.set(np.name, np.value);
  } else {
    for (const p of spec.parameters.val) positional.push(p);
  }
  let out = "";
  let i = 0;
  let cursor = 0;
  const src = spec.sql;
  while (i < src.length) {
    const ch = src[i]!;
    if (ch === "'" || ch === '"' || ch === "`") {
      const quote = ch;
      let end = i + 1;
      while (end < src.length) {
        if (src[end] === quote) {
          if (src[end + 1] === quote) {
            end += 2;
            continue;
          }
          end += 1;
          break;
        }
        end += 1;
      }
      out += src.slice(i, end);
      i = end;
      continue;
    }
    if (ch === "?") {
      const v = positional[cursor];
      if (v === undefined) {
        throw new Error(`bakeWhere: missing positional parameter at ${cursor}`);
      }
      out += parameterToSqlLiteral(v);
      cursor += 1;
      i += 1;
      continue;
    }
    if (ch === "$") {
      let end = i + 1;
      while (end < src.length && isNameChar(src[end]!)) end += 1;
      if (end > i + 1) {
        const name = src.slice(i + 1, end);
        const v = named.get(name);
        if (v === undefined) {
          throw new Error(`bakeWhere: missing named parameter $${name}`);
        }
        out += parameterToSqlLiteral(v);
        i = end;
        continue;
      }
    }
    out += ch;
    i += 1;
  }
  return out;
}

async function tableColumnNames(
  conn: DuckDbLikeConnection,
  table: string,
): Promise<string[]> {
  const res = await conn.query(
    `SELECT column_name FROM information_schema.columns WHERE table_name = ${sqlStringLiteral(table)} ORDER BY ordinal_position`,
  );
  const rows = res.toArray();
  return rows
    .map((r) => (r as Record<string, unknown>)["column_name"])
    .filter((n): n is string => typeof n === "string");
}

function quoteIdent(s: string): string {
  return `"${s.replace(/"/g, '""')}"`;
}

function sqlStringLiteral(s: string): string {
  return `'${s.replace(/'/g, "''")}'`;
}

function cellToSqlLiteral(c: Cell): string {
  switch (c.tag) {
    case "null-cell":
      return "NULL";
    case "string-cell":
      return sqlStringLiteral(c.val);
    case "number-cell":
      return Number.isFinite(c.val) ? String(c.val) : "NULL";
    case "boolean-cell":
      return c.val ? "TRUE" : "FALSE";
    case "temporal-cell":
      return `TIMESTAMP ${sqlStringLiteral(new Date(Number(c.val)).toISOString())}`;
    case "blob-cell": {
      const hex = c.val.map((b) => b.toString(16).padStart(2, "0")).join("");
      return `'\\x${hex}'::BLOB`;
    }
    case "decimal-cell":
      return c.val.value;
    case "list-cell": {
      const items = c.val.map(scalarCellToSqlLiteral);
      return `LIST_VALUE(${items.join(", ")})`;
    }
  }
}

function scalarCellToSqlLiteral(c: ScalarCell): string {
  switch (c.tag) {
    case "null-cell":
      return "NULL";
    case "string-cell":
      return sqlStringLiteral(c.val);
    case "number-cell":
      return Number.isFinite(c.val) ? String(c.val) : "NULL";
    case "boolean-cell":
      return c.val ? "TRUE" : "FALSE";
    case "temporal-cell":
      return `TIMESTAMP ${sqlStringLiteral(new Date(Number(c.val)).toISOString())}`;
    case "blob-cell": {
      const hex = c.val.map((b) => b.toString(16).padStart(2, "0")).join("");
      return `'\\x${hex}'::BLOB`;
    }
    case "decimal-cell":
      return c.val.value;
  }
}

function parameterToSqlLiteral(p: ParameterValue): string {
  switch (p.tag) {
    case "null-value":
      return "NULL";
    case "string-value":
      return sqlStringLiteral(p.val);
    case "number-value":
      return Number.isFinite(p.val) ? String(p.val) : "NULL";
    case "boolean-value":
      return p.val ? "TRUE" : "FALSE";
    case "temporal-value":
      return `TIMESTAMP ${sqlStringLiteral(new Date(Number(p.val)).toISOString())}`;
    case "blob-value": {
      const hex = p.val.map((b) => b.toString(16).padStart(2, "0")).join("");
      return `'\\x${hex}'::BLOB`;
    }
    case "decimal-value":
      return p.val.value;
    case "list-value": {
      const items = p.val.map((s) => {
        switch (s.tag) {
          case "null-value":
            return "NULL";
          case "string-value":
            return sqlStringLiteral(s.val);
          case "number-value":
            return Number.isFinite(s.val) ? String(s.val) : "NULL";
          case "boolean-value":
            return s.val ? "TRUE" : "FALSE";
          case "temporal-value":
            return `TIMESTAMP ${sqlStringLiteral(new Date(Number(s.val)).toISOString())}`;
          case "blob-value": {
            const hex = s.val.map((b) => b.toString(16).padStart(2, "0")).join("");
            return `'\\x${hex}'::BLOB`;
          }
          case "decimal-value":
            return s.val.value;
        }
      });
      return `LIST_VALUE(${items.join(", ")})`;
    }
  }
}
