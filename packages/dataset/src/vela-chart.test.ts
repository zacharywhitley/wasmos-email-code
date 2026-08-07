import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { defineVelaChart, type VelaChart } from "@wasmos/visualization/vela-chart";
import { createMockDataset } from "./mock.js";
import { subscribeToChart } from "./vela-chart.js";
import type { Cell, Column, Row } from "@wasmos/protocol/viz";

const S = (val: string): Cell => ({ tag: "string-cell", val });
const N = (val: number): Cell => ({ tag: "number-cell", val });
function row(...cells: Cell[]): Row {
  return { cells };
}

const COLUMNS: Column[] = [
  { name: "category", type: { tag: "string-type" } },
  { name: "value", type: { tag: "number-type" } },
];

async function flush(): Promise<void> {
  // The chart uses queueMicrotask-coalesced rendering; the wrapper's
  // pull loop uses setTimeout(0) ticks. Give both room to run.
  await new Promise((r) => setTimeout(r, 0));
  await new Promise((r) => setTimeout(r, 0));
  await Promise.resolve();
}

describe("subscribeToChart", () => {
  beforeEach(() => {
    defineVelaChart();
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("initial → chart.setData; delta → chart.applyDelta", async () => {
    const { dataset, mutate } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1)), row(S("b"), N(2))],
    });

    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    await flush();

    const sub = await subscribeToChart(
      dataset,
      { sql: "SELECT * FROM t", parameters: { tag: "positional", val: [] } },
      chart,
    );
    await flush();

    // Initial dataset landed in the runtime.
    expect(chart.getRuntime()!.getState().dataset.rows).toEqual([
      row(S("a"), N(1)),
      row(S("b"), N(2)),
    ]);

    // Push a mutation — the chart should pick it up via applyDelta.
    mutate.push(row(S("c"), N(3)));
    await flush();

    expect(chart.getRuntime()!.getState().dataset.rows).toEqual([
      row(S("a"), N(1)),
      row(S("b"), N(2)),
      row(S("c"), N(3)),
    ]);

    sub.close();
  });

  it("subscribeToChart pipes a named-parameter query through unchanged", async () => {
    const { dataset } = createMockDataset({
      columns: COLUMNS,
      rows: [row(S("a"), N(1)), row(S("b"), N(2))],
    });
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    await flush();

    const sub = await subscribeToChart(
      dataset,
      {
        sql: "SELECT * FROM t WHERE category = $target",
        parameters: {
          tag: "named",
          val: [{ name: "target", value: { tag: "string-value", val: "a" } }],
        },
      },
      chart,
    );
    await flush();

    expect(chart.getRuntime()!.getState().dataset.rows).toEqual([
      row(S("a"), N(1)),
    ]);
    sub.close();
  });

  it("subscribeToChart pipes rich-type initial payloads to the chart", async () => {
    const { dataset } = createMockDataset({
      columns: [
        { name: "amount", type: { tag: "decimal-type" } },
      ],
      rows: [
        {
          cells: [
            {
              tag: "decimal-cell",
              val: { precision: 5, scale: 2, value: "12.34" },
            },
          ],
        },
      ],
    });
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    await flush();

    const sub = await subscribeToChart(
      dataset,
      { sql: "SELECT * FROM t", parameters: { tag: "positional", val: [] } },
      chart,
    );
    await flush();

    const state = chart.getRuntime()!.getState().dataset;
    expect(state.rows).toHaveLength(1);
    expect(state.rows[0]!.cells[0]).toEqual({
      tag: "decimal-cell",
      val: { precision: 5, scale: 2, value: "12.34" },
    });
    sub.close();
  });

  it("closing the subscription stops future deltas from reaching the chart", async () => {
    const { dataset, mutate } = createMockDataset({
      columns: COLUMNS,
      rows: [],
    });
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    await flush();

    const sub = await subscribeToChart(
      dataset,
      { sql: "SELECT * FROM t", parameters: { tag: "positional", val: [] } },
      chart,
    );
    await flush();

    sub.close();

    // Post-close mutation must not reach the chart.
    mutate.push(row(S("a"), N(1)));
    await flush();

    expect(chart.getRuntime()!.getState().dataset.rows).toEqual([]);
  });
});
