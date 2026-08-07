// @wasmos/dataset — D-018 Phase-2 dataset runtime.
//
// This barrel re-exports the public surface. The mock provider
// lives at "@wasmos/dataset/mock" as a subpath so a caller that
// only wants the type / helper surface (a production wiring
// against a Wasm-hosted provider) doesn't drag it in. The
// `subscribeToChart` helper lives at
// "@wasmos/dataset/vela-chart" — same rationale — so consumers of
// only the low-level `Dataset` shape don't pay for the chart
// glue.

export {
  subscribeWithCallbacks,
  toError,
} from "./runtime.js";
export type {
  Dataset,
  SubscribeCallbacks,
  Subscription,
} from "./runtime.js";
export type {
  Cell,
  Column,
  ColumnType,
  Dataset as VizDataset,
  DatasetError,
  DecimalPayload,
  Delta,
  NamedParameter,
  ParameterValue,
  QueryParams,
  QuerySpec,
  Row,
  ScalarCell,
  ScalarParameter,
  SubscriptionInstance,
  SubscriptionUpdate,
  WasmosDatasetDataset,
} from "./types.js";
