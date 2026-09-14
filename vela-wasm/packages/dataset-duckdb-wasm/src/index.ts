// @wasmos/dataset-duckdb-wasm — browser-side DuckDB provider for the
// D-018 Phase-2/3 dataset ABI.
//
// Barrel export. `createDuckDbWasmDataset` boots an AsyncDuckDB in a
// worker-hosted wasm module and returns a JS-side `Dataset` handle
// implementing the wire `query` / `subscribe` / `apply` shape.
//
// See `duckdb-wasm-store.ts` for the API surface + implementation.

export {
  createDuckDbWasmDataset,
  makeDuckDbWasmDatasetFromConnection,
  DEFAULT_POLL_INTERVAL_MS,
} from "./duckdb-wasm-store.js";
export type {
  DuckDbWasmDataset,
  DuckDbWasmDatasetOptions,
  DuckDbWasmBundleShape,
  DuckDbLikeConnection,
  DuckDbLikePreparedStatement,
  DuckDbLikeResult,
} from "./duckdb-wasm-store.js";
