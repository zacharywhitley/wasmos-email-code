/**
 * `@wasmos/runtime-guest-bridge` — runtime scaffolding for JS bindings
 * emitted by `wit-js-bindgen --role runtime-guest`.
 *
 * The emitter (W1a in the elena-wasm plan) produces
 * `<world>.runtime-guest.mjs` modules that speak the wasm-cm
 * runtime-guest byte-frame codec directly against a driver whose
 * surface matches `@tegmentum/wasmos-browser`. Every wire concern —
 * the 25-tag codec, per-type encoders and decoders, the module-scope
 * handle table backing exported-resource wrapper classes — is inlined
 * into that emitted `.mjs`. There is deliberately no runtime codec
 * dependency across the boundary.
 *
 * This bridge fills the two runtime gaps the emitter leaves open:
 *
 *   - {@link buildWasiImpls}: convert a `@wasmos/wasi-plugins`
 *     `Polyfill` instance's per-interface plugin implementations
 *     into the `impls` shape the emitter's `registerHostProviders`
 *     expects (interface-string keys, lowerCamelCase function keys,
 *     raw-u32 resource handles). Also captures every polyfill
 *     `[resource-drop]<res>` in a structured
 *     {@link DropDispatchers} map so the caller can release backing
 *     host state.
 *   - {@link wireDropDispatchers}: auto-wire that
 *     {@link DropDispatchers} map onto the driver's nm3-era
 *     `onImportedResourceDrop` observer so per-plugin cleanup fires
 *     on every guest `canon.resource.drop`. Requires a caller-
 *     supplied `resolveTypeIdx` (the introspection surface does not
 *     currently expose a machine-readable `(iface, res) → typeIdx`
 *     map) and returns a `dispose()` thunk for deterministic
 *     teardown. Ships alongside the caller-driven
 *     {@link disposeImportedResource} /
 *     {@link disposeAllImportedResources} escape hatches for hosts
 *     that need to drive drops themselves.
 *   - {@link createHandleTable}: a reusable host-side resource
 *     handle table, mirroring the shape the emitter inlines into
 *     every generated `.mjs` for guest-exported resources. Use it
 *     when a host provider implements an *imported* resource type
 *     and needs its own u32 handle space.
 *
 * The remaining exports are lightweight glue: type-only mirrors of
 * the `RuntimeGuestDriver` contract, a stub driver for tests, and
 * name-conversion helpers matching wit-js-bindgen's `safe_ident`
 * exactly so downstream code can hand-author impls without guessing
 * how the emitter casing rules apply.
 */

export type {
  ProviderRouter,
  RuntimeGuestDriver,
  RuntimeImportBinding,
} from "./driver-types.js";

export {
  type HandleTable,
  createHandleTable,
} from "./handle-table.js";

export {
  type WitFunctionShape,
  parseWitFlatName,
  safeIdent,
  toLowerCamel,
} from "./naming.js";

export {
  type BuildWasiImplsOptions,
  type BuildWasiImplsResult,
  type CreateStandardPolyfillOptions,
  type CreateWasiProvidersLifecycle,
  type CreateWasiProvidersOptions,
  type DisposeAllResult,
  type DropDispatchers,
  type IntrospectManifestForResolver,
  type LiveImportedHandles,
  type WasiImpls,
  type WireDropDispatchersOptions,
  type WireDropDispatchersResult,
  buildIsResourceImportedFromIntrospect,
  buildResolveFuncNamesFromIntrospect,
  buildResolveTypeIdxFromIntrospect,
  buildWasiImpls,
  createStandardPolyfill,
  createWasiProviders,
  createWasiProvidersWithLifecycle,
  disposeAllImportedResources,
  disposeImportedResource,
  makeMissingImpl,
  registerMissingImpl,
  wireDropDispatchers,
} from "./wasi-provider.js";

export {
  type StubDriver,
  type StubDriverOptions,
  type StubExportCall,
  type StubRegisteredProvider,
  buildImportBindings,
  makeStubDriver,
} from "./dispatch.js";

export {
  type ImportResultShapes,
  type ResultErrorShape,
  RESULT_ADAPTED_INTERFACES,
  RESULT_SHAPE_ADAPTERS,
  SHOULD_NOT_WRAP,
  pickWrapShape,
  wrapResultReturningFn,
} from "./result-shape-adapter.js";

export {
  serializeDriverCallExport,
} from "./serialize-driver.js";
