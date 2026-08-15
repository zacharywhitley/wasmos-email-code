// TypeScript declarations for wasmcm-runtime-guest-loader.mjs.
//
// These types describe the public surface of the browser-lane loader
// for the raw wasmcm_runtime_guest.wasm core module. They are hand-
// authored (not generated) because wit-js-bindgen's WIT-driven codegen
// operates on the guest side; this file is the host-side scaffold that
// binds the guest's WIT imports as JS closures.
//
// The runtime shape here has to stay in lockstep with the .mjs. If you
// touch the loader's exported names, argument counts, or return shapes,
// update these declarations too.

// -----------------------------------------------------------------
// Value types.
// -----------------------------------------------------------------

/**
 * A single import binding fed to {@link RuntimeGuestDriver.instantiateWithImports}.
 * Each row names a WIT interface and the host-provider handle that
 * satisfies it (returned earlier by
 * {@link RuntimeGuestDriver.registerHostProvider}).
 */
export interface RuntimeImportBinding {
  interfaceName: string;
  providerHandle: number;
}

/**
 * The decomposer manifest emitted by wasm-cm's `wasmcm-decompose` tool.
 * Version 1 shipped whole components; version 2 strips module sections
 * from the wire and requires raw bytes at parse time so the runtime-
 * guest can reconstruct them.
 */
export interface DecomposeManifestEntry {
  hash: string;
  path: string;
  /**
   * v2 field: relative path to a raw-bytes mirror of each sidecar.
   * Absent in v1 manifests.
   */
  bytes_path?: string;
  size?: number;
}

export interface DecomposeManifest {
  version?: number;
  component_hash?: string;
  core_modules: DecomposeManifestEntry[];
}

/**
 * A single imported-resource type surfaced by
 * {@link RuntimeGuestDriverBase.introspect} on `kind: "instance"`
 * imports whose WIT interface contributes resource types to the outer
 * component's type-index space.
 *
 * `typeIdx` is the component-scope TypeIdx the runtime accepts on
 * {@link RuntimeGuestDriverBase.onImportedResourceDrop}; consumers
 * build an `(iface, resource) → typeIdx` map at boot time from an
 * `introspect()` snapshot and drive per-resource observer registration.
 */
export interface ComponentImportResource {
  name: string;
  typeIdx: number;
}

/**
 * A single top-level import or export in a
 * {@link ComponentIntrospection} manifest. Emitted verbatim by
 * `wasmcm_tools_core::component_json::emit_json` in wasm-cm.
 *
 * `resources` is present only on `kind: "instance"` imports whose
 * interface contributes imported-resource types — see
 * {@link ComponentImportResource}.
 */
export interface ComponentExternEntry {
  name: string;
  kind:
    | "instance"
    | "func"
    | "type"
    | "component"
    | "core-module"
    | "value"
    | "unknown";
  signature: string;
  resources?: ComponentImportResource[];
}

/**
 * Parsed JSON manifest returned by
 * {@link RuntimeGuestDriverBase.introspect}. Mirrors the schema
 * documented on wasm-cm's `wasmcm_tools_core::component_json` module:
 * a `world` / `package` header plus arrays of typed import/export
 * entries.
 *
 * The manifest is a snapshot of the parsed component's IR at
 * introspection time — safe to cache for the lifetime of the
 * instance handle. Two `introspect()` calls on the same handle
 * return byte-identical objects.
 */
export interface ComponentIntrospection {
  world: string;
  package: string;
  imports: ComponentExternEntry[];
  exports: ComponentExternEntry[];
}

