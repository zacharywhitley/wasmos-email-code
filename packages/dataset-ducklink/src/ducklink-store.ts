// Browser-side DuckLink provider for the D-018 Phase-2/3 dataset ABI —
// D-019's "WIT is the contract; wasm is one implementation strategy"
// thesis in production.
//
// Central design shape:
//
//   `createDuckLinkDataset({ corePath?, sqlSeed?, pollIntervalMs?, ... })`:
//
//     1. Fetches the DuckLink core wasip2 component
//        (`ducklink_core.wasm`) from a URL served by the same host
//        (default `/ducklink_core.wasm`; the dashboard demo's build
//        script copies the file into its `public/` at build time).
//     2. Boots wasm-cm's portable `wasmcm_runtime_guest.wasm`
//        interpreter via `@tegmentum/wasmos-browser`'s
//        `bootRuntimeGuest` — returns a driver speaking the
//        runtime-guest C-ABI (parseComponent / registerHostProvider
//        / instantiateWithImports / callExport). No jco transpile
//        step; no wasi-polyfill plugin surface.
//     3. Registers WASI + tvm:memory + duckdb:extension host
//        providers via `registerHostProviders` (WIT-typed shim
//        emitted alongside the world bindings) with implementations
//        supplied by `@wasmos/runtime-guest-bridge` (the shared
//        WASI byte-frame provider + resource-lifecycle bridge).
//     4. Parses the component bytes through the driver and
//        instantiates with the registered provider handles.
//     5. Binds the export surface via `bindRuntimeGuest(driver,
//        instanceHandle)`; pulls the `duckdb:component/database`
//        interface off the returned api object.
//     6. Opens an in-memory connection, optionally executes
//        `sqlSeed` statements at boot — the `CREATE TABLE ... ;
//        INSERT INTO ...` bootstrap the vela-dashboard demo uses
//        to seed its two tables.
//     7. Returns a `DuckLinkDataset` implementing the shipped
//        `Dataset` interface (`query` / `subscribe` / `apply`).
//
//   The `subscribe(spec)` verb runs the same poll+diff pattern as
//   the Rust reference in `crates/wasmos-dataset-duckdb` and the
//   sibling `@wasmos/dataset-duckdb-wasm` package:
//
//     - Execute the query at construction; emit the snapshot as the
//       first `initial` update.
//     - Every `DEFAULT_POLL_INTERVAL_MS` (250 ms — matches the Rust
//       reference's `DEFAULT_POLL_INTERVAL`), re-execute.
//     - Diff against the previously observed snapshot with full-row
//       structural equality — emit a `delta-update` when the diff is
//       non-empty.
//     - `close()` cancels the interval and drops the subscriber; no
//       further updates fire.
//
//   Named-param binding (`$name`) is preprocessed into positional
//   `?N` bind positions (WIT `prepared-statement.execute` takes a
//   `list<duckvalue>` — positional-only), and every `?` or `$name`
//   placeholder in the SQL is rewritten to the DuckDB positional
//   dollar form (`$1`, `$2`, ...) that the C-API's `prepare` binds
//   from. Rich Phase-3 cell types (list / blob / decimal) are
//   marshalled through the WIT `duckvalue` variant.
//
//   `apply(spec)` supports the same four write ops the JS mock ships
//   (insert / upsert / update / delete) by lowering each op to a
//   DuckDB SQL statement. It computes the DBSP-shaped delta by
//   snapshotting the target table before + after the mutation and
//   diffing — same shape the Rust reference and dataset-duckdb-wasm
//   produce.
//
// Not attempted:
//   - No transactional grouping across `apply` calls.
//   - No `duckdb:extension` composition — the 189 loadable extensions
//     ducklink ships are available in the same shape a native host
//     drives; this package's plain-query path doesn't wire the
//     extension host. Follow-up landing scope.
//   - No push subscription (a DBSP-native provider is the Phase-3
//     candidate that unlocks push; this provider polls).
//
// Testable shape: `makeDuckLinkDatasetFromDatabase(db, opts)` — a
// caller (usually a test) can construct a `DuckLinkDatabase` mock
// that satisfies the minimal `open` / `close` / `execute` / `prepare`
// shape and exercise the adapter without booting the real wasm
// component. The `createDuckLinkDataset` factory boots the real
// wasip2 component via wasi-polyfill and delegates to the same
// adapter.

import type { Dataset, Subscription } from "@wasmos/dataset";
import type {
  ApplyResult,
  ApplySpec,
  Cell,
  ColumnType,
  Column,
  ColumnValue,
  DecimalPayload,
  Delta,
  ParameterValue,
  QueryParams,
  QuerySpec,
  Row,
  ScalarCell,
  ScalarParameter,
  SubscriptionUpdate,
  VizDataset,
} from "@wasmos/dataset";

// ---------------------------------------------------------------------------
// Public config types
// ---------------------------------------------------------------------------

/**
 * Poll cadence for `subscribe` — 250 ms. Chosen to match
 * `crates/wasmos-dataset-duckdb`'s `DEFAULT_POLL_INTERVAL` and the
 * sibling `@wasmos/dataset-duckdb-wasm` package.
 */
export const DEFAULT_POLL_INTERVAL_MS = 250;

/**
 * Optional configuration for `createDuckLinkDataset`.
 *
 * `corePath` overrides the default `/ducklink_core.wasm` URL the
 * factory `fetch`es to obtain the wasip2 component. Overridable so
 * consumers can serve the wasm from a CDN, a versioned path, or a
 * `import.meta.url`-derived relative URL.
 *
 * `sqlSeed` runs at boot before the returned handle is usable — every
 * statement executes in order against the fresh connection. Empty or
 * omitted = no seeding.
 *
 * `pollIntervalMs` overrides the subscription poll cadence; defaults
 * to `DEFAULT_POLL_INTERVAL_MS`.
 *
 * `instantiationTimeoutMs` (best-effort) upper bound on the wasi-
 * polyfill instantiate step. Default: 60 000. The DuckLink core wasm
 * is ~43 MB — a slow instantiate can wedge boot indefinitely without
 * this guard.
 */
export interface DuckLinkDatasetOptions {
  corePath?: string;
  sqlSeed?: string[];
  pollIntervalMs?: number;
  instantiationTimeoutMs?: number;
}

/**
 * A `Dataset` handle backed by an in-browser DuckLink wasip2
 * component. Exposes the shipped `Dataset` shape verbatim plus a
 * `close()` hook that closes the underlying connection and drops
 * the component instance.
 */
export interface DuckLinkDataset extends Dataset {
  /**
   * Close the underlying connection. Every live subscription is
   * drained first (each `.next()` resolves to `null`). Idempotent —
   * a second call is a no-op.
   */
  close(): Promise<void>;
}

// ---------------------------------------------------------------------------
// Error surface — narrow so callers can `switch` on `.name`.
// ---------------------------------------------------------------------------

export class DuckLinkInstantiationError extends Error {
  override readonly name = "DuckLinkInstantiationError";
}

export class DuckLinkQueryError extends Error {
  override readonly name = "DuckLinkQueryError";
  readonly sql: string;
  constructor(message: string, sql: string) {
    super(message);
    this.sql = sql;
  }
}

// ---------------------------------------------------------------------------
// The WIT-derived database surface — the subset of `duckdb:component/database`
// the adapter consumes. `createDuckLinkDataset` obtains the real thing
// via wasi-polyfill; tests inject a mock.
// ---------------------------------------------------------------------------

/**
 * Column shape a WIT `columndef` marshals to.
 */
export interface DuckLinkColumnDef {
  name: string;
  logical: DuckLinkLogicalType;
}

/**
 * The WIT `logicaltype` variant, mirrored just for the tags the
 * adapter consumes to map into the shipped `ColumnType`. Every DuckDB
 * primitive type maps here; complex types (`interval` / `uuid` /
 * `complex` / etc.) fall back to `string-type` via the adapter's
 * `logicalToColumnType` mapper.
 */
export type DuckLinkLogicalType =
  | { tag: "boolean" }
  | { tag: "int64" }
  | { tag: "uint64" }
  | { tag: "float64" }
  | { tag: "text" }
  | { tag: "blob" }
  | { tag: "int32" }
  | { tag: "timestamp" }
  | { tag: "int8" }
  | { tag: "int16" }
  | { tag: "uint8" }
  | { tag: "uint16" }
  | { tag: "uint32" }
  | { tag: "float32" }
  | { tag: "date" }
  | { tag: "time" }
  | { tag: "timestamptz" }
  | { tag: "decimal"; val: { width: number; scale: number } }
  | { tag: "interval" }
  | { tag: "uuid" }
  | { tag: "hugeint" }
  | { tag: "uhugeint" }
  | { tag: "complex"; val: string };

/**
 * The WIT `duckvalue` variant. Every DuckDB primitive lands as a
 * distinct tag; the adapter maps between this and the shipped
 * `Cell` / `ParameterValue` shapes via `duckvalueToCell` /
 * `parameterToDuckvalue`.
 */
export type DuckLinkDuckvalue =
  | { tag: "null" }
  | { tag: "boolean"; val: boolean }
  | { tag: "int64"; val: bigint }
  | { tag: "uint64"; val: bigint }
  | { tag: "float64"; val: number }
  | { tag: "text"; val: string }
  | { tag: "blob"; val: number[] }
  | { tag: "int32"; val: number }
  | { tag: "timestamp"; val: bigint }
  | { tag: "int8"; val: number }
  | { tag: "int16"; val: number }
  | { tag: "uint8"; val: number }
  | { tag: "uint16"; val: number }
  | { tag: "uint32"; val: number }
  | { tag: "float32"; val: number }
  | { tag: "date"; val: number }
  | { tag: "time"; val: bigint }
  | { tag: "timestamptz"; val: bigint }
  | { tag: "decimal"; val: { lower: bigint; upper: bigint; width: number; scale: number } }
  | { tag: "interval"; val: { months: number; days: number; micros: bigint } }
  | { tag: "uuid"; val: { hi: bigint; lo: bigint } }
  | { tag: "hugeint"; val: { lower: bigint; upper: bigint } }
  | { tag: "uhugeint"; val: { lower: bigint; upper: bigint } }
  | { tag: "complex"; val: { typeExpr: string; json: string } };

