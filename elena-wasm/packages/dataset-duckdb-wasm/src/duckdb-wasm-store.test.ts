// Adapter-level tests for @wasmos/dataset-duckdb-wasm.
//
// The tests inject a mock `DuckDbLikeConnection` — the minimal
// interface the adapter consumes — so no actual duckdb-wasm Worker
// boots under the vitest harness (happy-dom doesn't provide a real
// Worker that can host duckdb-wasm's wasm module). The real
// duckdb-wasm boot path is exercised end-to-end by the
// examples/vela-dashboard demo running under Vite + chromium.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  DuckDbLikeConnection,
  DuckDbLikePreparedStatement,
  DuckDbLikeResult,
} from "./duckdb-wasm-store.js";
import {
  diffDatasets,
  lowerParameters,
  makeDuckDbWasmDatasetFromConnection,
  resultToDataset,
} from "./duckdb-wasm-store.js";
import type { QuerySpec } from "@wasmos/dataset";

// ---------------------------------------------------------------------------
// Mock connection
// ---------------------------------------------------------------------------

/**
 * Build a synthetic Arrow-shape result. The adapter only reads
 * `schema.fields[i].name/type.toString()` and `toArray()`.
 */
function makeResult(
  fields: Array<{ name: string; type: string }>,
  rows: Array<Record<string, unknown>>,
): DuckDbLikeResult {
  return {
    schema: {
      fields: fields.map((f) => ({
        name: f.name,
        type: { toString: () => f.type },
      })),
    },
    toArray: () => rows,
  };
}

interface MockCall {
  sql: string;
  bindings: unknown[];
}

function makeMockConnection(handlers: {
  query: (sql: string, bindings: unknown[]) => DuckDbLikeResult | Promise<DuckDbLikeResult>;
  onCall?: (call: MockCall) => void;
}): DuckDbLikeConnection & { calls: MockCall[] } {
  const calls: MockCall[] = [];
  const conn: DuckDbLikeConnection & { calls: MockCall[] } = {
    calls,
    async query(sql: string) {
      const call = { sql, bindings: [] };
      calls.push(call);
      handlers.onCall?.(call);
      return handlers.query(sql, []);
    },
    async prepare(sql: string) {
      const stmt: DuckDbLikePreparedStatement = {
        async query(...args: unknown[]) {
          const call = { sql, bindings: args };
          calls.push(call);
          handlers.onCall?.(call);
          return handlers.query(sql, args);
        },
        async close() {},
      };
      return stmt;
    },
    async close() {},
  };
  return conn;
}

// ---------------------------------------------------------------------------
// lowerParameters
// ---------------------------------------------------------------------------

describe("lowerParameters", () => {
  it("rewrites $named references into positional ?", () => {
    const spec: QuerySpec = {
      sql: "SELECT * FROM t WHERE ts BETWEEN $start AND $end",
      parameters: {
        tag: "named",
        val: [
          { name: "start", value: { tag: "temporal-value", val: 1000n } },
          { name: "end", value: { tag: "temporal-value", val: 2000n } },
        ],
      },
    };
    const { sql, bindings } = lowerParameters(spec);
    expect(sql).toBe("SELECT * FROM t WHERE ts BETWEEN ? AND ?");
    expect(bindings).toHaveLength(2);
    expect(bindings[0]).toBeInstanceOf(Date);
    expect((bindings[0] as Date).getTime()).toBe(1000);
    expect((bindings[1] as Date).getTime()).toBe(2000);
  });

  it("passes positional ? placeholders through with matched bindings", () => {
    const spec: QuerySpec = {
      sql: "SELECT * FROM t WHERE region = ? AND amount > ?",
      parameters: {
        tag: "positional",
        val: [
          { tag: "string-value", val: "us-west" },
          { tag: "number-value", val: 100 },
        ],
      },
    };
    const { sql, bindings } = lowerParameters(spec);
    expect(sql).toBe("SELECT * FROM t WHERE region = ? AND amount > ?");
    expect(bindings).toEqual(["us-west", 100]);
  });

  it("does not touch $name inside a string literal", () => {
    const spec: QuerySpec = {
      sql: "SELECT '$start' AS label, region FROM t WHERE ts > $start",
      parameters: {
        tag: "named",
        val: [{ name: "start", value: { tag: "number-value", val: 42 } }],
      },
    };
    const { sql, bindings } = lowerParameters(spec);
    expect(sql).toBe("SELECT '$start' AS label, region FROM t WHERE ts > ?");
    expect(bindings).toEqual([42]);
  });

  it("throws when a $name reference is unbound", () => {
    const spec: QuerySpec = {
      sql: "SELECT * FROM t WHERE ts > $start",
      parameters: { tag: "named", val: [] },
    };
    expect(() => lowerParameters(spec)).toThrow(/missing named parameter/);
  });

  it("marshals list-values into JS arrays", () => {
    const spec: QuerySpec = {
      sql: "SELECT * FROM t WHERE region IN $regions",
      parameters: {
        tag: "named",
        val: [
          {
            name: "regions",
            value: {
              tag: "list-value",
              val: [
                { tag: "string-value", val: "us-west" },
                { tag: "string-value", val: "us-east" },
              ],
            },
          },
        ],
      },
    };
    const { bindings } = lowerParameters(spec);
    expect(bindings).toHaveLength(1);
    expect(bindings[0]).toEqual(["us-west", "us-east"]);
  });
});

