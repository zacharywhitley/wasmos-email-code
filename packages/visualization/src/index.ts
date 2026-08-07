// @wasmos/visualization — D-018 Phase-1 visualization runtime.
//
// This barrel re-exports the public surface. The <vela-chart>
// custom element lives at "@wasmos/visualization/vela-chart" as a
// subpath so a caller that only wants the runtime (a wasm-hosted
// renderer, a React wrapper) doesn't drag D3 into their bundle.

export {
  applyDeltaToDataset,
  createVisualization,
  filterSelectionAgainstDataset,
  rowsEqual,
} from "./runtime.js";
export type {
  Visualization,
  VisualizationEvent,
  VisualizationEventKind,
  VisualizationListener,
  VisualizationRuntime,
  VisualizationState,
} from "./runtime.js";
export type {
  Cell,
  Column,
  ColumnType,
  Dataset,
  Delta,
  Dimensions,
  Row,
  Selection,
  WasmosVizVisualization,
} from "./types.js";
