import { describe, expect, it } from "vitest";
import { createMockDataset } from "./mock.js";
import { subscribeWithCallbacks } from "./runtime.js";
import type {
  Cell,
  Column,
  DecimalPayload,
  Delta,
  Row,
  ScalarCell,
  Dataset as VizDataset,
} from "@wasmos/protocol/viz";
import type { QuerySpec, SubscriptionUpdate } from "./types.js";

const S = (val: string): Cell => ({ tag: "string-cell", val });
const N = (val: number): Cell => ({ tag: "number-cell", val });
function row(...cells: Cell[]): Row {
  return { cells };
}

const COLUMNS: Column[] = [
  { name: "category", type: { tag: "string-type" } },
  { name: "value", type: { tag: "number-type" } },
];

async function drainAtLeast(
  sub: { next(): Promise<SubscriptionUpdate | null>; close(): void },
  n: number,
): Promise<SubscriptionUpdate[]> {
  const out: SubscriptionUpdate[] = [];
  for (let i = 0; i < n; i++) {
    const upd = await sub.next();
    if (upd === null) break;
    out.push(upd);
  }
  return out;
}

describe("createMockDataset — query", () => {
  it("returns a full snapshot for a plain SELECT *", async () => {
    const { dataset } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1)), row(S("b"), N(2))],
    });
    const result = await dataset.query({
      sql: "SELECT * FROM t",
      parameters: { tag: "positional", val: [] },
    });
    expect(result.rows).toHaveLength(2);
  });

  it("filters by a bound parameter (WHERE category = ?)", async () => {
    const { dataset } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1)), row(S("b"), N(2)), row(S("c"), N(3))],
    });
    const result = await dataset.query({
      sql: "SELECT * FROM t WHERE category = ?",
      parameters: {
        tag: "positional",
        val: [{ tag: "string-value", val: "b" }],
      },
    });
    expect(result.rows).toEqual([row(S("b"), N(2))]);
  });
});

describe("createMockDataset — subscribe round-trip", () => {
  it("delivers initial then delta updates in order", async () => {
    const { dataset, mutate } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1))],
    });
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM t",
      parameters: { tag: "positional", val: [] },
    });

    const initial = await sub.next();
    expect(initial).not.toBeNull();
    expect(initial!.tag).toBe("initial");
    expect((initial!.val as VizDataset).rows).toEqual([row(S("a"), N(1))]);

    // Now mutate — should surface as a delta.
    mutate.push(row(S("b"), N(2)));
    const delta = await sub.next();
    expect(delta!.tag).toBe("delta-update");
    expect((delta!.val as Delta).positive).toEqual([row(S("b"), N(2))]);
    expect((delta!.val as Delta).negative).toEqual([]);

    // Pop the last row — should surface as a negative delta.
    mutate.pop();
    const negDelta = await sub.next();
    expect(negDelta!.tag).toBe("delta-update");
    expect((negDelta!.val as Delta).positive).toEqual([]);
    expect((negDelta!.val as Delta).negative).toEqual([row(S("b"), N(2))]);

    sub.close();
  });

  it("replace emits a paired positive+negative (DBSP update)", async () => {
    const { dataset, mutate } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1))],
    });
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM t",
      parameters: { tag: "positional", val: [] },
    });
    await sub.next(); // discard initial

    mutate.replace(row(S("a"), N(1)), row(S("a"), N(99)));
    const upd = await sub.next();
    expect(upd!.tag).toBe("delta-update");
    const d = upd!.val as Delta;
    expect(d.negative).toEqual([row(S("a"), N(1))]);
    expect(d.positive).toEqual([row(S("a"), N(99))]);
    sub.close();
  });

  it("close() wakes a pending next() with null so the pull loop drains", async () => {
    const { dataset } = createMockDataset({
      columns: COLUMNS,
      rows: [],
    });
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM t",
      parameters: { tag: "positional", val: [] },
    });
    await sub.next(); // initial
    const pending = sub.next(); // will hang until mutate or close
    sub.close();
    const result = await pending;
    expect(result).toBeNull();
  });

  it("two subscriptions receive the same fan-out delta", async () => {
    const { dataset, mutate } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1))],
    });
    const a = await dataset.subscribe({
      sql: "SELECT * FROM t",
      parameters: { tag: "positional", val: [] },
    });
    const b = await dataset.subscribe({
      sql: "SELECT * FROM t",
      parameters: { tag: "positional", val: [] },
    });
    await a.next();
    await b.next();

    mutate.push(row(S("c"), N(3)));
    const [ua, ub] = await Promise.all([a.next(), b.next()]);
    expect(ua!.tag).toBe("delta-update");
    expect(ub!.tag).toBe("delta-update");
    a.close();
    b.close();
  });
});

