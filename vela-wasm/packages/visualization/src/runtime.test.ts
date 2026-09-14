import { describe, expect, it } from "vitest";
import {
  applyDeltaToDataset,
  createVisualization,
  filterSelectionAgainstDataset,
  rowsEqual,
} from "./runtime.js";
import type {
  Cell,
  Dataset,
  Delta,
  Row,
  Selection,
} from "./types.js";

const S = (val: string): Cell => ({ tag: "string-cell", val });
const N = (val: number): Cell => ({ tag: "number-cell", val });

function row(...cells: Cell[]): Row {
  return { cells };
}

function dataset(rows: Row[]): Dataset {
  return {
    columns: [
      { name: "category", type: { tag: "string-type" } },
      { name: "value", type: { tag: "number-type" } },
    ],
    rows,
  };
}

describe("createVisualization / setData", () => {
  it("installs the dataset + fires data-changed", () => {
    const rt = createVisualization();
    const events: string[] = [];
    rt.subscribe((e) => events.push(e.kind));

    const d = dataset([row(S("a"), N(1)), row(S("b"), N(2))]);
    rt.setData(d);

    expect(rt.getState().dataset).toEqual(d);
    expect(events).toEqual(["data-changed"]);
  });

  it("swapping dataset drops selection rows not in the new dataset", () => {
    const rt = createVisualization();
    const d1 = dataset([row(S("a"), N(1)), row(S("b"), N(2))]);
    rt.setData(d1);
    rt.setSelection({ rows: [row(S("a"), N(1)), row(S("b"), N(2))] });
    expect(rt.getState().selection.rows).toHaveLength(2);

    // New dataset only carries row 'b'.
    const d2 = dataset([row(S("b"), N(2))]);
    rt.setData(d2);
    expect(rt.getState().selection.rows).toHaveLength(1);
    expect(rt.getState().selection.rows[0]).toEqual(row(S("b"), N(2)));
  });
});

describe("applyDelta", () => {
  it("adds positive rows + removes negative rows", () => {
    const rt = createVisualization();
    rt.setData(dataset([row(S("a"), N(1)), row(S("b"), N(2))]));

    const delta: Delta = {
      positive: [row(S("c"), N(3))],
      negative: [row(S("a"), N(1))],
    };
    rt.applyDelta(delta);

    const ds = rt.getState().dataset;
    expect(ds.rows).toEqual([row(S("b"), N(2)), row(S("c"), N(3))]);
  });

  it("handles a paired positive+negative as an update", () => {
    // DBSP-shaped update: negative on old value, positive on new.
    const rt = createVisualization();
    rt.setData(dataset([row(S("a"), N(1))]));

    rt.applyDelta({
      positive: [row(S("a"), N(99))],
      negative: [row(S("a"), N(1))],
    });

    expect(rt.getState().dataset.rows).toEqual([row(S("a"), N(99))]);
  });

  it("silently ignores negatives that don't match a current row", () => {
    const rt = createVisualization();
    rt.setData(dataset([row(S("a"), N(1))]));
    rt.applyDelta({
      positive: [],
      negative: [row(S("does-not-exist"), N(42))],
    });
    expect(rt.getState().dataset.rows).toEqual([row(S("a"), N(1))]);
  });

  it("fires a delta-applied event with the fresh state", () => {
    const rt = createVisualization();
    rt.setData(dataset([row(S("a"), N(1))]));

    const kinds: string[] = [];
    rt.subscribe((e) => kinds.push(e.kind));
    rt.applyDelta({ positive: [row(S("b"), N(2))], negative: [] });

    expect(kinds).toEqual(["delta-applied"]);
    expect(rt.getState().dataset.rows).toHaveLength(2);
  });

  it("prunes selection rows that vanish after a delta", () => {
    const rt = createVisualization();
    rt.setData(dataset([row(S("a"), N(1)), row(S("b"), N(2))]));
    rt.setSelection({ rows: [row(S("a"), N(1))] });

    rt.applyDelta({ positive: [], negative: [row(S("a"), N(1))] });

    expect(rt.getState().selection.rows).toEqual([]);
  });
});

