// TypeScript barrel declarations for @tegmentum/wasmos-browser.
//
// Mirrors `src/index.mjs`'s re-export list. All types resolve to their
// canonical definitions in `wasmcm-runtime-guest-loader.d.mts`.

export {
  bootRuntimeGuestFromUrl,
  bootRuntimeGuest,
  readRuntimeGuestBytes,
  RuntimeGuestError,
  jspiAvailable,
  preRegisterPrecompiledModules,
  hostRegisterPrecompiledModule,
  detectWasmShape,
  isCoreModule,
  isComponent,
  bootComponentGuest,
  bootComponentGuestFromUrl,
} from "./wasmcm-runtime-guest-loader.mjs";

export type {
  RuntimeGuestBoot,
  RuntimeGuestJspiBoot,
  RuntimeGuestAnyBoot,
  RuntimeGuestDriver,
  RuntimeGuestJspiDriver,
  AnyRuntimeGuestDriver,
  RuntimeImportBinding,
  BootRuntimeGuestOptions,
  DecomposeManifest,
  DecomposeManifestEntry,
  WasmShape,
  ComponentGuestBoot,
  ComponentGuestJspiBoot,
  ComponentGuestAnyBoot,
  BootComponentGuestOptions,
  ComponentIntrospection,
  ComponentExternEntry,
  ComponentImportResource,
} from "./wasmcm-runtime-guest-loader.mjs";

/**
 * Register a JS router for a provider handle. The callback is invoked
 * on every `embedder-callbacks::host-call` reaching that handle:
 *
 *   (funcIdx: number, args: Uint8Array) => Uint8Array
 *   // OR (JSPI mode only):
 *   (funcIdx: number, args: Uint8Array) => Promise<Uint8Array>
 *
 * The router must be registered BEFORE the harness drives
 * `RuntimeInstance.instantiate` on any component whose imports
 * declare this provider — otherwise the call surfaces
 * `no ProviderRouter registered for providerHandle=...`.
 */
export declare function registerRouter(
  providerHandle: number,
  router: (funcIdx: number, args: Uint8Array) => Uint8Array | Promise<Uint8Array>,
): void;

/**
 * Wipe every router previously bound via {@link registerRouter}. Handy
 * between tests so a leftover binding from a prior scenario doesn't
 * silently satisfy a call in the next one.
 */
export declare function clearRouters(): void;