export interface DuckLinkQueryResult {
  columns: DuckLinkColumnDef[];
  rows: DuckLinkDuckvalue[][];
}

export type DuckLinkResult<T> =
  | { tag: "ok"; val: T }
  | { tag: "err"; val: DuckLinkDuckerror | string };

/**
 * The normalised `{message}`-shaped error the adapter consumes. The
 * emitted wit-js-bindgen output surfaces DuckDB failures as a
 * `variant duckerror { invalidargument(string), unsupported(string),
 * invalidstate(string), io(string), internal(string) }`; the shim in
 * `wrapEmittedDatabase` folds that into this record so downstream
 * error-mapping (`DuckLinkQueryError`, seed-failure surfacing) speaks
 * one shape.
 *
 * `kind` preserves the original variant arm tag so callers who care
 * about the failure class (e.g. distinguishing a user-visible SQL
 * `invalidargument` from an `internal` bug) can `switch (err.kind)`
 * without parsing the `message` prefix. `message` is the concatenated
 * `"<kind>: <arm-payload>"` string — kept as the human-readable
 * default for logs + `Error` construction.
 *
 * A subset of the emitted err arms (`database.open`, `register-
 * extension`) return `result<_, string>` rather than
 * `result<_, duckerror>` — those flow through unchanged as bare
 * strings, hence the `DuckLinkDuckerror | string` union on the
 * result-err arm.
 */
export interface DuckLinkDuckerror {
  kind?: string;
  message: string;
}

/**
 * `T` or `Promise<T>` — mocks return sync results, the real
 * runtime-guest-emitted bindings are `async` (they `await
 * driver.callExport` internally) so the adapter has to handle both.
 * Callers `await` the return; awaiting a sync value is a no-op.
 */
export type MaybePromise<T> = T | Promise<T>;

/**
 * The minimal component-boundary surface the adapter consumes.
 * Mirrors the WIT `duckdb:component/database` interface. Real
 * bindings satisfy this shape via structural typing.
 *
 * Method returns are `MaybePromise<...>` so:
 *
 *   - Test mocks (see `ducklink-store.test.ts::makeMockDatabase`)
 *     can stay synchronous — the sync mocks under happy-dom don't
 *     need a real wasm boot.
 *   - The real emitted bindings from
 *     `bindings-runtime-guest/libduckdb.runtime-guest.mjs` are
 *     `async` functions returning `Promise<DuckLinkResult<...>>`;
 *     `wrapEmittedDatabase` passes those through.
 *
 * Downstream adapter code (`runQuery`, `runApplyOp`, seed
 * execution in `createDuckLinkDataset`) always `await`s the return.
 */
export interface DuckLinkDatabase {
  open(path?: string | undefined): MaybePromise<DuckLinkResult<unknown>>;
  close(conn: unknown): MaybePromise<void>;
  execute(conn: unknown, sql: string): MaybePromise<DuckLinkResult<DuckLinkQueryResult>>;
  prepare(conn: unknown, sql: string): MaybePromise<DuckLinkResult<DuckLinkPreparedStatement>>;
}

export interface DuckLinkPreparedStatement {
  parameterCount?: () => number;
  execute(params: DuckLinkDuckvalue[]): MaybePromise<DuckLinkResult<DuckLinkQueryResult>>;
  drop?(): MaybePromise<void>;
  [Symbol.dispose]?(): MaybePromise<void>;
}

// ---------------------------------------------------------------------------
// Public factory — boots the real ducklink core wasip2 component
// ---------------------------------------------------------------------------

/**
 * Boot a DuckLink core wasip2 component + open a connection + seed
 * it, and return a `Dataset` handle that satisfies the D-018
 * Phase-2/3 `Dataset` interface.
 *
 * Fetches the wasm from `options.corePath` (default
 * `/ducklink_core.wasm`) and drives it through wasm-cm's portable
 * runtime-guest interpreter (loaded via `@tegmentum/wasmos-browser`).
 * WASI + tvm:memory + duckdb:extension host imports are satisfied
 * by `@wasmos/runtime-guest-bridge`'s byte-frame provider
 * factories, then wired into the emitted `registerHostProviders`
 * shim. The exported `duckdb:component/database` interface is
 * bound via `bindRuntimeGuest(driver, instanceHandle)`.
 *
 * Dynamic-imports the runtime-guest boot chain so a bundler ships
 * this file (and any importer) without paying the driver +
 * runtime-guest wasm cost at first paint — the boot chain only
 * loads on the first `createDuckLinkDataset` call.
 */
