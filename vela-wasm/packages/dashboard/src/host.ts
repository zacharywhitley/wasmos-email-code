// @vela/dashboard — the reference `DashboardHost` implementation.
//
// Consumes a `CompiledDashboard` manifest + caller-supplied wiring
// (dataset provider, optional auth runtime, optional initial filter
// state) and produces a live dashboard: one `<vela-chart>` per
// visible panel, a shared filter cell per filter block, compile-time
// selection linking that re-queries downstream panels when an
// upstream panel's selection flips.
//
// Design commitments (see the plan doc + `docs/viz-ir/dashboards.md`):
//
//   - **Composition, not reimplementation.** Every reactive cell is a
//     `@vela/reactive` primitive; every DOM node is a `<vela-chart>`
//     from `@wasmos/visualization`; every subscription is a
//     `@wasmos/dataset` Subscription. This module is glue.
//
//   - **Ref-counted / dispose-safe.** `handle.dispose()` fully tears
//     down: unsubscribe every dataset, dispose every cell + graph
//     node, remove every DOM element, cancel pending async
//     operations. Verified by the `disposal` describe block in
//     host.test.ts.
//
//   - **Role-gated panels are ABSENT from the DOM.** A panel whose
//     authorization list fails does NOT emit a `<vela-chart>`. When
//     a role change flips the gate mid-session, the panel mounts or
//     unmounts atomically — no `display: none` half-state.
//
//   - **Selection linking is one-way.** `CompiledSelectionEdge`
//     records emitted by the IR compiler carry `{ from, to }`; the
//     runtime plumbs `sel_<from>` into the `to` panel's dataset
//     params. Multi-way brush linking is deferred (see the dashboard
//     plan §"Design constraints").
//
//   - **Errors are per-panel.** A `datasetProvider.resolve` that
//     throws for one panel does NOT tear down the sibling panels or
//     the dashboard shell. The panel's `error()` reports the error;
//     a caller renders a per-panel error chrome from
//     `subscribeError`.

import type {
  CompiledDashboard,
  CompiledPanel,
  CompiledSelectionEdge,
} from "@wasmos/visualization-ir";
import type { Dataset, Subscription } from "@wasmos/dataset";
import type { Cell, ReadonlyCell } from "@vela/reactive/graph";
import { makeValueCell } from "@vela/reactive/graph";
import { VelaChart, defineVelaChart } from "@wasmos/visualization/vela-chart";
import type {
  DashboardHandle,
  DashboardHost,
  DashboardHostOptions,
  PanelHandle,
} from "./types.js";
import { principalSatisfies } from "./auth-gate.js";

/**
 * Build a fresh `DashboardHost`. The returned host is stateless — a
 * single host object can `mount` many independent dashboards; each
 * mount produces its own `DashboardHandle`.
 */
export function createDashboardHost(): DashboardHost {
  return {
    mount(dashboardEl, compiled, options) {
      return mountDashboard(dashboardEl, compiled, options);
    },
  };
}

// ---------------------------------------------------------------------------
// Mount implementation
// ---------------------------------------------------------------------------

interface MountedFilter {
  cell: Cell<string>;
}

interface MountedSelection {
  cell: Cell<unknown>;
}

interface MountedPanel {
  compiled: CompiledPanel;
  handle: PanelHandle;
  /** Cell driven by the auth-gate. Read-only-ish — filled by the
   * refresh loop on auth changes. */
  visibleCell: Cell<boolean>;
  /** Cell for the panel's error state. `null` when no error. */
  errorCell: Cell<Error | null>;
  /** Live chart element while mounted; `null` when not. */
  chartEl: VelaChart | null;
  /** Live subscription against the panel's dataset; `null` when
   * unmounted or between resubscribes. */
  activeSub: Subscription | null;
  /** Monotonic per-panel resubscribe token. A later resubscribe
   * bumps this; a slow subscribe from an earlier token drops its
   * result on arrival. */
  resubscribeToken: number;
  /** Unsubscribe functions for cell listeners this panel owns. */
  cellUnsubs: Array<() => void>;
  /** Names of filter cells this panel currently listens to. */
  filterDeps: string[];
  /** Selection edges this panel subscribes to (as target). */
  selectionDeps: CompiledSelectionEdge[];
  /** Disposed state — a second dispose is a no-op. */
  disposed: boolean;
}