describe("subscribeWithCallbacks against mock", () => {
  it("wires initial + subsequent deltas through the callback shape", async () => {
    const { dataset, mutate } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1))],
    });
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM t",
      parameters: { tag: "positional", val: [] },
    });

    const initialData: VizDataset[] = [];
    const deltas: Delta[] = [];
    const wrapper = subscribeWithCallbacks(sub, {
      onInitial: (d) => initialData.push(d),
      onDelta: (d) => deltas.push(d),
    });

    // Give the pull loop room to consume the buffered initial.
    await new Promise((r) => setTimeout(r, 0));

    mutate.push(row(S("b"), N(2)));
    // Two ticks: one for the push (which resolves the waiter),
    // one for the wrapper's next iteration.
    await new Promise((r) => setTimeout(r, 0));
    await new Promise((r) => setTimeout(r, 0));

    expect(initialData).toHaveLength(1);
    expect(initialData[0]!.rows).toEqual([row(S("a"), N(1))]);
    expect(deltas).toHaveLength(1);
    expect(deltas[0]!.positive).toEqual([row(S("b"), N(2))]);

    wrapper.close();
  });
});

// -----------------------------------------------------------------
// Phase-3 landings — named parameters + rich cell / parameter types
// -----------------------------------------------------------------

describe("createMockDataset — Phase-3 named parameters", () => {
  it("filters by a named parameter (WHERE category = $target)", async () => {
    const { dataset } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1)), row(S("b"), N(2)), row(S("c"), N(3))],
    });
    const spec: QuerySpec = {
      sql: "SELECT * FROM t WHERE category = $target",
      parameters: {
        tag: "named",
        val: [
          {
            name: "target",
            value: { tag: "string-value", val: "b" },
          },
        ],
      },
    };
    const result = await dataset.query(spec);
    expect(result.rows).toEqual([row(S("b"), N(2))]);
  });

  it("subscribe accepts the named-parameter shape", async () => {
    const { dataset, mutate } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1))],
    });
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM t WHERE category = :target",
      parameters: {
        tag: "named",
        val: [
          {
            name: "target",
            value: { tag: "string-value", val: "a" },
          },
        ],
      },
    });
    const initial = await sub.next();
    expect(initial!.tag).toBe("initial");
    expect((initial!.val as VizDataset).rows).toEqual([row(S("a"), N(1))]);
    // Mutation fans out — the mock doesn't re-filter deltas
    // against the WHERE clause, matching the Phase-2 behaviour.
    mutate.push(row(S("b"), N(2)));
    const delta = await sub.next();
    expect(delta!.tag).toBe("delta-update");
    sub.close();
  });
});