// ---------------------------------------------------------------------------
// resultToDataset
// ---------------------------------------------------------------------------

describe("resultToDataset", () => {
  it("maps schema fields to columns and rows to cells", () => {
    const res = makeResult(
      [
        { name: "region", type: "Utf8" },
        { name: "revenue", type: "Int32" },
      ],
      [
        { region: "us-west", revenue: 100 },
        { region: "us-east", revenue: 250 },
      ],
    );
    const ds = resultToDataset(res);
    expect(ds.columns).toEqual([
      { name: "region", type: { tag: "string-type" } },
      { name: "revenue", type: { tag: "number-type" } },
    ]);
    expect(ds.rows).toHaveLength(2);
    expect(ds.rows[0]!.cells).toEqual([
      { tag: "string-cell", val: "us-west" },
      { tag: "number-cell", val: 100 },
    ]);
  });

  it("normalises TIMESTAMP columns to a BigInt of milliseconds", () => {
    const res = makeResult(
      [
        { name: "ts", type: "Timestamp[us]" },
        { name: "n", type: "Int64" },
      ],
      [
        { ts: new Date("2026-08-08T12:00:00Z"), n: 7 },
      ],
    );
    const ds = resultToDataset(res);
    const cell = ds.rows[0]!.cells[0]!;
    expect(cell.tag).toBe("temporal-cell");
    if (cell.tag === "temporal-cell") {
      expect(cell.val).toBe(BigInt(Date.parse("2026-08-08T12:00:00Z")));
    }
  });

  it("treats missing values as null-cell", () => {
    const res = makeResult(
      [{ name: "region", type: "Utf8" }],
      [{ region: null }, {}],
    );
    const ds = resultToDataset(res);
    expect(ds.rows[0]!.cells[0]).toEqual({ tag: "null-cell" });
    expect(ds.rows[1]!.cells[0]).toEqual({ tag: "null-cell" });
  });
});

// ---------------------------------------------------------------------------
// diffDatasets
// ---------------------------------------------------------------------------

describe("diffDatasets", () => {
  it("produces DBSP-shaped positive + negative deltas", () => {
    const columns = [{ name: "region", type: { tag: "string-type" as const } }];
    const rowUsWest = { cells: [{ tag: "string-cell" as const, val: "us-west" }] };
    const rowUsEast = { cells: [{ tag: "string-cell" as const, val: "us-east" }] };
    const rowApac = { cells: [{ tag: "string-cell" as const, val: "apac" }] };
    const before = { columns, rows: [rowUsWest, rowUsEast] };
    const after = { columns, rows: [rowUsEast, rowApac] };
    const delta = diffDatasets(before, after);
    expect(delta.positive).toHaveLength(1);
    expect(delta.positive[0]).toBe(rowApac);
    expect(delta.negative).toHaveLength(1);
    expect(delta.negative[0]).toBe(rowUsWest);
  });

  it("returns empty positive + negative when both snapshots match", () => {
    const cols = [{ name: "x", type: { tag: "number-type" as const } }];
    const rows = [{ cells: [{ tag: "number-cell" as const, val: 1 }] }];
    const delta = diffDatasets({ columns: cols, rows }, { columns: cols, rows });
    expect(delta.positive).toHaveLength(0);
    expect(delta.negative).toHaveLength(0);
  });
});

// ---------------------------------------------------------------------------
// Adapter
// ---------------------------------------------------------------------------

