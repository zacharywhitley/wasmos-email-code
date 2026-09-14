# @vela/dashboard

Runtime that mounts a `CompiledDashboard` manifest produced by
`@wasmos/visualization-ir` and drives a live, filter-aware,
selection-linked, optionally role-gated dashboard. **Landing sequence
row 4** for the Phase-3 analytics-dashboard rewrite (see
[`docs/vela-phase-3-analytics-dashboard.md`](../../docs/vela-phase-3-analytics-dashboard.md)
§Landing sequence).

## Positioning

- **Composition, not reimplementation.** Every reactive cell is a
  `@vela/reactive` primitive; every DOM node is a `<vela-chart>`
  from `@wasmos/visualization`; every subscription is a
  `@wasmos/dataset` `Subscription`; every role gate evaluates a
  `CompiledAuthorization` record with the same D-017 shape the
  compiler emits.
- **Caller-supplied dataset provider.** This package has NO direct
  DuckDB / wasm dependency. A consumer plugs in whatever satisfies
  the `DatasetProvider` interface — DuckDB, DBSP, a mock, a remote
  WasmOS query router.
- **Framework-neutral.** No React / Vue / Svelte / Angular imports.
  A framework wrapper consumes the returned `DashboardHandle` and
  adapts it to its idiom (`useSyncExternalStore`, `ref`, `writable`,
  `signal`).
- **Dispose-safe.** `handle.dispose()` fully tears down: unsubscribes
  every dataset, drops every cell listener, removes every DOM
  element, cancels every debounced router-sync writer.
- **Role-gated panels are ABSENT from the DOM.** A panel whose
  authorization list fails does NOT emit a `<vela-chart>` — a
  devtools inspector cannot reveal the panel's structure.
- **Auth + router are OPT-IN peer deps.** Installing
  `@vela/dashboard` alone does not force `@vela/auth-reactive` or
  `@vela/router` into `node_modules`; both activate only when the
  caller passes an `authRuntime` or invokes `installRouterSync`.

## Worked example — three panels, one filter, one selection edge

```js
import { createDashboardHost, renderFilterSelects, installRouterSync }
  from "@vela/dashboard";
import { compileDashboardSource, MapDashboardResolver, compileSource }
  from "@wasmos/visualization-ir";
import { Router, installBrowserHistory } from "@vela/router";
import { getPrincipal, subscribe } from "@wasmos/auth";

// 1. Compile the .dashboard.viz source (usually done at build time
//    via the `vela-viz-ir` CLI; done inline here for the demo).
const resolver = new MapDashboardResolver();
resolver.insert("latency-p99",     compileSource(latencySource));
resolver.insert("error-rate",      compileSource(errorRateSource));
resolver.insert("top-errors-table",compileSource(topErrorsSource));
const compiled = compileDashboardSource(dashboardSource, resolver);

// 2. Mount the runtime.
const dashboardEl = document.getElementById("dashboard");
const host   = createDashboardHost();
const handle = host.mount(dashboardEl, compiled, {
  datasetProvider: myDuckDbProvider,       // your Dataset resolver
  authRuntime:     { getPrincipal, subscribe },
  filterInitial:   { "time-range": "last-7d" },
});

// 3. (Optional) render filter chrome from the manifest.
const filterBar = document.getElementById("filter-bar");
renderFilterSelects(filterBar, handle);

// 4. (Optional) sync filter cells with the URL.
const { history } = installBrowserHistory();
const router      = new Router({ history, routes: [{ pattern: "/metrics" }] });
router.navigate(history.location(), { replace: true });
installRouterSync(handle, router);

// Later, on teardown:
handle.dispose();
```

## Public surface

```ts
export function createDashboardHost(): DashboardHost;

interface DashboardHost {
  mount(
    dashboardEl: HTMLElement,
    compiled: CompiledDashboard,
    options: DashboardHostOptions,
  ): DashboardHandle;
}

interface DashboardHostOptions {
  datasetProvider:  DatasetProvider;
  authRuntime?:     AuthRuntime;
  router?:          Router;
  filterInitial?:   Record<string, string>;
  selectionInitial?: Record<string, unknown>;
}

interface DashboardHandle {
  readonly compiled: CompiledDashboard;
  dispose(): void;
  filterCell(name: string):     ReadonlyCell<string>;
  selectionCell(title: string): ReadonlyCell<unknown>;
  setFilter(name: string, value: string): void;
  publishSelection(title: string, value: unknown): void;
  panels(): PanelHandle[];
}

interface PanelHandle {
  readonly compiled: CompiledPanel;
  readonly title:    string;
  visible():  boolean;
  element():  HTMLElement | null;
  error():    Error | null;
  subscribeVisibility(cb: (visible: boolean) => void): () => void;
  subscribeError(cb: (err: Error | null) => void): () => void;
  dispose(): void;
}

interface DatasetProvider {
  resolve(query: string, params?: Record<string, unknown>):
    Promise<Dataset>;
}
```

Subpath imports remain the tree-shaking-friendly form:

```ts
import { createDashboardHost }   from "@vela/dashboard/host";
import { renderFilterSelects }   from "@vela/dashboard/filter-block";
import { installRouterSync }     from "@vela/dashboard/router-sync";
import { principalSatisfies }    from "@vela/dashboard/auth-gate";
```

## Role gates (D-017 shape)