// -----------------------------------------------------------------
// Driver — the raw-C-ABI-shaped harness the loader returns.
// -----------------------------------------------------------------
//
// JSPI Promise-wrap sharp edge (READ BEFORE WRITING A STRUCTURAL
// DRIVER PARAM). Two methods change return type between sync and JSPI
// mode because the underlying wasm exports get wrapped in
// `WebAssembly.promising` when JSPI is engaged:
//
//   * `instantiateWithImports` — `number` in sync, `Promise<number>`
//     in JSPI (a `host-call` fired during instantiation may suspend
//     on a Promise-returning router).
//   * `callExport` — `Uint8Array` in sync, `Promise<Uint8Array>` in
//     JSPI (same reason — the router can suspend mid-call for
//     `session.run` / `fetch` / any Promise-returning host work).
//
// `parseComponent`, `registerHostProvider`, `registerRouter`, `alloc`,
// `free`, and the `provideprecompiledModule[WithBytes]` helpers are
// pure guest work with no host round-trip — their return types are
// identical in both modes and are NOT Promise-wrapped.
//
// If your consumer statically knows the driver mode, import the
// precise interface (`RuntimeGuestDriver` for sync,
// `RuntimeGuestJspiDriver` for JSPI) and let TypeScript keep the
// return types tight. If your consumer accepts a driver whose mode
// is decided at boot time (e.g. `{ jspi: "auto" }`, or a helper
// library that forwards whatever the caller booted), take
// `AnyRuntimeGuestDriver` — the union yields
// `number | Promise<number>` and `Uint8Array | Promise<Uint8Array>`
// on the two affected calls, so TypeScript forces an `await` and the
// downstream code cannot silently store a Promise as a u32 handle.
//
// The "silent Promise as handle" failure mode is not hypothetical:
// under JSPI a missing await captures the returned Promise object,
// coerces it through `BigInt.asUintN(64, ...)` inside the driver's
// next call, and traps with
//   `wasmcm_call_export_v2: guest err tag=8 msg=instance handle out
//    of range`
// on the first `callExport`. Awaiting unconditionally works in both
// modes — `await` on a plain number resolves to itself — so the
// widened union return on `AnyRuntimeGuestDriver` is the safest
// structural default.

/**
 * Driver methods that behave the same in sync and JSPI modes. Split
 * out so the JSPI-vs-sync return-type divergence lives on the two
 * subinterfaces below without duplicating boilerplate.
 *
 * None of the base methods below are JSPI-Promise-wrapped —
 * `parseComponent`, `registerHostProvider`, `registerRouter`,
 * `provideprecompiledModule[WithBytes]`, `alloc`, and `free` are pure
 * guest / JS work with no `host-call` round-trip. See the header
 * comment above for the two methods that DO diverge
 * (`instantiateWithImports` and `callExport`, on the subinterfaces).
 */
interface RuntimeGuestDriverBase {
  /**
   * Allocate `size` bytes on the runtime-guest's LIFO dispatch scratch.
   * Returns 0 if the request exceeds the 64 KiB cap; the caller must
   * fall back to `cabi_realloc`. Prefer routing large buffers through
   * the higher-level driver methods below, which handle the fallback
   * internally.
   */
  alloc(size: number, align?: number): number;

  /**
   * Free a dispatch-scratch buffer previously returned by
   * {@link RuntimeGuestDriverBase.alloc}. Safe to call with ptr=0.
   */
  free(ptr: number, size: number): void;

  /**
   * Register a host provider (identified by its WIT interface name)
   * with the runtime-guest. Returns an opaque provider handle used by
   * the JSPI-agnostic instantiate flow.
   */
  registerHostProvider(interfaceName: string, numFuncs: number): number;

  /**
   * Register a dispatch callback for a provider handle previously
   * returned by {@link registerHostProvider}. Delegates to the
   * module-level `registerRouter` in `./embedder-callbacks-impl.mjs` —
   * exposed as a method here so tools that expect a single object
   * carrying both `registerHostProvider` and `registerRouter` (notably
   * `wit-js-bindgen --role runtime-guest`'s emitted
   * `registerHostProviders(driver, impls)`) can pass a bare driver.
   */
  registerRouter(
    providerHandle: number,
    router: (funcIdx: number, args: Uint8Array) => Uint8Array | Promise<Uint8Array>,
  ): void;

  /**
   * Parse a raw component `.wasm` blob and register it with the
   * runtime-guest. Handles the 64 KiB dispatch-scratch cap by falling
   * back to `cabi_realloc` transparently.
   */
  parseComponent(bytes: Uint8Array | ArrayBuffer): number;

  /**
   * Task-92 decompose flow: hand the runtime-guest a `(hash → host
   * module handle)` pair so `HostEngineWasm::compile` short-circuits
   * to a pre-registered `WebAssembly.Module` instead of asking the
   * (potentially banned) `host-compile` primitive to compile fresh
   * bytes. `hash` must be a 32-byte SHA-256 digest.
   */
  provideprecompiledModule(
    hash: Uint8Array,
    hostModuleHandle: bigint | number,
  ): void;

