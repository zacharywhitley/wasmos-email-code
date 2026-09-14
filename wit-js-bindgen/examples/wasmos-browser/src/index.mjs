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
// The rest of the package's internals — `transport-impl` and most of
// `embedder-callbacks-impl` — remain internal. The only exception is
// the embedder-callbacks router registry, which consumers legitimately
// need at boot time to bind provider handles → JS closures. Those two
// functions are surfaced here (and via the `./embedder-callbacks`
// subpath) so a strict-exports bundler can't cut off the seam.

export {
  bootRuntimeGuestFromUrl,
  bootRuntimeGuest,
  readRuntimeGuestBytes,
  RuntimeGuestError,
  // JSPI capability probe — cheap boolean, safe on any runtime.
  // Callers can use it to pick sync vs. JSPI boot mode at startup.
  jspiAvailable,
  // Build-time-bundled core-module pre-registration surface for hosts
  // that ban dynamic Wasm compilation (Cloudflare Workers, etc.). See
  // wasmcm-decompose in wasm-cm for the build-time half of the flow.
  preRegisterPrecompiledModules,
  hostRegisterPrecompiledModule,
  // Wasm-shape detection — lets callers decide whether an incoming
  // blob is a core module (the runtime-guest itself) or a Component
  // Model component (a workload the runtime-guest will parse and run).
  // See `bootComponentGuest` for the boot-side counterpart.
  detectWasmShape,
  isCoreModule,
  isComponent,
  // Componentised-guest boot path. Wraps
  // `bootRuntimeGuest` + `parseComponent` + `instantiateWithImports`
  // into one call so callers with a `wasm-tools component new` /
  // `cargo component build` output can boot it as a single unit.
  bootComponentGuest,
  bootComponentGuestFromUrl,
  // Multi-driver isolation. Every `bootRuntimeGuest` now allocates its
  // own transport instance by default — handle tables, guest-memory
  // triple, dispatch-callback singletons, jspi/instrument flags are all
  // private per boot. Embedders that host more than one runtime-guest
  // on one page (girder's per-loop-actor isolation to avoid shadow-stack
  // overlap on concurrent JSPI stacks) get this for free.
  //
  // `createTransport` is exposed for the (rarer) case of explicitly
  // sharing state across boots — pass its return value as
  // `bootRuntimeGuest(bytes, { transport })`. `withFreshRuntimeGuest`
  // wraps the fresh-boot + scoped-body pattern.
  createTransport,
  withFreshRuntimeGuest,
} from './wasmcm-runtime-guest-loader.mjs'

// Embedder-callbacks router registry — consumers register a callback
// per provider handle before driving `RuntimeInstance.instantiate` /
// `callExport`. Exposed here so consumers never have to reach into
// `node_modules/.../src/embedder-callbacks-impl.mjs` directly (which
// worked historically because Node and Vite honor relative-path
// imports, but breaks under stricter packagers).
export {
  registerRouter,
  clearRouters,
} from './embedder-callbacks-impl.mjs'
