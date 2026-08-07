// <vela-chart> — D-018 Phase-1 reference renderer for the
// wasmos:viz/visualization interface.
//
// Contract:
//   attributes: type = "bar" | "line" | "scatter"
//   verbs:      setData / applyDelta / setSelection / resize
//               (the WIT four-verb ABI, delegated to an internal
//                VisualizationRuntime)
//   events:     "vela-chart-selection" — CustomEvent<Selection>
//               dispatched whenever the renderer WRITES to the
//               selection relation (D-018 property 3: selection is
//               bidirectional; user clicks flow OUT through here).
//
// Scope for Phase 1:
//
//   Static tabular datasets — the renderer expects at least two
//   columns and interprets them positionally:
//     bar:     column[0] = category (string / number), column[1] = value
//     line:    column[0] = x (number / temporal), column[1] = y (number)
//     scatter: column[0] = x (number), column[1] = y (number)
//
//   Missing / null cells are treated as zero for numeric encoding and
//   the empty string for categorical encoding. Real DBSP-fed
//   subscribers plug in a richer schema mapping through the Phase-3
//   visualization IR (D-018 §"Follows-from" Phase 3); this reference
//   component is deliberately minimal.
//
//   The Phase-2 `dataset` WIT interface (`query` + `subscribe`) is
//   NOT wired here. `applyDelta` is fully functional against a
//   host-supplied delta — the delta shape is Phase-1 — but nothing
//   drives it from a live SQL relation yet.
//
// D3 usage:
//
//   D3 v7 handles the visual encoding + interaction layer: scales,
//   axes, marks, brushes. Every DOM mutation goes through D3's
//   join/exit/enter machinery so the enter/update/exit mapping to
//   DBSP-shaped deltas per D-018 property 5 is real, not decorative.
//
//   No shadow DOM: the SVG root lives in the light DOM so external
//   CSS + D3 selection queries reach it uniformly. The chart
//   contract is a single <svg part="root"> — a Phase-2 concern is
//   whether to shadow-encapsulate this once the Styling IR grows
//   chart-palette roles (D-018 §"Consequences").

import * as d3 from "d3";
import type {
  Cell,
  Dataset,
  Delta,
  Dimensions,
  Row,
  Selection,
} from "./types.js";
import {
  createVisualization,
  rowsEqual,
  type VisualizationRuntime,
} from "./runtime.js";

/** Supported renderer shapes. Extend by adding a case in
 * `renderChart` — every renderer consumes the same runtime state. */
export type VelaChartType = "bar" | "line" | "scatter";

/** The CustomEvent detail dispatched on selection writes. Callers
 * that bind to `vela-chart-selection` receive the fresh selection +
 * a reference to the source runtime so a shared-runtime scenario
 * can distinguish which chart originated the write. */
export interface VelaChartSelectionDetail {
  selection: Selection;
  runtime: VisualizationRuntime;
}

const OBSERVED_ATTRS = ["type"] as const;

const DEFAULT_TYPE: VelaChartType = "bar";
const KNOWN_TYPES = new Set<VelaChartType>(["bar", "line", "scatter"]);

const MARGIN = { top: 16, right: 16, bottom: 32, left: 40 } as const;

export class VelaChart extends HTMLElement {
  static get observedAttributes(): readonly string[] {
    return OBSERVED_ATTRS;
  }

  /** The runtime this chart reads from + writes selection to. Public
   * setter so callers can pass a SHARED runtime (linked views). If
   * unset when the element connects, an internal runtime is
   * created — every chart works standalone. */
  #runtime: VisualizationRuntime | null = null;
  #unsubscribe: (() => void) | null = null;
  #svg: SVGSVGElement | null = null;
  #resizeObserver: ResizeObserver | null = null;
  #renderScheduled = false;
  /** Suppress the selection-echo when the runtime tick that landed
   * originated from this chart's own click handler. Otherwise the
   * event fires twice — once from the click, once from the
   * subscribe-driven re-render. */
  #suppressNextSelectionEvent = false;

  connectedCallback(): void {
    if (!this.#runtime) {
      this.attachRuntime(createVisualization());
    }
    this.#ensureSvg();
    this.#ensureResizeObserver();
    this.#scheduleRender();
  }

  disconnectedCallback(): void {
    this.#unsubscribe?.();
    this.#unsubscribe = null;
    this.#resizeObserver?.disconnect();
    this.#resizeObserver = null;
  }

  attributeChangedCallback(
    _name: string,
    _oldValue: string | null,
    _newValue: string | null,
  ): void {
    this.#scheduleRender();
  }