function mountDashboard(
  dashboardEl: HTMLElement,
  compiled: CompiledDashboard,
  options: DashboardHostOptions,
): DashboardHandle {
  // Guard: the <vela-chart> custom element must be registered before
  // we `document.createElement` one. Idempotent — a caller that
  // already called `defineVelaChart` (or is running an example that
  // did) pays nothing here.
  defineVelaChart();

  // Filter cells — one per `CompiledFilter`, seeded from
  // `filterInitial` (with fallback to `filter.default`).
  const filterCells = new Map<string, MountedFilter>();
  for (const f of compiled.filters) {
    const seed = options.filterInitial?.[f.name] ?? f.default;
    filterCells.set(f.name, {
      cell: makeValueCell<string>(seed, `dashboard:filter:${f.name}`),
    });
  }

  // Selection cells — one per panel title. Every panel gets a cell;
  // panels that are never a selection SOURCE simply keep their initial
  // (or `undefined`) value forever, which is fine.
  const selectionCells = new Map<string, MountedSelection>();
  for (const p of compiled.panels) {
    const initial = options.selectionInitial?.[p.title];
    selectionCells.set(p.title, {
      cell: makeValueCell<unknown>(
        initial,
        `dashboard:selection:${p.title}`,
      ),
    });
  }

  // Auth wiring — subscribe DIRECTLY to the caller's `AuthRuntime`.
  // The reactive-graph bridge (`roleCell` / `principalCell`) is a
  // fine idiom for a `derive`, but here we already re-evaluate the
  // whole visibility state on every notification (any principal
  // change may flip any panel's gate), so a scheduler-mediated
  // subscription would only add latency — the auth-runtime's own
  // notifier fires synchronously and matches the semantics we want.
  // A page that ALSO wants a `roleCell` for its own `derive` binds
  // one via `@vela/auth-reactive` alongside this dashboard mount;
  // sharing the same `AuthRuntime` object keeps the two views
  // consistent.
  let authUnsub: (() => void) | null = null;
  if (options.authRuntime) {
    authUnsub = options.authRuntime.subscribe(() => {
      reevaluateAllVisibility();
    });
  }

  // Container element for panel `<vela-chart>` elements. Kept as a
  // sub-element of the caller's `dashboardEl` so a caller can layer
  // additional chrome (a filter bar, a header) around the panel grid
  // without the runtime clobbering their sibling nodes.
  const panelsContainer = document.createElement("div");
  panelsContainer.setAttribute("data-vela-dashboard", compiled.name);
  panelsContainer.className = "vela-dashboard-panels";
  dashboardEl.appendChild(panelsContainer);

  // Dashboard-level authorization — evaluated once at mount + on every
  // auth change. When it fails, we hide EVERY panel (each panel's
  // per-panel gate ANDs with the dashboard-scope gate).
  const dashboardVisibleCell = makeValueCell<boolean>(
    evaluateDashboardVisible(),
    "dashboard:visible",
  );

  const mountedPanels: MountedPanel[] = [];

  for (const compiledPanel of compiled.panels) {
    mountedPanels.push(buildPanel(compiledPanel));
  }

  // Kick off the first mount pass — this evaluates visibility and, for
  // every visible panel, resolves the dataset + wires the chart.
  reevaluateAllVisibility();

  let disposed = false;

  const handle: DashboardHandle = {
    compiled,
    dispose(): void {
      if (disposed) return;
      disposed = true;
      for (const mp of mountedPanels) disposePanel(mp);
      // Release the shared auth subscription.
      authUnsub?.();
      authUnsub = null;
      // Remove the panels container. Sibling nodes the caller layered
      // around it stay intact.
      if (panelsContainer.parentNode) {
        panelsContainer.parentNode.removeChild(panelsContainer);
      }
    },
    filterCell(name: string): ReadonlyCell<string> {
      const mf = filterCells.get(name);
      if (!mf) {
        throw new Error(
          `@vela/dashboard: unknown filter '${name}' — not declared in the compiled manifest`,
        );
      }
      return mf.cell;
    },
    selectionCell(panelTitle: string): ReadonlyCell<unknown> {
      const ms = selectionCells.get(panelTitle);
      if (!ms) {
        throw new Error(
          `@vela/dashboard: unknown panel '${panelTitle}' — not declared in the compiled manifest`,
        );
      }
      return ms.cell;
    },
    setFilter(name: string, value: string): void {
      const mf = filterCells.get(name);
      if (!mf) {
        throw new Error(
          `@vela/dashboard: unknown filter '${name}' — not declared in the compiled manifest`,
        );
      }
      mf.cell.set(value);
    },
    publishSelection(panelTitle: string, value: unknown): void {
      const ms = selectionCells.get(panelTitle);
      if (!ms) {
        throw new Error(
          `@vela/dashboard: unknown panel '${panelTitle}' — not declared in the compiled manifest`,
        );
      }
      ms.cell.set(value);
    },
    panels(): PanelHandle[] {
      return mountedPanels.map((mp) => mp.handle);
    },
  };

  return handle;

  // ---------------------------------------------------------------
  // Internal helpers scoped to this mount — they close over
  // filterCells / selectionCells / mountedPanels / etc.
  // ---------------------------------------------------------------

  function evaluateDashboardVisible(): boolean {
    const principal = options.authRuntime?.getPrincipal() ?? null;
    return principalSatisfies(principal, compiled.dashboardAuthorization);
  }

  function evaluatePanelVisible(panel: CompiledPanel): boolean {
    if (!dashboardVisibleCell.get()) return false;
    const principal = options.authRuntime?.getPrincipal() ?? null;
    return principalSatisfies(principal, panel.authorization);
  }

  function reevaluateAllVisibility(): void {
    const dashVisNext = evaluateDashboardVisible();
    dashboardVisibleCell.set(dashVisNext);
    for (const mp of mountedPanels) {
      if (mp.disposed) continue;
      const next = evaluatePanelVisible(mp.compiled);
      const prev = mp.visibleCell.get();
      if (next === prev) continue;
      mp.visibleCell.set(next);
      if (next) mountPanel(mp);
      else unmountPanel(mp);
    }
  }

  function buildPanel(compiledPanel: CompiledPanel): MountedPanel {
    const visibleCell = makeValueCell<boolean>(
      false,
      `dashboard:panel:${compiledPanel.title}:visible`,
    );
    const errorCell = makeValueCell<Error | null>(
      null,
      `dashboard:panel:${compiledPanel.title}:error`,
    );

    // Selection edges where this panel is the TARGET (subscribes) —
    // its query params gain `sel_<from>` on each rebind.
    const selectionDeps = compiled.selectionGraph.filter(
      (edge) => edge.to === compiledPanel.title,
    );
    // Filter dependencies — the runtime can't statically know which
    // filter cells the panel's SQL references, so we conservatively
    // treat EVERY filter cell as a dependency (a filter flip
    // resubscribes every panel). This is the safe default; a future
    // optimisation could inspect `CompiledSource.query` for `$name` /
    // `:name` occurrences and narrow the dep list.
    const filterDeps = Array.from(filterCells.keys());

    const mounted: MountedPanel = {
      compiled: compiledPanel,
      handle: null as unknown as PanelHandle, // filled below
      visibleCell,
      errorCell,
      chartEl: null,
      activeSub: null,
      resubscribeToken: 0,
      cellUnsubs: [],
      filterDeps,
      selectionDeps,
      disposed: false,
    };

    const panelHandle: PanelHandle = {
      compiled: compiledPanel,
      title: compiledPanel.title,
      visible: () => mounted.visibleCell.get(),
      element: () => mounted.chartEl,
      subscribeVisibility(listener) {
        listener(mounted.visibleCell.get());
        return mounted.visibleCell.subscribe(listener);
      },
      error: () => mounted.errorCell.get(),
      subscribeError(listener) {
        listener(mounted.errorCell.get());
        return mounted.errorCell.subscribe(listener);
      },
      dispose(): void {
        if (mounted.disposed) return;
        mounted.disposed = true;
        unmountPanel(mounted);
        mounted.visibleCell.set(false);
      },
    };
    mounted.handle = panelHandle;
    return mounted;
  }

  function mountPanel(mp: MountedPanel): void {
    if (mp.disposed) return;
    // If already mounted, do nothing — this covers a spurious
    // reevaluate on an unchanged visibility flip.
    if (mp.chartEl) return;

    const chart = document.createElement("vela-chart") as VelaChart;
    chart.setAttribute("data-vela-dashboard-panel", mp.compiled.title);
    // Bind the compiled visualization — this sets the chart's
    // rendering mode + palette-role expectations. Rows arrive later
    // through the subscription pipeline.
    chart.setVisualization(mp.compiled.visualization);
    panelsContainer.appendChild(chart);
    mp.chartEl = chart;

    // Wire the caller-side selection publish — a click / brush on
    // this chart writes to `selectionCells[panelTitle]`, which
    // in turn triggers subscribing panels to re-resolve.
    const onSelection = (ev: Event): void => {
      const detail = (ev as CustomEvent).detail as unknown;
      if (detail && typeof detail === "object" && "selection" in detail) {
        const sel = (detail as { selection: unknown }).selection;
        const ms = selectionCells.get(mp.compiled.title);
        if (ms) ms.cell.set(sel);
      }
    };
    chart.addEventListener(
      "vela-chart-selection",
      onSelection as EventListener,
    );
    mp.cellUnsubs.push(() => {
      chart.removeEventListener(
        "vela-chart-selection",
        onSelection as EventListener,
      );
    });

    // Subscribe to filter cells this panel depends on.
    for (const fname of mp.filterDeps) {
      const mf = filterCells.get(fname)!;
      const unsub = mf.cell.subscribe(() => {
        void resubscribePanel(mp);
      });
      mp.cellUnsubs.push(unsub);
    }
    // Subscribe to inbound selection edges.
    for (const edge of mp.selectionDeps) {
      const ms = selectionCells.get(edge.from);
      if (!ms) continue;
      const unsub = ms.cell.subscribe(() => {
        void resubscribePanel(mp);
      });
      mp.cellUnsubs.push(unsub);
    }

    // Fire the first subscription.
    void resubscribePanel(mp);
  }

  function unmountPanel(mp: MountedPanel): void {
    // Drop cell listeners first — otherwise a filter flip during
    // teardown would still enqueue a resubscribe.
    for (const u of mp.cellUnsubs.splice(0)) {
      try {
        u();
      } catch {
        // ignore — dispose is best-effort
      }
    }
    // Close any active dataset subscription. Bumping the token means
    // an in-flight resubscribe's arriving `next()` gets dropped.
    mp.resubscribeToken += 1;
    if (mp.activeSub) {
      try {
        mp.activeSub.close();
      } catch {
        // ignore
      }
      mp.activeSub = null;
    }
    // Remove the DOM element. `<vela-chart>.disconnectedCallback()`
    // takes care of its own resize observer + internal runtime
    // subscription.
    if (mp.chartEl && mp.chartEl.parentNode) {
      mp.chartEl.parentNode.removeChild(mp.chartEl);
    }
    mp.chartEl = null;
    // Clear any error — a subsequent mount starts fresh.
    mp.errorCell.set(null);
  }

  async function resubscribePanel(mp: MountedPanel): Promise<void> {
    if (mp.disposed) return;
    if (!mp.chartEl) return;
    // Close any prior subscription and bump the token.
    if (mp.activeSub) {
      try {
        mp.activeSub.close();
      } catch {
        // ignore
      }
      mp.activeSub = null;
    }
    const token = ++mp.resubscribeToken;

    // Build params — filter values + inbound selections.
    const params: Record<string, unknown> = {};
    for (const fname of mp.filterDeps) {
      params[fname] = filterCells.get(fname)!.cell.get();
    }
    for (const edge of mp.selectionDeps) {
      const ms = selectionCells.get(edge.from);
      if (!ms) continue;
      // Prefix `sel_` so a panel can distinguish an inbound
      // selection edge from a filter of the same name.
      params[`sel_${edge.from}`] = ms.cell.get();
    }

    // The panel picks its dataset source from the FIRST source in
    // the compiled visualization — matches the `<vela-chart>`
    // Phase-3 convention where a multi-source visualization only
    // lowers the primary source (see PLAN §14.6 "the grammar
    // accepts multiple source blocks but only lowers the first").
    const sources = mp.compiled.visualization.sources;
    if (sources.length === 0) {
      // Nothing to subscribe to — leave the chart empty. This is a
      // valid manifest shape (a visualization with only static
      // marks). Clear error state so a caller isn't stuck on a
      // stale error.
      mp.errorCell.set(null);
      return;
    }
    const primarySource = sources[0]!;

    let dataset: Dataset;
    try {
      dataset = await options.datasetProvider.resolve(
        primarySource.query,
        params,
      );
    } catch (err) {
      if (token !== mp.resubscribeToken) return; // stale
      mp.errorCell.set(coerceError(err));
      return;
    }
    if (token !== mp.resubscribeToken) return; // stale — a later
    // resubscribe already fired, drop our subscribe.
    if (mp.disposed || !mp.chartEl) return;

    // Clear any previous error — a successful resolve wins.
    mp.errorCell.set(null);

    let sub: Subscription;
    try {
      sub = await dataset.subscribe({
        sql: primarySource.query,
        parameters: { tag: "positional", val: [] },
      });
    } catch (err) {
      if (token !== mp.resubscribeToken) return;
      mp.errorCell.set(coerceError(err));
      return;
    }
    if (token !== mp.resubscribeToken) {
      try {
        sub.close();
      } catch {
        // ignore
      }
      return;
    }
    if (mp.disposed || !mp.chartEl) {
      try {
        sub.close();
      } catch {
        // ignore
      }
      return;
    }
    mp.activeSub = sub;

    // Fire the pull loop — the first update is `initial` and pipes
    // into `chart.setData`; each subsequent update is `delta-update`
    // and pipes into `chart.applyDelta`. We do the loop by hand
    // (rather than reaching for `@wasmos/dataset/vela-chart`'s
    // `subscribeToChart`) so we can gate every dispatch on the
    // resubscribe token — this keeps a slow provider from
    // clobbering the chart after a later subscribe already landed.
    const chartAtStart = mp.chartEl;
    void (async () => {
      try {
        while (true) {
          const upd = await sub.next();
          if (upd === null) return;
          if (token !== mp.resubscribeToken) return; // stale
          if (mp.disposed || mp.chartEl !== chartAtStart) return;
          if (upd.tag === "initial") {
            chartAtStart.setData(upd.val);
          } else {
            chartAtStart.applyDelta(upd.val);
          }
        }
      } catch (err) {
        if (token !== mp.resubscribeToken) return;
        if (mp.disposed) return;
        mp.errorCell.set(coerceError(err));
      }
    })();
  }

  function disposePanel(mp: MountedPanel): void {
    if (mp.disposed) return;
    mp.disposed = true;
    unmountPanel(mp);
    mp.visibleCell.set(false);
  }
}

function coerceError(err: unknown): Error {
  if (err instanceof Error) return err;
  try {
    return new Error(String(err));
  } catch {
    return new Error("<unknown error>");
  }
}
