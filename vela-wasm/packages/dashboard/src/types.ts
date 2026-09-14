// @vela/dashboard — public wire shapes.
//
// The runtime API a caller consumes is deliberately small: build a
// `DashboardHost` via `createDashboardHost()`, mount a compiled
// manifest, receive a `DashboardHandle` back for disposal + filter /
// selection reads.
//
// Every input is caller-supplied — the runtime does NOT reach for the
// process-global auth, does NOT construct its own dataset provider,
// does NOT install a router unless one is passed. This keeps
// `@vela/dashboard` a pure composition layer over the primitives that
// shipped in landings 1-3:
//
//   - `@wasmos/visualization-ir` — the `CompiledDashboard` manifest.
//   - `@wasmos/dataset` — the caller supplies a `DatasetProvider`
//     that resolves a `Dataset` for each panel's query.
//   - `@wasmos/visualization` — the `<vela-chart>` element the host
//     mounts one instance of per visible panel.
//   - `@vela/reactive` — the `ReadonlyCell` shape filter / selection
//     values expose.
//   - `@vela/auth-reactive` — the OPTIONAL `AuthRuntime` role gates
//     evaluate against.
//   - `@vela/router` — the OPTIONAL `Router` URL sync latches onto.

import type {
  CompiledDashboard,
  CompiledPanel,
} from "@wasmos/visualization-ir";
import type { Dataset } from "@wasmos/dataset";
import type { ReadonlyCell } from "@vela/reactive/graph";
import type { AuthRuntime } from "@vela/auth-reactive";
import type { Router } from "@vela/router";

/**
 * Resolves a `Dataset` for a panel's query. Caller-supplied — the
 * runtime does NOT know how to talk to DuckDB / DBSP / a remote
 * WasmOS instance / a mock. Every resolution is a fresh await; the
 * runtime never caches — a provider that wants to share subscriptions
 * across panels does its own memoisation.
 *
 * `query` is the panel's `CompiledSource.query` (SQL, verbatim).
 * `params` carries the filter cell values PLUS the incoming selection
 * (for a panel that subscribes to a selection edge). Passing an empty
 * object is legal — a panel with no filter binds runs its query as-is.
 */
export interface DatasetProvider {
  resolve(
    query: string,
    params?: Record<string, unknown>,
  ): Promise<Dataset>;
}

/**
 * Options passed to `DashboardHost.mount`. All non-required fields
 * are opt-in: the runtime works with a bare `datasetProvider` and no
 * auth / router / initial filter values.
 */
export interface DashboardHostOptions {
  /** Resolves a `Dataset` per panel query. Required. */
  datasetProvider: DatasetProvider;
  /**
   * The auth runtime role gates evaluate against. If omitted, EVERY
   * `require role in (...)` clause fails closed — panels with any
   * authorization record become invisible. Same fail-closed semantics
   * apply to the top-level `dashboardAuthorization` list.
   */
  authRuntime?: AuthRuntime;
  /**
   * Router used for the optional URL ↔ filter sync (see
   * `@vela/dashboard/router-sync`). Passing a router does NOT
   * automatically enable syncing — a caller wires
   * `installRouterSync(handle, router)` explicitly, keeping the
   * decision local to the mount site.
   */
  router?: Router;
  /**
   * Initial filter values, keyed by `CompiledFilter.name`. Absent
   * filters fall back to `CompiledFilter.default`. Extra keys are
   * silently ignored (the caller often feeds in a wide "URL state"
   * object; the runtime picks what it recognises).
   */
  filterInitial?: Record<string, string>;
  /**
   * Initial per-panel selection, keyed by `CompiledPanel.title`. A
   * panel with no entry starts empty. Values are opaque to the
   * runtime — they thread verbatim through the selection edge into
   * subscribing panels' `resolve` params under the key
   * `sel_<sourceTitle>`.
   */
  selectionInitial?: Record<string, unknown>;
}

/**
 * The public entry point — mount a compiled dashboard against a
 * host element.
 */
export interface DashboardHost {
  mount(
    dashboardEl: HTMLElement,
    compiled: CompiledDashboard,
    options: DashboardHostOptions,
  ): DashboardHandle;
}

/**
 * Returned by `DashboardHost.mount`. All state observation flows
 * through here; disposal tears down the mount atomically.
 */