export async function createDuckLinkDataset(
  options: DuckLinkDatasetOptions = {},
): Promise<DuckLinkDataset> {
  const corePath = options.corePath ?? "/ducklink_core.wasm";
  const timeoutMs = options.instantiationTimeoutMs ?? 60_000;

  // Fetch the wasip2 component bytes first — any transport / 404
  // error surfaces here (before we invest in the boot chain setup).
  const resp = await fetch(corePath);
  if (!resp.ok) {
    throw new DuckLinkInstantiationError(
      `createDuckLinkDataset: failed to fetch ${JSON.stringify(corePath)} (status ${resp.status} ${resp.statusText})`,
    );
  }
  const componentBytes = new Uint8Array(await resp.arrayBuffer());

  // Load the runtime-guest boot chain + emitted bindings + host-
  // provider bridge. Using `import()` here rather than static
  // imports so a bundler that ships this package can code-split
  // the runtime-guest chunks off the shell entry (the interpreter
  // wasm binary is ~1.8 MB, and the emitted bindings pull in the
  // full byte-frame codec).
  //
  // The nested `import(nested)` pattern with a static-string arg
  // lets Vite statically discover the imported modules + their
  // transitive dep graph. A truly dynamic `import(varName)` would
  // lose that discovery.
  // Dynamic-import with literal-string specifiers so Vite / Rollup /
  // esbuild can statically resolve them at build time (variable-held
  // specifiers were previously used to skip static resolution but
  // broke browser boot — nfr1's Playwright probe surfaced
  // `TypeError: Failed to resolve module specifier
  // '@tegmentum/wasmos-browser'` at this callsite). The `makeDuckLink
  // DatasetFromDatabase` seam remains the vitest mock point, so tests
  // never enter this function body regardless of import shape.
  const [wasmosBrowserMod, runtimeGuestWasmUrlMod, bindingsMod, bridgeMod] =
    await Promise.all([
      import("@tegmentum/wasmos-browser"),
      import("@tegmentum/wasmos-browser/runtime-guest.wasm?url"),
      import("./bindings-runtime-guest/libduckdb.runtime-guest.mjs"),
      import("@wasmos/runtime-guest-bridge"),
    ]);

  // Boot the runtime-guest interpreter. The URL export is served
  // as a static asset by the bundler; `bootRuntimeGuestFromUrl`
  // fetches the raw bytes + wires the wasm-cm host-side WIT
  // imports (transport + embedder-callbacks) inside the driver.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const bootRuntimeGuestFromUrl = (wasmosBrowserMod as any).bootRuntimeGuestFromUrl as (
    url: string,
  ) => Promise<{ driver: RuntimeGuestDriver }>;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const runtimeGuestUrl = (runtimeGuestWasmUrlMod as { default: string }).default;

  let driver: RuntimeGuestDriver;
  try {
    const boot = await withTimeout(
      bootRuntimeGuestFromUrl(runtimeGuestUrl),
      timeoutMs,
      `runtime-guest boot exceeded ${timeoutMs} ms`,
    );
    // `@tegmentum/wasmos-browser` now exposes `registerRouter` as a
    // driver instance method (delegating to the same module-level
    // `embedder-callbacks-impl` registry that its standalone export
    // uses), so the runtime-guest emitter's `registerHostProviders(
    // driver, impls)` contract — `driver.registerRouter(providerHandle,
    // callback)` — is satisfied out of the box. Guard against an older
    // wasmos-browser build that pre-dates that surfacing with a
    // targeted error rather than a mystifying "driver.registerRouter
    // is not a function" deep inside the emitted binding.
    if (typeof (boot.driver as { registerRouter?: unknown }).registerRouter !== "function") {
      throw new DuckLinkInstantiationError(
        "createDuckLinkDataset: @tegmentum/wasmos-browser boot did not " +
          "return a driver with a `registerRouter` method — the runtime-" +
          "guest emitter's provider router cannot be bound. Update " +
          "wasmos-browser to a build that exposes registerRouter on the " +
          "driver (see wit-js-bindgen@f3-driver-registerrouter).",
      );
    }
    driver = boot.driver;

    // nj2 wall — serialize concurrent `callExport` invocations against
    // the runtime-guest instance. Under JSPI mode the underlying
    // export is `WebAssembly.promising`-wrapped so a call that
    // suspends on a host callback yields the JS event loop; a second
    // caller (e.g. the next dashboard-panel subscribe() poll firing
    // in the same microtask flush) that enters `callExport` while the
    // first is still parked trips wasm-cm's cross-instance-nesting
    // guard (`ReentrancyGuard::try_enter` in `crates/wasmcm-runtime/
    // src/reentrancy.rs`) — the guard sees the DuckLink instance
    // already in the active set and rejects with
    // `reentry into instance #N rejected (cross-instance-nesting)`.
    //
    // The @wasmos/sdk `LiveInstance.callChain` closes the same race
    // for its consumers (packages/sdk/src/instantiate.ts §"Serialize
    // concurrent callExport invocations"); dataset-ducklink drives
    // the raw runtime-guest driver directly (no LiveInstance), so we
    // reproduce the per-instance queue at the driver-proxy layer.
    // Every path that reaches the wasm — the boot factory's `open` /
    // seed `execute`, `wrapEmittedDatabase`'s runtime methods, the
    // emitted prepared-statement `execute` / resource-drop, subscribe
    // poll loops — flows through a single promise chain so wasm-cm
    // never observes two concurrent entries into the same instance.
    //
    // Pre-empt-class exports (D-009 follow-up; SDK `classifyExport`
    // classes byte-prefix `cancel-` as `preempt`) would bypass this
    // queue in @wasmos/sdk. DuckLink's export surface has no
    // cancel-* names, so a blanket serialisation is correct here.
    //
    // The wrap itself is factored into
    // `@wasmos/runtime-guest-bridge`'s `serializeDriverCallExport` —
    // the raw-driver escape hatch for the same pattern SDK
    // `LiveInstance.callChain` implements for its consumers.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const serializeDriverCallExport = (bridgeMod as any)
      .serializeDriverCallExport as (driver: RuntimeGuestDriver) => void;
    serializeDriverCallExport(driver);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    throw new DuckLinkInstantiationError(
      `createDuckLinkDataset: runtime-guest boot failed: ${msg}`,
    );
  }

  // Compose the imports the DuckLink core needs. Every component-
  // level import must be satisfied for `instantiateWithImports`; the
  // runtime rejects both missing names and stray provider names that
  // do not match a declared import.
  //
  // The bindings live in `bindings-runtime-guest/libduckdb.runtime-
  // guest.mjs`, generated by `just gen-ducklink` from the shipped
  // `ducklink_core.wasm` binary (see the recipe's docstring for
  // why: the ducklink WIT source occasionally races ahead of the
  // built wasm, and driving the bindings from the wasm keeps import
  // names in lockstep). The interface set below therefore reflects
  // whichever ducklink build is currently staged in the sibling
  // checkout's `web/public/ducklink_core.wasm` — today that is:
  //
  //   * `duckdb:component/host-extension-loader`
  //   * `duckdb:component/extension-loader-hooks`
  //   * `duckdb:extension/{types,column-types,callback-dispatch,
  //     storage-host,index-host,collation-host,pragma-host,
  //     parser-host,optimizer-host,files-host,
  //     table-stream-host}@4.0.0`
  //   * `tvm:memory/{types,manager,bytes}@0.1.0`
  //   * `wasi:{cli/*,clocks/*,filesystem/*,io/*,random/*}@0.2.9`
  //
  // The extension-* + host-* + tvm:memory + duckdb:extension/*
  // imports are stubbed with throw-on-call handlers — the plain-
  // query path the Dataset shape exercises does not reach any of
  // them. WASI imports flow through the standard polyfill bundle
  // (see `createStandardPolyfill`); the polyfill's version-agnostic
  // resolver satisfies the wasm's `@0.2.9` queries from plugins
  // registered at `@0.2.0`.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const createStandardPolyfill = (bridgeMod as any)
    .createStandardPolyfill as (opts: {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    filesystem?: { preopens?: Array<{ path: string }>; mkdirs?: string[] };
    environment?: Record<string, string>;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
  }) => Promise<unknown>;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const createWasiProvidersWithLifecycle = (bridgeMod as any)
    .createWasiProvidersWithLifecycle as (opts: {
    polyfill?: unknown;
    interfaces?: readonly string[];
    resultShapes?: Readonly<Record<string, Readonly<Record<string, "result">>>>;
  }) => Promise<{
    impls: Record<string, unknown>;
    dropDispatchers: unknown;
    missing: string[];
    denied: string[];
  }>;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const wireDropDispatchers = (bridgeMod as any).wireDropDispatchers as (
    driver: unknown,
    instanceHandle: number,
    dispatchers: unknown,
    options: {
      resolveTypeIdx: (iface: string, resource: string) => number | undefined;
      isResourceImported?: (iface: string, resource: string) => boolean;
    },
  ) => {
    dispose: () => void;
    unresolved: Array<{ interfaceName: string; resourceName: string }>;
    notImported: Array<{ interfaceName: string; resourceName: string }>;
    wired: number;
  };
  // FU-1 (2026-08-15) — resolver built from `driver.introspect()`'s
  // `resources: [{name, typeIdx}]` array, closing the loop the
  // no1-era `resolveTypeIdx: () => undefined` stub was waiting on.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const buildResolveTypeIdxFromIntrospect = (bridgeMod as any)
    .buildResolveTypeIdxFromIntrospect as (
    introspect: { imports: unknown } | null | undefined,
  ) => (iface: string, resource: string) => number | undefined;
  // Companion predicate: distinguishes a walker gap ("imported, but no
  // typeIdx" — warn-worthy) from a componentize-js subtype ("not
  // imported at all" — silent no-op). Without this, every polyfill
  // drop dispatcher for a resource the compiled component doesn't use
  // would land in `unresolved` and produce a false-positive leak
  // warning.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const buildIsResourceImportedFromIntrospect = (bridgeMod as any)
    .buildIsResourceImportedFromIntrospect as (
    introspect: { imports: unknown } | null | undefined,
  ) => (iface: string, resource: string) => boolean;
  // bytecodealliance/wasm-tools#2618 companion — builds the sister
  // `funcIdx -> name` resolver off the same introspect JSON, so
  // the router keys dispatch off names instead of positions.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const buildResolveFuncNamesFromIntrospect = (bridgeMod as any)
    .buildResolveFuncNamesFromIntrospect as (
    introspect: { imports: unknown } | null | undefined,
  ) => (iface: string) => string[] | undefined;

  // Wasi interface set the built `ducklink_core.wasm` currently
  // imports. Tagged @0.2.9 to match the ducklink build; the
  // polyfill's version-agnostic matcher serves them from
  // @0.2.0-registered plugins.
  const wasiInterfaces: readonly string[] = [
    "wasi:cli/environment@0.2.9",
    "wasi:cli/exit@0.2.9",
    "wasi:cli/stdin@0.2.9",
    "wasi:cli/stdout@0.2.9",
    "wasi:cli/stderr@0.2.9",
    "wasi:cli/terminal-input@0.2.9",
    "wasi:cli/terminal-output@0.2.9",
    "wasi:cli/terminal-stdin@0.2.9",
    "wasi:cli/terminal-stdout@0.2.9",
    "wasi:cli/terminal-stderr@0.2.9",
    "wasi:clocks/monotonic-clock@0.2.9",
    "wasi:clocks/wall-clock@0.2.9",
    "wasi:filesystem/preopens@0.2.9",
    "wasi:filesystem/types@0.2.9",
    "wasi:io/error@0.2.9",
    "wasi:io/poll@0.2.9",
    "wasi:io/streams@0.2.9",
    "wasi:random/random@0.2.9",
    "wasi:random/insecure-seed@0.2.9",
  ];

  const polyfill = await createStandardPolyfill({
    // Mirrors the DuckLink web-demo boot: writable in-memory `/`
    // preopen + a pre-created `/.duckdb` so DuckDB's non-recursive
    // `CreateDirectory` succeeds on `LOAD`.
    filesystem: {
      preopens: [{ path: "/" }],
      mkdirs: ["/.duckdb"],
    },
  });
  // FU-4 Path B: hand the emitter's declared-return-shape map to the
  // bridge so the throws-on-error wrap keys off the WIT contract for
  // this binding instead of the structural fallback. The export is
  // always present (empty `{}` for pre-Path-B bindings — see the
  // `IMPORT_RESULT_SHAPES` comment in `libduckdb.runtime-guest.mjs`).
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const resultShapes = (bindingsMod as any).IMPORT_RESULT_SHAPES as
    | Readonly<Record<string, Readonly<Record<string, "result">>>>
    | undefined;
  const wasiBundle = await createWasiProvidersWithLifecycle({
    polyfill,
    interfaces: wasiInterfaces,
    resultShapes,
  });
  const wasiImpls = wasiBundle.impls;
  const dropDispatchers = wasiBundle.dropDispatchers;

  // Stubs for every duckdb:extension/*@5.0.0 + tvm:memory import
  // the built wasm declares. Each throw-on-call target surfaces a
  // legible error if the plain-query path unexpectedly reaches one
  // of them (extension loading isn't wired in this landing).
  const duckdbStubImpls: Record<string, unknown> = {
    "duckdb:component/host-extension-loader": {
      requestLoad: () => false,
    },
    "duckdb:component/extension-loader-hooks": {
      getPendingRegistrations: () => ({
        scalars: [],
        tables: [],
        aggregates: [],
        macros: [],
        replacementScans: [],
        logicalTypes: [],
        casts: [],
      }),
    },
    // `duckdb:extension/types@5.0.0` + `column-types@5.0.0` are
    // typedef-only interfaces (no functions) — the emitted
    // `registerHostProviders` still allocates provider slots for
    // them; empty impl objects are fine.
    "duckdb:extension/types@5.0.0": {},
    "duckdb:extension/column-types@5.0.0": {},
    "duckdb:extension/callback-dispatch@5.0.0": {
      callScalarBatchCol: () => { throw new Error("callbacks unavailable"); },
      callAggregateCol: () => { throw new Error("callbacks unavailable"); },
      callCastCol: () => { throw new Error("callbacks unavailable"); },
      callScalar: () => { throw new Error("callbacks unavailable"); },
      callTable: () => { throw new Error("callbacks unavailable"); },
      callPragma: () => { throw new Error("callbacks unavailable"); },
    },
    "duckdb:extension/collation-host@5.0.0": {
      collationList: () => [],
    },
    "duckdb:extension/files-host@5.0.0": {
      fileOpen: () => ({ tag: "err", val: "files-host not wired" }),
      fileRead: () => ({ tag: "err", val: "files-host not wired" }),
      fileClose: () => ({ tag: "err", val: "files-host not wired" }),
    },
    "duckdb:extension/index-host@5.0.0": {
      indexTypeList: () => [],
      indexCreate: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
      indexAppend: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
      indexBuild: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
      indexSearch: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
      indexDrop: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
    },
    "duckdb:extension/optimizer-host@5.0.0": {
      optimizerList: () => [],
      callOptimize: () => ({ tag: "err", val: { tag: "internal", val: "optimizer-host not wired" } }),
    },
    "duckdb:extension/parser-host@5.0.0": {
      parserList: () => [],
      callParse: () => ({ tag: "err", val: { tag: "internal", val: "parser-host not wired" } }),
    },
    "duckdb:extension/pragma-host@5.0.0": {
      pragmaList: () => [],
    },
    // `storageListTypes` is pulled lazily before every query so the
    // core can register a wasm StorageExtension for each ATTACH `TYPE`
    // name a component declared via `register-storage`. The plain-
    // query path attaches no foreign catalogs, so the list is empty
    // and no downstream `storage*` routing (attach / list-tables /
    // scan / txn / DML) ever fires. Those routers are unreachable
    // but must exist for the emitter's missing-impl guard — each
    // returns a legible internal error if the core ever calls them.
    "duckdb:extension/storage-host@5.0.0": {
      storageListTypes: () => [],
      storageAttach: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageListTables: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageTableColumns: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageScanOpen: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageScanNext: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageScanClose: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageBeginTransaction: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageCommitTransaction: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageRollbackTransaction: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageCreateTable: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageInsertRows: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageDeleteRows: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
      storageUpdateRows: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    },
    // `filterableTableList` is pulled lazily before every query so the
    // core can register any streaming + filter-pushdown TableFunctions
    // a component declared via `table-stream.register-filterable-
    // table`. The plain-query path doesn't register any, so the list
    // is empty; the open/next/close routers are unreachable but must
    // exist for the emitter's missing-impl guard — they return a
    // legible internal error if the core ever calls them.
    "duckdb:extension/table-stream-host@5.0.0": {
      filterableTableList: () => [],
      tsOpenFiltered: () => ({ tag: "err", val: { tag: "internal", val: "table-stream-host not wired" } }),
      tsNext: () => ({ tag: "err", val: { tag: "internal", val: "table-stream-host not wired" } }),
      tsClose: () => ({ tag: "err", val: { tag: "internal", val: "table-stream-host not wired" } }),
    },
    "tvm:memory/types@0.1.0": {},
    "tvm:memory/bytes@0.1.0": {
      read: () => { throw new Error("tvm:memory/bytes not wired"); },
      write: () => { throw new Error("tvm:memory/bytes not wired"); },
    },
    "tvm:memory/manager@0.1.0": {
      createRegion: () => { throw new Error("tvm:memory/manager not wired"); },
      destroyRegion: () => { throw new Error("tvm:memory/manager not wired"); },
      alloc: () => { throw new Error("tvm:memory/manager not wired"); },
      dealloc: () => { throw new Error("tvm:memory/manager not wired"); },
      describeRegion: () => { throw new Error("tvm:memory/manager not wired"); },
    },
  };

  const impls = { ...wasiImpls, ...duckdbStubImpls };

  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const registerHostProviders = (bindingsMod as any).registerHostProviders as (
    driver: RuntimeGuestDriver,
    impls: Record<string, unknown>,
    opts?: {
      resolveFuncNames?: (iface: string) => string[] | undefined;
    },
  ) => Record<string, number>;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const bindRuntimeGuest = (bindingsMod as any).bindRuntimeGuest as (
    driver: RuntimeGuestDriver,
    instanceHandle: number,
  ) => Record<string, unknown>;

  // Late-bound name-keyed router resolver
  // (bytecodealliance/wasm-tools#2618). Populated after
  // instantiate below when the driver's `introspect(instanceHandle)`
  // becomes callable. The emitter's router callbacks resolve
  // `_funcNames` on first dispatch, so this window (post-instantiate,
  // pre-first-host-callback) is the natural place to bind. Left
  // `undefined` here means the router falls back to the emitter's
  // positional array — correct when the WIT source order and the
  // compiled component's canonical order agree.
  let boundResolveFuncNames:
    | ((iface: string) => string[] | undefined)
    | undefined;
  const lazyResolveFuncNames = (iface: string): string[] | undefined =>
    boundResolveFuncNames?.(iface);

  let componentHandle: number;
  let instanceHandle: number;
  try {
    componentHandle = driver.parseComponent(componentBytes);
    const providerHandles = registerHostProviders(driver, impls, {
      resolveFuncNames: lazyResolveFuncNames,
    });
    const imports = Object.entries(providerHandles).map(([interfaceName, providerHandle]) => ({
      interfaceName,
      providerHandle,
    }));
    // In JSPI mode `driver.instantiateWithImports` returns a
    // `Promise<number>` (its underlying export is `WebAssembly.promising`-
    // wrapped so a host callback fired during instantiation can suspend);
    // in sync mode it returns the handle directly. Await unconditionally
    // — awaiting a plain number is a no-op — so the handle stored in
    // `instanceHandle` is always the concrete u32. Without this await
    // the Promise object itself would be captured by the bindings
    // closure and later passed verbatim into `driver.callExport(handle,
    // …)`, which coerces the object to a bogus u64 and traps with
    // `wasmcm_call_export_v2: guest err tag=8 msg=instance handle out
    // of range` on the first export invocation.
    instanceHandle = await driver.instantiateWithImports(componentHandle, imports);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    throw new DuckLinkInstantiationError(
      `createDuckLinkDataset: instantiate failed: ${msg}`,
    );
  }

  const api = bindRuntimeGuest(driver, instanceHandle);

  // Wire the bridge's `dropDispatchers` map into the driver's nm3-era
  // `onImportedResourceDrop` seam so imported-resource polyfill state
  // (wasi:io/streams, wasi:filesystem/types, …) gets cleaned up at
  // runtime `canon.resource.drop`. FU-1 (2026-08-15): the resolver
  // is now backed by the driver's `introspect()` snapshot — every
  // known (iface, resource) pair the manifest names gets a real
  // typeIdx and the observer registers for real. Pairs the driver
  // does not expose (usually because the pair is exported rather
  // than imported, or `introspect()` is unavailable on this driver)
  // still land in `unresolved` and get a warning; the observer for
  // those pairs is silently absent (best-effort drop cleanup).
  let dropDispatchersDispose: (() => void) | null = null;
  try {
    let resolveTypeIdx: (iface: string, resource: string) => number | undefined;
    let isResourceImported: ((iface: string, resource: string) => boolean) | undefined;
    if (typeof (driver as { introspect?: unknown }).introspect === "function") {
      try {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const manifest = (driver as any).introspect(instanceHandle);
        resolveTypeIdx = buildResolveTypeIdxFromIntrospect(manifest);
        isResourceImported = buildIsResourceImportedFromIntrospect(manifest);
        // Populate the late-bound `resolveFuncNames` seam registered
        // pre-instantiate (bytecodealliance/wasm-tools#2618). Router
        // callbacks resolve `_funcNames` on first dispatch, so
        // binding here — before any host callback fires — flips the
        // routers from positional fallback to authoritative-by-name.
        boundResolveFuncNames = buildResolveFuncNamesFromIntrospect(manifest);
      } catch (err) {
        // eslint-disable-next-line no-console
        console.warn(
          `[dataset-ducklink] driver.introspect failed; falling back to stub resolver: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
        resolveTypeIdx = () => undefined;
      }
    } else {
      // Driver predates the FU-1 introspect() method — fall back to
      // the pre-FU-1 stub so a downgraded wasmos-browser still boots
      // (imported-resource cleanup will leak on this driver until
      // the driver ships FU-1's introspect wrapper).
      resolveTypeIdx = () => undefined;
    }
    const wireResult = wireDropDispatchers(
      driver,
      instanceHandle,
      dropDispatchers,
      { resolveTypeIdx, isResourceImported },
    );
    dropDispatchersDispose = wireResult.dispose;
    if (wireResult.unresolved.length > 0) {
      // eslint-disable-next-line no-console
      console.warn(
        `[dataset-ducklink] wireDropDispatchers: ${wireResult.unresolved.length} pair(s) unresolved, ${wireResult.wired} wired. ` +
          `Imported-resource polyfill state may leak at drop for these pairs (introspect() surfaced no typeIdx). ` +
          `Unresolved: ${wireResult.unresolved
            .map((p) => `${p.interfaceName}.${p.resourceName}`)
            .join(", ")}`,
      );
    }
  } catch (err) {
    // The bridge helper throws a targeted diagnostic when the driver
    // predates nm3 (`e1b2a29` / `b633bc5`). Swallow with a warning
    // so a stale wasmos-browser build doesn't fail the whole boot.
    // eslint-disable-next-line no-console
    console.warn(
      `[dataset-ducklink] wireDropDispatchers unavailable: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
  }

  const database = wrapEmittedDatabase(
    api["duckdb:component/database"] as EmittedDatabaseInterface | undefined,
  );

  // Open the in-memory connection. `database.open` from
  // `wrapEmittedDatabase` is `async` (the emitted binding awaits
  // `driver.callExport` internally) — `await` unconditionally so
  // sync test mocks and the real async binding both flow the same
  // way.
  const openResult = await database.open(undefined);
  if (openResult.tag === "err") {
    const msg = typeof openResult.val === "string"
      ? openResult.val
      : openResult.val.message;
    throw new DuckLinkInstantiationError(
      `createDuckLinkDataset: open() failed: ${msg}`,
    );
  }
  const conn = openResult.val;

  // Seed the fresh database — every statement executes in order,
  // and a failure surfaces synchronously so the caller doesn't get
  // a half-seeded handle back. Await each statement so a preceding
  // seed's `execute` fully resolves before the next fires — the
  // driver-level callChain also enforces order but awaiting is
  // what surfaces per-statement errors before we build on top.
  if (options.sqlSeed && options.sqlSeed.length > 0) {
    for (const stmt of options.sqlSeed) {
      const res = await database.execute(conn, stmt);
      if (res.tag === "err") {
        const msg = typeof res.val === "string"
          ? res.val
          : res.val.message;
        throw new DuckLinkQueryError(
          `createDuckLinkDataset: seed statement failed: ${msg}`,
          stmt,
        );
      }
    }
  }

  const adapter = makeDuckLinkDatasetFromDatabase(database, conn, {
    pollIntervalMs: options.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS,
  });

  const wrapped: DuckLinkDataset = {
    async query(spec) {
      return adapter.query(spec);
    },
    async subscribe(spec) {
      return adapter.subscribe(spec);
    },
    async apply(spec) {
      return adapter.apply(spec);
    },
    async close() {
      await adapter.close();
      try {
        await database.close(conn);
      } catch {
        // Ignore — close is best-effort.
      }
      // Unregister every observer wireDropDispatchers installed for
      // this instance. Idempotent + swallows teardown throws on
      // stale instance handle.
      if (dropDispatchersDispose) {
        try {
          dropDispatchersDispose();
        } catch {
          // Ignore — dispose is best-effort.
        }
      }
    },
  };
  return wrapped;
}

// ---------------------------------------------------------------------------
// Emitted-binding → DuckLinkDatabase adapter
// ---------------------------------------------------------------------------

/**
 * Minimal subset of the wasmos-browser runtime-guest driver shape
 * this module needs. Kept as a structural interface so the actual
 * driver from `@tegmentum/wasmos-browser` (imported dynamically)
 * satisfies it without a hard type dep.
 */
interface RuntimeGuestDriver {
  parseComponent(bytes: Uint8Array): number;
  registerHostProvider(interfaceName: string, funcCount: number): number;
  registerRouter(
    providerHandle: number,
    callback: (funcIdx: number, args: Uint8Array) => Uint8Array | Promise<Uint8Array>,
  ): void;
  /**
   * Instantiate a parsed component against the resolved host-provider
   * imports. Returns `number` in sync-driver mode and `Promise<number>`
   * in JSPI mode — under JSPI the underlying export is
   * `WebAssembly.promising`-wrapped so a host callback fired mid-
   * instantiate can suspend without wedging the driver. Callers must
   * `await` unconditionally; awaiting a plain number is a no-op, and
   * skipping the await captures the Promise object as the handle and
   * traps with `instance handle out of range` on the first
   * `callExport` (`BigInt.asUintN` coerces the Promise object to 0).
   */
  instantiateWithImports(
    componentHandle: number,
    imports: ReadonlyArray<{ interfaceName: string; providerHandle: number }>,
  ): number | Promise<number>;
  /**
   * Invoke an export. Returns `Uint8Array` in sync-driver mode and
   * `Promise<Uint8Array>` in JSPI mode — same rationale as
   * {@link RuntimeGuestDriver.instantiateWithImports}. Callers must
   * `await` unconditionally.
   */
  callExport(
    instanceHandle: number,
    exportName: string,
    argFrame: Uint8Array,
  ): Uint8Array | Promise<Uint8Array>;
}

/**
 * The subset of the emitted `duckdb:component/database` interface
 * the boot path consumes off the `bindRuntimeGuest` result. Every
 * method returns Ok-Err results matching the WIT signature —
 * `wrapEmittedDatabase` narrows the error variant into the
 * `DuckLinkDatabase`-compatible shape below.
 */
interface EmittedDatabaseInterface {
  // Every method here is `MaybePromise<T>`-typed — the real emitter
  // produces `async` functions, but the vitest wrapEmittedDatabase
  // tests inject synchronous stand-ins for coverage.
  // `wrapEmittedDatabase` awaits unconditionally so both shapes
  // flow through the same code path.
  open(path: string | undefined): MaybePromise<
    { tag: "ok"; val: unknown } | { tag: "err"; val: string }
  >;
  close(conn: unknown): MaybePromise<void>;
  execute(
    conn: unknown,
    sql: string,
  ): MaybePromise<
    { tag: "ok"; val: DuckLinkQueryResult } | { tag: "err"; val: EmittedDuckError }
  >;
  prepare(
    conn: unknown,
    sql: string,
  ): MaybePromise<
    | { tag: "ok"; val: EmittedPreparedStatement }
    | { tag: "err"; val: EmittedDuckError }
  >;
}

interface EmittedPreparedStatement {
  execute(
    params: DuckLinkDuckvalue[],
  ): MaybePromise<
    { tag: "ok"; val: DuckLinkQueryResult } | { tag: "err"; val: EmittedDuckError }
  >;
  parameterCount?(): number;
  drop?(): MaybePromise<void>;
  [Symbol.dispose]?(): MaybePromise<void>;
}

type EmittedDuckError =
  | { tag: "invalidargument"; val: string }
  | { tag: "unsupported"; val: string }
  | { tag: "invalidstate"; val: string }
  | { tag: "io"; val: string }
  | { tag: "internal"; val: string };

/**
 * Convert the emitted-binding `database` interface into a shape
 * matching the test-facing `DuckLinkDatabase` interface — same
 * `{tag:'ok'|'err', val}` result shape as before, with the
 * runtime-guest `duckerror` variant folded into `DuckLinkDuckerror`
 * (`{kind?, message}`) so the adapter's error handling continues to
 * work unchanged.
 *
 * ## Design choice (B3, 2026-08-08)
 *
 * The emitted `.d.mts` surfaces `duckerror` as a WIT variant with
 * five string-payload arms (`invalidargument | unsupported |
 * invalidstate | io | internal`). Three long-term shapes were on the
 * table:
 *
 *   (A) Shim at the package boundary — this function. Downstream
 *       adapter code sees the `{message}` shape it was originally
 *       written against; ~30 LOC + regression tests here, no
 *       cross-repo churn.
 *
 *   (B) Special-case error-shaped variants inside wit-js-bindgen so
 *       every `--role runtime-guest` consumer sees `Error`-like
 *       objects. Rejected: a shape-based heuristic ("variants whose
 *       arms all carry a single `string`") is opaque + surprising
 *       (the emitted `libduckdb.runtime-guest.d.mts` has five
 *       distinct variants with string arms — `Duckerror`,
 *       `Configerror`, `StreamError`, plus mixed-shape `TvmError` —
 *       so a general rule would misfire), and a name-based heuristic
 *       ("types matching `/.*error$/i`") couples the emitter to WIT
 *       naming conventions it should not know about. A future
 *       opt-in convention (WIT `@js-error` attribute or similar) is
 *       plausible but not implemented in wit-js-bindgen today, and
 *       even then would carry the entire runtime-guest consumer
 *       fleet along with any behavioural change.
 *
 *   (C) Change DuckLink WIT `duckerror` to `result<T, string>` (or a
 *       simple `record { kind: string; message: string }`).
 *       Rejected: strips the arm tag from the WIT contract; every
 *       native Rust consumer of DuckLink today matches on the
 *       variant tags directly, and demolishing that costs more than
 *       the shim.
 *
 * (A) wins on cost + blast-radius: the shim is localised, the WIT
 * contract stays honest, and downstream JS keeps a single ergonomic
 * error shape. If future runtime-guest consumers (W2 `@wasmos/host-
 * component` portable-wasm mode; W3 `@wasmos/sdk`) grow their own
 * variant-of-strings error surfaces, each package writes its own
 * 5-line shim in the same shape as this one — the pattern is
 * duplicated but each duplication is small and self-documenting.
 *
 * Exported so future landings (e.g. a Node-lane variant using a
 * different transport) can reuse the mapping.
 */
export function wrapEmittedDatabase(
  emitted: EmittedDatabaseInterface | undefined,
): DuckLinkDatabase {
  if (!emitted) {
    throw new DuckLinkInstantiationError(
      "createDuckLinkDataset: bindRuntimeGuest returned no 'duckdb:component/database' interface",
    );
  }
  // The real emitted bindings from the runtime-guest emitter are
  // all `async` — every method `await`s `driver.callExport`
  // internally, so `emitted.open` / `.execute` / `.prepare` /
  // `stmt.execute` / `.close` return Promises. Awaiting the
  // emitted result inside each wrapper method (via `async`) is what
  // lets the sync-typed test mocks continue to work — `await` on a
  // sync value resolves in the same microtask so the mock-based
  // vitest suite sees no behavioural change beyond the extra
  // microtask hop.
  //
  // A prior version of this wrapper treated the return value as
  // synchronous — checking `r.tag === 'err'` on what was actually a
  // Promise object — with the consequence that under the JSPI real-
  // driver path every query received an `undefined` result payload.
  // The nj2 browser-boot-probe surfaced the downstream shape as
  // `TypeError: Cannot read properties of undefined (reading
  // 'columns')` from `queryResultToDataset(res.val)` behind the
  // more-eye-catching cross-instance-nesting reentry failure. The
  // reentry fix (driver.callExport queue in `createDuckLinkDataset`)
  // and the await fix are complementary — without both, the demo
  // stays broken.
  return {
    async open(path) {
      return await emitted.open(path);
    },
    async close(conn) {
      await emitted.close(conn);
    },
    async execute(conn, sql) {
      const r = await emitted.execute(conn, sql);
      if (r.tag === "err") {
        return { tag: "err", val: duckErrorToDucklinkError(r.val) };
      }
      return r;
    },
    async prepare(conn, sql) {
      const r = await emitted.prepare(conn, sql);
      if (r.tag === "err") {
        return { tag: "err", val: duckErrorToDucklinkError(r.val) };
      }
      const stmt = r.val;
      const wrapped: DuckLinkPreparedStatement = {
        parameterCount: stmt.parameterCount
          ? () => (stmt.parameterCount as () => number)()
          : undefined,
        async execute(params) {
          const er = await stmt.execute(params);
          if (er.tag === "err") {
            return { tag: "err", val: duckErrorToDucklinkError(er.val) };
          }
          return er;
        },
        async drop() {
          if (typeof stmt.drop === "function") {
            await stmt.drop();
          } else if (typeof stmt[Symbol.dispose] === "function") {
            await (stmt[Symbol.dispose] as () => MaybePromise<void>)();
          }
        },
      };
      return { tag: "ok", val: wrapped };
    },
  };
}

function duckErrorToDucklinkError(v: EmittedDuckError): DuckLinkDuckerror {
  // The WIT duckerror variant carries only a string payload per
  // arm; the tag itself is the "kind" a caller may switch on. Both
  // `kind` (machine) and `message` ("<kind>: <payload>", human) are
  // preserved so consumers pick whichever suits their surface.
  return { kind: v.tag, message: `${v.tag}: ${v.val}` };
}

function withTimeout<T>(p: Promise<T>, ms: number, msg: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(msg)), ms);
    p.then(
      (v) => { clearTimeout(timer); resolve(v); },
      (e) => { clearTimeout(timer); reject(e); },
    );
  });
}