describe("makeDuckDbWasmDatasetFromConnection - query", () => {
  it("runs a parameterless query without preparing", async () => {
    const conn = makeMockConnection({
      query: () => makeResult(
        [{ name: "region", type: "Utf8" }],
        [{ region: "us-west" }],
      ),
    });
    const dataset = makeDuckDbWasmDatasetFromConnection(conn);
    const res = await dataset.query({
      sql: "SELECT region FROM sales",
      parameters: { tag: "positional", val: [] },
    });
    expect(res.rows).toHaveLength(1);
    expect(conn.calls).toHaveLength(1);
    expect(conn.calls[0]!.bindings).toEqual([]);
  });

  it("prepares + binds a parameterised query", async () => {
    const conn = makeMockConnection({
      query: () => makeResult(
        [{ name: "n", type: "Int32" }],
        [{ n: 42 }],
      ),
    });
    const dataset = makeDuckDbWasmDatasetFromConnection(conn);
    await dataset.query({
      sql: "SELECT count(*) AS n FROM metrics WHERE ts BETWEEN $start AND $end",
      parameters: {
        tag: "named",
        val: [
          { name: "start", value: { tag: "temporal-value", val: 100n } },
          { name: "end", value: { tag: "temporal-value", val: 200n } },
        ],
      },
    });
    expect(conn.calls).toHaveLength(1);
    expect(conn.calls[0]!.sql).toBe(
      "SELECT count(*) AS n FROM metrics WHERE ts BETWEEN ? AND ?",
    );
    expect(conn.calls[0]!.bindings).toHaveLength(2);
  });
});

describe("makeDuckDbWasmDatasetFromConnection - subscribe", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("emits an initial snapshot as the first update", async () => {
    const conn = makeMockConnection({
      query: () => makeResult(
        [{ name: "region", type: "Utf8" }],
        [{ region: "us-west" }],
      ),
    });
    const dataset = makeDuckDbWasmDatasetFromConnection(conn, {
      pollIntervalMs: 50,
    });
    const sub = await dataset.subscribe({
      sql: "SELECT region FROM sales",
      parameters: { tag: "positional", val: [] },
    });
    const first = await sub.next();
    expect(first).not.toBeNull();
    expect(first!.tag).toBe("initial");
    sub.close();
  });

  it("emits a delta-update when a subsequent poll observes new rows", async () => {
    let tick = 0;
    const conn = makeMockConnection({
      query: () => {
        tick += 1;
        if (tick === 1) {
          return makeResult(
            [{ name: "region", type: "Utf8" }],
            [{ region: "us-west" }],
          );
        }
        return makeResult(
          [{ name: "region", type: "Utf8" }],
          [{ region: "us-west" }, { region: "us-east" }],
        );
      },
    });
    const dataset = makeDuckDbWasmDatasetFromConnection(conn, {
      pollIntervalMs: 25,
    });
    const sub = await dataset.subscribe({
      sql: "SELECT region FROM sales",
      parameters: { tag: "positional", val: [] },
    });
    const first = await sub.next();
    expect(first!.tag).toBe("initial");

    // Advance the fake timer to trigger a poll tick and await the
    // resulting async work.
    await vi.advanceTimersByTimeAsync(30);
    const second = await sub.next();
    expect(second).not.toBeNull();
    expect(second!.tag).toBe("delta-update");
    if (second!.tag === "delta-update") {
      expect(second!.val.positive).toHaveLength(1);
      expect(second!.val.negative).toHaveLength(0);
    }
    sub.close();
  });

  it("close() drains the subscription — .next() resolves to null", async () => {
    const conn = makeMockConnection({
      query: () => makeResult([{ name: "n", type: "Int32" }], []),
    });
    const dataset = makeDuckDbWasmDatasetFromConnection(conn, {
      pollIntervalMs: 1000,
    });
    const sub = await dataset.subscribe({
      sql: "SELECT n FROM t",
      parameters: { tag: "positional", val: [] },
    });
    // Drain the initial
    await sub.next();
    // Queue a next-waiter then close — the waiter must resolve null.
    const pending = sub.next();
    sub.close();
    const val = await pending;
    expect(val).toBeNull();
  });
});

describe("makeDuckDbWasmDatasetFromConnection - close cascades", () => {
  it("cancels every live subscription", async () => {
    const conn = makeMockConnection({
      query: () => makeResult([{ name: "n", type: "Int32" }], []),
    });
    const dataset = makeDuckDbWasmDatasetFromConnection(conn, {
      pollIntervalMs: 1000,
    });
    const sub1 = await dataset.subscribe({
      sql: "SELECT n FROM t",
      parameters: { tag: "positional", val: [] },
    });
    const sub2 = await dataset.subscribe({
      sql: "SELECT n FROM t",
      parameters: { tag: "positional", val: [] },
    });
    await sub1.next();
    await sub2.next();
    // Drop the dataset — both subs should drain.
    const pending1 = sub1.next();
    const pending2 = sub2.next();
    await dataset.close();
    const [v1, v2] = await Promise.all([pending1, pending2]);
    expect(v1).toBeNull();
    expect(v2).toBeNull();
  });
});