  /** Bind this chart to a shared runtime. Idempotent — attaching the
   * same runtime twice is a no-op. Attaching a different runtime
   * unsubscribes from the old one first. */
  attachRuntime(runtime: VisualizationRuntime): void {
    if (this.#runtime === runtime) return;
    this.#unsubscribe?.();
    this.#runtime = runtime;
    this.#unsubscribe = runtime.subscribe((event) => {
      // Selection echo: if THIS chart just wrote the selection, the
      // outward-dispatched event already fired from the click
      // handler. Suppress the echo so hosts don't see two events
      // for one user action.
      if (
        event.kind === "selection-changed" &&
        this.#suppressNextSelectionEvent
      ) {
        this.#suppressNextSelectionEvent = false;
        this.#scheduleRender();
        return;
      }
      if (event.kind === "selection-changed") {
        // Selection landed from ELSEWHERE (another chart, a host
        // API call). Re-render and dispatch so external hosts
        // hearing on this specific chart also see it.
        this.#dispatchSelection(event.state.selection);
      }
      this.#scheduleRender();
    });
    this.#scheduleRender();
  }

  /** Return the attached runtime — useful for tests + hosts that
   * want to observe/mutate state through the same runtime the chart
   * reads from. Returns `null` before `connectedCallback` runs. */
  getRuntime(): VisualizationRuntime | null {
    return this.#runtime;
  }

  // -------------------------------------------------------------------------
  // WIT verb passthroughs. Every method delegates to the runtime; the
  // subscribe callback drives the re-render. This is what makes the
  // chart's public JS surface line up with the WIT interface — a
  // Wasm renderer's exported functions have the same shape, so the
  // chart is interchangeable with a wasm implementation of
  // visualization-implementer at the JS boundary.
  // -------------------------------------------------------------------------

  setData(data: Dataset): void {
    this.#requireRuntime().setData(data);
  }

  applyDelta(delta: Delta): void {
    this.#requireRuntime().applyDelta(delta);
  }

  setSelection(selection: Selection): void {
    this.#requireRuntime().setSelection(selection);
  }

  resize(dimensions: Dimensions): void {
    this.#requireRuntime().resize(dimensions);
  }

  // -------------------------------------------------------------------------
  // Internals
  // -------------------------------------------------------------------------

  #requireRuntime(): VisualizationRuntime {
    if (!this.#runtime) {
      // Auto-attach a runtime so callers can synchronously call
      // methods after construction — matches HTMLElement's
      // constructor-before-connect lifecycle a Vite dev loop tends
      // to hit.
      this.attachRuntime(createVisualization());
    }
    return this.#runtime!;
  }

  #ensureSvg(): void {
    if (this.#svg) return;
    const svg = document.createElementNS(
      "http://www.w3.org/2000/svg",
      "svg",
    );
    svg.setAttribute("part", "root");
    svg.setAttribute("width", "100%");
    svg.setAttribute("height", "100%");
    svg.setAttribute("data-testid", "vela-chart-svg");
    this.appendChild(svg);
    this.#svg = svg;
  }

  #ensureResizeObserver(): void {
    if (this.#resizeObserver) return;
    if (typeof ResizeObserver === "undefined") return;
    this.#resizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const box = entry.contentRect;
        this.resize({ width: box.width, height: box.height });
      }
    });
    this.#resizeObserver.observe(this);
  }

  #currentType(): VelaChartType {
    const raw = this.getAttribute("type");
    if (raw && KNOWN_TYPES.has(raw as VelaChartType)) {
      return raw as VelaChartType;
    }
    return DEFAULT_TYPE;
  }

  #scheduleRender(): void {
    if (this.#renderScheduled) return;
    this.#renderScheduled = true;
    // Microtask coalesce — multiple mutations in the same task
    // produce one paint. Matches the "renderers MAY batch multiple
    // deltas within one animation frame" clause on the WIT interface.
    queueMicrotask(() => {
      this.#renderScheduled = false;
      this.#renderNow();
    });
  }

  #renderNow(): void {
    if (!this.#svg || !this.#runtime) return;
    const state = this.#runtime.getState();
    const width = Math.max(1, state.dimensions.width || this.clientWidth || 400);
    const height = Math.max(
      1,
      state.dimensions.height || this.clientHeight || 240,
    );
    this.#svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
    renderChart(this.#svg, this.#currentType(), state.dataset, state.selection, {
      width,
      height,
      onSelect: (selection) => this.#writeSelection(selection),
    });
  }

  #writeSelection(selection: Selection): void {
    if (!this.#runtime) return;
    this.#suppressNextSelectionEvent = true;
    this.#runtime.setSelection(selection);
    // Dispatch OUT — this is the "selection as first-class relation"
    // wire. The runtime already updated internally on setSelection;
    // this event lets a host listening on the chart directly see the
    // write without also subscribing to the runtime.
    this.#dispatchSelection(this.#runtime.getState().selection);
  }

  #dispatchSelection(selection: Selection): void {
    if (!this.#runtime) return;
    const detail: VelaChartSelectionDetail = {
      selection,
      runtime: this.#runtime,
    };
    this.dispatchEvent(
      new CustomEvent<VelaChartSelectionDetail>("vela-chart-selection", {
        detail,
        bubbles: true,
        composed: true,
      }),
    );
  }
}