// ---------------------------------------------------------------------------
// Adapter — mockable via a caller-supplied DuckLinkDatabase
// ---------------------------------------------------------------------------

export interface AdapterOptions {
  pollIntervalMs?: number;
}

interface AdapterState {
  closed: boolean;
  subscriptions: Set<InternalSubscription>;
}

interface InternalSubscription {
  cancel(): void;
}

/**
 * Build a `DuckLinkDataset` around a caller-supplied database +
 * connection. The factory does not own the connection lifecycle
 * beyond the subscriptions it opens — `close()` cancels every live
 * poll loop but leaves the underlying connection open (the boot
 * wrapper in `createDuckLinkDataset` closes it separately).
 */
export function makeDuckLinkDatasetFromDatabase(
  db: DuckLinkDatabase,
  conn: unknown,
  opts: AdapterOptions = {},
): DuckLinkDataset {
  const pollIntervalMs = opts.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS;
  const state: AdapterState = {
    closed: false,
    subscriptions: new Set(),
  };

  async function runQuery(spec: QuerySpec): Promise<VizDataset> {
    if (state.closed) {
      throw new Error("ducklink dataset closed");
    }
    const { sql, bindings } = lowerParameters(spec);
    if (bindings.length === 0) {
      const res = await db.execute(conn, sql);
      if (res.tag === "err") throw queryError(res.val, sql);
      return queryResultToDataset(res.val);
    }
    const prepRes = await db.prepare(conn, sql);
    if (prepRes.tag === "err") throw queryError(prepRes.val, sql);
    const stmt = prepRes.val;
    try {
      const res = await stmt.execute(bindings);
      if (res.tag === "err") throw queryError(res.val, sql);
      return queryResultToDataset(res.val);
    } finally {
      try {
        await stmt.drop?.();
      } catch {
        // Ignore — drop is best-effort.
      }
    }
  }

  return {
    async query(spec) {
      return runQuery(spec);
    },
    async subscribe(spec) {
      if (state.closed) {
        throw new Error("ducklink dataset closed");
      }

      // Fire the initial snapshot upfront. The poll loop starts
      // AFTER the initial has been buffered so a caller that drains
      // through `.next()` always observes `initial` first.
      let previous = await runQuery(spec);

      const pending: SubscriptionUpdate[] = [
        { tag: "initial", val: previous },
      ];
      const waiters: Array<(u: SubscriptionUpdate | null) => void> = [];
      let closed = false;

      function pushUpdate(u: SubscriptionUpdate): void {
        if (closed) return;
        const waiter = waiters.shift();
        if (waiter) waiter(u);
        else pending.push(u);
      }

      const timer = setInterval(async () => {
        if (closed) return;
        try {
          const next = await runQuery(spec);
          const delta = diffDatasets(previous, next);
          previous = next;
          if (delta.positive.length > 0 || delta.negative.length > 0) {
            pushUpdate({ tag: "delta-update", val: delta });
          }
        } catch {
          // Swallow per-poll errors — matches the Rust reference
          // and dataset-duckdb-wasm sibling.
        }
      }, pollIntervalMs);

      const internalSub: InternalSubscription = {
        cancel() {
          if (closed) return;
          closed = true;
          clearInterval(timer);
          state.subscriptions.delete(internalSub);
          for (const w of waiters.splice(0)) w(null);
        },
      };
      state.subscriptions.add(internalSub);

      const subscription: Subscription = {
        async next() {
          if (closed) return null;
          const p = pending.shift();
          if (p) return p;
          return new Promise<SubscriptionUpdate | null>((resolve) => {
            waiters.push(resolve);
          });
        },
        close() {
          internalSub.cancel();
        },
        [Symbol.asyncDispose]: async () => {
          internalSub.cancel();
        },
      };
      return subscription;
    },
    async apply(spec) {
      if (state.closed) {
        throw new Error("ducklink dataset closed");
      }
      const beforeSpec: QuerySpec = {
        sql: `SELECT * FROM ${quoteIdent(spec.table)}`,
        parameters: { tag: "positional", val: [] },
      };
      let before: VizDataset;
      try {
        before = await runQuery(beforeSpec);
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        const e = new Error(
          `ducklink apply: cannot read target table ${JSON.stringify(spec.table)}: ${message}`,
        );
        e.name = "DatasetUnknownTableError";
        throw e;
      }
      const affectedRows = await runApplyOp(db, conn, spec, runQuery);
      const after = await runQuery(beforeSpec);
      const delta = diffDatasets(before, after);
      return { affectedRows: BigInt(affectedRows), delta };
    },
    async close() {
      if (state.closed) return;
      state.closed = true;
      for (const sub of Array.from(state.subscriptions)) sub.cancel();
      state.subscriptions.clear();
    },
  };
}