  /**
   * Task-95 v2 flow: identical to {@link RuntimeGuestDriverBase.provideprecompiledModule}
   * but also hands over the raw module bytes so `wasmcm_parse_v2` can
   * splice them back into a v2-stripped component's wire-removed
   * ModuleSection slots at parse time.
   */
  provideprecompiledModuleWithBytes(
    hash: Uint8Array,
    bytes: Uint8Array,
    hostModuleHandle: bigint | number,
  ): void;

  /**
   * nm3 (F2 landing) — register a host observer for canon.resource.drop
   * firings on the resource named by `typeIdx` on the given instance.
   *
   * Bridges the JS side of the "guest dropped an imported resource"
   * callback the F2-era `@wasmos/runtime-guest-bridge` scaffold was
   * built against. Under the hood, mints a callable via
   * `transport-impl`'s `hostRegisterCallable` and passes the resulting
   * FuncHandle to the runtime-guest export
   * `wasmcm_set_imported_resource_drop_observer`.
   *
   * Semantics:
   *
   *   * `cb` receives a single argument: the reclaimed handle (u32).
   *   * The observer is fire-and-forget; its return value is ignored
   *     and any error it throws is swallowed at the seam so the drop
   *     itself always completes.
   *   * Registering a fresh `cb` for the same `(instanceHandle,
   *     typeIdx)` tuple replaces the prior observer.
   *   * `cb === null` unregisters. Same on both sync + JSPI drivers.
   *
   * `typeIdx` is the component-level type index of the resource type
   * in this instance's parsed component (surfaced via
   * `wasmcm_instance_introspect`'s JSON body — that mapping layer
   * lives in the consumer / bridge, not in this driver). Passing an
   * unknown `typeIdx` throws `RuntimeGuestError` with the runtime-
   * guest's diagnostic.
   *
   * Throws (not `RuntimeGuestError`, a bare `Error`) when the
   * runtime-guest blob predates the F2 landing and the required
   * `wasmcm_set_imported_resource_drop_observer` export is absent.
   *
   * Pure JS work with no `host-call` round-trip — identical shape on
   * both sync + JSPI drivers.
   */
  onImportedResourceDrop(
    instanceHandle: number,
    typeIdx: number,
    cb: ((handle: number) => void) | null,
  ): void;

  /**
   * FU-1 (2026-08-15) — introspect the parsed component behind
   * `instanceHandle` and return its WIT manifest as a typed JS object.
   *
   * Wraps the two-call length-probe of the raw
   * `wasmcm_instance_introspect` FFI: first probes for the byte length,
   * then allocates a scratch buffer and copies the JSON out and
   * `JSON.parse`s it into the returned {@link ComponentIntrospection}.
   *
   * Consumers of this method typically feed the returned manifest to
   * `buildResolveTypeIdxFromIntrospect` (in `@wasmos/runtime-guest-bridge`)
   * to build an `(iface, resource) → typeIdx` map for driving
   * per-resource observer registration via
   * {@link RuntimeGuestDriverBase.onImportedResourceDrop}.
   *
   * Throws a plain `Error` (NOT `RuntimeGuestError`) when:
   *   * `instanceHandle` names no live instance (raw export returns 0),
   *   * `JSON.parse` fails — the raw text is attached to the error as
   *     `.rawText` so a caller can log it for wasm-cm-side debugging,
   *   * the runtime-guest predates the FFI (missing export).
   *
   * Pure guest work — identical shape on both sync and JSPI drivers,
   * NOT `WebAssembly.promising`-wrapped.
   */
  introspect(instanceHandle: number): ComponentIntrospection;
}

/**
 * Sync-mode driver — pre-JSPI shape, unchanged from earlier releases.
 * `callExport` and `instantiateWithImports` return values directly.
 * Returned by {@link bootRuntimeGuest} when the caller passes
 * `{ jspi: false }` explicitly (omitting the option now defaults to
 * `"auto"`, which returns {@link AnyRuntimeGuestDriver}).
 *
 * Thin JS wrapper over the raw runtime-guest C-ABI exports
 * (`wasmcm_parse_v2`, `wasmcm_register_host_provider`,
 * `wasmcm_instantiate_with_imports_v2`, `wasmcm_call_export_v2`, plus
 * the decomposer-aware `wasmcm_provide_precompiled_module{,_with_bytes}`
 * helpers). Handles are opaque `u32` slot indices minted by the
 * runtime-guest. Return `Uint8Array` payloads are freshly-allocated
 * copies owned by the JS caller.
 *
 * Only import this precise sync-mode interface when the driver mode
 * is statically known at the call site (i.e. you booted with
 * `{ jspi: false }`). If the driver you receive was booted with
 * `jspi: true` or `jspi: "auto"` (the default), use
 * {@link RuntimeGuestJspiDriver} or {@link AnyRuntimeGuestDriver}
 * instead — the widened returns will force `await`s and prevent the
 * "Promise stored as handle" trap documented on the section header.
 */
