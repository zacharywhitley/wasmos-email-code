// @tegmentum/wasmos-browser — barrel entry.
//
// This is the sole entry point declared by the package's `exports`
// map. Consumers boot the runtime-guest through the two functions
// re-exported here:
//
//   import {
//     bootRuntimeGuestFromUrl,
//     bootRuntimeGuest,
//   } from '@tegmentum/wasmos-browser'
//
// The runtime-guest binary itself is served as a separate export so
// bundlers (Vite, esbuild, webpack) can emit it as a static asset:
//
//   import runtimeGuestUrl from
//     '@tegmentum/wasmos-browser/runtime-guest.wasm?url'
//   const { driver } = await bootRuntimeGuestFromUrl(runtimeGuestUrl)
//
// The rest of the package's internals — the `transport-impl` and
// `embedder-callbacks-impl` modules — are intentionally NOT
// re-exported. They implement two host-side WIT interfaces that the
// loader wires in for you; consumers never call them directly. If
// you find yourself needing to reach into them, that's a signal the
// public API is missing something — please open an issue.

export {
  bootRuntimeGuestFromUrl,
  bootRuntimeGuest,
  readRuntimeGuestBytes,
  RuntimeGuestError,
  // Build-time-bundled core-module pre-registration surface for hosts
  // that ban dynamic Wasm compilation (Cloudflare Workers, etc.). See
  // wasmcm-decompose in wasm-cm for the build-time half of the flow.
  preRegisterPrecompiledModules,
  hostRegisterPrecompiledModule,
} from './wasmcm-runtime-guest-loader.mjs'