`CompiledAuthorization` records emitted by the IR compiler carry the
same shape D-017 caveats use: `(in principal.role (role-set ...))`.
The runtime's evaluator (`principalSatisfies`) ANDs multiple clauses
and reads the principal's **primary role** — the FIRST claim under
`https://schemas.vela.dev/role`, matching
`@vela/auth-reactive`'s `roleCell` convention.

**Fail-closed defaults:**

- Empty authorization list → allow.
- Non-empty list + no principal → deny.
- Non-empty list + no `role` claim on the principal → deny.
- Non-empty list + role not in the clause's set → deny.

A dashboard-scope `require role in (...)` clause hides EVERY panel
when the principal fails it — the per-panel gate ANDs with the
dashboard-scope gate.

## Selection linking

For every `CompiledSelectionEdge { from: "A", to: "B" }` in the
manifest:

- Panel `"A"` writes to its selection cell on every
  `vela-chart-selection` event (or when a caller invokes
  `handle.publishSelection("A", ...)` programmatically).
- Panel `"B"` re-subscribes to its dataset whenever `"A"`'s
  selection cell changes, threading the value through
  `resolve`'s params under the key `sel_A`.

Multi-way (bidirectional) brush linking is deferred — the manifest
carries directed edges only for Phase-3 per
[`docs/viz-ir/dashboards.md`](../../docs/viz-ir/dashboards.md).

## URL sync (`installRouterSync`)

Opt-in. Passing a `Router` to the mount options does NOTHING by
itself — a caller wires `installRouterSync(handle, router)`
explicitly, which keeps the URL-write decision local to one call
site.

On install:

1. **Hydrate** — every synced filter present in the current route's
   query string is copied into the corresponding filter cell.
2. **Cell → URL** — every filter cell change schedules a debounced
   `router.navigate({ replace: true })` with the new query string.
3. **URL → cell** — every route change (back / forward / external
   navigate) re-applies step 1.

Options: `debounceMs` (default `0` — microtask coalesce), `filters`
(subset to sync; default = all), `keyPrefix` (namespace query keys;
default = empty).

Selection edges are NOT synced through the URL by default — the
payload shape (a `Selection` relation of rows) has no canonical
query-string serialisation. A caller who wants selection persistence
writes a bespoke serialiser + calls `handle.publishSelection` on
hydrate.

## Per-panel error isolation

A `datasetProvider.resolve` that throws for one panel does NOT tear
down sibling panels or the dashboard shell. The panel's `error()`
reports the error; a caller renders a per-panel error chrome from
`subscribeError`. A subsequent successful resolve (e.g. after a
filter flip) clears the error atomically.

## Ref-counted `<vela-chart>` mounts

Every panel that passes its role gate mounts EXACTLY one
`<vela-chart>` element. A visibility flip mid-session
mounts/unmounts atomically — no `display: none` half-state. The
element's `data-vela-dashboard-panel` attribute carries the panel
title; the panels-container's `data-vela-dashboard` attribute
carries the dashboard name.

## Verification

```sh
pnpm -F @vela/dashboard build
pnpm -F @vela/dashboard test
```

62 vitest cases across four files:

- **`auth-gate.test.ts`** (10) — pure predicate over
  `CompiledAuthorization`: empty list, missing principal, missing
  role claim, first-claim-wins convention, AND-of-clauses semantics.
- **`host.test.ts`** (33) — mount shape (zero / one / N panels;
  data attributes; compiled reference); filter cells (default seed,
  `filterInitial` override, resolve params, `setFilter` re-resolve,
  same-value no-op, unknown-name throws); data plumbing
  (subscription initial → `setData`, IR bind); selection linking
  (`publishSelection` propagates, DOM event drives publish,
  `selectionInitial` seeds, unknown-name throws); role gates
  (invisible-when-lacking-role, grant-mounts, revoke-unmounts,
  missing-authRuntime fails closed, dashboard-scope hides all,
  `subscribeVisibility` fires immediate + flips); dataset errors
  (per-panel isolation, `subscribeError` immediate + flip, cleared
  on later success); disposal (DOM cleared, subscriptions closed,
  idempotent, post-dispose no-op, per-panel dispose).
- **`filter-block.test.ts`** (7) — `<select>` per filter, options
  populated, value initialised, write → cell, cell → value, dispose
  removes elements, dispose stops propagation.
- **`router-sync.test.ts`** (12) — hydrate (query → cells, missing
  key untouched, `filters` allow-list, `keyPrefix`, unknown filter
  throws); write (`setFilter` → URL, coalesce-per-microtask,
  `debounceMs`, `keyPrefix`, preserve unrelated query keys);
  read (route change → cells; dispose stops both directions;
  hydrate → change → capture URL → fresh hydrate round-trip).

## Cross-links

- [D-018 D3 integration](../../docs/decisions.md#d-018) — the
  load-bearing decision this composition exercises end-to-end.
- [D-017 policy DSL](../../docs/decisions.md#d-017) — the
  authorization-record shape `require role in (...)` compiles to
  and this runtime evaluates.
- [Phase-3 dashboard plan](../../docs/vela-phase-3-analytics-dashboard.md)
  §Landing sequence row 4 — this landing's slot.
- [`docs/viz-ir/dashboards.md`](../../docs/viz-ir/dashboards.md) —
  the compiled manifest shape this runtime consumes.
- [`@wasmos/visualization`](../visualization/README.md),
  [`@wasmos/dataset`](../dataset/README.md),
  [`@vela/reactive`](../reactive/README.md),
  [`@vela/auth-reactive`](../auth-reactive/README.md),
  [`@vela/router`](../router/README.md) — the primitives this
  runtime composes.
