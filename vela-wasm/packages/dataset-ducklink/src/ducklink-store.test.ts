// Adapter-level tests for @wasmos/dataset-ducklink.
//
// The tests inject a mock `DuckLinkDatabase` — the WIT-derived
// component-boundary surface the adapter consumes — so no actual
// DuckLink wasip2 component boots under the vitest harness (happy-
// dom doesn't provide the JSPI + real WebAssembly.instantiate the
// wasi-polyfill boot chain wants for a 40-MB component). The real
// browser boot path is exercised end-to-end by the vela-dashboard
// demo running under Vite + a chromium probe.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  DuckLinkDatabase,
  DuckLinkQueryResult,
  DuckLinkDuckvalue,
  DuckLinkPreparedStatement,
  DuckLinkResult,
} from "./ducklink-store.js";
import {
  DuckLinkInstantiationError,
  diffDatasets,
  duckvalueToCell,
  logicalToColumnType,
  lowerParameters,
  makeDuckLinkDatasetFromDatabase,
  parameterToDuckvalue,
  queryResultToDataset,
  wrapEmittedDatabase,
} from "./ducklink-store.js";
import type { QuerySpec } from "@wasmos/dataset";

// ---------------------------------------------------------------------------
// Mock database
// ---------------------------------------------------------------------------

interface MockCall {
  kind: "execute" | "prepare" | "stmt.execute" | "prepare-then-execute";
  sql: string;
  params?: DuckLinkDuckvalue[];
}

function ok<T>(val: T): DuckLinkResult<T> {
  return { tag: "ok", val };
}

function err<T>(message: string): DuckLinkResult<T> {
  return { tag: "err", val: message };
}

function makeResult(
  fields: Array<{ name: string; logical: string }>,
  rows: DuckLinkDuckvalue[][],
): DuckLinkQueryResult {
  return {
    columns: fields.map((f) => ({
      name: f.name,
      logical: { tag: f.logical as "text" | "int64" | "int32" | "timestamp" | "float64" | "boolean" | "blob" | "decimal" } as never,
    })),
    rows,
  };
}

function makeMockDatabase(handler: {
  execute?: (sql: string) => DuckLinkResult<DuckLinkQueryResult>;
  prepare?: (sql: string, params: DuckLinkDuckvalue[]) => DuckLinkResult<DuckLinkQueryResult>;
  onCall?: (call: MockCall) => void;
}): DuckLinkDatabase & { calls: MockCall[]; conn: unknown } {
  const calls: MockCall[] = [];
  const db = {
    calls,
    conn: {} as unknown,
    open() { return ok({}); },
    close() { /* no-op */ },
    execute(_conn: unknown, sql: string) {
      calls.push({ kind: "execute", sql });
      handler.onCall?.({ kind: "execute", sql });
      return handler.execute
        ? handler.execute(sql)
        : ok(makeResult([], []));
    },
    prepare(_conn: unknown, sql: string) {
      calls.push({ kind: "prepare", sql });
      handler.onCall?.({ kind: "prepare", sql });
      const stmt: DuckLinkPreparedStatement = {
        execute(params: DuckLinkDuckvalue[]) {
          calls.push({ kind: "stmt.execute", sql, params });
          handler.onCall?.({ kind: "stmt.execute", sql, params });
          return handler.prepare
            ? handler.prepare(sql, params)
            : ok(makeResult([], []));
        },
        drop() { /* no-op */ },
      };
      return ok(stmt);
    },
  };
  return db as unknown as DuckLinkDatabase & { calls: MockCall[]; conn: unknown };
}

// ---------------------------------------------------------------------------
// lowerParameters
// ---------------------------------------------------------------------------

