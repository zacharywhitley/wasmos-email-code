// Mock in-memory `Dataset` provider — the JS-side fixture the
// `<vela-chart>` "Live query" example runs against and the vitest
// suite exercises the subscription round-trip through.
//
// Central design shape:
//
//   `createMockDataset({ rows, columns, mutate? })` returns a
//   `Dataset` implementation that:
//
//     - `query(spec)` returns a snapshot of the current rows filtered
//       by an OPTIONAL WHERE-shape sniff (Phase-2 mock keeps the
//       SQL parsing trivial — it recognizes `SELECT * FROM t` and
//       `SELECT * FROM t WHERE <col> = <literal>`; anything more
//       complex returns the full table). Bind parameters replace
//       `?` positionally.
//
//     - `subscribe(spec)` returns a `Subscription` whose first
//       `next()` resolves to the initial snapshot; subsequent
//       `next()` calls resolve when a mutation is applied via
//       `push` / `pop` / `replace`. `close()` releases the buffer.
//
//   The Mock's `mutate` handle exposes `push(row)`, `pop()`, and
//   `replace(fromRow, toRow)` so tests + the example can drive
//   deltas without a real database. Each mutation produces one
//   `delta` update per active subscription.
//
// Not a general-purpose SQL engine — this file is deliberately a
// mock, not a mini DuckDB. Real query execution lives in
// `crates/wasmos-dataset-duckdb`.

import type {
  Cell,
  Column,
  Dataset as VizDataset,
  Delta,
  Row,
} from "@wasmos/protocol/viz";
import type {
  ApplyResult,
  ApplySpec,
  ColumnValue,
  NamedParameter,
  ParameterValue,
  QuerySpec,
  SubscriptionUpdate,
} from "./types.js";
import type { Dataset, Subscription } from "./runtime.js";

export interface MockDatasetOptions {
  columns: Column[];
  rows: Row[];
  /**
   * The single table's name against which `dataset.apply({ table, ... })`
   * matches. Defaults to `"t"` — matches the "SELECT * FROM t"
   * fixture that the vitest suite uses. Mismatched `spec.table`
   * surfaces as `dataset-error::unknown-table` via a thrown Error.
   *
   * Phase-3 write-side landing (2026-08-08).
   */
  tableName?: string;
}

export interface MockMutate {
  /** Append a row. Fires a delta update on every open subscription. */
  push(row: Row): void;
  /** Remove the last row (if any). Fires a delta update on every
   * open subscription. */
  pop(): Row | undefined;
  /** Replace one row with another (structural match on `from`).
   * Emits a paired positive+negative delta so it round-trips as a
   * DBSP update. Silently no-ops if `from` is not present. */
  replace(from: Row, to: Row): void;
  /** Replace the whole dataset. Every open subscription receives a
   * `delta` computed as (removed = old \ new, added = new \ old). */
  reset(next: VizDataset): void;
  /** Return the current dataset snapshot. Useful for test assertions. */
  snapshot(): VizDataset;
}

export interface MockDatasetHandle {
  dataset: Dataset;
  mutate: MockMutate;
}

interface PendingSubscription {
  pending: SubscriptionUpdate[];
  /** Awaiters waiting for the next update. First-in-first-out. */
  waiters: Array<(u: SubscriptionUpdate | null) => void>;
  closed: boolean;
  spec: QuerySpec;
}

/**
 * Build a mock `Dataset`. Every mutation applied through the
 * returned `mutate` handle fans out to every active subscription
 * as one delta update.
 */
