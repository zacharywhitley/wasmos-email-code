// @wasmos/dataset-ducklink — WasmOS-native @wasmos/dataset provider
// backed by the DuckLink wasip2 component. WIT-typed access to
// `duckdb:component/database`; the same wasm binary runs native
// under wasmtime and in-browser via the wasm-cm runtime-guest
// driver (`@tegmentum/wasmos-browser` + host-provider bridge from
// `@wasmos/runtime-guest-bridge`). See D-018 §Consequences and
// D-019 for the "WIT is the contract; wasm is one implementation
// strategy" story this package exemplifies.
//
// Barrel export. `createDuckLinkDataset` boots the wasip2 component
// through the runtime-guest driver and returns a JS-side `Dataset`
// handle implementing the wire `query` / `subscribe` / `apply`
// shape.
//
// See `ducklink-store.ts` for the API surface + implementation and
// `README.md` for the browser boot story + extension composition
// follow-up.

export {
  createDuckLinkDataset,
  makeDuckLinkDatasetFromDatabase,
  wrapEmittedDatabase,
  lowerParameters,
  parameterToDuckvalue,
  queryResultToDataset,
  logicalToColumnType,
  duckvalueToCell,
  diffDatasets,
  DEFAULT_POLL_INTERVAL_MS,
  DuckLinkInstantiationError,
  DuckLinkQueryError,
} from "./ducklink-store.js";
export type {
  DuckLinkDataset,
  DuckLinkDatasetOptions,
  DuckLinkDatabase,
  DuckLinkPreparedStatement,
  DuckLinkQueryResult,
  DuckLinkColumnDef,
  DuckLinkLogicalType,
  DuckLinkDuckvalue,
  DuckLinkResult,
  DuckLinkDuckerror,
  AdapterOptions,
} from "./ducklink-store.js";
