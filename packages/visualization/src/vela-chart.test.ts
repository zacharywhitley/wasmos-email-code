import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createVisualization } from "./runtime.js";
import type { VelaChartSelectionDetail } from "./vela-chart.js";
import { defineVelaChart, VelaChart } from "./vela-chart.js";
import type { Cell, Dataset, Row, Selection } from "./types.js";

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

/** Await the microtask queue so the chart's queueMicrotask-coalesced
 * render has flushed. Two ticks are enough — one for the mutation
 * that scheduled the render, one for the render itself. */
async function flush(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

describe("<vela-chart> reference component", () => {
  beforeEach(() => {
    defineVelaChart();
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("mounts as an HTMLElement with a runtime attached", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    document.body.appendChild(chart);
    await flush();

    expect(chart).toBeInstanceOf(VelaChart);
    const rt = chart.getRuntime();
    expect(rt).not.toBeNull();
  });

  it("renders an <svg part=root> in the light DOM", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    document.body.appendChild(chart);
    await flush();

    const svg = chart.querySelector<SVGSVGElement>("svg[part='root']");
    expect(svg).not.toBeNull();
    expect(svg!.getAttribute("data-testid")).toBe("vela-chart-svg");
  });

  it("setData → bar renderer produces one <rect> per row", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);

    chart.setData(dataset([row(S("a"), N(1)), row(S("b"), N(2)), row(S("c"), N(3))]));
    await flush();

    const bars = chart.querySelectorAll("rect[data-vela-mark='bar']");
    expect(bars).toHaveLength(3);
    const svg = chart.querySelector<SVGSVGElement>("svg[part='root']")!;
    expect(svg.getAttribute("data-vela-row-count")).toBe("3");
    expect(svg.getAttribute("data-vela-rendered-as")).toBe("bar");
  });

  it("applyDelta produces the DBSP enter/exit dance on marks", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);

    chart.setData(dataset([row(S("a"), N(1)), row(S("b"), N(2))]));
    await flush();
    expect(chart.querySelectorAll("rect[data-vela-mark='bar']")).toHaveLength(2);

    // Delta: remove 'a', add 'c'. D3's key-based join should exit
    // one bar and enter another.
    chart.applyDelta({
      positive: [row(S("c"), N(3))],
      negative: [row(S("a"), N(1))],
    });
    await flush();

    const bars = chart.querySelectorAll("rect[data-vela-mark='bar']");
    expect(bars).toHaveLength(2);
    const svg = chart.querySelector<SVGSVGElement>("svg[part='root']")!;
    expect(svg.getAttribute("data-vela-row-count")).toBe("2");
  });

  it("setSelection (external write) highlights matching marks", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);

    const rows = [row(S("a"), N(1)), row(S("b"), N(2)), row(S("c"), N(3))];
    chart.setData(dataset(rows));
    await flush();

    // External host writes a selection through the runtime.
    chart.setSelection({ rows: [rows[1]!] });
    await flush();

    const selected = chart.querySelectorAll(
      "rect[data-vela-mark='bar'][data-vela-selected='true']",
    );
    expect(selected).toHaveLength(1);
    const svg = chart.querySelector<SVGSVGElement>("svg[part='root']")!;
    expect(svg.getAttribute("data-vela-selection-count")).toBe("1");
  });

  it("click on a bar WRITES to selection + dispatches vela-chart-selection", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);

    const rows = [row(S("a"), N(1)), row(S("b"), N(2))];
    chart.setData(dataset(rows));
    await flush();

    const events: Selection[] = [];
    chart.addEventListener("vela-chart-selection", (e) => {
      const detail = (e as CustomEvent<VelaChartSelectionDetail>).detail;
      events.push(detail.selection);
    });

    const bars = chart.querySelectorAll<SVGRectElement>(
      "rect[data-vela-mark='bar']",
    );
    // Simulate a user click on the second bar.
    bars[1]!.dispatchEvent(new Event("click", { bubbles: true }));
    await flush();

    expect(events).toHaveLength(1);
    expect(events[0]!.rows).toEqual([rows[1]!]);
    // The runtime observed the write.
    expect(chart.getRuntime()!.getState().selection.rows).toEqual([rows[1]!]);
  });

  it("switching type re-renders as the new chart shape", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    chart.setData(dataset([row(S("a"), N(1)), row(S("b"), N(2))]));
    await flush();
    expect(chart.querySelectorAll("rect[data-vela-mark='bar']").length).toBe(2);

    chart.setAttribute("type", "scatter");
    // The dataset didn't change — we still need a render tick.
    await flush();

    const dots = chart.querySelectorAll(
      "circle[data-vela-mark='scatter-point']",
    );
    expect(dots.length).toBe(2);
    expect(chart.querySelectorAll("rect[data-vela-mark='bar']").length).toBe(0);
  });

  it("line chart produces a <path> plus per-point hit targets", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "line");
    document.body.appendChild(chart);

    chart.setData({
      columns: [
        { name: "x", type: { tag: "number-type" } },
        { name: "y", type: { tag: "number-type" } },
      ],
      rows: [row(N(0), N(1)), row(N(1), N(3)), row(N(2), N(2))],
    });
    await flush();

    expect(chart.querySelectorAll("path[data-vela-mark='line']").length).toBe(1);
    expect(
      chart.querySelectorAll("circle[data-vela-mark='line-point']").length,
    ).toBe(3);
  });

  it("resize updates the viewport dimensions", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    document.body.appendChild(chart);
    await flush();

    chart.resize({ width: 640, height: 320 });
    await flush();

    const svg = chart.querySelector<SVGSVGElement>("svg[part='root']")!;
    expect(svg.getAttribute("viewBox")).toBe("0 0 640 320");
    expect(chart.getRuntime()!.getState().dimensions).toEqual({
      width: 640,
      height: 320,
    });
  });

  it("shares a runtime across two charts — linked-view sync", async () => {
    const runtime = createVisualization();
    const a = document.createElement("vela-chart") as VelaChart;
    const b = document.createElement("vela-chart") as VelaChart;
    a.setAttribute("type", "bar");
    b.setAttribute("type", "scatter");
    document.body.appendChild(a);
    document.body.appendChild(b);
    a.attachRuntime(runtime);
    b.attachRuntime(runtime);

    const rows = [row(N(1), N(10)), row(N(2), N(20))];
    runtime.setData({
      columns: [
        { name: "x", type: { tag: "number-type" } },
        { name: "y", type: { tag: "number-type" } },
      ],
      rows,
    });
    await flush();

    // Selection through the runtime is observed by BOTH charts.
    runtime.setSelection({ rows: [rows[0]!] });
    await flush();

    const selA = a.querySelectorAll("[data-vela-selected='true']");
    const selB = b.querySelectorAll("[data-vela-selected='true']");
    expect(selA.length).toBe(1);
    expect(selB.length).toBe(1);
  });
});