export interface RuntimeGuestDriver extends RuntimeGuestDriverBase {
  /** Discriminant: `false` in sync mode. */
  readonly jspi: false;

  /**
   * Instantiate a previously-parsed component, wiring each declared
   * import to a host-provider handle. Pass `[]` to instantiate a
   * component that declares no imports.
   *
   * Sync-mode return — the JSPI sibling
   * ({@link RuntimeGuestJspiDriver.instantiateWithImports}) returns
   * `Promise<number>`. If the mode is not statically known, take
   * {@link AnyRuntimeGuestDriver} and TypeScript will widen this to
   * `number | Promise<number>` so the caller is forced to `await`.
   */
  instantiateWithImports(
    componentHandle: number,
    imports: readonly RuntimeImportBinding[],
  ): number;

  /**
   * Invoke a component export by canonical name, passing the raw
   * value-frame bytes as arguments. Returns the raw result frame
   * (empty `Uint8Array` when the export produces no results).
   *
   * Sync-mode return — the JSPI sibling
   * ({@link RuntimeGuestJspiDriver.callExport}) returns
   * `Promise<Uint8Array>`. If the mode is not statically known, take
   * {@link AnyRuntimeGuestDriver} and TypeScript will widen this to
   * `Uint8Array | Promise<Uint8Array>` so the caller is forced to
   * `await`.
   */
  callExport(
    instanceHandle: number,
    name: string,
    argFrame: Uint8Array | ArrayBuffer,
  ): Uint8Array;
}

/**
 * JSPI-mode driver — {@link RuntimeGuestDriver}'s async-return
 * sibling. The export-invoking methods return Promises so a
 * `WebAssembly.Suspending`-wrapped embedder-callbacks router can
 * await async host work (onnxruntime-web `session.run`, `fetch`, …)
 * mid-call.
 *
 * Booted by passing `{ jspi: true }` to {@link bootRuntimeGuest} on
 * a runtime that exposes `WebAssembly.Suspending` and
 * `WebAssembly.promising` (Chrome 137+, Node 26 default, Node 22
 * with `--experimental-wasm-jspi`).
 *
 * Sharp edge — every JSPI return must be awaited. See the section
 * header comment for what happens when a `Promise<number>` handle
 * is stored verbatim and later fed to `callExport`.
 */
export interface RuntimeGuestJspiDriver extends RuntimeGuestDriverBase {
  /** Discriminant: `true` in JSPI mode. */
  readonly jspi: true;

  /**
   * Instantiate a previously-parsed component, wiring each declared
   * import to a host-provider handle. Pass `[]` to instantiate a
   * component that declares no imports.
   *
   * JSPI-mode return: `Promise<number>` (the underlying
   * `wasmcm_instantiate_with_imports_v2` export is
   * `WebAssembly.promising`-wrapped so a host callback fired during
   * instantiation can suspend on a Promise-returning router). The
   * sync sibling ({@link RuntimeGuestDriver.instantiateWithImports})
   * returns `number` directly. Callers MUST `await` this method's
   * return before treating it as an instance handle — capturing the
   * Promise object verbatim traps at the next `callExport` with
   * `instance handle out of range`.
   */
  instantiateWithImports(
    componentHandle: number,
    imports: readonly RuntimeImportBinding[],
  ): Promise<number>;

  /**
   * Invoke a component export by canonical name, passing the raw
   * value-frame bytes as arguments. Returns the raw result frame
   * (empty `Uint8Array` when the export produces no results).
   *
   * JSPI-mode return: `Promise<Uint8Array>` (the underlying
   * `wasmcm_call_export_v2` export is `WebAssembly.promising`-
   * wrapped so a Suspending-wrapped router can await async host work
   * mid-call). The sync sibling ({@link RuntimeGuestDriver.callExport})
   * returns `Uint8Array` directly. Callers MUST `await` this
   * method's return before decoding the result frame.
   */
  callExport(
    instanceHandle: number,
    name: string,
    argFrame: Uint8Array | ArrayBuffer,
  ): Promise<Uint8Array>;
}

