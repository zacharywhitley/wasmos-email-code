// @wasmos/visualization runtime — the JS-side mirror of the WIT
// `wasmos:viz/visualization` interface + a thin observable layer the
// reference renderer (and any host that wants to link views) reads
// from.
//
// Central design shape:
//
//   `createVisualization()` returns a `VisualizationRuntime` — an
//   object that implements the `Visualization` interface (the four
//   WIT verbs: setData / applyDelta / setSelection / resize) AND
//   exposes `getState()` + `subscribe()` so a renderer can bind to
//   its evolution. The runtime does no rendering itself — it holds
//   the current dataset, selection, and dimensions. Renderers
//   subscribe.
//
//   `<vela-chart>` (see ./vela-chart.ts) attaches to a runtime and
//   re-renders on every subscription tick. Multiple `<vela-chart>`
//   elements sharing a runtime naturally sync — per D-018 property 3
//   (outline idea #9): selection lives in the runtime, so writing to
//   it from one chart's click handler updates every subscribed view.
//
// Delta application semantics:
//
//   The WIT interface says nothing about row-key equality — that
//   ambiguity is resolved per-caller (see wit/deps/wasmos-viz/
//   visualization.wit's "Ambiguity resolution" note). This reference
//   runtime uses structural deep-equal on cells for both delta
//   application and selection membership. Real DBSP-fed renderers
//   plug in a `rowKey` option once we introduce one; the Phase-1
//   static-dataset scope doesn't need it.

import type {
  Cell,
  Dataset,
  Delta,
  Dimensions,
  Row,
  Selection,
  WasmosVizVisualization,
} from "./types.js";

/**
 * JS-side counterpart to `wasmos:viz/visualization`. Every method
 * corresponds 1:1 to a WIT verb. Named `Visualization` (not
 * `WasmosVizVisualization`) at this layer because the JS surface
 * doesn't need the WIT namespacing; the wire types stay in ./types.
 */
export type Visualization = WasmosVizVisualization;

/**
 * Snapshot of the runtime's observable state — the four things a
 * subscribed renderer needs to render a frame.
 */
export interface VisualizationState {
  dataset: Dataset;
  selection: Selection;
  dimensions: Dimensions;
}

/** Notification categories a listener MAY switch on. Every mutation
 * dispatches exactly one event; batched mutations (e.g. `setData`
 * followed by `setSelection` inside the same task) fire one event
 * each in order. */
export type VisualizationEventKind =
  | "data-changed"
  | "delta-applied"
  | "selection-changed"
  | "resized";

export interface VisualizationEvent {
  kind: VisualizationEventKind;
  state: VisualizationState;
}

export type VisualizationListener = (event: VisualizationEvent) => void;

/**
 * A `Visualization` with observation + state readback. Every method
 * in the WIT interface mutates the observable state and pushes a
 * corresponding event through `subscribe`. Renderers only need
 * `subscribe` + `getState`; hosts driving cross-view links use both.
 */
export interface VisualizationRuntime extends Visualization {
  /** Read the current snapshot. Cheap — returns the same reference
   * a listener would receive in its next event's `state`. */
  getState(): VisualizationState;
  /** Register a listener; returns an unsubscribe fn. Listeners fire
   * synchronously in registration order. */
  subscribe(listener: VisualizationListener): () => void;
}

const EMPTY_DATASET: Dataset = { columns: [], rows: [] };
const EMPTY_SELECTION: Selection = { rows: [] };
const ZERO_DIMENSIONS: Dimensions = { width: 0, height: 0 };

/**
 * Build a fresh visualization runtime. Every runtime is independent
 * — a host that wants two isolated charts creates two runtimes; a
 * host that wants linked views creates one and passes it to every
 * `<vela-chart>` involved.
 */
