// Re-export the WIT-derived type surface from @wasmos/protocol/dataset
// so downstream code depends on `@wasmos/dataset` for both the
// runtime AND the types, without a second @wasmos/protocol import.
//
// Every type here is a proper wire-type mirror of the WIT records in
// wit/deps/wasmos-dataset/dataset.wit. See D-018 property 2 for the
// portability commitment this shape encodes.

export type {
  ApplyOp,
  ApplyResult,
  ApplySpec,
  ColumnValue,
  DatasetError,
  DeleteSpec,
  InsertSpec,
  NamedParameter,
  ParameterValue,
  QueryParams,
  QuerySpec,
  ScalarParameter,
  SubscriptionInstance,
  SubscriptionUpdate,
  UpdateSpec,
  UpsertSpec,
  VizDataset,
  WasmosDatasetDataset,
} from "@wasmos/protocol/dataset";

// Re-export the viz payload types too — subscribers wire
// `subscription-update::initial` payloads into
// `visualization.setData(data: Dataset)` and
// `subscription-update::delta-update` payloads into
// `visualization.applyDelta(delta: Delta)`. Re-exporting keeps the
// consumer's import list short.
export type {
  Cell,
  Column,
  ColumnType,
  Dataset,
  DecimalPayload,
  Delta,
  Row,
  ScalarCell,
} from "@wasmos/protocol/viz";
