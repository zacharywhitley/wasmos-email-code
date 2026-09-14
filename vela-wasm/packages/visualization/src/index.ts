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
// Chart palette lives in ./vela-chart.ts so the subpath export is
// tree-shakeable, but the type shapes are re-exported at the barrel
// for hosts that want to synthesise a palette without importing the
// custom element itself (a Wasm-side renderer, an SSR wrapper).
export type {
  ChartPalette,
  ChartThemeLike,
  CompiledVisualizationLike,
} from "./vela-chart.js";
export { paletteFromTheme } from "./vela-chart.js";