describe("createMockDataset — Phase-3 rich cell types round-trip", () => {
  const B = (bytes: number[]): Cell => ({ tag: "blob-cell", val: bytes });
  const D = (payload: DecimalPayload): Cell => ({
    tag: "decimal-cell",
    val: payload,
  });
  const L = (items: ScalarCell[]): Cell => ({ tag: "list-cell", val: items });

  const RICH_COLUMNS: Column[] = [
    { name: "payload", type: { tag: "blob-type" } },
    { name: "amount", type: { tag: "decimal-type" } },
    { name: "tags", type: { tag: "list-type" } },
  ];

  it("query round-trips blob/decimal/list cells verbatim", async () => {
    const { dataset } = createMockDataset({
      columns: RICH_COLUMNS,
      rows: [
        {
          cells: [
            B([1, 2, 3]),
            D({ precision: 5, scale: 2, value: "12.34" }),
            L([
              { tag: "string-cell", val: "alpha" },
              { tag: "number-cell", val: 42 },
            ]),
          ],
        },
      ],
    });
    const result = await dataset.query({
      sql: "SELECT * FROM t",
      parameters: { tag: "positional", val: [] },
    });
    expect(result.rows).toHaveLength(1);
    const cells = result.rows[0]!.cells;
    expect(cells[0]).toEqual(B([1, 2, 3]));
    expect(cells[1]).toEqual(D({ precision: 5, scale: 2, value: "12.34" }));
    expect(cells[2]).toEqual(
      L([
        { tag: "string-cell", val: "alpha" },
        { tag: "number-cell", val: 42 },
      ]),
    );
  });

  it("subscribe delivers rich-type deltas + rowsEqual matches by shape", async () => {
    const { dataset, mutate } = createMockDataset({
      columns: RICH_COLUMNS,
      rows: [
        {
          cells: [
            B([9]),
            D({ precision: 3, scale: 1, value: "1.5" }),
            L([{ tag: "number-cell", val: 1 }]),
          ],
        },
      ],
    });
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM t",
      parameters: { tag: "positional", val: [] },
    });
    await sub.next(); // discard initial
    const newRow: Row = {
      cells: [
        B([9]),
        D({ precision: 3, scale: 1, value: "9.9" }),
        L([{ tag: "number-cell", val: 2 }]),
      ],
    };
    mutate.push(newRow);
    const delta = await sub.next();
    expect(delta!.tag).toBe("delta-update");
    const d = delta!.val as Delta;
    expect(d.positive).toHaveLength(1);
    expect(d.positive[0]!.cells).toEqual(newRow.cells);
    sub.close();
  });

  it("rowsEqual distinguishes distinct blobs", async () => {
    // `replace` uses rowsEqual to match `from` — feed it two rows
    // whose blob-cells differ so a false-positive match on
    // shallow-tag equality would swap the wrong row.
    const rowA: Row = { cells: [B([1, 2])] };
    const rowB: Row = { cells: [B([1, 3])] };
    const { mutate } = createMockDataset({
      columns: [{ name: "payload", type: { tag: "blob-type" } }],
      rows: [rowA, rowB],
    });
    mutate.replace(rowA, { cells: [B([9])] });
    const snap = mutate.snapshot();
    // rowA replaced; rowB untouched.
    expect(snap.rows[0]).toEqual({ cells: [B([9])] });
    expect(snap.rows[1]).toEqual(rowB);
  });

  it("rowsEqual distinguishes decimals with different scale/value", async () => {
    const rowA: Row = {
      cells: [D({ precision: 5, scale: 2, value: "1.20" })],
    };
    const rowB: Row = {
      cells: [D({ precision: 5, scale: 2, value: "1.30" })],
    };
    const { mutate } = createMockDataset({
      columns: [{ name: "amount", type: { tag: "decimal-type" } }],
      rows: [rowA, rowB],
    });
    mutate.replace(rowB, {
      cells: [D({ precision: 5, scale: 2, value: "9.99" })],
    });
    const snap = mutate.snapshot();
    expect(snap.rows[0]).toEqual(rowA);
    expect(snap.rows[1]).toEqual({
      cells: [D({ precision: 5, scale: 2, value: "9.99" })],
    });
  });
});