function queryError(val: DuckLinkDuckerror | string, sql: string): DuckLinkQueryError {
  const msg = typeof val === "string" ? val : val.message;
  return new DuckLinkQueryError(msg, sql);
}

// ---------------------------------------------------------------------------
// Parameter lowering — WIT-shape QueryParams → duckvalue bindings
// ---------------------------------------------------------------------------

/**
 * Rewrite `sql` so every `?` / `$name` placeholder becomes a
 * DuckDB positional dollar form (`$1`, `$2`, ...), and return the
 * corresponding ordered `duckvalue` bind values.
 *
 * The SQL scanner recognises `?` / `$name` outside of `'` / `"` /
 * `` ` `` string literals + line + block comments. Escaped quotes
 * inside literals (`''`) are respected.
 *
 * DuckDB accepts `$N` (positional dollar) in its prepared-statement
 * SQL and `execute(list<duckvalue>)` binds them by index — the WIT
 * `prepared-statement.execute` takes a positional list, so the JS
 * side coalesces named + `?` placeholders into that positional
 * ordering.
 */
export function lowerParameters(spec: QuerySpec): {
  sql: string;
  bindings: DuckLinkDuckvalue[];
} {
  const namedValues: Map<string, ParameterValue> = new Map();
  const positionalValues: ParameterValue[] = [];
  const params: QueryParams = spec.parameters;
  if (params.tag === "named") {
    for (const np of params.val) namedValues.set(np.name, np.value);
  } else {
    for (const p of params.val) positionalValues.push(p);
  }

  const src = spec.sql;
  let out = "";
  const bindings: DuckLinkDuckvalue[] = [];
  let i = 0;
  let positionalCursor = 0;
  let bindIndex = 0;
  while (i < src.length) {
    const ch = src[i]!;
    if (ch === "-" && src[i + 1] === "-") {
      const nl = src.indexOf("\n", i);
      const end = nl < 0 ? src.length : nl;
      out += src.slice(i, end);
      i = end;
      continue;
    }
    if (ch === "/" && src[i + 1] === "*") {
      const close = src.indexOf("*/", i + 2);
      const end = close < 0 ? src.length : close + 2;
      out += src.slice(i, end);
      i = end;
      continue;
    }
    if (ch === "'" || ch === '"' || ch === "`") {
      const quote = ch;
      let end = i + 1;
      while (end < src.length) {
        if (src[end] === quote) {
          if (src[end + 1] === quote) {
            end += 2;
            continue;
          }
          end += 1;
          break;
        }
        end += 1;
      }
      out += src.slice(i, end);
      i = end;
      continue;
    }
    if (ch === "?") {
      const val = positionalValues[positionalCursor];
      if (val === undefined) {
        throw new Error(
          `ducklink lowerParameters: missing positional parameter at cursor ${positionalCursor}`,
        );
      }
      bindings.push(parameterToDuckvalue(val));
      positionalCursor += 1;
      bindIndex += 1;
      out += `$${bindIndex}`;
      i += 1;
      continue;
    }
    if (ch === "$") {
      let end = i + 1;
      while (end < src.length && isNameChar(src[end]!)) end += 1;
      if (end > i + 1) {
        const name = src.slice(i + 1, end);
        // Numeric $N is a DuckDB positional dollar — pass through
        // unmodified so the caller can pre-write positional dollars.
        if (/^\d+$/.test(name)) {
          out += src.slice(i, end);
          i = end;
          continue;
        }
        const val = namedValues.get(name);
        if (val === undefined) {
          throw new Error(
            `ducklink lowerParameters: missing named parameter $${name}`,
          );
        }
        bindings.push(parameterToDuckvalue(val));
        bindIndex += 1;
        out += `$${bindIndex}`;
        i = end;
        continue;
      }
    }
    out += ch;
    i += 1;
  }
  return { sql: out, bindings };
}