export function createVisualization(): VisualizationRuntime {
  let dataset: Dataset = EMPTY_DATASET;
  let selection: Selection = EMPTY_SELECTION;
  let dimensions: Dimensions = ZERO_DIMENSIONS;
  const listeners = new Set<VisualizationListener>();

  function snapshot(): VisualizationState {
    return { dataset, selection, dimensions };
  }

  function emit(kind: VisualizationEventKind): void {
    const event: VisualizationEvent = { kind, state: snapshot() };
    for (const l of listeners) l(event);
  }

  return {
    setData(data: Dataset): void {
      dataset = data;
      // A dataset swap invalidates any prior selection — the rows
      // referenced there may not appear in the new dataset. Silently
      // drop rather than raising: WIT verifiers are the layer that
      // rejects dangling references; this runtime picks the lenient
      // default. See visualization.wit's "Ambiguity resolution".
      selection = filterSelectionAgainstDataset(selection, dataset);
      emit("data-changed");
    },
    applyDelta(delta: Delta): void {
      dataset = applyDeltaToDataset(dataset, delta);
      selection = filterSelectionAgainstDataset(selection, dataset);
      emit("delta-applied");
    },
    setSelection(next: Selection): void {
      // Drop rows that don't appear in the current dataset. Matches
      // the "silently drop" lenient default documented in
      // visualization.wit — a verifier layer MAY reject; the runtime
      // MAY not.
      selection = filterSelectionAgainstDataset(next, dataset);
      emit("selection-changed");
    },
    resize(next: Dimensions): void {
      // No-op if dimensions did not actually change — matches the
      // WIT-level "MAY no-op" clause.
      if (
        next.width === dimensions.width &&
        next.height === dimensions.height
      ) {
        return;
      }
      dimensions = next;
      emit("resized");
    },
    getState(): VisualizationState {
      return snapshot();
    },
    subscribe(listener: VisualizationListener): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

// ---------------------------------------------------------------------------
// Row / cell equality — the reference runtime keys deltas + selection
// membership by structural deep-equal on cells. See the module doc.
// ---------------------------------------------------------------------------

export function rowsEqual(a: Row, b: Row): boolean {
  if (a.cells.length !== b.cells.length) return false;
  for (let i = 0; i < a.cells.length; i++) {
    if (!cellsEqual(a.cells[i]!, b.cells[i]!)) return false;
  }
  return true;
}

function cellsEqual(a: Cell, b: Cell): boolean {
  if (a.tag !== b.tag) return false;
  if (a.tag === "null-cell") return true;
  // The typed variants each carry a `val` — TS's discriminated union
  // narrowing handles this without a per-tag branch.
  const av = (a as { val: unknown }).val;
  const bv = (b as { val: unknown }).val;
  return av === bv;
}

/**
 * Apply a DBSP-shaped delta on top of a dataset. Positive rows are
 * appended; negative rows are removed. A paired positive + negative
 * (matching structural equality) is an update — the semantics fall
 * out of "remove the negative, add the positive" naturally.
 *
 * Multiple copies of the same row: `applyDelta` treats the dataset
 * as a multiset — one negative removes one copy; one positive adds
 * one. Matches DBSP's Z-weighted-set semantics for weight 1.
 *
 * Exported so tests can exercise the shape directly.
 */
export function applyDeltaToDataset(source: Dataset, delta: Delta): Dataset {
  const rows = source.rows.slice();
  for (const neg of delta.negative) {
    const i = rows.findIndex((r) => rowsEqual(r, neg));
    if (i >= 0) rows.splice(i, 1);
  }
  for (const pos of delta.positive) {
    rows.push(pos);
  }
  return { columns: source.columns, rows };
}

/**
 * Drop selection rows that don't appear in the dataset — the lenient
 * default the WIT interface's "Ambiguity resolution" note describes.
 * Exported so tests + external hosts can validate their own
 * selections against a dataset without depending on the runtime's
 * internal application.
 */
export function filterSelectionAgainstDataset(
  selection: Selection,
  dataset: Dataset,
): Selection {
  if (selection.rows.length === 0) return selection;
  const kept: Row[] = [];
  for (const row of selection.rows) {
    if (dataset.rows.some((r) => rowsEqual(r, row))) kept.push(row);
  }
  // Preserve reference equality when nothing changed — cheap
  // subscribe-listener sameness check for hosts that memoize.
  if (kept.length === selection.rows.length) return selection;
  return { rows: kept };
}