export interface DashboardHandle {
  /**
   * Tear down the whole dashboard. Idempotent — a second call is a
   * no-op. Post-conditions:
   *   - every panel's `<vela-chart>` element is removed from the DOM;
   *   - every dataset subscription is closed;
   *   - every reactive cell + graph node is disposed;
   *   - the pending router-sync writer (if any) is cancelled.
   */
  dispose(): void;
  /**
   * Read handle for the named filter cell. Callers use this to bind
   * the filter into their own UI (a `<select>`, a chip row) — the
   * runtime does NOT render a filter chrome (see
   * `@vela/dashboard/filter-block` for helpers).
   *
   * Throws if the filter name is not in the compiled manifest — a
   * silent no-op would hide a caller bug (typo in the filter name).
   */
  filterCell(name: string): ReadonlyCell<string>;
  /**
   * Read handle for a panel's selection cell. The value is whatever
   * the caller published via `publishSelection` (or the initial
   * `selectionInitial[title]` if any). Returns a cell resolving to
   * `undefined` for a panel that has never published — the runtime
   * does not synthesise defaults.
   *
   * Throws if the panel title is not in the compiled manifest —
   * same rationale as `filterCell`.
   */
  selectionCell(panelTitle: string): ReadonlyCell<unknown>;
  /**
   * Programmatic filter write. Kept a distinct method (rather than
   * exposing a `set()` on the returned cell) so the read-only
   * `ReadonlyCell` shape stays intact — anything that WRITES filter
   * state goes through this single point, which makes the audit
   * trail (which caller changed the filter) trivial.
   *
   * Silently no-ops if the value is unchanged. Throws on an unknown
   * filter name.
   */
  setFilter(name: string, value: string): void;
  /**
   * Programmatic selection write. Same rationale as `setFilter`.
   * `value` is passed verbatim through the selection edge into
   * subscribing panels' `resolve` params.
   */
  publishSelection(panelTitle: string, value: unknown): void;
  /**
   * The panel handles, in `CompiledDashboard.panels` order. A panel
   * whose authorization clause fails is included in the returned
   * list but reports `visible() === false` + `element() === null`.
   * The caller iterates this to decide layout (grid / stack /
   * bespoke).
   */
  panels(): PanelHandle[];
  /**
   * The compiled manifest the handle was mounted with. Kept
   * accessible so a caller wiring their own filter chrome or
   * layout doesn't need to hold a separate reference.
   */
  readonly compiled: CompiledDashboard;
}

/**
 * One panel's public handle. Carries the panel's compiled metadata,
 * its current visibility, and its DOM element. `dispose()` tears
 * down JUST this panel — the parent `DashboardHandle.dispose()` is
 * the ordinary teardown; a per-panel dispose is exposed so a caller
 * can drop a panel mid-session (e.g., a chrome that lets the user
 * hide a panel).
 */
export interface PanelHandle {
  /** The panel's compile-time metadata — title, visualization ref,
   * the compiled visualization, and any authorization clauses. */
  readonly compiled: CompiledPanel;
  /** Convenience: `compiled.title`. */
  readonly title: string;
  /**
   * Whether the panel is currently visible (every `require role in
   * (...)` clause passed). Reactive — the return value tracks the
   * live auth state, so a caller polling `visible()` on a listener
   * always reads the current verdict.
   */
  visible(): boolean;
  /**
   * The panel's `<vela-chart>` element, or `null` when the panel is
   * hidden. A caller wiring layout reads `element()` after each
   * visibility change (via the handle's `subscribeVisibility` hook).
   */
  element(): HTMLElement | null;
  /**
   * Subscribe to visibility changes. Called immediately with the
   * current visibility, then on every flip. Returns an unsubscribe fn.
   */
  subscribeVisibility(listener: (visible: boolean) => void): () => void;
  /**
   * If the panel's dataset resolution errored, this is the error
   * (as a value; the runtime does NOT throw across the mount
   * boundary — one bad panel does not tear down the dashboard).
   * `null` when no error is current.
   */
  error(): Error | null;
  /**
   * Subscribe to the panel's error state. Called immediately with
   * the current error, then on every change. Useful for rendering a
   * per-panel error chrome.
   */
  subscribeError(listener: (err: Error | null) => void): () => void;
  /**
   * Tear down JUST this panel. Idempotent. The parent handle's
   * `panels()` still returns this handle after disposal — the
   * handle reflects the compile-time list, not the live-mounted set —
   * but `visible()` returns `false` and `element()` returns `null`.
   */
  dispose(): void;
}
