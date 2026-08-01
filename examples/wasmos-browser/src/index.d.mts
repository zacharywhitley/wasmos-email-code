// TypeScript barrel declarations for @tegmentum/wasmos-browser.
//
// Mirrors `src/index.mjs`'s re-export list. All types resolve to their
// canonical definitions in `wasmcm-runtime-guest-loader.d.mts`.

export {
  bootRuntimeGuestFromUrl,
  bootRuntimeGuest,
  readRuntimeGuestBytes,
  RuntimeGuestError,
  preRegisterPrecompiledModules,
  hostRegisterPrecompiledModule,
} from "./wasmcm-runtime-guest-loader.mjs";

export type {
  RuntimeGuestBoot,
  RuntimeGuestDriver,
  RuntimeImportBinding,
  DecomposeManifest,
  DecomposeManifestEntry,
} from "./wasmcm-runtime-guest-loader.mjs";
