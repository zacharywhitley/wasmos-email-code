// runtime-shim-wasmos.js — parallel-path port target for `runtime-shim.js`.
//
// Status: Slice 1 of the wasi-polyfill → wasmos port. Boots the wasmos
// runtime-guest through `@tegmentum/wasmos-browser` and layers
// `@tegmentum/wasmos-host-js` on top for the host-side WIT plumbing.
// The ~30 exports the legacy `runtime-shim.js` publishes (`registerJsPlugin`,
// `registerPlugin`, `instantiate`, `memoryRead/Write`, `cacheFunc`,
// `callCached`, the `extension-*` dispatch pack, etc.) are ported here one
// at a time in follow-up slices; today this file only stands up the boot
// scaffold so a consumer can prove wasmos + df-glue link cleanly.
//
// # Why parallel path
//
// The legacy shim implements `df:runtime/shim@0.1.0` for a jco-transpiled
// datafission browser-host to import. The wasmos target loads components
// via `wasmcm_runtime_guest.wasm` — a different execution model, no jco.
// A big-bang rewrite risks silent parity drift across ~1100 LOC of shim +
// three plugin bootstraps (postgis / ortools / kmeans). Parallel path
// lets us port + verify one plugin end-to-end at a time.
//
// # Port progression
//
//   Slice 1  (this file)     — boot scaffold. Verify link.
//   Slice 2                  — port postgis-plugin-wasmos.js end-to-end.
//                              Requires: postgis-composed rebuilt as a
//                              wasm-cm component (separate work in the
//                              postgis-wasm repo).
//   Slice 3                  — port route-plugin (OR-Tools).
//   Slice 4                  — port kmeans-direct-plugin.
//   Slice 5                  — port runtime-shim's non-plugin exports:
//                              instantiate + module cache + memory read/write
//                              + cacheFunc/callCached + extension-* dispatch.
//   Slice 6                  — flip the datafission browser-host over,
//                              delete runtime-shim.js + the three legacy
//                              plugin files + this file's sibling files.
//   Slice 7                  — `npm rm @tegmentum/wasi-polyfill` in whatever
//                              outer build populates the node_modules under
//                              this dir; deprecation complete.

import {
  bootRuntimeGuestFromUrl,
  bootRuntimeGuest,
  bootComponentGuest,
  bootComponentGuestFromUrl,
  readRuntimeGuestBytes,
} from '@tegmentum/wasmos-browser'

import {
  configureHostJs,
  makeHostJsImports,
} from '@tegmentum/wasmos-host-js/browser'

/**
 * Boot the wasmos runtime-guest for df-glue.
 *
 * @param {object} opts
 * @param {string} [opts.runtimeGuestUrl]
 *   URL for `wasmcm_runtime_guest.wasm`. Prefer this — Vite/Rollup builds
 *   emit it as a hashed static asset via `?url`. Mutually exclusive with
 *   `runtimeGuestBytes`.
 * @param {Uint8Array} [opts.runtimeGuestBytes]
 *   Pre-fetched runtime-guest bytes. Use when the consumer owns the fetch
 *   / caching layer (IndexedDB blob, manifest-based delivery, custom CDN).
 * @param {object} [opts.hostJs]
 *   Overrides passed to `configureHostJs`. Defaults kept intentionally
 *   sparse in Slice 1; per-plugin slices tune this.
 *
 * @returns {Promise<{
 *   driver: object,
 *   ex: WebAssembly.Exports,
 *   instance: WebAssembly.Instance,
 *   memory: WebAssembly.Memory,
 * }>}
 *   The runtime-guest driver + raw handles. The driver speaks the
 *   parse/register-provider/instantiate/call-export C-ABI; per-plugin
 *   slices wrap it into the higher-level shape df-glue callers use.
 */