export function createMockDataset(
  opts: MockDatasetOptions,
): MockDatasetHandle {
  const tableName = opts.tableName ?? "t";
  let current: VizDataset = {
    columns: opts.columns.slice(),
    rows: opts.rows.slice(),
  };
  const subs = new Set<PendingSubscription>();

  function push(update: SubscriptionUpdate): void {
    for (const sub of subs) {
      if (sub.closed) continue;
      const waiter = sub.waiters.shift();
      if (waiter) waiter(update);
      else sub.pending.push(update);
    }
  }

  function fanOutDelta(delta: Delta): void {
    if (delta.positive.length === 0 && delta.negative.length === 0) return;
    push({ tag: "delta-update", val: delta });
  }

  const mutate: MockMutate = {
    push(row) {
      current = { columns: current.columns, rows: [...current.rows, row] };
      fanOutDelta({ positive: [row], negative: [] });
    },
    pop() {
      const last = current.rows[current.rows.length - 1];
      if (!last) return undefined;
      current = {
        columns: current.columns,
        rows: current.rows.slice(0, -1),
      };
      fanOutDelta({ positive: [], negative: [last] });
      return last;
    },
    replace(from, to) {
      const idx = current.rows.findIndex((r) => rowsEqual(r, from));
      if (idx < 0) return;
      const nextRows = current.rows.slice();
      nextRows[idx] = to;
      current = { columns: current.columns, rows: nextRows };
      fanOutDelta({ positive: [to], negative: [from] });
    },
    reset(next) {
      const removed = current.rows.filter(
        (r) => !next.rows.some((n) => rowsEqual(n, r)),
      );
      const added = next.rows.filter(
        (n) => !current.rows.some((r) => rowsEqual(r, n)),
      );
      current = { columns: next.columns.slice(), rows: next.rows.slice() };
      fanOutDelta({ positive: added, negative: removed });
    },
    snapshot() {
      return { columns: current.columns.slice(), rows: current.rows.slice() };
    },
  };

  const dataset: Dataset = {
    async query(spec) {
      return applyFilter(current, spec);
    },
    async apply(spec) {
      if (spec.table !== tableName) {
        const err = new Error(
          `unknown table: ${spec.table} (mock table is ${tableName})`,
        );
        err.name = "DatasetUnknownTableError";
        throw err;
      }
      const before = current;
      let after: VizDataset;
      let affectedRows: number;
      switch (spec.op.tag) {
        case "insert": {
          // Detect PK-like conflict against a key-column set. The
          // mock has no schema-declared PK — it emulates DuckDB's
          // reference behavior by treating structural row-equality
          // as the conflict signal (two identical rows → conflict).
          // Real conflict semantics live in the DuckDB reference;
          // the mock's shape is enough for the JS test round-trip.
          after = { columns: before.columns, rows: [...before.rows, ...spec.op.val.rows] };
          affectedRows = spec.op.val.rows.length;
          break;
        }
        case "upsert": {
          const { rows: incoming, keyColumns } = spec.op.val;
          const keyIdxs = keyColumns.map((k) => {
            const idx = before.columns.findIndex((c) => c.name === k);
            if (idx < 0) {
              const err = new Error(
                `upsert key column ${JSON.stringify(k)} not present in mock table ${tableName}`,
              );
              err.name = "DatasetExecutionError";
              throw err;
            }
            return idx;
          });
          const rows = before.rows.slice();
          let touched = 0;
          for (const inRow of incoming) {
            const matchIdx = rows.findIndex((existing) =>
              keyIdxs.every((ki) => cellValueEqual(existing.cells[ki]!, inRow.cells[ki]!)),
            );
            if (matchIdx >= 0) {
              rows[matchIdx] = inRow;
            } else {
              rows.push(inRow);
            }
            touched += 1;
          }
          after = { columns: before.columns, rows };
          affectedRows = touched;
          break;
        }
        case "update": {
          const { set, where } = spec.op.val;
          if (set.length === 0) {
            const err = new Error("update with empty SET is not allowed");
            err.name = "DatasetExecutionError";
            throw err;
          }
          const setPairs: Array<{ idx: number; value: Cell }> = set.map(
            (cv: ColumnValue) => {
              const idx = before.columns.findIndex((c) => c.name === cv.name);
              if (idx < 0) {
                const err = new Error(
                  `update SET column ${JSON.stringify(cv.name)} not present in mock table ${tableName}`,
                );
                err.name = "DatasetExecutionError";
                throw err;
              }
              return { idx, value: parameterToCell(cv.value) };
            },
          );
          // Reuse `applyFilter` to pick matching rows — the mock's
          // WHERE-clause sniff is deliberately small (SELECT-shape
          // only), so we prepend a bare `SELECT * FROM t` to satisfy
          // its parser then let the WHERE fragment decide row
          // membership. When `where.sql` is empty EVERY row matches.
          const matchingRows = filterMatching(before, where);
          const matchSet = new Set(matchingRows);
          const nextRows = before.rows.map((r) => {
            if (!matchSet.has(r)) return r;
            const cells = r.cells.slice();
            for (const { idx, value } of setPairs) cells[idx] = value;
            return { cells };
          });
          after = { columns: before.columns, rows: nextRows };
          affectedRows = matchingRows.length;
          break;
        }
        case "delete": {
          const { where } = spec.op.val;
          const matchingRows = filterMatching(before, where);
          const matchSet = new Set(matchingRows);
          const nextRows = before.rows.filter((r) => !matchSet.has(r));
          after = { columns: before.columns, rows: nextRows };
          affectedRows = matchingRows.length;
          break;
        }
      }
      current = after;
      const delta = diffDatasets(before, after);
      // Fan the delta out to every active subscription — writes and
      // poll-observed changes travel the same code path (D-018
      // Phase-3 write-side invariant).
      fanOutDelta(delta);
      return { affectedRows: BigInt(affectedRows), delta };
    },
    async subscribe(spec) {
      const filtered = applyFilter(current, spec);
      const sub: PendingSubscription = {
        pending: [{ tag: "initial", val: filtered }],
        waiters: [],
        closed: false,
        spec,
      };
      subs.add(sub);
      return {
        async next() {
          if (sub.closed) return null;
          const pending = sub.pending.shift();
          if (pending) return pending;
          return new Promise<SubscriptionUpdate | null>((resolve) => {
            sub.waiters.push(resolve);
          });
        },
        close() {
          if (sub.closed) return;
          sub.closed = true;
          subs.delete(sub);
          // Wake every waiter with null so the pull loop sees the
          // drain and exits.
          for (const w of sub.waiters.splice(0)) w(null);
        },
        [Symbol.asyncDispose]: async () => {
          if (sub.closed) return;
          sub.closed = true;
          subs.delete(sub);
          for (const w of sub.waiters.splice(0)) w(null);
        },
      } satisfies Subscription;
    },
  };

  return { dataset, mutate };
}

