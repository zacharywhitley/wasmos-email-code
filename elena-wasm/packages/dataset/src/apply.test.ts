// Phase-3 write-side landing (2026-08-08) — the JS-side round-trip of
// `Dataset.apply` against the mock provider. Covers the four verbs
// (`insert` / `upsert` / `update` / `deleteRows`) both as raw
// `apply(spec)` calls and via the ergonomic wrappers, and the delta
// fan-out invariant that a mutation fires a subscription delta
// indistinguishable from a poll-observed change.

import { describe, expect, it } from "vitest";
import { createMockDataset } from "./mock.js";
import {
  deleteRows,
  insert,
  subscribeWithCallbacks,
  update,
  upsert,
} from "./runtime.js";
import { toError } from "./runtime.js";
import type {
  ApplyResult,
  ColumnValue,
  DatasetError,
  QuerySpec,
} from "./types.js";
import type {
  Cell,
  Column,
  Delta,
  Row,
  Dataset as VizDataset,
} from "@wasmos/protocol/viz";

const S = (val: string): Cell => ({ tag: "string-cell", val });
const N = (val: number): Cell => ({ tag: "number-cell", val });
function row(...cells: Cell[]): Row {
  return { cells };
}

const COLUMNS: Column[] = [
  { name: "id", type: { tag: "number-type" } },
  { name: "label", type: { tag: "string-type" } },
];

function makeDb(rows: Row[] = []) {
  return createMockDataset({
    columns: COLUMNS,
    rows,
    tableName: "items",
  });
}

// -----------------------------------------------------------------
// Raw dataset.apply — insert
// -----------------------------------------------------------------

describe("dataset.apply — insert", () => {
  it("appends rows + returns positive delta + affected count", async () => {
    const { dataset, mutate } = makeDb([row(N(1), S("alpha"))]);
    const result: ApplyResult = await dataset.apply({
      table: "items",
      op: { tag: "insert", val: { rows: [row(N(2), S("bravo"))] } },
    });
    expect(result.affectedRows).toBe(1n);
    expect(result.delta.positive).toEqual([row(N(2), S("bravo"))]);
    expect(result.delta.negative).toEqual([]);
    expect(mutate.snapshot().rows).toEqual([
      row(N(1), S("alpha")),
      row(N(2), S("bravo")),
    ]);
  });

  it("insert helper wraps apply with the same result", async () => {
    const { dataset } = makeDb();
    const result = await insert(dataset, "items", [row(N(1), S("alpha"))]);
    expect(result.affectedRows).toBe(1n);
    expect(result.delta.positive).toEqual([row(N(1), S("alpha"))]);
  });

  it("mismatched table throws unknown-table", async () => {
    const { dataset } = makeDb();
    await expect(
      dataset.apply({
        table: "wrong",
        op: { tag: "insert", val: { rows: [row(N(1), S("x"))] } },
      }),
    ).rejects.toMatchObject({ name: "DatasetUnknownTableError" });
  });
});

// -----------------------------------------------------------------
// Raw dataset.apply — upsert
// -----------------------------------------------------------------

describe("dataset.apply — upsert", () => {
  it("inserts a fresh row when no key match exists", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha"))]);
    const result = await upsert(
      dataset,
      "items",
      [row(N(2), S("bravo"))],
      ["id"],
    );
    expect(result.affectedRows).toBe(1n);
    expect(result.delta.positive).toEqual([row(N(2), S("bravo"))]);
    expect(result.delta.negative).toEqual([]);
  });

  it("overwrites an existing row when key matches — paired delta", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha")), row(N(2), S("bravo"))]);
    const result = await upsert(
      dataset,
      "items",
      [row(N(1), S("alpha-2"))],
      ["id"],
    );
    expect(result.affectedRows).toBe(1n);
    expect(result.delta.positive).toEqual([row(N(1), S("alpha-2"))]);
    expect(result.delta.negative).toEqual([row(N(1), S("alpha"))]);
  });

  it("is idempotent — same upsert twice converges", async () => {
    const { dataset, mutate } = makeDb();
    const spec = {
      table: "items",
      op: {
        tag: "upsert" as const,
        val: { rows: [row(N(7), S("gamma"))], keyColumns: ["id"] },
      },
    };
    await dataset.apply(spec);
    const second = await dataset.apply(spec);
    // Second call is a no-op (identical row already present).
    expect(second.delta.positive).toEqual([]);
    expect(second.delta.negative).toEqual([]);
    expect(mutate.snapshot().rows).toEqual([row(N(7), S("gamma"))]);
  });

  it("rejects an unknown key column with execution-error", async () => {
    const { dataset } = makeDb();
    await expect(
      upsert(dataset, "items", [row(N(1), S("x"))], ["ghost"]),
    ).rejects.toMatchObject({ name: "DatasetExecutionError" });
  });
});