// ---------------------------------------------------------------------------
// D3 rendering — pure functions that mutate an <svg> under a
// consistent enter/update/exit shape. Kept out of the class body so
// each chart type's render loop reads linearly.
// ---------------------------------------------------------------------------

interface RenderContext {
  width: number;
  height: number;
  onSelect: (selection: Selection) => void;
}

function renderChart(
  svg: SVGSVGElement,
  type: VelaChartType,
  dataset: Dataset,
  selection: Selection,
  ctx: RenderContext,
): void {
  const root = d3.select(svg);
  root.attr("data-vela-chart-type", type);
  root.attr("data-vela-row-count", String(dataset.rows.length));
  root.attr("data-vela-selection-count", String(selection.rows.length));

  // Clear axis groups on type change — dispatching keeps the enter
  // shape per chart type simple.
  const previousType = root.attr("data-vela-rendered-as");
  if (previousType !== type) {
    root.selectAll("*").remove();
    root.attr("data-vela-rendered-as", type);
  }

  if (dataset.rows.length === 0) {
    root.selectAll("*").remove();
    root.attr("data-vela-rendered-as", type);
    return;
  }

  switch (type) {
    case "bar":
      renderBars(root, dataset, selection, ctx);
      return;
    case "line":
      renderLine(root, dataset, selection, ctx);
      return;
    case "scatter":
      renderScatter(root, dataset, selection, ctx);
      return;
  }
}

interface XyRow {
  row: Row;
  x: string;
  xNumeric: number;
  y: number;
}

function extractXy(dataset: Dataset): XyRow[] {
  return dataset.rows.map((row, i) => {
    const xCell = row.cells[0];
    const yCell = row.cells[1];
    return {
      row,
      x: cellToString(xCell) ?? String(i),
      xNumeric: cellToNumber(xCell) ?? i,
      y: cellToNumber(yCell) ?? 0,
    };
  });
}

function cellToNumber(cell: Cell | undefined): number | null {
  if (!cell) return null;
  switch (cell.tag) {
    case "number-cell":
      return cell.val;
    case "boolean-cell":
      return cell.val ? 1 : 0;
    case "temporal-cell":
      return Number(cell.val);
    case "string-cell": {
      const n = Number(cell.val);
      return Number.isFinite(n) ? n : null;
    }
    case "null-cell":
      return null;
    // Phase-3 rich types — decimal round-trips to a Number for
    // charting (accepting the same precision loss the caller opted
    // out of by picking a Decimal column in the first place); list
    // and blob don't have a natural numeric projection.
    case "decimal-cell": {
      const n = Number(cell.val.value);
      return Number.isFinite(n) ? n : null;
    }
    case "list-cell":
    case "blob-cell":
      return null;
  }
}

function cellToString(cell: Cell | undefined): string | null {
  if (!cell) return null;
  switch (cell.tag) {
    case "string-cell":
      return cell.val;
    case "number-cell":
      return String(cell.val);
    case "boolean-cell":
      return cell.val ? "true" : "false";
    case "temporal-cell":
      return String(cell.val);
    case "null-cell":
      return null;
    // Phase-3 rich types render as summary strings — decimals as
    // their preserved fixed-point form; lists as a count; blobs as
    // a byte-length so the label carries something the user can
    // scan even without a proper renderer branch.
    case "decimal-cell":
      return cell.val.value;
    case "list-cell":
      return `[${cell.val.length} items]`;
    case "blob-cell":
      return `<${cell.val.length} bytes>`;
  }
}

function isRowSelected(row: Row, selection: Selection): boolean {
  return selection.rows.some((r) => rowsEqual(r, row));
}