describe("lowerParameters", () => {
  it("rewrites $named references into positional $N with duckvalue bindings", () => {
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
    expect(sql).toBe("SELECT * FROM t WHERE ts BETWEEN $1 AND $2");
    expect(bindings).toHaveLength(2);
    expect(bindings[0]).toEqual({ tag: "timestamp", val: 1_000_000n });
    expect(bindings[1]).toEqual({ tag: "timestamp", val: 2_000_000n });
  });

  it("rewrites positional ? placeholders into $N", () => {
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
    expect(sql).toBe("SELECT * FROM t WHERE region = $1 AND amount > $2");
    expect(bindings[0]).toEqual({ tag: "text", val: "us-west" });
    expect(bindings[1]).toEqual({ tag: "int32", val: 100 });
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
    expect(sql).toBe("SELECT '$start' AS label, region FROM t WHERE ts > $1");
    expect(bindings).toHaveLength(1);
    expect(bindings[0]).toEqual({ tag: "int32", val: 42 });
  });

  it("passes numeric $N (DuckDB positional dollar) through unchanged", () => {
    const spec: QuerySpec = {
      sql: "SELECT $1, $2 FROM t",
      parameters: { tag: "positional", val: [] },
    };
    const { sql, bindings } = lowerParameters(spec);
    expect(sql).toBe("SELECT $1, $2 FROM t");
    expect(bindings).toEqual([]);
  });

  it("throws when a $name reference is unbound", () => {
    const spec: QuerySpec = {
      sql: "SELECT * FROM t WHERE ts > $start",
      parameters: { tag: "named", val: [] },
    };
    expect(() => lowerParameters(spec)).toThrow(/missing named parameter/);
  });

  it("refuses list-value parameters (not bindable in the WIT surface)", () => {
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
    expect(() => lowerParameters(spec)).toThrow(/list-value parameters are not bindable/);
  });
});

// ---------------------------------------------------------------------------
// parameterToDuckvalue
// ---------------------------------------------------------------------------

describe("parameterToDuckvalue", () => {
  it("splits integer number-values by magnitude", () => {
    expect(parameterToDuckvalue({ tag: "number-value", val: 42 })).toEqual({ tag: "int32", val: 42 });
    expect(parameterToDuckvalue({ tag: "number-value", val: 5_000_000_000 })).toEqual({ tag: "int64", val: 5_000_000_000n });
    expect(parameterToDuckvalue({ tag: "number-value", val: 3.14 })).toEqual({ tag: "float64", val: 3.14 });
  });

  it("scales temporal-value millis to timestamp micros", () => {
    expect(parameterToDuckvalue({ tag: "temporal-value", val: 12_000n })).toEqual({
      tag: "timestamp",
      val: 12_000_000n,
    });
  });

  it("marshals decimal-value payload to (lower, upper, width, scale)", () => {
    const dv = parameterToDuckvalue({
      tag: "decimal-value",
      val: { precision: 10, scale: 2, value: "-1234.56" },
    });
    if (dv.tag !== "decimal") throw new Error("expected decimal");
    expect(dv.val.width).toBe(10);
    expect(dv.val.scale).toBe(2);
    // -123456 scaled — expressed as (lower u64, upper i64) two's-complement
    // combined = -123456
    const combined = dv.val.upper * (1n << 64n) + dv.val.lower;
    expect(combined).toBe(-123456n);
  });
});

// ---------------------------------------------------------------------------
// queryResultToDataset + type mapping
// ---------------------------------------------------------------------------

