import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createVisualization } from "./runtime.js";
import type {
  ChartPalette,
  ChartThemeLike,
  VelaChartSelectionDetail,
} from "./vela-chart.js";
import {
  defineVelaChart,
  paletteFromTheme,
  VelaChart,
} from "./vela-chart.js";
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

  // -----------------------------------------------------------------
  // Chart palette (Styling IR chart-palette roles) — landed 2026-08-08
  // per D-018 §Consequences. Roles resolved by the chart when a
  // theme / palette is bound; fallback to the hard-coded DEFAULT
  // palette when nothing is bound (so the "no theme" fallback path
  // per the design doc is preserved).
  // -----------------------------------------------------------------

  it("paletteFromTheme resolves chart-palette role tokens", () => {
    const theme: ChartThemeLike = {
      tokens: {
        "color.chart-categorical.1": "#111111",
        "color.chart-categorical.2": "#222222",
        "color.chart-categorical.3": "#333333",
        "color.chart-axis-line": "#aaaaaa",
        "color.chart-grid": "#eeeeee",
        "color.chart-sequential.start": "#ff0000",
        "color.chart-sequential.end": "#0000ff",
        "color.chart-diverging.warm": "#ff0000",
        "color.chart-diverging.neutral": "#ffffff",
        "color.chart-diverging.cool": "#0000ff",
      },
    };
    const palette = paletteFromTheme(theme);
    expect(palette.categorical).toEqual(["#111111", "#222222", "#333333"]);
    expect(palette.axisLine).toBe("#aaaaaa");
    expect(palette.grid).toBe("#eeeeee");
    expect(palette.sequential).toEqual(["#ff0000", "#0000ff"]);
    expect(palette.diverging).toEqual(["#ff0000", "#ffffff", "#0000ff"]);
  });

  it("bar renderer picks mark fills from chart.categorical when a theme is bound", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    await flush();

    chart.attachTheme({
      tokens: {
        "color.chart-categorical.1": "#66c2a5",
        "color.chart-categorical.2": "#fc8d62",
        "color.chart-categorical.3": "#8da0cb",
        "color.chart-axis-line": "#9ca3af",
        "color.chart-grid": "#e5e7eb",
      },
    });
    chart.setData(
      dataset([row(S("a"), N(1)), row(S("b"), N(2)), row(S("c"), N(3))]),
    );
    await flush();

    const bars = chart.querySelectorAll<SVGRectElement>(
      "rect[data-vela-mark='bar']",
    );
    expect(bars).toHaveLength(3);
    // i-th bar picks the i-th categorical hue.
    expect(bars[0]!.getAttribute("fill")).toBe("#66c2a5");
    expect(bars[1]!.getAttribute("fill")).toBe("#fc8d62");
    expect(bars[2]!.getAttribute("fill")).toBe("#8da0cb");
  });

  it("bar renderer cycles categorical hues when N > palette.length", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    await flush();

    // A 2-hue palette against 5 rows should cycle 0,1,0,1,0.
    const palette: ChartPalette = {
      categorical: ["#aaaaaa", "#bbbbbb"],
      axisLine: "#000000",
      grid: "#000000",
    };
    chart.attachPalette(palette);
    chart.setData(
      dataset([
        row(S("a"), N(1)),
        row(S("b"), N(2)),
        row(S("c"), N(3)),
        row(S("d"), N(4)),
        row(S("e"), N(5)),
      ]),
    );
    await flush();

    const bars = chart.querySelectorAll<SVGRectElement>(
      "rect[data-vela-mark='bar']",
    );
    const fills = Array.from(bars).map((b) => b.getAttribute("fill"));
    expect(fills).toEqual([
      "#aaaaaa",
      "#bbbbbb",
      "#aaaaaa",
      "#bbbbbb",
      "#aaaaaa",
    ]);
  });

  it("axis strokes resolve from chart.axis-line when a theme is bound", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    await flush();

    chart.attachTheme({
      tokens: {
        "color.chart-categorical.1": "#66c2a5",
        // High-contrast-style pure-black axis to differentiate from
        // the default fallback (which is `currentColor`).
        "color.chart-axis-line": "#000000",
        "color.chart-grid": "#000000",
      },
    });
    chart.setData(dataset([row(S("a"), N(1)), row(S("b"), N(2))]));
    await flush();

    const domains = chart.querySelectorAll<SVGPathElement>(
      "g.vela-chart-x-axis path.domain, g.vela-chart-y-axis path.domain",
    );
    expect(domains.length).toBeGreaterThan(0);
    for (const d of Array.from(domains)) {
      expect(d.getAttribute("stroke")).toBe("#000000");
    }
    const tickLines = chart.querySelectorAll<SVGLineElement>(
      "g.vela-chart-x-axis g.tick line, g.vela-chart-y-axis g.tick line",
    );
    // In happy-dom d3-axis renders tick lines under axis <g>s.
    expect(tickLines.length).toBeGreaterThan(0);
    for (const t of Array.from(tickLines)) {
      expect(t.getAttribute("stroke")).toBe("#000000");
    }
  });

  it("without a theme bound the fallback palette drives mark fills (D-011 fallback preserved)", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    await flush();

    // No attachTheme / attachPalette — the chart falls back to
    // DEFAULT_PALETTE (schemeCategory10 shape). The FIRST hue is
    // "#1f77b4" per D3's schemeCategory10; every existing behaviour
    // (bar count, viewBox, selection round-trip) still works.
    chart.setData(dataset([row(S("a"), N(1)), row(S("b"), N(2))]));
    await flush();

    const bars = chart.querySelectorAll<SVGRectElement>(
      "rect[data-vela-mark='bar']",
    );
    expect(bars).toHaveLength(2);
    // The fallback palette is deterministic, so the first two bars
    // land on schemeCategory10[0] + schemeCategory10[1].
    expect(bars[0]!.getAttribute("fill")).toBe("#1f77b4");
    expect(bars[1]!.getAttribute("fill")).toBe("#ff7f0e");
    // Fallback confirmed via the public getter, too.
    expect(chart.getPalette()).toBeNull();
  });

  it("attachTheme(null) reverts to the fallback palette", async () => {
    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("type", "bar");
    document.body.appendChild(chart);
    await flush();

    chart.attachTheme({
      tokens: { "color.chart-categorical.1": "#ff0000" },
    });
    chart.setData(dataset([row(S("a"), N(1))]));
    await flush();
    let bar = chart.querySelector<SVGRectElement>("rect[data-vela-mark='bar']")!;
    expect(bar.getAttribute("fill")).toBe("#ff0000");

    chart.attachTheme(null);
    await flush();
    bar = chart.querySelector<SVGRectElement>("rect[data-vela-mark='bar']")!;
    // Fallback DEFAULT_PALETTE[0] = "#1f77b4".
    expect(bar.getAttribute("fill")).toBe("#1f77b4");
    expect(chart.getPalette()).toBeNull();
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

  describe("setVisualization — D-018 Phase-3 IR binding", () => {
    it("reflects the compiled mark type onto the type attribute", async () => {
      const chart = new VelaChart();
      document.body.appendChild(chart);
      chart.setVisualization({
        marks: [
          {
            type: "line",
            encodings: [
              { channel: "x", value: { kind: "column", column: "x" } },
              { channel: "y", value: { kind: "column", column: "y" } },
            ],
          },
        ],
      });
      expect(chart.getAttribute("type")).toBe("line");
    });

    it("getVisualization returns the bound shape", () => {
      const chart = new VelaChart();
      document.body.appendChild(chart);
      const compiled = {
        marks: [{ type: "bar" as const, encodings: [] }],
      };
      chart.setVisualization(compiled);
      expect(chart.getVisualization()).toBe(compiled);
    });

    it("setVisualization(null) reverts the binding", () => {
      const chart = new VelaChart();
      document.body.appendChild(chart);
      chart.setVisualization({
        marks: [{ type: "scatter", encodings: [] }],
      });
      chart.setVisualization(null);
      expect(chart.getVisualization()).toBeNull();
    });

    it("renders correctly against a compiled IR + setData combo", async () => {
      const chart = new VelaChart();
      document.body.appendChild(chart);
      chart.setVisualization({
        marks: [
          {
            type: "bar",
            encodings: [
              { channel: "x", value: { kind: "column", column: "category" } },
              { channel: "y", value: { kind: "column", column: "value" } },
            ],
          },
        ],
      });
      chart.setData(dataset([row(S("A"), N(1)), row(S("B"), N(2))]));
      await flush();
      const marks = chart.querySelectorAll("[data-vela-mark='bar']");
      expect(marks.length).toBe(2);
    });

    it("ignores unknown mark types on the type attribute reflection", () => {
      const chart = new VelaChart();
      document.body.appendChild(chart);
      // Compiled IR from a hypothetical future mark type — the
      // chart doesn't crash, it just skips the reflect.
      chart.setAttribute("type", "bar");
      chart.setVisualization({
        marks: [{ type: "future-shape", encodings: [] }],
      });
      // Type attribute unchanged.
      expect(chart.getAttribute("type")).toBe("bar");
      // But the binding IS stored.
      expect(chart.getVisualization()!.marks[0].type).toBe("future-shape");
    });
  });
});