// -----------------------------------------------------------------
// Raw dataset.apply — update
// -----------------------------------------------------------------

describe("dataset.apply — update", () => {
  it("updates matching rows and returns paired delta", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha")), row(N(2), S("bravo"))]);
    const set: ColumnValue[] = [
      { name: "label", value: { tag: "string-value", val: "renamed" } },
    ];
    const where: QuerySpec = {
      sql: "id = ?",
      parameters: { tag: "positional", val: [{ tag: "number-value", val: 1 }] },
    };
    const result = await update(dataset, "items", set, where);
    expect(result.affectedRows).toBe(1n);
    expect(result.delta.positive).toEqual([row(N(1), S("renamed"))]);
    expect(result.delta.negative).toEqual([row(N(1), S("alpha"))]);
  });

  it("empty SET is an execution-error", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha"))]);
    await expect(
      update(dataset, "items", [], {
        sql: "",
        parameters: { tag: "positional", val: [] },
      }),
    ).rejects.toMatchObject({ name: "DatasetExecutionError" });
  });

  it("empty WHERE updates every row", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha")), row(N(2), S("bravo"))]);
    const set: ColumnValue[] = [
      { name: "label", value: { tag: "string-value", val: "same" } },
    ];
    const result = await update(dataset, "items", set, {
      sql: "",
      parameters: { tag: "positional", val: [] },
    });
    expect(result.affectedRows).toBe(2n);
    expect(result.delta.positive).toHaveLength(2);
    expect(result.delta.negative).toHaveLength(2);
  });
});

// -----------------------------------------------------------------
// Raw dataset.apply — delete
// -----------------------------------------------------------------

describe("dataset.apply — deleteRows", () => {
  it("removes matching rows and returns negative delta", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha")), row(N(2), S("bravo"))]);
    const result = await deleteRows(dataset, "items", {
      sql: "id = ?",
      parameters: { tag: "positional", val: [{ tag: "number-value", val: 1 }] },
    });
    expect(result.affectedRows).toBe(1n);
    expect(result.delta.positive).toEqual([]);
    expect(result.delta.negative).toEqual([row(N(1), S("alpha"))]);
  });

  it("no-match delete is not an error — empty delta", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha"))]);
    const result = await deleteRows(dataset, "items", {
      sql: "id = ?",
      parameters: {
        tag: "positional",
        val: [{ tag: "number-value", val: 999 }],
      },
    });
    expect(result.affectedRows).toBe(0n);
    expect(result.delta.positive).toEqual([]);
    expect(result.delta.negative).toEqual([]);
  });

  it("empty WHERE deletes every row", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha")), row(N(2), S("bravo"))]);
    const result = await deleteRows(dataset, "items", {
      sql: "",
      parameters: { tag: "positional", val: [] },
    });
    expect(result.affectedRows).toBe(2n);
    expect(result.delta.negative).toHaveLength(2);
  });
});

// -----------------------------------------------------------------
// Delta fan-out — apply fires a subscription delta identical to
// what a poll-observed change would deliver.
// -----------------------------------------------------------------