describe("queryResultToDataset", () => {
  it("maps WIT columns + rows into shipped Column/Cell", () => {
    const qr = makeResult(
      [
        { name: "region", logical: "text" },
        { name: "revenue", logical: "int64" },
      ],
      [
        [
          { tag: "text", val: "us-west" },
          { tag: "int64", val: 100n },
        ],
        [
          { tag: "text", val: "us-east" },
          { tag: "int64", val: 250n },
        ],
      ],
    );
    const ds = queryResultToDataset(qr);
    expect(ds.columns).toEqual([
      { name: "region", type: { tag: "string-type" } },
      { name: "revenue", type: { tag: "number-type" } },
    ]);
    expect(ds.rows[0]!.cells).toEqual([
      { tag: "string-cell", val: "us-west" },
      { tag: "number-cell", val: 100 },
    ]);
  });

  it("normalises timestamp (micros) → temporal-cell (millis)", () => {
    const cell = duckvalueToCell({
      tag: "timestamp",
      val: BigInt(Date.parse("2026-08-08T12:00:00Z")) * 1000n,
    });
    expect(cell.tag).toBe("temporal-cell");
    if (cell.tag === "temporal-cell") {
      expect(cell.val).toBe(BigInt(Date.parse("2026-08-08T12:00:00Z")));
    }
  });

  it("maps DuckDB date (days) → temporal-cell (millis)", () => {
    const cell = duckvalueToCell({ tag: "date", val: 20_000 });
    if (cell.tag !== "temporal-cell") throw new Error("expected temporal");
    expect(cell.val).toBe(BigInt(20_000) * 86_400_000n);
  });

  it("maps every logical primitive to a Column type", () => {
    expect(logicalToColumnType({ tag: "boolean" })).toEqual({ tag: "boolean-type" });
    expect(logicalToColumnType({ tag: "text" })).toEqual({ tag: "string-type" });
    expect(logicalToColumnType({ tag: "int64" })).toEqual({ tag: "number-type" });
    expect(logicalToColumnType({ tag: "timestamp" })).toEqual({ tag: "temporal-type" });
    expect(logicalToColumnType({ tag: "blob" })).toEqual({ tag: "blob-type" });
    expect(logicalToColumnType({ tag: "decimal", val: { width: 10, scale: 2 } })).toEqual({
      tag: "decimal-type",
    });
  });

  it("renders decimal duckvalue as its canonical string", () => {
    const cell = duckvalueToCell({
      tag: "decimal",
      val: { lower: 12345n, upper: 0n, width: 10, scale: 2 },
    });
    if (cell.tag !== "decimal-cell") throw new Error("expected decimal");
    expect(cell.val.value).toBe("123.45");
    expect(cell.val.precision).toBe(10);
    expect(cell.val.scale).toBe(2);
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
// Adapter — query
// ---------------------------------------------------------------------------

describe("makeDuckLinkDatasetFromDatabase - query", () => {
  it("runs a parameterless query via execute()", async () => {
    const db = makeMockDatabase({
      execute: () => ok(makeResult(
        [{ name: "region", logical: "text" }],
        [[{ tag: "text", val: "us-west" }]],
      )),
    });
    const dataset = makeDuckLinkDatasetFromDatabase(db, db.conn);
    const res = await dataset.query({
      sql: "SELECT region FROM sales",
      parameters: { tag: "positional", val: [] },
    });
    expect(res.rows).toHaveLength(1);
    expect(db.calls).toHaveLength(1);
    expect(db.calls[0]!.kind).toBe("execute");
  });

  it("prepares + binds a parameterised query", async () => {
    const db = makeMockDatabase({
      prepare: () => ok(makeResult(
        [{ name: "n", logical: "int64" }],
        [[{ tag: "int64", val: 42n }]],
      )),
    });
    const dataset = makeDuckLinkDatasetFromDatabase(db, db.conn);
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
    const prepCall = db.calls.find((c) => c.kind === "prepare");
    const execCall = db.calls.find((c) => c.kind === "stmt.execute");
    expect(prepCall).toBeDefined();
    expect(prepCall!.sql).toBe(
      "SELECT count(*) AS n FROM metrics WHERE ts BETWEEN $1 AND $2",
    );
    expect(execCall!.params).toHaveLength(2);
    expect(execCall!.params![0]).toEqual({ tag: "timestamp", val: 100_000n });
  });

  it("surfaces execute() error as DuckLinkQueryError with .sql", async () => {
    const db = makeMockDatabase({
      execute: () => err("syntax error"),
    });
    const dataset = makeDuckLinkDatasetFromDatabase(db, db.conn);
    await expect(
      dataset.query({
        sql: "SELECT invalid",
        parameters: { tag: "positional", val: [] },
      }),
    ).rejects.toMatchObject({
      name: "DuckLinkQueryError",
      sql: "SELECT invalid",
    });
  });
});

// ---------------------------------------------------------------------------
// Adapter — subscribe
// ---------------------------------------------------------------------------

describe("makeDuckLinkDatasetFromDatabase - subscribe", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("emits an initial snapshot as the first update", async () => {
    const db = makeMockDatabase({
      execute: () => ok(makeResult(
        [{ name: "region", logical: "text" }],
        [[{ tag: "text", val: "us-west" }]],
      )),
    });
    const dataset = makeDuckLinkDatasetFromDatabase(db, db.conn, {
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
    const db = makeMockDatabase({
      execute: () => {
        tick += 1;
        if (tick === 1) {
          return ok(makeResult(
            [{ name: "region", logical: "text" }],
            [[{ tag: "text", val: "us-west" }]],
          ));
        }
        return ok(makeResult(
          [{ name: "region", logical: "text" }],
          [
            [{ tag: "text", val: "us-west" }],
            [{ tag: "text", val: "us-east" }],
          ],
        ));
      },
    });
    const dataset = makeDuckLinkDatasetFromDatabase(db, db.conn, {
      pollIntervalMs: 25,
    });
    const sub = await dataset.subscribe({
      sql: "SELECT region FROM sales",
      parameters: { tag: "positional", val: [] },
    });
    const first = await sub.next();
    expect(first!.tag).toBe("initial");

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
    const db = makeMockDatabase({
      execute: () => ok(makeResult([{ name: "n", logical: "int64" }], [])),
    });
    const dataset = makeDuckLinkDatasetFromDatabase(db, db.conn, {
      pollIntervalMs: 1000,
    });
    const sub = await dataset.subscribe({
      sql: "SELECT n FROM t",
      parameters: { tag: "positional", val: [] },
    });
    await sub.next();
    const pending = sub.next();
    sub.close();
    const val = await pending;
    expect(val).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// wrapEmittedDatabase — runtime-guest boot-adapter
// ---------------------------------------------------------------------------

describe("wrapEmittedDatabase", () => {
  it("throws DuckLinkInstantiationError when the bind result lacks the database interface", () => {
    expect(() => wrapEmittedDatabase(undefined)).toThrow(
      DuckLinkInstantiationError,
    );
  });

  it("passes through ok arms unchanged (open, execute)", async () => {
    const emitted = {
      open: (_p: string | undefined) => ({ tag: "ok" as const, val: { __handle: 7 } }),
      close: () => { /* no-op */ },
      execute: (_c: unknown, _s: string) => ({
        tag: "ok" as const,
        val: makeResult([{ name: "n", logical: "int64" }], [[{ tag: "int64", val: 1n }]]),
      }),
      prepare: () => { throw new Error("not used"); },
    };
    const db = wrapEmittedDatabase(emitted);
    const openR = await db.open("mem");
    expect(openR.tag).toBe("ok");
    if (openR.tag === "ok") expect((openR.val as { __handle: number }).__handle).toBe(7);
    const execR = await db.execute(openR.tag === "ok" ? openR.val : {}, "SELECT 1");
    if (execR.tag !== "ok") throw new Error("expected ok");
    expect(execR.val.rows).toHaveLength(1);
  });

  it("normalises the runtime-guest duckerror variant into {kind, message} on the err arm", async () => {
    const emitted = {
      open: () => ({ tag: "ok" as const, val: {} }),
      close: () => { /* no-op */ },
      execute: () => ({
        tag: "err" as const,
        val: { tag: "invalidargument" as const, val: "bad SQL near token" },
      }),
      prepare: () => ({
        tag: "err" as const,
        val: { tag: "invalidstate" as const, val: "no connection" },
      }),
    };
    const db = wrapEmittedDatabase(emitted);
    const r = await db.execute({}, "SELECT bad");
    if (r.tag !== "err") throw new Error("expected err");
    const err = r.val;
    if (typeof err === "string") throw new Error("expected object err");
    expect(err.kind).toBe("invalidargument");
    expect(err.message).toBe("invalidargument: bad SQL near token");
    const p = await db.prepare({}, "SELECT x FROM t WHERE x = $1");
    if (p.tag !== "err") throw new Error("expected err");
    const perr = p.val;
    if (typeof perr === "string") throw new Error("expected object err");
    expect(perr.kind).toBe("invalidstate");
    expect(perr.message).toBe("invalidstate: no connection");
  });

  // Regression coverage — every arm of the WIT `variant duckerror`
  // (invalidargument | unsupported | invalidstate | io | internal)
  // must round-trip through the shim into a `{kind, message}` record.
  // If the WIT variant grows a new arm upstream, the shim's
  // `EmittedDuckError` type will fail to compile against the emitted
  // bindings — this test then documents the expected mapping shape
  // for the newcomer.
  it.each([
    ["invalidargument", "bad SQL near token"],
    ["unsupported", "SELECT ... FOR UPDATE not supported"],
    ["invalidstate", "connection closed"],
    ["io", "disk full"],
    ["internal", "assertion failed at duckdb/src/foo.cpp:42"],
  ] as const)("maps duckerror arm %s → kind=%s / message='%s: <payload>'", async (arm, payload) => {
    const emitted = {
      open: () => ({ tag: "ok" as const, val: {} }),
      close: () => { /* no-op */ },
      execute: () => ({
        tag: "err" as const,
        val: { tag: arm, val: payload } as unknown as { tag: typeof arm; val: string },
      }),
      prepare: () => { throw new Error("not used"); },
    };
    const db = wrapEmittedDatabase(
      emitted as unknown as Parameters<typeof wrapEmittedDatabase>[0],
    );
    const r = await db.execute({}, "SELECT x");
    if (r.tag !== "err") throw new Error("expected err");
    const err = r.val;
    if (typeof err === "string") throw new Error("expected object err");
    expect(err.kind).toBe(arm);
    expect(err.message).toBe(`${arm}: ${payload}`);
  });

  it("wraps prepared-statement.execute error arms + delegates drop to Symbol.dispose", async () => {
    let disposeCalled = false;
    const stmt = {
      execute: (_p: unknown[]) => ({
        tag: "err" as const,
        val: { tag: "internal" as const, val: "oh no" },
      }),
      [Symbol.dispose]: () => { disposeCalled = true; },
    };
    const emitted = {
      open: () => ({ tag: "ok" as const, val: {} }),
      close: () => { /* no-op */ },
      execute: () => ({
        tag: "ok" as const,
        val: makeResult([], []),
      }),
      prepare: () => ({ tag: "ok" as const, val: stmt }),
    };
    const db = wrapEmittedDatabase(emitted);
    const pRes = await db.prepare({}, "SELECT $1");
    if (pRes.tag !== "ok") throw new Error("expected ok");
    const eRes = await pRes.val.execute([{ tag: "int32", val: 5 }]);
    if (eRes.tag !== "err") throw new Error("expected err");
    const err = eRes.val;
    if (typeof err === "string") throw new Error("expected object err");
    expect(err.message).toBe("internal: oh no");
    await pRes.val.drop?.();
    expect(disposeCalled).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// close cascades
// ---------------------------------------------------------------------------

describe("makeDuckLinkDatasetFromDatabase - close cascades", () => {
  it("cancels every live subscription", async () => {
    const db = makeMockDatabase({
      execute: () => ok(makeResult([{ name: "n", logical: "int64" }], [])),
    });
    const dataset = makeDuckLinkDatasetFromDatabase(db, db.conn, {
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
    const pending1 = sub1.next();
    const pending2 = sub2.next();
    await dataset.close();
    const [v1, v2] = await Promise.all([pending1, pending2]);
    expect(v1).toBeNull();
    expect(v2).toBeNull();
  });
});