/**
 * Widened structural driver surface — the union of the sync and JSPI
 * flavors. Returned by {@link bootRuntimeGuest} when the JSPI
 * capability is decided at boot time (`jspi: "auto"`), and the
 * recommended parameter type for any consumer that does not
 * statically know which mode the driver is in.
 *
 * Because TypeScript takes the union of return types when a method
 * is called on a union of interfaces, calls on this type widen to:
 *
 *   * `instantiateWithImports(...)` → `number | Promise<number>`
 *   * `callExport(...)`             → `Uint8Array | Promise<Uint8Array>`
 *
 * Both widened returns fail to satisfy the `number` / `Uint8Array`
 * parameter slots on the same driver's follow-up calls, so
 * TypeScript refuses to let a missing `await` compile — exactly the
 * safety the split-interface design provides for consumers that opt
 * in. Callers who want to preserve a fast path can narrow via the
 * `driver.jspi` discriminant.
 *
 * Awaiting unconditionally is always sound — `await` on a plain
 * number resolves to itself — so structural consumers can also elect
 * to await every JSPI-affected call regardless of the discriminant.
 */
export type AnyRuntimeGuestDriver = RuntimeGuestDriver | RuntimeGuestJspiDriver;

/**
 * Common options for {@link bootRuntimeGuest} / {@link bootRuntimeGuestFromUrl}.
 *
 * `jspi` — WebAssembly JavaScript Promise Integration boot mode.
 *   * `true`   — force JSPI. Throws if the runtime lacks
 *     `WebAssembly.Suspending` / `WebAssembly.promising`.
 *   * `"auto"` / omitted — enable when detected, else fall back to
 *     sync mode. This is the default. On runtimes with JSPI (Chrome
 *     137+, Node 26 default, Node 22 with `--experimental-wasm-jspi`)
 *     the runtime-guest routes `host-compile` through
 *     `WebAssembly.compile` and `host-instantiate-with-imports`
 *     through `WebAssembly.instantiate` (both async, no 8 MB
 *     main-thread cap), unblocking Wall A for large components
 *     whose core sub-modules exceed the sync-compile ceiling
 *     (DuckLink's 42.5 MB `ducklink_core.wasm` being the motivating
 *     case). Runtimes without JSPI fall through to sync mode —
 *     no regression vs the pre-auto default.
 *   * `false` — force sync mode. Explicit opt-out for consumers
 *     that depend on the sync-shaped driver return types (`number`
 *     rather than `Promise<number>`) or that know their workload
 *     fits under the sync cap and prefer to skip the
 *     `WebAssembly.promising` wrapper cost.
 *
 * See the loader's JSDoc for the full contract; short version: JSPI
 * mode wraps the embedder-callbacks `host-call` closure in
 * `WebAssembly.Suspending` and the export-invoking driver methods in
 * `WebAssembly.promising`, letting router callables return Promises.
 *
 * `instrumentCore` — optional pre-compile hook applied to every
 * workload core-module before `WebAssembly.compile` /
 * `new WebAssembly.Module`. Return the transformed bytes. Typical use:
 * `wasm-opt --log-execution` inserting `env.log_execution` calls at
 * loop headers for JS-driven preemption. Promise-returning form works
 * only on the async compile path (JSPI mode); on the sync path a
 * Promise return throws.
 *
 * `instantiateCore` — optional replacement for the default
 * `new WebAssembly.Instance` / `WebAssembly.instantiate` call. Receives
 * the compiled module plus the imports object the runtime-guest built
 * from its imports frame; may merge in additional bindings (e.g.
 * supply `env.log_execution` as a `WebAssembly.Suspending` function
 * for the auto-instrumented core module) before instantiating.
 * Promise-returning form works on the async instantiate paths (JSPI
 * mode or when the frame carries imports); on the sync no-imports
 * fast path a Promise return throws.
 *
 * Shape parity with `@tegmentum/wasi-polyfill`'s `instrumentCore` +
 * `instantiateCore` hooks — the same seam, ported to the runtime-guest
 * pattern instead of jco.
 */
export interface BootRuntimeGuestOptions {
  jspi?: boolean | "auto";
  instrumentCore?: (bytes: Uint8Array) => Uint8Array | Promise<Uint8Array>;
  instantiateCore?: (
    module: WebAssembly.Module,
    imports: WebAssembly.Imports,
  ) => WebAssembly.Instance | Promise<WebAssembly.Instance>;
}

// -----------------------------------------------------------------
// Boot bundle.
// -----------------------------------------------------------------

