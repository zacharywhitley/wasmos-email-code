// Re-export the WIT-derived type surface from @wasmos/protocol/viz so
// downstream code depends on `@wasmos/visualization` for both the
// runtime AND the types, without a second @wasmos/protocol import.
//
// Every type here is a proper wire-type mirror of the WIT records in
// wit/deps/wasmos-viz/visualization.wit. See D-018 property 4 for the
// portability commitment this shape encodes.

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
} from "@wasmos/protocol/viz";