describe("dataset.apply — delta fan-out through subscribe", () => {
  it("insert fans a delta to an open subscription", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha"))]);
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM items",
      parameters: { tag: "positional", val: [] },
    });
    const initial = await sub.next();
    expect(initial!.tag).toBe("initial");

    await insert(dataset, "items", [row(N(2), S("bravo"))]);
    const upd = await sub.next();
    expect(upd!.tag).toBe("delta-update");
    const d = upd!.val as Delta;
    expect(d.positive).toEqual([row(N(2), S("bravo"))]);
    expect(d.negative).toEqual([]);
    sub.close();
  });

  it("update fans a paired delta", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha"))]);
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM items",
      parameters: { tag: "positional", val: [] },
    });
    await sub.next(); // discard initial

    await update(
      dataset,
      "items",
      [{ name: "label", value: { tag: "string-value", val: "updated" } }],
      {
        sql: "id = ?",
        parameters: {
          tag: "positional",
          val: [{ tag: "number-value", val: 1 }],
        },
      },
    );
    const upd = await sub.next();
    expect(upd!.tag).toBe("delta-update");
    const d = upd!.val as Delta;
    expect(d.positive).toEqual([row(N(1), S("updated"))]);
    expect(d.negative).toEqual([row(N(1), S("alpha"))]);
    sub.close();
  });

  it("deleteRows fans a negative delta", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha")), row(N(2), S("bravo"))]);
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM items",
      parameters: { tag: "positional", val: [] },
    });
    await sub.next();

    await deleteRows(dataset, "items", {
      sql: "id = ?",
      parameters: { tag: "positional", val: [{ tag: "number-value", val: 1 }] },
    });
    const upd = await sub.next();
    expect(upd!.tag).toBe("delta-update");
    const d = upd!.val as Delta;
    expect(d.negative).toEqual([row(N(1), S("alpha"))]);
    sub.close();
  });

  it("apply fans to multiple subscriptions", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha"))]);
    const a = await dataset.subscribe({
      sql: "SELECT * FROM items",
      parameters: { tag: "positional", val: [] },
    });
    const b = await dataset.subscribe({
      sql: "SELECT * FROM items",
      parameters: { tag: "positional", val: [] },
    });
    await a.next();
    await b.next();

    await insert(dataset, "items", [row(N(2), S("bravo"))]);
    const [ua, ub] = await Promise.all([a.next(), b.next()]);
    expect(ua!.tag).toBe("delta-update");
    expect(ub!.tag).toBe("delta-update");
    a.close();
    b.close();
  });

  it("subscribeWithCallbacks receives apply-fanned deltas", async () => {
    const { dataset } = makeDb([row(N(1), S("alpha"))]);
    const sub = await dataset.subscribe({
      sql: "SELECT * FROM items",
      parameters: { tag: "positional", val: [] },
    });
    const initialData: VizDataset[] = [];
    const deltas: Delta[] = [];
    const wrapper = subscribeWithCallbacks(sub, {
      onInitial: (d) => initialData.push(d),
      onDelta: (d) => deltas.push(d),
    });
    await new Promise((r) => setTimeout(r, 0));

    await insert(dataset, "items", [row(N(2), S("bravo"))]);
    // Two ticks: one to drain the apply-fired update, one for the
    // wrapper's next loop iteration.
    await new Promise((r) => setTimeout(r, 0));
    await new Promise((r) => setTimeout(r, 0));

    expect(initialData).toHaveLength(1);
    expect(deltas).toHaveLength(1);
    expect(deltas[0]!.positive).toEqual([row(N(2), S("bravo"))]);
    wrapper.close();
  });
});

// -----------------------------------------------------------------
// toError — new Phase-3 variant lifts
// -----------------------------------------------------------------

describe("toError — Phase-3 write-side variants", () => {
  it("lifts write-conflict / write-forbidden / unknown-table to named Errors", () => {
    const conflict: DatasetError = { tag: "write-conflict", val: "dup id=1" };
    const forbidden: DatasetError = { tag: "write-forbidden", val: "denied" };
    const unknown: DatasetError = { tag: "unknown-table", val: "no_such" };
    expect(toError(conflict).name).toBe("DatasetWriteConflictError");
    expect(toError(forbidden).name).toBe("DatasetWriteForbiddenError");
    expect(toError(unknown).name).toBe("DatasetUnknownTableError");
    expect(toError(conflict).message).toBe("dup id=1");
  });
});