export async function bootWasmosRuntime(opts = {}) {
  if (!opts.runtimeGuestUrl && !opts.runtimeGuestBytes) {
    throw new Error(
      'bootWasmosRuntime: pass exactly one of {runtimeGuestUrl, runtimeGuestBytes}',
    )
  }
  if (opts.runtimeGuestUrl && opts.runtimeGuestBytes) {
    throw new Error(
      'bootWasmosRuntime: {runtimeGuestUrl, runtimeGuestBytes} are mutually exclusive',
    )
  }

  configureHostJs(opts.hostJs ?? {})

  const boot = opts.runtimeGuestUrl
    ? bootRuntimeGuestFromUrl(opts.runtimeGuestUrl)
    : bootRuntimeGuest(opts.runtimeGuestBytes)

  return await boot
}

/**
 * Boot a component workload on top of the wasmos runtime-guest. Wraps
 * `bootComponentGuest` (parse + instantiate in one call) with the same
 * "runtimeGuest URL or bytes" ergonomics as `bootWasmosRuntime`.
 *
 * @param {object} opts
 * @param {string} [opts.componentUrl] fetch component bytes from this URL.
 * @param {Uint8Array} [opts.componentBytes] pre-fetched component bytes.
 * @param {string} [opts.runtimeGuestUrl] runtime-guest URL (fresh boot).
 * @param {Uint8Array} [opts.runtimeGuestBytes] pre-fetched runtime-guest bytes.
 * @param {object} [opts.runtimeGuest] previously-booted bundle to reuse
 *   (mutually exclusive with runtimeGuestUrl / runtimeGuestBytes).
 * @param {Array<{interfaceName: string, providerHandle: number}>} [opts.imports]
 *   Import bindings — see `bootComponentGuest` docstring in
 *   `@tegmentum/wasmos-browser`.
 * @param {object} [opts.hostJs] `configureHostJs` overrides.
 *
 * @returns {Promise<{
 *   driver: object,
 *   instanceHandle: number,
 *   componentHandle: number,
 *   component: Uint8Array,
 *   ex: WebAssembly.Exports,
 *   instance: WebAssembly.Instance,
 *   memory: WebAssembly.Memory,
 * }>}
 *   Extended boot bundle. Use `driver.callExport(instanceHandle, "<export-name>", args)`.
 */
export async function bootWasmosComponent(opts = {}) {
  if (!opts.componentUrl && !opts.componentBytes) {
    throw new Error(
      'bootWasmosComponent: pass exactly one of {componentUrl, componentBytes}',
    )
  }
  if (opts.componentUrl && opts.componentBytes) {
    throw new Error(
      'bootWasmosComponent: {componentUrl, componentBytes} are mutually exclusive',
    )
  }
  configureHostJs(opts.hostJs ?? {})

  const bootOpts = { imports: opts.imports ?? [] }
  if (opts.runtimeGuest) {
    bootOpts.runtimeGuest = opts.runtimeGuest
  } else if (opts.runtimeGuestBytes) {
    bootOpts.runtimeGuestBytes = opts.runtimeGuestBytes
  } else if (opts.runtimeGuestUrl) {
    bootOpts.runtimeGuestBytes = await readRuntimeGuestBytes(opts.runtimeGuestUrl)
  } else {
    throw new Error(
      'bootWasmosComponent: pass one of {runtimeGuestUrl, runtimeGuestBytes, runtimeGuest}',
    )
  }

  return opts.componentUrl
    ? await bootComponentGuestFromUrl(opts.componentUrl, bootOpts)
    : await bootComponentGuest(opts.componentBytes, bootOpts)
}

/**
 * Re-export the host:js import-object builder so per-plugin slices can
 * layer their own cap grants without pulling the wasmos-host-js dep
 * into every plugin file.
 */
export { makeHostJsImports }

/**
 * Re-export the wasmos-browser boot primitives so advanced consumers
 * that need bare parseComponent / instantiateWithImports control can
 * reach them without adding a second import declaration.
 */
export {
  bootRuntimeGuest,
  bootRuntimeGuestFromUrl,
  bootComponentGuest,
  bootComponentGuestFromUrl,
}
