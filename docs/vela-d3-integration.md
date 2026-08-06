# Vela + D3 Integration — Architectural Outline

**Status:** outline, 2026-08-06
**Frames:** [decisions.md#d-018](./decisions.md#d-018)
**Companion to:** [vela-framework.md](./vela-framework.md), [vela-strategy.md](./vela-strategy.md), [vela-styling-ir.md](./vela-styling-ir.md), [vela-progressive-reactivity.md](./vela-progressive-reactivity.md)

## Central position

**WasmOS owns data, computation, persistence, synchronization, and capabilities. D3 owns visual encoding and interaction.**

D3 is unusually compatible with the WasmOS model because D3 is not really a charting library — it is a programmable projection from data and state into browser-visible structure. WasmOS can own everything beneath that projection. That produces something substantially different from embedding D3 inside another JavaScript application framework: **D3 becomes a view layer for a live, distributed, relational operating environment.**

## Ten architectural ideas

### 1. Visualizations as live views over WasmOS services

Instead of loading a JSON blob into D3, the visualization binds to a WIT-defined data source:

```wit
interface dataset {
    query: func(sql: string) -> result<table, query-error>;
    subscribe: func(query: string) -> stream<table-delta>;
}
```

D3 renders the initial result and consumes incremental changes. The source might be DuckDB or SQLite, a DBSP incremental computation, a Zenoh topic, a CRDT, a local file, a remote WasmOS instance, or a running process's metrics. From D3's perspective, these all look like tables, streams, graphs, or spatial datasets. A visualization becomes **a live system view, not a page containing a chart.**

### 2. SQL-backed visualizations

D3 examples often contain considerable JavaScript whose real purpose is grouping, filtering, joining, aggregating, binning, or sorting data. Those operations belong in a relational engine.

```sql
SELECT
    date_trunc('hour', timestamp) AS bucket,
    service,
    avg(latency_ms) AS latency
FROM request_log
WHERE timestamp >= now() - INTERVAL '24 hours'
GROUP BY bucket, service
ORDER BY bucket
```

D3 only maps: `bucket → x`, `latency → y`, `service → series`. Interactions modify query parameters rather than transforming arrays in JavaScript. Brushing a time range becomes a query predicate. Selecting nodes becomes a relational semi-join. Zooming changes spatial or temporal resolution. Simpler AND more powerful than the usual D3 architecture.

### 3. Incremental visualization through DBSP

DBSP maintains the underlying query incrementally and emits only weighted changes:

```
+ node A
- edge B→C
+ 3 requests in bucket 14:00
- 1 request in bucket 13:00
```

Those deltas map naturally onto D3's enter/update/exit model — deep correspondence, not accident:

| D3 | Incremental dataflow |
|---|---|
| enter | positive tuple delta |
| update | value replacement or paired deltas |
| exit | negative tuple delta |
| key function | relational identity/key |
| transition | visual interpolation between states |

The correspondence gets formalized rather than treated as implementation happenstance.

### 4. D3 as the WasmOS observability shell

WasmOS contains exactly the structures D3 is good at exposing:

- component graphs
- WIT dependency graphs
- actor topologies
- Zenoh routing
- state replication
- Continuity migration
- Raft membership
- capability delegation
- filesystem topology
- process trees
- cost and placement decisions
- Metabolix optimization surfaces

A running WasmOS instance provides a standard introspection interface; D3-based tools visualize it directly. A force-directed graph could show components as nodes, WIT imports/exports as edges, node size as memory usage, edge thickness as traffic, color/state as capability status, motion as migration or placement changes. Not a periodically regenerated monitoring dashboard — **an interactive projection of the live operating system model.**

### 5. Visualizations as bidirectional controls

D3 is usually presented as output, but its interactions become typed WasmOS commands. Dragging a process from one host to another invokes:

```
placement.move(instance-id, destination)
```

Selecting a region of a graph creates a capability-scoped query. Adjusting an optimization slider updates Metabolix constraints. Rearranging nodes updates persisted layout state shared across users. The visualization becomes **a graphical systems console.**

The [D-015](./decisions.md#d-015)/[D-016](./decisions.md#d-016) capability model matters here: the same visualization renders controls according to what the current user is authorized to invoke, rather than relying on UI-level permission checks. Idea #4's observability graph can only expose `placement.move` if the current principal has `placement.move:instance-id` in their authority context.

### 6. Portable visualization components

A small visualization ABI, not everything bound to D3:

```wit
interface visualization {
    set-data: func(data: table);
    apply-delta: func(delta: table-delta);
    set-selection: func(selection: selection);
    resize: func(width: u32, height: u32);
}
```

A visualization package contains: a WIT contract, a declarative data schema, a D3 renderer, optional transformations, interaction commands, persisted state, required capabilities. Then it runs in Vela / inside React, Vue, or Svelte / in WasmMachine / in a VS Code panel / in a native WebView / remotely against another WasmOS instance. **D3 becomes one renderer for a portable visualization component, not the application architecture.**

### 7. Moving computation out of JavaScript

Force simulations, geographic projections, large graph layouts, spatial indexing, clustering, contour generation, computational geometry — expensive workloads run in Wasm components (probably Rust); D3 handles DOM/SVG/Canvas presentation.

```
graph data
   ↓
Rust force-layout component
   ↓ position deltas
D3 renderer
   ↓ pointer interaction
constraint updates
   ↓
Rust force-layout component
```

The compute component can run locally, in a worker, in another WasmOS instance, or migrate according to resource pressure. The renderer doesn't need to know where it runs.

### 8. Offline-first analytical documents

A visualization is packaged with its data subset, a DuckDB database, query logic, visualization code, annotations, and interaction state. **A durable, executable analytical document** — not a dashboard. Works offline; synchronizes later; preserves the exact data + computation behind the visual result.

Direct intersection with Fieldbook: a notebook cell yields a D3 visualization backed by a live SQL relation, and the visualization itself becomes an input to subsequent cells through selections.

### 9. Selection as a first-class relation

**The strongest conceptual idea.**

In most visualization systems, selection state is an ad hoc JavaScript object. Model selection as a relation instead:

```
selected_customer_ids(customer_id)
selected_time_range(start, end)
selected_region(x_min, x_max, y_min, y_max)
```

Linked views become ordinary relational queries. Selecting a bar in one chart updates a relation. Every dependent query recomputes incrementally (via DBSP per idea #3). A map, table, histogram, and graph remain synchronized without a custom event bus or application state framework.

**Reactivity expressed through data semantics rather than UI machinery.**

### 10. A visualization IR

The [Styling IR](./vela-styling-ir.md) idea extends into a broader visualization IR:

```
source:
  query: request_latency_by_service

marks:
  - type: line
    x: bucket
    y: latency
    series: service

interactions:
  - type: brush-x
    writes: selected_time_range

style:
  palette-role: categorical
  density: compact
```

Does not try to replace D3's full expressive power. Covers common cases while allowing an escape hatch into direct D3 code. Provides: consistent styling (via D-011's role catalog — `palette-role: categorical` maps onto Vela's categorical color scale), accessibility defaults, responsive behavior, serialization, alternate renderers, server-side / static rendering, automatic legends and scales, capability declarations, query lineage.

Fits Vela's philosophy: simple things stay simple, D3 remains available when the visualization genuinely requires custom work.

## Positioning against the rest of the Vela stack

The D3 integration sits at multiple tiers of the [D-014 progressive-reactivity ladder](./vela-progressive-reactivity.md):

- **Ordinary D3** — a page loads `d3.js`, writes a bar chart from a JSON blob. No Vela involvement. This tier stays supported.
- **`vela.derive` on a D3 chart's data source** — one relation drives one chart; incremental updates go through `vela.effect`. The D3 code is unchanged; the DATA feed became reactive.
- **Portable visualization component (idea #6)** — a WIT-declared `visualization` interface implemented by a D3 renderer, packaged as its own component. Consumable from any host.
- **Selection as relation (idea #9) + linked views** — multiple visualizations share a selection namespace; DBSP recomputes dependents. Approaching the full "D3 as system view" tier.
- **Visualization IR (idea #10)** — declarative source/marks/interactions/style; D3 becomes one backend among several (canvas, SVG, WebGL, static PNG, terminal box-drawing per [D-011](./decisions.md#d-011)'s multi-backend model).
- **D3 as WasmOS observability shell (idea #4)** — the full "live projection of the operating system model." Uses every previous tier.

Consumers adopt whatever tier fits; higher tiers don't deprecate lower ones.

## Ties to existing decisions

- **[D-002](./decisions.md#d-002) (Vela component shape)** — the portable visualization component (idea #6) IS a Vela component: UI side is the D3 renderer + WIT surface, capsule side is the data source + query engine, WIT wire between them is the `visualization` interface. Split-directory shape applies unchanged.
- **[D-004](./decisions.md#d-004) (`Projection<T>`)** — a data-source subscription is a `Projection<Table>`; the DBSP delta stream flows through the same primitive. No new reactive machinery needed at this layer.
- **[D-008](./decisions.md#d-008) (SSR + hydrate)** — visualizations SSR their initial render + `data-wnid` markers; the browser hydrates the D3 renderer without a JS-side data re-fetch. Server-side D3 (via jsdom or a headless canvas) covers the "no JS on first paint" case.
- **[D-010](./decisions.md#d-010) (cross-world compose)** — data source + visualization renderer are two worlds in one component. `wasmos:dataset/query` + `wasmos:visualization/render` co-exported per the bridge-world pattern.
- **[D-011](./decisions.md#d-011) (Styling IR)** — the visualization IR (idea #10) is a *sibling*, not a supersession. Same role catalog (categorical / sequential / diverging color scales are new roles that fit the catalog). Same three backend targets (CSS, native, terminal). Adding "visualization" as a fourth component-category in `docs/styling-ir/roles.md` is a D-011 process (add-a-role PR) — chart-palette-primary, chart-palette-categorical, chart-axis-line, chart-grid, etc.
- **[D-013](./decisions.md#d-013) (mount-time capability check)** — the visualization's data source query is capability-scoped. `require dataset.query("request_log")` at mount time; the SSR renderer refuses to render if the current principal lacks the grant.
- **[D-014](./decisions.md#d-014) (progressive reactivity)** — the tier ladder above. A D3 chart in a static HTML page uses zero Vela reactivity; a linked-view dashboard uses the full stack.
- **[D-015](./decisions.md#d-015) + [D-016](./decisions.md#d-016) (auth + FortuneCookie)** — idea #5's bidirectional controls only expose commands the current principal has authority to invoke. Attenuated grants for cross-component invocations (drag a process → `placement.move:instance-id` grant) flow through the standard authority machinery.

## The Fieldbook connection

Idea #8 (offline-first analytical documents) directly intersects with Fieldbook. The right model is probably:

- A Fieldbook notebook cell CAN produce a D3 visualization as its output.
- That visualization is a Vela component per idea #6 (WIT interface, capability declarations, D3 renderer).
- The visualization's selection state (idea #9) is a relation that subsequent cells can query.
- The whole notebook — cells + data + query logic + visualization state — is packaged as an executable analytical document per idea #8.

Fieldbook + Vela + D3 compose into "notebooks that remain live and interactive after the author is done." Not a screenshot of a chart; the chart is the interface.

## Delivery is a separate concern

This document is architecture, not a shipping schedule. The concrete deliverables — a Rust force-layout Wasm component, a DuckDB-backed `dataset` interface, a `<vela-chart>` primitive with the visualization IR, a Selection-as-relation runtime, a WasmOS observability example — land as their own PRs sequenced by which existing decision they build on. Phase-1 candidate: the `visualization` WIT interface + a single reference `<vela-chart>` component that consumes a static table + a `selection` relation, proving the pattern end-to-end without needing DBSP or observability infrastructure.

Ordered candidate roadmap:

1. **`visualization` WIT interface** — small; unblocks any downstream renderer.
2. **`<vela-chart>` reference component** — bar / line / scatter using an in-process D3 renderer against a static table.
3. **`selection` relation primitive** — the strongest idea per the paste; probably its own Vela component crate + a `@vela/selection` JS runtime.
4. **`dataset` WIT interface + DuckDB reference implementation** — moves query execution out of JavaScript.
5. **DBSP delta subscription** — feeds enter/update/exit visualizations without re-rendering.
6. **Visualization IR** — declarative source/marks/interactions/style.
7. **Force-layout Wasm component** — expensive-compute-out-of-JS proof point.
8. **WasmOS observability example** — live component graph + placement controls.

Each step ships as its own decision or landing PR; nothing above forces a big-bang.