/**
 * Bundle returned by sync-mode {@link bootRuntimeGuest} /
 * {@link bootRuntimeGuestFromUrl} — i.e. under an explicit
 * `{ jspi: false }`. (Omitting the option now defaults to `"auto"`,
 * which returns {@link RuntimeGuestAnyBoot}.) `driver` is the primary
 * consumer surface; the raw `module` / `instance` / `memory` / `ex`
 * handles are exposed so advanced hosts can reach past the driver
 * when the driver's shape does not cover their use case (rare).
 */
export interface RuntimeGuestBoot {
  module: WebAssembly.Module;
  instance: WebAssembly.Instance;
  memory: WebAssembly.Memory;
  /**
   * Raw guest exports keyed by name. Includes both the runtime-guest's
   * C-ABI exports (`wasmcm_*`) and the wit-bindgen-emitted CM-native
   * `dispatch-host-callback` bridge. `ExportValue` is intentionally
   * broad — consult the driver methods for typed access.
   */
  ex: Record<string, WebAssembly.ExportValue>;
  driver: RuntimeGuestDriver;
}

/** JSPI-mode boot bundle — mirrors {@link RuntimeGuestBoot} with an async driver. */
export interface RuntimeGuestJspiBoot {
  module: WebAssembly.Module;
  instance: WebAssembly.Instance;
  memory: WebAssembly.Memory;
  ex: Record<string, WebAssembly.ExportValue>;
  driver: RuntimeGuestJspiDriver;
}

/**
 * Union returned when the JSPI capability is decided at runtime
 * (`{ jspi: "auto" }`, or an omitted `jspi` — the default).
 */
export interface RuntimeGuestAnyBoot {
  module: WebAssembly.Module;
  instance: WebAssembly.Instance;
  memory: WebAssembly.Memory;
  ex: Record<string, WebAssembly.ExportValue>;
  driver: AnyRuntimeGuestDriver;
}

// -----------------------------------------------------------------
// Errors.
// -----------------------------------------------------------------

/**
 * Error thrown by driver methods when the runtime-guest's err slot
 * reports a non-OK tag. Numeric tags mirror wasm-cm's `HOST_ERR_*`
 * constants (1=malformed, 2=invalid, 3=unlinkable, 4=uninstantiable,
 * 5=compile, 6=trap, 7=unsupported, 8=invalid-handle, 9=io);
 * `trapSubtag` is meaningful only when `tag === 6`.
 */
export declare class RuntimeGuestError extends Error {
  constructor(site: string, tag: number, message: string, trapSubtag?: number);
  readonly name: "RuntimeGuestError";
  readonly site: string;
  readonly tag: number;
  readonly rawMessage: string;
  readonly trapSubtag: number;
}

// -----------------------------------------------------------------
// Entry points.
// -----------------------------------------------------------------

/**
 * Fetch the raw wasmcm_runtime_guest.wasm blob from a URL. Not usually
 * called directly — prefer {@link bootRuntimeGuestFromUrl}.
 */
export declare function readRuntimeGuestBytes(
  url: string | URL,
): Promise<Uint8Array>;

/**
 * Classification of a wasm blob by its 8-byte preamble.
 *
 * - `"core-module"` — plain `WebAssembly.compile`-shaped bytes. In
 *   this loader's context that means the runtime-guest interpreter
 *   binary itself (`wasmcm_runtime_guest.wasm`).
 * - `"component"` — a Component Model component (`\0asm\x0d\x00\x01\x00`
 *   preamble), typically the output of `wasm-tools component new` or
 *   `cargo component build`. Boot it via `bootComponentGuest` (or the
 *   auto-dispatch behaviour of `bootRuntimeGuest`).
 * - `"unknown"` — buffer is too short, magic is wrong, or the layer
 *   byte matches neither shape.
 */
export type WasmShape = "core-module" | "component" | "unknown";

/**
 * Classify a wasm blob by inspecting its 8-byte preamble. Cheap and
 * synchronous — the entire preamble is inspected, no compilation.
 */
export declare function detectWasmShape(
  bytes: Uint8Array | ArrayBuffer,
): WasmShape;

/** Convenience predicate — `detectWasmShape(bytes) === "core-module"`. */
export declare function isCoreModule(
  bytes: Uint8Array | ArrayBuffer,
): boolean;

/** Convenience predicate — `detectWasmShape(bytes) === "component"`. */
export declare function isComponent(
  bytes: Uint8Array | ArrayBuffer,
): boolean;