function isNameChar(ch: string): boolean {
  return /[A-Za-z0-9_]/.test(ch);
}

/**
 * Convert a WIT-shape `ParameterValue` into a WIT `duckvalue`
 * variant. Numbers are heuristically split: an integer within safe
 * int-32 range becomes `int32`, an integer outside that range
 * becomes `int64` (bigint), a non-integer becomes `float64`. Blobs
 * become the raw `number[]` shape WIT emits. `list-value` is not
 * bindable — DuckDB's prepared-statement API doesn't accept array
 * params; callers who need `IN (...)` should inline the list into
 * the SQL text.
 */
export function parameterToDuckvalue(p: ParameterValue): DuckLinkDuckvalue {
  switch (p.tag) {
    case "null-value":
      return { tag: "null" };
    case "string-value":
      return { tag: "text", val: p.val };
    case "boolean-value":
      return { tag: "boolean", val: p.val };
    case "number-value": {
      const n = p.val;
      if (Number.isInteger(n) && n >= -2_147_483_648 && n <= 2_147_483_647) {
        return { tag: "int32", val: n };
      }
      if (Number.isInteger(n)) {
        return { tag: "int64", val: BigInt(n) };
      }
      return { tag: "float64", val: n };
    }
    case "temporal-value":
      // Shipped Dataset temporal-value carries BigInt millis-since-epoch;
      // DuckDB timestamps are microseconds. Convert.
      return { tag: "timestamp", val: p.val * 1000n };
    case "blob-value":
      return { tag: "blob", val: p.val };
    case "decimal-value": {
      // Decode the decimal payload string into (lower, upper, width, scale)
      // by parsing the numeric literal digits and combining them with
      // the precision + scale metadata. Callers who already have the
      // canonical (lower, upper) split should build a duckvalue
      // directly rather than going through the WIT parameter shape.
      const dv = decimalStringToDuckvalue(p.val.value, p.val.precision, p.val.scale);
      return dv;
    }
    case "list-value":
      throw new Error(
        "ducklink parameterToDuckvalue: list-value parameters are not bindable — inline the list into the SQL text as VALUES(...) or LIST_VALUE(...)",
      );
  }
}

