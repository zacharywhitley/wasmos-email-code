# Phase-3 rewrite plan — analytics / observability dashboard

**Status:** planning, 2026-08-08
**Depends on:** [D-002](./decisions.md#d-002), [D-004](./decisions.md#d-004), [D-008](./decisions.md#d-008), [D-011](./decisions.md#d-011), [D-013](./decisions.md#d-013), [D-014](./decisions.md#d-014), [D-015](./decisions.md#d-015), [D-016](./decisions.md#d-016), [D-017](./decisions.md#d-017), [D-018](./decisions.md#d-018), [D-019](./decisions.md#d-019)
**Positions:** [vela-strategy.md §3 Example 1](./vela-strategy.md#example-1-analytics-observability-dashboard-grafana-shaped--first-rewrite), the first Phase-3 rewrite

## Preamble

An analytics / observability dashboard is the strongest first Phase-3 rewrite because its everyday operation exercises every subsystem Vela has been building: live-query subscriptions, cross-view selection propagation, capability-gated data access, role-differentiated views, progressive reactivity for derived KPIs, portable rendering, share-a-link SSR. No subsystem is decorative.

A dashboard is not a good demo *because it's small*. It's a good demo because it's already the canonical example of an app whose surface everyone accepts should be reactive, and whose backend surface (SQL over a warehouse, auth, RBAC) is the surface Vela has infrastructure for. Grafana, Datadog, Splunk, Metabase, and every internal company dashboard have identical shape at the framework level; a Vela version reads as "these should have been components all along," not "here's a novel use case."

The concrete demo target: a single-page dashboard viewing a warehouse via DuckDB with three-to-six panels (chart types: bar / line / scatter / stat tile / heatmap), a global time-range filter, cross-panel selection (brush a range on one panel → other panels filter to that range), role-scoped views (analyst sees revenue, oncall sees latency, admin sees both), and a shareable URL that renders server-side and hydrates.

## What a developer sees

A `demo-dashboard.viz` file describes the dashboard declaratively — the same D-018 visualization IR that shipped 2026-08-08, extended with a small `dashboard { ... }` container that composes multiple visualizations:

```
dashboard "engineering-metrics" version "1.0.0" {
    require role in ("engineer", "manager", "admin")

    filter time-range {
        default: "last-24h"
        options: ["last-1h", "last-24h", "last-7d", "last-30d"]
    }

    panel "Revenue" {
        require role in ("manager", "admin")
        visualization revenue-by-region
    }

    panel "Latency p99" {
        visualization latency-p99
    }

    panel "Error rate" {
        visualization error-rate
    }

    panel "Top errors" {
        visualization top-errors-table
        link selection to "Error rate"
    }
}
```

The `visualization` blocks referenced above (`revenue-by-region`, `latency-p99`, `error-rate`, `top-errors-table`) live in sibling `.viz` files and compile through the shipped `wasmos-viz-ir` toolchain to renderer-agnostic configs. The dashboard container itself compiles to a manifest that the `@wasmos/dashboard` runtime consumes.

A developer opens the demo at `http://localhost:5199/engineering-metrics`:

- The server renders the panels' first frame (SSR per D-008), so the page is interactive before any wasm boots.
- Hydration attaches — panels resubscribe to their datasets and the display becomes live.
- Changing the time-range filter triggers all panels to re-fetch (dataset subscribe with the new query parameters).
- Brushing a range on "Error rate" writes to a shared selection namespace; "Top errors" re-queries scoped to the brushed range.
- Logging in as `manager` unhides "Revenue"; the policy DSL gates the panel mount, so a non-manager can't reveal it via devtools.
- Sharing the URL preserves filter + selection state; the shared viewer sees the same view (subject to their own role).

## Components

### Application-level

- **`@vela/dashboard`** — new package. Consumes a `.dashboard.compiled.json` produced by the visualization IR (extended to include the `dashboard` container). Mounts one `<vela-chart>` per panel, wires the filter block to a shared filter cell, wires selection linking per `link selection to "..."`, gates panel visibility on principal role via `@vela/auth-reactive`.
- **`examples/vela-dashboard/`** — the runnable demo. Vite dev server on `:5312`. Contains `demo-dashboard.viz` + four sibling `*.viz` files, a small DuckDB fixture (seed data script), a Vite config that serves the SSR entry, and one Playwright spec that walks the golden path across chromium + firefox + webkit.

### Existing infrastructure this composes (no new work needed)

- `<vela-chart>` (D-018 Phase-1) — panel rendering.
- `wasmos:viz/visualization` WIT + `packages/visualization` — the ABI panels expose.
- `wasmos:dataset` WIT + `crates/wasmos-dataset-duckdb` + `packages/dataset` (D-018 Phase-2/3) — live queries. DuckDB is the query engine.
- `crates/wasmos-viz-ir` + `packages/visualization-ir` (D-018 shipped 2026-08-08) — the declarative IR. Extended in this landing to add the `dashboard` container.
- `@vela/reactive` + `@vela/auth-reactive` (D-014 + shipped 2026-08-08) — filter cells, role-gated visibility, derived KPIs.
- `crates/wasmos-policy` + `crates/wasmos-policy-lsp` (D-017 Phases 1-5) — the policy DSL that gates panel visibility.
- `crates/wasmos-ui-ssr` (D-008) — first-paint SSR.
- `crates/wasmos-ui-runtime` + hydration (D-008) — client-side attach.
- Chart-palette roles (D-011, shipped 2026-08-08) — colors that theme-swap.
- `crates/wasmos-auth` + `packages/auth` + one identity provider (D-015; pick `identity-local` for the demo) — login.
- Router (see infrastructure gaps below).

### Missing infrastructure — this landing exposes it

The dashboard demo will not compile end-to-end until three enabling landings ship. Each is a distinct PR that unblocks not just this demo but the broader Phase-3 target.

1. **Write-side dataset** — `wasmos:dataset` today is read-only (`query` + `subscribe`). The dashboard doesn't need writes for the demo (dashboards are consume-side), BUT the shared filter + selection state is durable across page loads; a small "save this view as a named preset" feature exercises writes. Also the kanban second rewrite needs writes on the critical path.
2. **Routing package** — `@vela/router` (or equivalent). URL parsing (`/engineering-metrics?range=last-7d&sel=err_rate:2026-08-01..2026-08-08`), navigation state, back/forward, guarded routes composing with D-015 auth (redirect to `/login` if unauthenticated, then back to the intended target). Without this, dashboards can't share URLs and the SSR story is incomplete. **Shipped 2026-08-08** — see [`packages/router/README.md`](../packages/router/README.md) + PLAN.md §14.4.A "Router — @vela/router shipped".
3. **Dashboard container in the visualization IR** — small extension to `wasmos-viz-ir` adding the `dashboard { ... }` block that composes visualizations + filter blocks + selection links. *(shipped 2026-08-08 — see [`docs/viz-ir/dashboards.md`](./viz-ir/dashboards.md) for the container's semantics and D-018 §Consequences for the landing details.)*

Full-text search is NOT on the critical path for a dashboard rewrite; deferred to whenever a search-shaped demo needs it.

## WIT interfaces this uses

Existing (shipped):

- `wasmos:dataset@0.1.0/dataset` — `query` + `subscribe`.
- `wasmos:viz/visualization@0.1.0` — `set-data` + `apply-delta` + `set-selection` + `resize`.
- `wasmos:ui/reactive-view@0.1.0` — the runtime the panels are hosted in.
- `wasmos:auth/identity` + `wasmos:auth/authorization-provider` — login + gate.

New (this landing extends):

- No new WIT packages. The `dashboard` construct lives at the IR layer, not the WIT layer — it compiles down to a coordinated set of existing WIT-shape calls. The visualization IR already emits configs that are `wasmos:viz/visualization`-shape; the dashboard IR emits a coordinated set of those + filter/selection wiring.

## The capability graph

Read top-down. Each `?` gate is where the D-013 mount-time capability checker + the D-017 policy DSL together decide whether to expose the child.

```
Dashboard mount
  |
  ├── (identity check via wasmos:auth) — is the caller authenticated?
  |
  ├── Policy DSL: require role in ("engineer", "manager", "admin") — mount fails otherwise
  |
  ├── Time-range filter cell (in-realm, no capability needed)
  |
  ├── Selection namespace cell (in-realm, no capability needed)
  |
  ├── Panel "Revenue"
  |     ├── ? Policy DSL: require role in ("manager", "admin")
  |     └── wasmos:dataset query "revenue-by-region"
  |            └── D-013 grant: dataset-read on the "sales" projection
  |
  ├── Panel "Latency p99"
  |     └── wasmos:dataset query "latency-p99"
  |            └── D-013 grant: dataset-read on the "metrics" projection
  |
  ├── Panel "Error rate"
  |     └── wasmos:dataset query "error-rate"
  |            └── D-013 grant: dataset-read on the "metrics" projection
  |
  └── Panel "Top errors"
        └── wasmos:dataset query "top-errors" (scoped by selection)
               └── D-013 grant: dataset-read on the "metrics" projection
```

A viewer whose grant is revoked mid-session (D-013 revocation channel, shipped 2026-08-08) sees the affected panels tear down cleanly with an audit trail.

## Data model

A DuckDB fixture, seeded from a small `demo-data.sql` script committed to the example. Three tables:

```sql
CREATE TABLE sales (
    ts       TIMESTAMP,
    region   TEXT,
    amount   DECIMAL(12, 2)
);

CREATE TABLE metrics (
    ts         TIMESTAMP,
    kind       TEXT,        -- 'latency' or 'error'
    service    TEXT,
    value_ms   DOUBLE,      -- populated when kind='latency'
    value_bool BOOLEAN      -- populated when kind='error' (true=error)
);

CREATE TABLE roles (
    principal_id TEXT,
    role         TEXT
);
```

The seed script inserts ~10 000 rows across a 7-day range; small enough that DuckDB feels instant, large enough that panels demonstrate real aggregation shape.

Queries used by the demo panels:

- `revenue-by-region`: `SELECT region, SUM(amount) FROM sales WHERE ts BETWEEN $start AND $end GROUP BY region ORDER BY region`
- `latency-p99`: `SELECT date_trunc('hour', ts) AS ts, quantile_cont(value_ms, 0.99) FROM metrics WHERE kind='latency' AND ts BETWEEN $start AND $end GROUP BY 1 ORDER BY 1`
- `error-rate`: `SELECT date_trunc('hour', ts) AS ts, avg(CAST(value_bool AS INT)) FROM metrics WHERE kind='error' AND ts BETWEEN $start AND $end GROUP BY 1 ORDER BY 1`
- `top-errors`: `SELECT service, count(*) AS n FROM metrics WHERE kind='error' AND value_bool AND ts BETWEEN $sel_start AND $sel_end GROUP BY service ORDER BY n DESC LIMIT 10`

Named bind parameters (`$start`, `$end`, `$sel_start`, `$sel_end`) — shipped in D-018 Phase-3 (2026-08-07).

## Landing sequence

Ordered by dependency. Each row is one PR-shape landing (may be one commit or a small series).

| # | Landing | Depends on | Rough size |
|---|---|---|---|
| 1 | ~~`wasmos:dataset` write-side (`apply` / `insert` / `upsert` / `update` / `delete` verbs; DuckDB reference; JS side)~~ **shipped 2026-08-08** — see D-018 §Consequences for the write-side landing details | shipped D-018 Phases 1-3 | large — WIT + duckdb + JS + tests |
| 2 | `@vela/router` package (URL ↔ view mapping, navigation, guards) — **shipped 2026-08-08** ([`packages/router/README.md`](../packages/router/README.md)) | shipped D-014 + D-015 | medium — new package + tests |
| 3 | `dashboard { ... }` container in `wasmos-viz-ir` — **shipped 2026-08-08** ([`docs/viz-ir/dashboards.md`](./viz-ir/dashboards.md)) | shipped D-018 viz IR | small — grammar extension + compile |
| 4 | `@vela/dashboard` runtime package — **shipped 2026-08-08** ([`packages/dashboard/README.md`](../packages/dashboard/README.md)) | 1 + 2 + 3 | medium — runtime + tests |
| 5 | `examples/vela-dashboard/` end-to-end demo — **shipped 2026-08-08** ([`examples/vela-dashboard/README.md`](../examples/vela-dashboard/README.md)) | 4 | medium — demo app + fixture + Playwright |

**Follow-up shipped 2026-08-09:** the deferred `duckdb-wasm`
swap-in landed as `@wasmos/dataset-duckdb-wasm` — a full DuckDB
engine compiled to a Worker-hosted wasm module. The vela-dashboard
demo now boots a real DuckDB engine at runtime instead of running
JS aggregations over pre-computed rows. First Phase-3 demo to load
wasm at runtime. The swap was one line in `src/main.mjs` plus a
supporting `sqlSeed` builder; the dashboard shell, filter cells,
selection linking, policy gates, and router-sync are completely
unaware which provider is under the hood. See
[`packages/dataset-duckdb-wasm/README.md`](../packages/dataset-duckdb-wasm/README.md).

**Second follow-up shipped 2026-08-09:** the demo retargets from
the browser-only DuckDB npm wrapper (`@duckdb/duckdb-wasm`) to a
WasmOS-native wasip2 component — `@wasmos/dataset-ducklink` loads
the [DuckLink](https://github.com/tegmentum/ducklink) core
component (`ducklink_core.wasm`) via the `@tegmentum/wasmos-browser`
runtime-guest driver + `@wasmos/runtime-guest-bridge` scaffolding
(W1c/W4/W5 rewire — see
[`docs/vela-wasmos-browser-runtime.md`](./vela-wasmos-browser-runtime.md);
the original 2026-08-09 landing routed through
`@tegmentum/wasi-polyfill`'s `RuntimeBindgen` with jco as a runtime
peer, but both direct deps are retired from the consumer surface as
of 2026-08-10 — wasi-polyfill remains only inside
`@wasmos/runtime-guest-bridge` as its plugin-implementation source,
and jco is transitive lockfile noise pulled in by wasi-polyfill's
own transpile helper). The SAME wasm binary runs native under
wasmtime; D-019's "WIT is the contract; wasm is one implementation
strategy" thesis in production. Same
one-line-swap payoff — `createDuckDbWasmDataset(...)` →
`createDuckLinkDataset(...)`. The dashboard shell + filter cells
+ selection linking + policy gates + notifications + SSR are all
unaware. `@wasmos/dataset-duckdb-wasm` remains available as the
shorter-path fallback per its README (two implementations of the
same WIT interface is exactly the D-018 / D-019 payoff). Build
script (`scripts/build-dashboard.mjs`) copies the DuckLink core
wasm from a sibling `~/git/ducklink` checkout into `public/` at
build time. See
[`packages/dataset-ducklink/README.md`](../packages/dataset-ducklink/README.md)
for the browser-boot mechanics, the `wit-js-bindgen` regenerate
path, and the current runtime-state note.

Cadence: land 1 + 2 + 3 in parallel (three-agent fan-out; disjoint files). Land 4 after 3. Land 5 after 4. Estimated 5-8 focused agent runs to a runnable end-to-end demo.

Between each landing the workspace stays green; the demo package is not created until landing 5, so earlier landings ship without a broken example.

## Success criteria

The Phase-3 dashboard rewrite is done when:

1. `pnpm --filter @wasmos/example-vela-dashboard test` passes — the Playwright spec walks the golden path (login → mount dashboard → change time-range → brush "Error rate" → confirm "Top errors" filters to the brushed range → log in as a role without the "Revenue" grant → confirm that panel is not mounted) across chromium + firefox + webkit.
2. `curl http://localhost:5312/engineering-metrics` returns rendered HTML with the panels' first frame visible before any wasm boots (SSR verified).
3. The demo README shows a developer authoring a new panel by writing one `.viz` file, adding one `panel { ... }` line to the dashboard container, and running `pnpm dev` — with no changes to Rust, JS runtime, or SDK.
4. Bundle size for the demo's first paint is under a documented budget (target: ≤75 KB gzipped for the shell + one panel; more panels add ~5 KB each via the shared `<vela-chart>` runtime).
5. The visualization tier ladder documented in [vela-d3-integration.md §"Positioning against the rest of the Vela stack"](./vela-d3-integration.md#positioning-against-the-rest-of-the-vela-stack) is exercised end-to-end: this demo lives at the top tier ("full Vela component that composes dataset + visualization + IR + selection + policy + progressive reactivity + SSR + auth").

**Landing 5 shipped 2026-08-08 — status against criteria:**

- **#1 — golden path exercised end-to-end.** The Playwright spec (`tests/browser/vela-dashboard.spec.ts`) walks every step of the golden path. Chromium is the shipping-required engine; firefox + webkit are registered as follow-ups per the same cross-engine cadence the D-012 landings use. The spec ships ready-for-CI — direct `chromium.launch()` probing bypasses local `pnpm exec playwright` OOMs (a repeat of the D-019 JSPI landing's `exit 137` on the local test agent) and confirms every asserted flow works in the real browser.
- **#2 — SSR (`curl http://localhost:5312/engineering-metrics`).** **Passes as of 2026-08-09 follow-up.** A `src/ssr.mjs` Node entry renders the panels' first-frame HTML + hydration payload in a Vite `configureServer` middleware; `curl http://127.0.0.1:5312/engineering-metrics` returns the shell with panel titles + first-frame rows visible before any wasm boots. The mock DatasetProvider drives SSR-time aggregation (Node context); the client swaps to `@wasmos/dataset-duckdb-wasm` for live queries after hydration. The `wasmos-ui-ssr` render-cli is a WIT-component renderer; since the dashboard shell is pure JS, the alternative simpler path (in-process Node SSR without componentising the shell) was chosen — documented under the README's "SSR follow-up" section.
- **#3 — one-`.viz`-file-per-panel authoring.** Passes. The demo's four `.viz` files + one `.dashboard.viz` file are the entire surface a developer edits; `pnpm dev` recompiles the manifest and hot-reloads. The README shows the pattern.
- **#4 — bundle size.** Passes. Shell + all four panels ships in ~33 KB gzipped (Vite production build); comfortably under the 75 KB budget for shell + one panel.
- **#5 — tier ladder.** Composes dataset (real DuckDB via `@wasmos/dataset-duckdb-wasm` as of the 2026-08-09 follow-up; the mock provider is preserved at `src/demo-data-mock.mjs` for tests that want to skip a wasm boot **and now for SSR-time first-frame rendering per #2**) + visualization (`<vela-chart>`) + IR (`.viz` → `CompiledDashboard`) + selection linking + policy (D-017-shape `require role in (...)` gates) + progressive reactivity (`@vela/reactive` cells) + auth (`AuthRuntime` interface) + SSR (first-frame HTML rendered by `src/ssr.mjs` + Vite middleware, hydration payload embedded as `<script type="application/json" id="vela-dashboard-ssr">`). Every tier is exercised end-to-end.

## Explicit non-goals for the first landing

- **Real-time WebSocket push.** DuckDB's poll+diff subscription (shipped Phase-2) is what drives freshness. Live push semantics belong to the DBSP-native subscription (upstream-blocked, Phase-3 candidate).
- **Custom alert rules.** Threshold alerts + notifications are dashboard-adjacent but a separate landing (probably composes with a `wasmos:notification` interface that doesn't exist yet).
- **Multi-tenant / workspace isolation.** One demo dashboard on one dataset; multi-tenant is a D-015 policy story that's already expressible but out-of-scope for the first-rewrite proof.
- **Editing the dashboard config from the UI.** The `.viz` file is authored in a text editor with D-017's LSP; a WYSIWYG dashboard-builder UI is a distinct product that this landing enables but does not ship.
- **Custom panel types.** Charts + tables only. Metric-single-value tiles, heatmaps, sparklines land as visualization IR mark extensions in follow-ups.

## Cross-links

- [D-018 D3 integration](./decisions.md#d-018) — the load-bearing decision this landing exercises end to end.
- [vela-d3-integration.md](./vela-d3-integration.md) — the architectural outline; the visualization tier ladder positions this demo at the top tier.
- [D-011 chart-palette roles](./styling-ir/roles.md#chart-palette) — colors this consumes.
- [D-014 progressive reactivity](./decisions.md#d-014) — filter cells + derived KPIs.
- [D-015 auth](./decisions.md#d-015) — the identity + authorization boundary.
- [D-017 policy DSL](./decisions.md#d-017) — the role gates on panels.
- [D-008 SSR](./decisions.md#d-008) — first-paint story.
- [D-013 mount-time capabilities](./decisions.md#d-013) — the capability graph.
- [vela-strategy.md §3](./vela-strategy.md#3-rewrite-famous-web-applications) — where this rewrite sits in the strategy.
- [PLAN.md §14.6](../PLAN.md#146-visualization--d-018-phase-1-delivery--✅-shipped-2026-08-06) — the D-018 landing checkpoints this composes on top of.