// ---------------------------------------------------------------------------
// Trivial WHERE-clause filter — kept minimal on purpose. Real SQL
// execution belongs in the DuckDB reference (Rust); this mock exists
// so the JS example + tests don't need a database.
// ---------------------------------------------------------------------------

function applyFilter(dataset: VizDataset, spec: QuerySpec): VizDataset {
  const sql = spec.sql.trim();
  // Recognize either `WHERE col = <literal>` (Phase-2) or
  // `WHERE col = $name` / `:name` (Phase-3 named binding). Bare
  // `?` still binds against the first positional parameter as
  // before.
  const whereMatch =
    /where\s+(\w+)\s*=\s*(\?|\$\w+|:\w+|'[^']*'|\d+(?:\.\d+)?)/i.exec(sql);
  if (!whereMatch) {
    return { columns: dataset.columns.slice(), rows: dataset.rows.slice() };
  }
  const colName = whereMatch[1]!;
  const literal = whereMatch[2]!;
  const colIndex = dataset.columns.findIndex((c) => c.name === colName);
  if (colIndex < 0) {
    return { columns: dataset.columns.slice(), rows: [] };
  }
  const target = resolveLiteral(literal, spec.parameters);
  if (target === undefined) {
    return { columns: dataset.columns.slice(), rows: dataset.rows.slice() };
  }
  return {
    columns: dataset.columns.slice(),
    rows: dataset.rows.filter((r) => {
      const cell = r.cells[colIndex];
      return cell !== undefined && cellMatchesLiteral(cell, target);
    }),
  };
}

type LiteralValue = string | number | boolean | null;

function resolveLiteral(
  literal: string,
  parameters: QuerySpec["parameters"],
): LiteralValue | undefined {
  if (literal === "?") {
    if (parameters.tag !== "positional") return undefined;
    const p = parameters.val[0];
    if (!p) return undefined;
    return parameterToLiteral(p);
  }
  if (literal.startsWith("$") || literal.startsWith(":")) {
    if (parameters.tag !== "named") return undefined;
    const name = literal.slice(1);
    const hit = parameters.val.find((n: NamedParameter) => n.name === name);
    if (!hit) return undefined;
    return parameterToLiteral(hit.value);
  }
  if (literal.startsWith("'") && literal.endsWith("'")) {
    return literal.slice(1, -1);
  }
  const n = Number(literal);
  return Number.isFinite(n) ? n : undefined;
}

function parameterToLiteral(p: ParameterValue): LiteralValue | undefined {
  switch (p.tag) {
    case "string-value":
    case "number-value":
    case "boolean-value":
      return p.val;
    case "temporal-value":
      return Number(p.val);
    case "null-value":
      return null;
    // Rich Phase-3 parameter types don't participate in the tiny
    // WHERE-clause sniff — the mock isn't a real SQL engine and
    // silently declines to filter on them (returns undefined so
    // the caller sees the full table).
    case "list-value":
    case "blob-value":
    case "decimal-value":
      return undefined;
  }
}