function decimalStringToDuckvalue(
  value: string,
  precision: number,
  scale: number,
): DuckLinkDuckvalue {
  // Parse a decimal string into a (u64 lower, i64 upper) split
  // representing the value scaled by 10^scale. Uses BigInt for the
  // heavy arithmetic. Rejects non-numeric input.
  const trimmed = value.trim();
  const match = trimmed.match(/^(-?)(\d+)(?:\.(\d*))?$/);
  if (!match) {
    throw new Error(`ducklink decimalStringToDuckvalue: not a decimal literal: ${JSON.stringify(value)}`);
  }
  const sign = match[1] === "-" ? -1n : 1n;
  const intPart = match[2] ?? "0";
  const fracPart = match[3] ?? "";
  const paddedFrac = fracPart.padEnd(scale, "0").slice(0, scale);
  const combined = BigInt(intPart + paddedFrac);
  const scaled = sign * combined;
  const mask64 = (1n << 64n) - 1n;
  const lower = scaled & mask64;
  const upper = scaled >> 64n;
  return {
    tag: "decimal",
    val: { lower, upper, width: precision, scale },
  };
}

// ---------------------------------------------------------------------------
// WIT QueryResult → shipped Dataset conversion
// ---------------------------------------------------------------------------

/**
 * Convert a DuckLink WIT `QueryResult` into the shipped `VizDataset`
 * shape. Each row cell is mapped from `duckvalue` to the shipped
 * `Cell` variant via `duckvalueToCell`; each column's type is
 * derived from the WIT `logicaltype` via `logicalToColumnType`.
 */
export function queryResultToDataset(qr: DuckLinkQueryResult): VizDataset {
  const columns: Column[] = qr.columns.map((c) => ({
    name: c.name,
    type: logicalToColumnType(c.logical),
  }));
  const rows: Row[] = qr.rows.map((r) => ({
    cells: r.map(duckvalueToCell),
  }));
  return { columns, rows };
}

export function logicalToColumnType(ty: DuckLinkLogicalType): ColumnType {
  switch (ty.tag) {
    case "boolean":
      return { tag: "boolean-type" };
    case "text":
    case "uuid":
    case "interval":
    case "complex":
      return { tag: "string-type" };
    case "int8":
    case "int16":
    case "int32":
    case "int64":
    case "uint8":
    case "uint16":
    case "uint32":
    case "uint64":
    case "float32":
    case "float64":
    case "hugeint":
    case "uhugeint":
      return { tag: "number-type" };
    case "timestamp":
    case "timestamptz":
    case "date":
    case "time":
      return { tag: "temporal-type" };
    case "blob":
      return { tag: "blob-type" };
    case "decimal":
      return { tag: "decimal-type" };
  }
}

export function duckvalueToCell(v: DuckLinkDuckvalue): Cell {
  switch (v.tag) {
    case "null":
      return { tag: "null-cell" };
    case "boolean":
      return { tag: "boolean-cell", val: v.val };
    case "text":
      return { tag: "string-cell", val: v.val };
    case "int8":
    case "int16":
    case "int32":
    case "uint8":
    case "uint16":
    case "uint32":
    case "float32":
    case "float64":
      return { tag: "number-cell", val: v.val };
    case "int64":
    case "uint64":
      return { tag: "number-cell", val: Number(v.val) };
    case "hugeint":
    case "uhugeint": {
      const combined = (v.val.upper << 64n) | v.val.lower;
      return { tag: "number-cell", val: Number(combined) };
    }
    case "timestamp":
    case "timestamptz": {
      // DuckDB timestamps are microseconds since epoch; the shipped
      // temporal-cell carries BigInt millis. `/ 1000n` truncates
      // towards zero — the right rounding for a timestamp.
      return { tag: "temporal-cell", val: v.val / 1000n };
    }
    case "date": {
      // DuckDB `date` is signed days since Unix epoch. `* 86_400_000n`
      // converts to millis.
      return { tag: "temporal-cell", val: BigInt(v.val) * 86_400_000n };
    }
    case "time": {
      // DuckDB `time` is microseconds since midnight. Callers who
      // need a full timestamp compose date + time; for a bare time
      // column we surface the microseconds-since-midnight as-millis
      // (divided by 1000) so downstream date-formatters see a small
      // number rather than an epoch-shape value.
      return { tag: "temporal-cell", val: v.val / 1000n };
    }
    case "blob":
      return { tag: "blob-cell", val: v.val };
    case "decimal": {
      const payload: DecimalPayload = {
        precision: v.val.width,
        scale: v.val.scale,
        value: duckvalueDecimalToString(v.val),
      };
      return { tag: "decimal-cell", val: payload };
    }
    case "interval":
    case "uuid":
    case "complex": {
      // These types have no direct Cell tag; surface as a stringified
      // form so consumers can at least display them. A future
      // landing may add richer WIT surfaces.
      return { tag: "string-cell", val: duckvalueToDebugString(v) };
    }
  }
}

function duckvalueDecimalToString(v: { lower: bigint; upper: bigint; width: number; scale: number }): string {
  // Combine (upper: i64, lower: u64) into a single signed BigInt,
  // interpreting the pair as a two's-complement 128-bit integer.
  const two64 = 1n << 64n;
  const combined = v.upper * two64 + v.lower;
  const sign = combined < 0n ? "-" : "";
  const abs = combined < 0n ? -combined : combined;
  const str = abs.toString();
  if (v.scale === 0) return sign + str;
  const padded = str.padStart(v.scale + 1, "0");
  const cutAt = padded.length - v.scale;
  const intPart = padded.slice(0, cutAt);
  const fracPart = padded.slice(cutAt);
  return `${sign}${intPart}.${fracPart}`;
}

function duckvalueToDebugString(v: DuckLinkDuckvalue): string {
  switch (v.tag) {
    case "interval":
      return `${v.val.months}mo ${v.val.days}d ${v.val.micros}us`;
    case "uuid":
      return `uuid(hi=${v.val.hi.toString(16)} lo=${v.val.lo.toString(16)})`;
    case "complex":
      return v.val.json;
    default:
      return JSON.stringify(v);
  }
}

// ---------------------------------------------------------------------------
// Delta computation — DBSP-shaped diff (shared shape with duckdb-wasm sibling)
// ---------------------------------------------------------------------------

/**
 * Diff two datasets into a DBSP-shaped delta. Matches the Rust
 * reference's `diff_snapshots`: full-row structural equality;
 * `positive` = new rows; `negative` = removed rows.
 */
export function diffDatasets(before: VizDataset, after: VizDataset): Delta {
  const positive: Row[] = [];
  const negative: Row[] = [];
  for (const r of after.rows) {
    if (!before.rows.some((b) => rowsEqual(b, r))) positive.push(r);
  }
  for (const r of before.rows) {
    if (!after.rows.some((a) => rowsEqual(a, r))) negative.push(r);
  }
  return { positive, negative };
}

function rowsEqual(a: Row, b: Row): boolean {
  if (a.cells.length !== b.cells.length) return false;
  for (let i = 0; i < a.cells.length; i++) {
    if (!cellsEqual(a.cells[i]!, b.cells[i]!)) return false;
  }
  return true;
}

function cellsEqual(a: Cell, b: Cell): boolean {
  if (a.tag !== b.tag) return false;
  if (a.tag === "null-cell") return true;
  switch (a.tag) {
    case "string-cell":
    case "number-cell":
    case "boolean-cell":
    case "temporal-cell":
      return a.val === (b as typeof a).val;
    case "blob-cell": {
      const other = (b as typeof a).val;
      if (a.val.length !== other.length) return false;
      for (let i = 0; i < a.val.length; i++) {
        if (a.val[i] !== other[i]) return false;
      }
      return true;
    }
    case "decimal-cell": {
      const other = (b as typeof a).val;
      return (
        a.val.precision === other.precision &&
        a.val.scale === other.scale &&
        a.val.value === other.value
      );
    }
    case "list-cell": {
      const other = (b as typeof a).val;
      if (a.val.length !== other.length) return false;
      for (let i = 0; i < a.val.length; i++) {
        const la = a.val[i]!;
        const lb = other[i]!;
        if (la.tag !== lb.tag) return false;
        if (la.tag === "null-cell") continue;
        if (la.tag === "blob-cell") {
          const lbv = (lb as typeof la).val;
          if (la.val.length !== lbv.length) return false;
          for (let j = 0; j < la.val.length; j++) {
            if (la.val[j] !== lbv[j]) return false;
          }
          continue;
        }
        if (la.tag === "decimal-cell") {
          const lbv = (lb as typeof la).val;
          if (
            la.val.precision !== lbv.precision ||
            la.val.scale !== lbv.scale ||
            la.val.value !== lbv.value
          ) {
            return false;
          }
          continue;
        }
        if ((la as { val: unknown }).val !== (lb as { val: unknown }).val) {
          return false;
        }
      }
      return true;
    }
  }
}