describe("setSelection — selection as a first-class relation", () => {
  it("round-trips a caller-supplied selection", () => {
    const rt = createVisualization();
    rt.setData(dataset([row(S("a"), N(1)), row(S("b"), N(2))]));

    const selection: Selection = { rows: [row(S("b"), N(2))] };
    rt.setSelection(selection);
    expect(rt.getState().selection.rows).toEqual([row(S("b"), N(2))]);
  });

  it("propagates external selection writes to subscribers", () => {
    const rt = createVisualization();
    rt.setData(dataset([row(S("a"), N(1)), row(S("b"), N(2))]));

    const seen: Selection[] = [];
    rt.subscribe((e) => {
      if (e.kind === "selection-changed") seen.push(e.state.selection);
    });

    rt.setSelection({ rows: [row(S("a"), N(1))] });
    rt.setSelection({ rows: [] });

    expect(seen).toHaveLength(2);
    expect(seen[0]!.rows).toEqual([row(S("a"), N(1))]);
    expect(seen[1]!.rows).toEqual([]);
  });

  it("filters out selection rows not present in the dataset", () => {
    const rt = createVisualization();
    rt.setData(dataset([row(S("a"), N(1))]));

    rt.setSelection({
      rows: [row(S("a"), N(1)), row(S("does-not-exist"), N(42))],
    });

    expect(rt.getState().selection.rows).toEqual([row(S("a"), N(1))]);
  });
});

describe("resize", () => {
  it("updates dimensions + fires resized", () => {
    const rt = createVisualization();
    const kinds: string[] = [];
    rt.subscribe((e) => kinds.push(e.kind));

    rt.resize({ width: 400, height: 240 });
    expect(rt.getState().dimensions).toEqual({ width: 400, height: 240 });
    expect(kinds).toEqual(["resized"]);
  });

  it("no-ops when dimensions did not change", () => {
    const rt = createVisualization();
    rt.resize({ width: 100, height: 100 });

    const kinds: string[] = [];
    rt.subscribe((e) => kinds.push(e.kind));
    rt.resize({ width: 100, height: 100 });

    expect(kinds).toEqual([]);
  });
});

describe("subscribe", () => {
  it("returns an unsubscribe that stops future notifications", () => {
    const rt = createVisualization();
    let count = 0;
    const off = rt.subscribe(() => {
      count++;
    });

    rt.setData(dataset([row(S("a"), N(1))]));
    expect(count).toBe(1);

    off();
    rt.setData(dataset([row(S("b"), N(2))]));
    expect(count).toBe(1);
  });
});

describe("row equality helper", () => {
  it("distinguishes cell tags with the same underlying value", () => {
    expect(
      rowsEqual(row({ tag: "string-cell", val: "1" }), row(N(1))),
    ).toBe(false);
  });

  it("treats null-cells as equal", () => {
    expect(rowsEqual(row({ tag: "null-cell" }), row({ tag: "null-cell" }))).toBe(
      true,
    );
  });
});

describe("standalone helpers exported for reuse", () => {
  it("applyDeltaToDataset is pure", () => {
    const src = dataset([row(S("a"), N(1))]);
    const next = applyDeltaToDataset(src, {
      positive: [row(S("b"), N(2))],
      negative: [],
    });
    expect(src.rows).toHaveLength(1);
    expect(next.rows).toHaveLength(2);
  });

  it("filterSelectionAgainstDataset preserves reference equality when unchanged", () => {
    const ds = dataset([row(S("a"), N(1))]);
    const sel: Selection = { rows: [row(S("a"), N(1))] };
    const kept = filterSelectionAgainstDataset(sel, ds);
    expect(kept).toBe(sel);
  });
});