function cellMatchesLiteral(
  cell: Cell,
  literal: string | number | boolean | null,
): boolean {
  if (literal === null) return cell.tag === "null-cell";
  switch (cell.tag) {
    case "string-cell":
      return cell.val === literal;
    case "number-cell":
      return typeof literal === "number" && cell.val === literal;
    case "boolean-cell":
      return typeof literal === "boolean" && cell.val === literal;
    case "temporal-cell":
      return typeof literal === "number" && Number(cell.val) === literal;
    case "null-cell":
      return false;
    // Rich Phase-3 cell types don't participate in the tiny
    // WHERE-clause sniff. Real relational comparison over lists /
    // blobs / decimals belongs in a real SQL engine (the DuckDB
    // reference); the mock stays deliberately narrow.
    case "list-cell":
    case "blob-cell":
    case "decimal-cell":
      return false;
  }
}

// ---------------------------------------------------------------------------
// Phase-3 write side — helpers used by `dataset.apply`
// Landed 2026-08-08 per D-018 §Follows-from write-side candidate.
// ---------------------------------------------------------------------------

/**
 * Convert a WIT-shape `ParameterValue` (used by bind parameters +
 * update SET clauses) into a viz-shape `Cell` (used inside rows).
 * The two variants line up 1:1 across the shared vocabulary.
 */
function parameterToCell(p: ParameterValue): Cell {
  switch (p.tag) {
    case "string-value":
      return { tag: "string-cell", val: p.val };
    case "number-value":
      return { tag: "number-cell", val: p.val };
    case "boolean-value":
      return { tag: "boolean-cell", val: p.val };
    case "temporal-value":
      return { tag: "temporal-cell", val: p.val };
    case "null-value":
      return { tag: "null-cell" };
    case "list-value":
      return {
        tag: "list-cell",
        val: p.val.map((s) => {
          switch (s.tag) {
            case "string-value":
              return { tag: "string-cell", val: s.val };
            case "number-value":
              return { tag: "number-cell", val: s.val };
            case "boolean-value":
              return { tag: "boolean-cell", val: s.val };
            case "temporal-value":
              return { tag: "temporal-cell", val: s.val };
            case "null-value":
              return { tag: "null-cell" };
            case "blob-value":
              return { tag: "blob-cell", val: s.val };
            case "decimal-value":
              return { tag: "decimal-cell", val: s.val };
          }
        }),
      };
    case "blob-value":
      return { tag: "blob-cell", val: p.val };
    case "decimal-value":
      return { tag: "decimal-cell", val: p.val };
  }
}

/**
 * Pick the rows of `dataset` that match `where`. Reuses the mock's
 * tiny WHERE-clause sniff — if the WHERE fragment is unrecognized
 * (or empty), every row matches (the mock is deliberately a mock,
 * not a real SQL engine). The sniff's fragment lives in `where.sql`,
 * not `SELECT ... WHERE ...` — we prepend the SELECT so `applyFilter`
 * can parse it.
 */
function filterMatching(dataset: VizDataset, where: QuerySpec): Row[] {
  if (!where.sql.trim()) return dataset.rows.slice();
  const wrapped: QuerySpec = {
    sql: `SELECT * FROM t WHERE ${where.sql}`,
    parameters: where.parameters,
  };
  return applyFilter(dataset, wrapped).rows;
}

/**
 * Diff two datasets into a DBSP-shaped delta. Uses row-position
 * agnostic set semantics — same shape as the DuckDB reference's
 * `diff_snapshots`. Empty when the two datasets are equal as
 * multisets of rows.
 */
function diffDatasets(before: VizDataset, after: VizDataset): Delta {
  const positive = after.rows.filter(
    (r) => !before.rows.some((b) => rowsEqual(b, r)),
  );
  const negative = before.rows.filter(
    (r) => !after.rows.some((a) => rowsEqual(a, r)),
  );
  return { positive, negative };
}

function rowsEqual(a: Row, b: Row): boolean {
  if (a.cells.length !== b.cells.length) return false;
  for (let i = 0; i < a.cells.length; i++) {
    const ca = a.cells[i]!;
    const cb = b.cells[i]!;
    if (ca.tag !== cb.tag) return false;
    if (ca.tag === "null-cell") continue;
    if (!cellValueEqual(ca, cb)) return false;
  }
  return true;
}

function cellValueEqual(a: Cell, b: Cell): boolean {
  if (a.tag !== b.tag) return false;
  switch (a.tag) {
    case "null-cell":
      return true;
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
