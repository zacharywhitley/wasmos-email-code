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

// -----------------------------------------------------------------
// Driver — the raw-C-ABI-shaped harness the loader returns.
// -----------------------------------------------------------------

/**
 * Thin JS wrapper over the raw runtime-guest C-ABI exports
 * (`wasmcm_parse_v2`, `wasmcm_register_host_provider`,
 * `wasmcm_instantiate_with_imports_v2`, `wasmcm_call_export_v2`, plus
 * the decomposer-aware `wasmcm_provide_precompiled_module{,_with_bytes}`
 * helpers).
 *
 * Handles are opaque `u32` slot indices minted by the runtime-guest.
 * Return `Uint8Array` payloads are freshly-allocated copies owned by
 * the JS caller (the guest-side buffer has already been freed).
 */
export interface RuntimeGuestDriver {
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
   * {@link RuntimeGuestDriver.alloc}. Safe to call with ptr=0.
   */
  free(ptr: number, size: number): void;

  /**
   * Register a host provider (identified by its WIT interface name)
   * with the runtime-guest. Returns an opaque provider handle used by
   * {@link RuntimeGuestDriver.instantiateWithImports} rows.
   */
  registerHostProvider(interfaceName: string, numFuncs: number): number;

  /**
   * Parse a raw component `.wasm` blob and register it with the
   * runtime-guest. Handles the 64 KiB dispatch-scratch cap by falling
   * back to `cabi_realloc` transparently. Returns an opaque component
   * handle for use with {@link RuntimeGuestDriver.instantiateWithImports}.
   */
  parseComponent(bytes: Uint8Array | ArrayBuffer): number;

  /**
   * Instantiate a previously-parsed component, wiring each declared
   * import to a host-provider handle. Pass `[]` to instantiate a
   * component that declares no imports.
   */
  instantiateWithImports(
    componentHandle: number,
    imports: readonly RuntimeImportBinding[],
  ): number;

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
   * Task-95 v2 flow: identical to {@link RuntimeGuestDriver.provideprecompiledModule}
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
   * Invoke a component export by canonical name, passing the raw
   * value-frame bytes as arguments. Returns the raw result frame
   * (empty `Uint8Array` when the export produces no results).
   */
  callExport(
    instanceHandle: number,
    name: string,
    argFrame: Uint8Array | ArrayBuffer,
  ): Uint8Array;
}

// -----------------------------------------------------------------
// Boot bundle.
// -----------------------------------------------------------------

/**
 * Bundle returned by {@link bootRuntimeGuest} / {@link bootRuntimeGuestFromUrl}.
 * `driver` is the primary consumer surface; the raw `module` /
 * `instance` / `memory` / `ex` handles are exposed so advanced hosts
 * can reach past the driver when the driver's shape does not cover
 * their use case (rare).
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
 * One-shot convenience — fetch the raw runtime-guest bytes from `url`
 * and then boot the guest.
 */
export declare function bootRuntimeGuestFromUrl(
  url: string | URL,
): Promise<RuntimeGuestBoot>;

/**
 * Instantiate a raw runtime-guest module with the WasmCM host-side
 * WIT imports satisfied by the closures in `transport-impl.mjs` /
 * `embedder-callbacks-impl.mjs`.
 *
 * Accepts raw bytes (`Uint8Array` / `ArrayBuffer`) for the ordinary
 * `WebAssembly.compile` path, or a pre-compiled `WebAssembly.Module`
 * on hosts that ban runtime compilation (Cloudflare Workers) — pass
 * the module produced by the bundler's CompiledWasm rule.
 */
export declare function bootRuntimeGuest(
  bytesOrModule: Uint8Array | ArrayBuffer | WebAssembly.Module,
): Promise<RuntimeGuestBoot>;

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
  driver: RuntimeGuestDriver,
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