/**
 * Detect the ambient JSPI capability. Chrome 137+, Node 26 default,
 * and Node 22 with `--experimental-wasm-jspi` all expose the two
 * global constructors this checks.
 */
export declare function jspiAvailable(): boolean;

/**
 * One-shot convenience — fetch the raw runtime-guest bytes from `url`
 * and then boot the guest. Overloaded on the `jspi` option so callers
 * that opt in statically get the async driver types without a cast.
 *
 * Note the omitted-options default flavor is `"auto"` — same as
 * passing `{ jspi: "auto" }`. Callers who need the strict sync-only
 * driver types (`number` / `Uint8Array` returns rather than the
 * widened union) must pass `{ jspi: false }` explicitly.
 */
export declare function bootRuntimeGuestFromUrl(
  url: string | URL,
  options: BootRuntimeGuestOptions & { jspi: true },
): Promise<RuntimeGuestJspiBoot>;
export declare function bootRuntimeGuestFromUrl(
  url: string | URL,
  options: BootRuntimeGuestOptions & { jspi: false },
): Promise<RuntimeGuestBoot>;
export declare function bootRuntimeGuestFromUrl(
  url: string | URL,
  options?: BootRuntimeGuestOptions & { jspi?: "auto" | undefined },
): Promise<RuntimeGuestAnyBoot>;

/**
 * Instantiate a raw runtime-guest module with the WasmCM host-side
 * WIT imports satisfied by the closures in `transport-impl.mjs` /
 * `embedder-callbacks-impl.mjs`.
 *
 * Accepts raw bytes (`Uint8Array` / `ArrayBuffer`) for the ordinary
 * `WebAssembly.compile` path, or a pre-compiled `WebAssembly.Module`
 * on hosts that ban runtime compilation (Cloudflare Workers) — pass
 * the module produced by the bundler's CompiledWasm rule.
 *
 * `{ jspi: true }` forces JSPI boot mode (throws if the runtime
 * lacks JSPI); `{ jspi: false }` forces sync mode. Omitting `jspi`
 * (or passing `"auto"`) auto-enables JSPI when the runtime exposes
 * it, which is the recommended default: it lets embedder-callbacks
 * routers return Promises AND routes workload `host-compile` /
 * `host-instantiate-with-imports` through the async
 * `WebAssembly.compile` / `WebAssembly.instantiate` APIs, unblocking
 * Wall A (V8's 8 MB main-thread sync-compile cap).
 *
 * Overloaded on the `jspi` option so a static `{ jspi: true }` yields
 * the async driver types without a cast; omitting the option yields
 * the widened `AnyRuntimeGuestDriver` — see the JSPI Promise-wrap
 * sharp-edge header above for the type-level safety this provides.
 */
export declare function bootRuntimeGuest(
  bytesOrModule: Uint8Array | ArrayBuffer | WebAssembly.Module,
  options: BootRuntimeGuestOptions & { jspi: true },
): Promise<RuntimeGuestJspiBoot>;
export declare function bootRuntimeGuest(
  bytesOrModule: Uint8Array | ArrayBuffer | WebAssembly.Module,
  options: BootRuntimeGuestOptions & { jspi: false },
): Promise<RuntimeGuestBoot>;
export declare function bootRuntimeGuest(
  bytesOrModule: Uint8Array | ArrayBuffer | WebAssembly.Module,
  options?: BootRuntimeGuestOptions & { jspi?: "auto" | undefined },
): Promise<RuntimeGuestAnyBoot>;

/**
 * Common shape returned by {@link bootComponentGuest} — the runtime-
 * guest boot bundle plus the parse / instantiate handles for the
 * component that was loaded on top of it.
 */
export interface ComponentGuestBoot extends RuntimeGuestBoot {
  /** The component `Uint8Array` (verbatim). */
  component: Uint8Array;
  /** `driver.parseComponent(componentBytes)` result. */
  componentHandle: number;
  /** `driver.instantiateWithImports(componentHandle, imports)` result. */
  instanceHandle: number;
}

/** JSPI-mode {@link ComponentGuestBoot} — mirrors it with an async driver. */
export interface ComponentGuestJspiBoot extends RuntimeGuestJspiBoot {
  component: Uint8Array;
  componentHandle: number;
  instanceHandle: number;
}

/** Union returned when the JSPI capability is decided at runtime. */
export interface ComponentGuestAnyBoot extends RuntimeGuestAnyBoot {
  component: Uint8Array;
  componentHandle: number;
  instanceHandle: number;
}

