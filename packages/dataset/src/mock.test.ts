import { describe, expect, it } from "vitest";
import { createMockDataset } from "./mock.js";
import { subscribeWithCallbacks } from "./runtime.js";
import type { Cell, Column, Delta, Row, Dataset as VizDataset } from "@wasmos/protocol/viz";
import type { SubscriptionUpdate } from "./types.js";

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
      parameters: [],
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
      parameters: [{ tag: "string-value", val: "b" }],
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
      parameters: [],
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
      parameters: [],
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
      parameters: [],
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
      parameters: [],
    });
    const b = await dataset.subscribe({
      sql: "SELECT * FROM t",
      parameters: [],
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
      parameters: [],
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