function renderBars(
  root: d3.Selection<SVGSVGElement, unknown, null, undefined>,
  dataset: Dataset,
  selection: Selection,
  ctx: RenderContext,
): void {
  const points = extractXy(dataset);
  const innerWidth = Math.max(1, ctx.width - MARGIN.left - MARGIN.right);
  const innerHeight = Math.max(1, ctx.height - MARGIN.top - MARGIN.bottom);

  const xScale = d3
    .scaleBand<string>()
    .domain(points.map((p) => p.x))
    .range([0, innerWidth])
    .padding(0.15);
  const maxY = d3.max(points, (p) => p.y) ?? 0;
  const yScale = d3
    .scaleLinear()
    .domain([0, Math.max(1, maxY)])
    .nice()
    .range([innerHeight, 0]);

  const plot = ensurePlot(root, ctx);
  const barsG = ensureLayer(plot, "vela-chart-bars");
  const bars = barsG
    .selectAll<SVGRectElement, XyRow>("rect")
    .data(points, (d) => d.x);

  bars
    .enter()
    .append("rect")
    .attr("data-vela-mark", "bar")
    .attr("tabindex", 0)
    .on("click", function (this: SVGRectElement, _event, d) {
      const currentlySelected = isRowSelected(d.row, selection);
      const nextRows = currentlySelected
        ? selection.rows.filter((r) => !rowsEqual(r, d.row))
        : [...selection.rows, d.row];
      ctx.onSelect({ rows: nextRows });
    })
    .merge(bars)
    .attr("x", (d) => xScale(d.x) ?? 0)
    .attr("y", (d) => yScale(d.y))
    .attr("width", xScale.bandwidth())
    .attr("height", (d) => Math.max(0, innerHeight - yScale(d.y)))
    .attr("data-vela-selected", (d) =>
      isRowSelected(d.row, selection) ? "true" : "false",
    );
  bars.exit().remove();

  drawAxes(plot, xScale, yScale, innerHeight);
}

function renderLine(
  root: d3.Selection<SVGSVGElement, unknown, null, undefined>,
  dataset: Dataset,
  selection: Selection,
  ctx: RenderContext,
): void {
  const points = extractXy(dataset);
  const innerWidth = Math.max(1, ctx.width - MARGIN.left - MARGIN.right);
  const innerHeight = Math.max(1, ctx.height - MARGIN.top - MARGIN.bottom);

  const xExtent = d3.extent(points, (p) => p.xNumeric) as [number, number];
  const yExtent = d3.extent(points, (p) => p.y) as [number, number];
  const xScale = d3
    .scaleLinear()
    .domain([xExtent[0] ?? 0, xExtent[1] ?? 1])
    .nice()
    .range([0, innerWidth]);
  const yScale = d3
    .scaleLinear()
    .domain([yExtent[0] ?? 0, yExtent[1] ?? 1])
    .nice()
    .range([innerHeight, 0]);

  const plot = ensurePlot(root, ctx);

  const lineGen = d3
    .line<XyRow>()
    .x((d) => xScale(d.xNumeric))
    .y((d) => yScale(d.y));

  const pathG = ensureLayer(plot, "vela-chart-line");
  const paths = pathG.selectAll<SVGPathElement, XyRow[]>("path").data([points]);
  paths
    .enter()
    .append("path")
    .attr("data-vela-mark", "line")
    .attr("fill", "none")
    .attr("stroke", "currentColor")
    .attr("stroke-width", 1.5)
    .merge(paths)
    .attr("d", (d) => lineGen(d) ?? "");
  paths.exit().remove();

  // Point markers for click-to-select. Line charts still need
  // per-row hit targets so selection remains a first-class
  // interaction — D-018 property 3.
  const dotsG = ensureLayer(plot, "vela-chart-points");
  const dots = dotsG
    .selectAll<SVGCircleElement, XyRow>("circle")
    .data(points, (d) => `${d.xNumeric}:${d.y}`);
  dots
    .enter()
    .append("circle")
    .attr("data-vela-mark", "line-point")
    .attr("r", 4)
    .attr("tabindex", 0)
    .on("click", (_event, d) => {
      toggleRowInSelection(d.row, selection, ctx);
    })
    .merge(dots)
    .attr("cx", (d) => xScale(d.xNumeric))
    .attr("cy", (d) => yScale(d.y))
    .attr("data-vela-selected", (d) =>
      isRowSelected(d.row, selection) ? "true" : "false",
    );
  dots.exit().remove();

  drawAxes(plot, xScale, yScale, innerHeight);
}