/**
 * Options accepted by {@link bootComponentGuest} /
 * {@link bootComponentGuestFromUrl}. Exactly one of `runtimeGuestBytes`
 * or `runtimeGuest` must be supplied — either fresh-boot the runtime-
 * guest interpreter from raw bytes, or reuse a bundle a prior call
 * returned so several components share one interpreter.
 */
export interface BootComponentGuestOptions extends BootRuntimeGuestOptions {
  /** Raw bytes / precompiled module for `wasmcm_runtime_guest.wasm`. */
  runtimeGuestBytes?: Uint8Array | ArrayBuffer | WebAssembly.Module;
  /** Reuse a previously-booted runtime-guest bundle. */
  runtimeGuest?: RuntimeGuestBoot | RuntimeGuestJspiBoot | RuntimeGuestAnyBoot;
  /**
   * Component-level import wiring — one entry per WIT interface the
   * component declares as an import. `providerHandle` must come from
   * a prior `driver.registerHostProvider(interfaceName, funcCount)`
   * call. Omit or `[]` for a component that declares no imports.
   */
  imports?: readonly RuntimeImportBinding[];
}

/**
 * Boot a Component Model component on top of the runtime-guest
 * interpreter. See the loader's JSDoc for the full contract.
 *
 * Overloaded on the `jspi` option so `{ jspi: true }` yields the async
 * driver bundle without a cast. Omitting `jspi` (or passing `"auto"`)
 * defaults to the auto-detection path — see
 * {@link bootRuntimeGuest} for what that implies.
 */
export declare function bootComponentGuest(
  componentBytes: Uint8Array | ArrayBuffer,
  options: BootComponentGuestOptions & { jspi: true },
): Promise<ComponentGuestJspiBoot>;
export declare function bootComponentGuest(
  componentBytes: Uint8Array | ArrayBuffer,
  options: BootComponentGuestOptions & { jspi: false },
): Promise<ComponentGuestBoot>;
export declare function bootComponentGuest(
  componentBytes: Uint8Array | ArrayBuffer,
  options?: BootComponentGuestOptions & { jspi?: "auto" | undefined },
): Promise<ComponentGuestAnyBoot>;

/** URL-fetching sibling of {@link bootComponentGuest}. */
export declare function bootComponentGuestFromUrl(
  url: string | URL,
  options: BootComponentGuestOptions & { jspi: true },
): Promise<ComponentGuestJspiBoot>;
export declare function bootComponentGuestFromUrl(
  url: string | URL,
  options: BootComponentGuestOptions & { jspi: false },
): Promise<ComponentGuestBoot>;
export declare function bootComponentGuestFromUrl(
  url: string | URL,
  options?: BootComponentGuestOptions & { jspi?: "auto" | undefined },
): Promise<ComponentGuestAnyBoot>;

/**
 * Register every module in a `wasmcm-decompose`-emitted manifest with
 * the runtime-guest so subsequent `host-compile` requests short-
 * circuit against a pre-compiled `WebAssembly.Module`.
 *
 * `manifest.version >= 2` requires `bytesByHash` so the runtime-guest
 * can reconstruct a stripped component at parse time; passing only
 * `modulesByHash` for a v2 manifest throws.
 *
 * Returns the number of modules registered. Fail-fast: any missing
 * hash throws before any partial registration lands.
 */
export declare function preRegisterPrecompiledModules(
  driver: AnyRuntimeGuestDriver,
  manifest: DecomposeManifest,
  modulesByHash:
    | Map<string, WebAssembly.Module>
    | Record<string, WebAssembly.Module>,
  bytesByHash?:
    | Map<string, Uint8Array | ArrayBuffer>
    | Record<string, Uint8Array | ArrayBuffer>,
): number;

/**
 * Register an already-compiled `WebAssembly.Module` in the transport's
 * host-module handle table without going through `new WebAssembly.Module(bytes)`.
 * Motivating case: hosts that ban dynamic Wasm compilation at runtime
 * (Cloudflare Workers) can supply modules that were compiled at build
 * time via a bundler's CompiledWasm rule.
 *
 * Returns a `u64` host module handle (as `bigint`) suitable for feeding
 * into {@link RuntimeGuestDriver.provideprecompiledModule}.
 */
export declare function hostRegisterPrecompiledModule(
  module: WebAssembly.Module,
): bigint;