// ---------------------------------------------------------------------------
// apply(spec) op lowering
// ---------------------------------------------------------------------------

async function runApplyOp(
  db: DuckLinkDatabase,
  conn: unknown,
  spec: ApplySpec,
  runQuery: (spec: QuerySpec) => Promise<VizDataset>,
): Promise<number> {
  const table = quoteIdent(spec.table);
  switch (spec.op.tag) {
    case "insert": {
      const rows = spec.op.val.rows;
      if (rows.length === 0) return 0;
      for (const row of rows) {
        const literals = row.cells.map(cellToSqlLiteral);
        const sql = `INSERT INTO ${table} VALUES (${literals.join(", ")})`;
        const res = await db.execute(conn, sql);
        if (res.tag === "err") throw queryError(res.val, sql);
      }
      return rows.length;
    }
    case "upsert": {
      const { rows, keyColumns } = spec.op.val;
      if (rows.length === 0) return 0;
      const colNames = await tableColumnNames(db, conn, spec.table);
      if (colNames.length === 0) {
        throw new Error(`ducklink apply: unknown table ${spec.table}`);
      }
      const setPairs = colNames
        .filter((c) => !keyColumns.includes(c))
        .map((c) => `${quoteIdent(c)} = EXCLUDED.${quoteIdent(c)}`);
      const cols = colNames.map(quoteIdent).join(", ");
      const conflictCols = keyColumns.map(quoteIdent).join(", ");
      for (const row of rows) {
        const literals = row.cells.map(cellToSqlLiteral);
        const sql = setPairs.length
          ? `INSERT INTO ${table} (${cols}) VALUES (${literals.join(", ")}) ON CONFLICT (${conflictCols}) DO UPDATE SET ${setPairs.join(", ")}`
          : `INSERT INTO ${table} (${cols}) VALUES (${literals.join(", ")}) ON CONFLICT (${conflictCols}) DO NOTHING`;
        const res = await db.execute(conn, sql);
        if (res.tag === "err") throw queryError(res.val, sql);
      }
      return rows.length;
    }
    case "update": {
      const { set, where } = spec.op.val;
      if (set.length === 0) {
        throw new Error("ducklink apply: update SET is empty");
      }
      const assignments = set
        .map((cv: ColumnValue) => `${quoteIdent(cv.name)} = ${parameterToSqlLiteral(cv.value)}`)
        .join(", ");
      const wherePart = where.sql.trim()
        ? ` WHERE ${bakeWhere(where)}`
        : "";
      const beforeCount = await countRows(db, conn, spec.table, where, runQuery);
      const sql = `UPDATE ${table} SET ${assignments}${wherePart}`;
      const res = await db.execute(conn, sql);
      if (res.tag === "err") throw queryError(res.val, sql);
      return beforeCount;
    }
    case "delete": {
      const { where } = spec.op.val;
      const wherePart = where.sql.trim()
        ? ` WHERE ${bakeWhere(where)}`
        : "";
      const beforeCount = await countRows(db, conn, spec.table, where, runQuery);
      const sql = `DELETE FROM ${table}${wherePart}`;
      const res = await db.execute(conn, sql);
      if (res.tag === "err") throw queryError(res.val, sql);
      return beforeCount;
    }
  }
}

async function countRows(
  _db: DuckLinkDatabase,
  _conn: unknown,
  table: string,
  where: QuerySpec,
  runQuery: (spec: QuerySpec) => Promise<VizDataset>,
): Promise<number> {
  const wherePart = where.sql.trim()
    ? ` WHERE ${bakeWhere(where)}`
    : "";
  const sql = `SELECT count(*) AS n FROM ${quoteIdent(table)}${wherePart}`;
  const res = await runQuery({
    sql,
    parameters: { tag: "positional", val: [] },
  });
  const first = res.rows[0];
  if (!first) return 0;
  const cell = first.cells[0];
  if (!cell) return 0;
  if (cell.tag === "number-cell") return cell.val;
  if (cell.tag === "string-cell") return Number(cell.val);
  return 0;
}

async function tableColumnNames(
  db: DuckLinkDatabase,
  conn: unknown,
  table: string,
): Promise<string[]> {
  const sql = `SELECT column_name FROM information_schema.columns WHERE table_name = ${sqlStringLiteral(table)} ORDER BY ordinal_position`;
  const res = await db.execute(conn, sql);
  if (res.tag === "err") throw queryError(res.val, sql);
  const names: string[] = [];
  for (const row of res.val.rows) {
    const first = row[0];
    if (!first) continue;
    if (first.tag === "text") names.push(first.val);
  }
  return names;
}

/**
 * Substitute named/positional parameters into a WHERE fragment as
 * SQL literals. Matches the sibling `dataset-duckdb-wasm`'s
 * approach — apply's ON CONFLICT / UPDATE / DELETE forms are less
 * prepared-statement-friendly under the WIT surface, so we bake
 * parameters into the SQL text as literals.
 */
function bakeWhere(spec: QuerySpec): string {
  const named = new Map<string, ParameterValue>();
  const positional: ParameterValue[] = [];
  if (spec.parameters.tag === "named") {
    for (const np of spec.parameters.val) named.set(np.name, np.value);
  } else {
    for (const p of spec.parameters.val) positional.push(p);
  }
  let out = "";
  let i = 0;
  let cursor = 0;
  const src = spec.sql;
  while (i < src.length) {
    const ch = src[i]!;
    if (ch === "'" || ch === '"' || ch === "`") {
      const quote = ch;
      let end = i + 1;
      while (end < src.length) {
        if (src[end] === quote) {
          if (src[end + 1] === quote) {
            end += 2;
            continue;
          }
          end += 1;
          break;
        }
        end += 1;
      }
      out += src.slice(i, end);
      i = end;
      continue;
    }
    if (ch === "?") {
      const v = positional[cursor];
      if (v === undefined) {
        throw new Error(`bakeWhere: missing positional parameter at ${cursor}`);
      }
      out += parameterToSqlLiteral(v);
      cursor += 1;
      i += 1;
      continue;
    }
    if (ch === "$") {
      let end = i + 1;
      while (end < src.length && isNameChar(src[end]!)) end += 1;
      if (end > i + 1) {
        const name = src.slice(i + 1, end);
        const v = named.get(name);
        if (v === undefined) {
          throw new Error(`bakeWhere: missing named parameter $${name}`);
        }
        out += parameterToSqlLiteral(v);
        i = end;
        continue;
      }
    }
    out += ch;
    i += 1;
  }
  return out;
}

function quoteIdent(s: string): string {
  return `"${s.replace(/"/g, '""')}"`;
}

function sqlStringLiteral(s: string): string {
  return `'${s.replace(/'/g, "''")}'`;
}

function cellToSqlLiteral(c: Cell): string {
  switch (c.tag) {
    case "null-cell":
      return "NULL";
    case "string-cell":
      return sqlStringLiteral(c.val);
    case "number-cell":
      return Number.isFinite(c.val) ? String(c.val) : "NULL";
    case "boolean-cell":
      return c.val ? "TRUE" : "FALSE";
    case "temporal-cell":
      return `TIMESTAMP ${sqlStringLiteral(new Date(Number(c.val)).toISOString())}`;
    case "blob-cell": {
      const hex = c.val.map((b) => b.toString(16).padStart(2, "0")).join("");
      return `'\\x${hex}'::BLOB`;
    }
    case "decimal-cell":
      return c.val.value;
    case "list-cell": {
      const items = c.val.map(scalarCellToSqlLiteral);
      return `LIST_VALUE(${items.join(", ")})`;
    }
  }
}

function scalarCellToSqlLiteral(c: ScalarCell): string {
  switch (c.tag) {
    case "null-cell":
      return "NULL";
    case "string-cell":
      return sqlStringLiteral(c.val);
    case "number-cell":
      return Number.isFinite(c.val) ? String(c.val) : "NULL";
    case "boolean-cell":
      return c.val ? "TRUE" : "FALSE";
    case "temporal-cell":
      return `TIMESTAMP ${sqlStringLiteral(new Date(Number(c.val)).toISOString())}`;
    case "blob-cell": {
      const hex = c.val.map((b) => b.toString(16).padStart(2, "0")).join("");
      return `'\\x${hex}'::BLOB`;
    }
    case "decimal-cell":
      return c.val.value;
  }
}

function parameterToSqlLiteral(p: ParameterValue): string {
  switch (p.tag) {
    case "null-value":
      return "NULL";
    case "string-value":
      return sqlStringLiteral(p.val);
    case "number-value":
      return Number.isFinite(p.val) ? String(p.val) : "NULL";
    case "boolean-value":
      return p.val ? "TRUE" : "FALSE";
    case "temporal-value":
      return `TIMESTAMP ${sqlStringLiteral(new Date(Number(p.val)).toISOString())}`;
    case "blob-value": {
      const hex = p.val.map((b) => b.toString(16).padStart(2, "0")).join("");
      return `'\\x${hex}'::BLOB`;
    }
    case "decimal-value":
      return p.val.value;
    case "list-value": {
      const items = p.val.map((s: ScalarParameter) => {
        switch (s.tag) {
          case "null-value":
            return "NULL";
          case "string-value":
            return sqlStringLiteral(s.val);
          case "number-value":
            return Number.isFinite(s.val) ? String(s.val) : "NULL";
          case "boolean-value":
            return s.val ? "TRUE" : "FALSE";
          case "temporal-value":
            return `TIMESTAMP ${sqlStringLiteral(new Date(Number(s.val)).toISOString())}`;
          case "blob-value": {
            const hex = s.val.map((b) => b.toString(16).padStart(2, "0")).join("");
            return `'\\x${hex}'::BLOB`;
          }
          case "decimal-value":
            return s.val.value;
        }
      });
      return `LIST_VALUE(${items.join(", ")})`;
    }
  }
}

// Suppress "declared but never used" — ApplyResult is part of the public
// return-type surface via the Dataset interface, not directly referenced.
export type _ApplyResult = ApplyResult;