function renderScatter(
  root: d3.Selection<SVGSVGElement, unknown, null, undefined>,
  dataset: Dataset,
  selection: Selection,
  ctx: RenderContext,
): void {
  const points = extractXy(dataset);
  const innerWidth = Math.max(1, ctx.width - MARGIN.left - MARGIN.right);
  const innerHeight = Math.max(1, ctx.height - MARGIN.top - MARGIN.bottom);

  const xExtent = d3.extent(points, (p) => p.xNumeric) as [number, number];
  const yExtent = d3.extent(points, (p) => p.y) as [number, number];
  const xScale = d3
    .scaleLinear()
    .domain([xExtent[0] ?? 0, xExtent[1] ?? 1])
    .nice()
    .range([0, innerWidth]);
  const yScale = d3
    .scaleLinear()
    .domain([yExtent[0] ?? 0, yExtent[1] ?? 1])
    .nice()
    .range([innerHeight, 0]);

  const plot = ensurePlot(root, ctx);
  const dotsG = ensureLayer(plot, "vela-chart-points");
  const dots = dotsG
    .selectAll<SVGCircleElement, XyRow>("circle")
    .data(points, (d) => `${d.xNumeric}:${d.y}`);
  dots
    .enter()
    .append("circle")
    .attr("data-vela-mark", "scatter-point")
    .attr("r", 5)
    .attr("tabindex", 0)
    .on("click", (_event, d) => {
      toggleRowInSelection(d.row, selection, ctx);
    })
    .merge(dots)
    .attr("cx", (d) => xScale(d.xNumeric))
    .attr("cy", (d) => yScale(d.y))
    .attr("data-vela-selected", (d) =>
      isRowSelected(d.row, selection) ? "true" : "false",
    );
  dots.exit().remove();

  drawAxes(plot, xScale, yScale, innerHeight);
}

function toggleRowInSelection(
  row: Row,
  selection: Selection,
  ctx: RenderContext,
): void {
  const currentlySelected = isRowSelected(row, selection);
  const nextRows = currentlySelected
    ? selection.rows.filter((r) => !rowsEqual(r, row))
    : [...selection.rows, row];
  ctx.onSelect({ rows: nextRows });
}

function ensurePlot(
  root: d3.Selection<SVGSVGElement, unknown, null, undefined>,
  _ctx: RenderContext,
): d3.Selection<SVGGElement, unknown, null, undefined> {
  let plot = root.select<SVGGElement>("g.vela-chart-plot");
  if (plot.empty()) {
    plot = root
      .append("g")
      .attr("class", "vela-chart-plot")
      .attr("transform", `translate(${MARGIN.left},${MARGIN.top})`);
  }
  return plot;
}

function ensureLayer(
  plot: d3.Selection<SVGGElement, unknown, null, undefined>,
  cls: string,
): d3.Selection<SVGGElement, unknown, null, undefined> {
  let layer = plot.select<SVGGElement>(`g.${cls}`);
  if (layer.empty()) {
    layer = plot.append("g").attr("class", cls);
  }
  return layer;
}

// The axis-scale type parameter varies across renderers (`scaleBand`
// for bar; `scaleLinear` for line/scatter). Rather than thread two
// generic domain parameters through the call site, take the scales
// as generic and let d3 pick the axis flavour.
function drawAxes<
  XDomain extends d3.AxisDomain,
  YDomain extends d3.AxisDomain,
>(
  plot: d3.Selection<SVGGElement, unknown, null, undefined>,
  xScale: d3.AxisScale<XDomain>,
  yScale: d3.AxisScale<YDomain>,
  innerHeight: number,
): void {
  let xAxis = plot.select<SVGGElement>("g.vela-chart-x-axis");
  if (xAxis.empty()) {
    xAxis = plot
      .append("g")
      .attr("class", "vela-chart-x-axis")
      .attr("transform", `translate(0,${innerHeight})`);
  } else {
    xAxis.attr("transform", `translate(0,${innerHeight})`);
  }
  xAxis.call(d3.axisBottom(xScale));

  let yAxis = plot.select<SVGGElement>("g.vela-chart-y-axis");
  if (yAxis.empty()) {
    yAxis = plot.append("g").attr("class", "vela-chart-y-axis");
  }
  yAxis.call(d3.axisLeft(yScale));
}

/** Register the element once. Safe to call repeatedly. */
export function defineVelaChart(): void {
  const registry = (globalThis as { customElements?: CustomElementRegistry })
    .customElements;
  if (!registry) return;
  if (!registry.get("vela-chart")) {
    registry.define("vela-chart", VelaChart);
  }
}
