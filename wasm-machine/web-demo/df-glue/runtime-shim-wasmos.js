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

// ============================================================================
// Slice 5 (partial) — plugin registration + extension-* dispatch, JS branch
// ============================================================================
//
// Ports the js-plugin subset of runtime-shim.js's extension-type surface.
// Native-ABI plugin support (registerPlugin, plugin.exports.plugin_alloc,
// module cache, per-instance memoryRead/Write, cacheFunc/callCached) is
// deferred to Slice 5b — df-glue's real plugins (postgis / route / kmeans)
// all register as js-plugins via `registerJsPlugin`, so the js-only path
// covers today's usage.
//
// # How these get called under wasmos
//
// Legacy runtime-shim.js's extension-* functions are jco-imported by the
// datafission browser-host component. Under wasmos the equivalent is:
// register each dispatcher as a router closure via wasmos-browser's
// `registerRouter`, then bind the browser-host's
// `df:runtime/shim@0.1.0` import to the provider handle at boot.
//
// That wiring is Slice 6 (browser-host flip) work — Slice 5 (this block)
// stands up the pure-JS dispatchers; Slice 6 attaches them to the router
// via a `registerDfRuntimeShim({ driver, providerHandle })` helper that
// lives beside this block once designed.

/** JS-plugin registry keyed by typeId. Mirrors runtime-shim.js `_plugins`
 *  Map — same shape, so the extension-* dispatchers below are copy-safe. */
const _plugins = new Map()

/**
 * Register a JS-backed extension-type plugin. Same surface as
 * runtime-shim.js `registerJsPlugin` — same handler shape, same api
 * planner-side registration path.
 *
 * @param {number} typeId — chosen by the caller (see the legacy file for
 *   the 4-char ASCII convention, e.g. 0x47454F4D for 'GEOM').
 * @param {{
 *   hash?: (bytes: Uint8Array) => bigint,
 *   compare?: (a: Uint8Array, b: Uint8Array) => number,
 *   display?: (bytes: Uint8Array) => string,
 *   parse?: (input: string) => Uint8Array,
 *   returnType?: (name: string) => string,
 *   invokeI64?: (name: string, args: Uint8Array[]) => bigint,
 *   invokeBlob?: (name: string, args: Uint8Array[]) => Uint8Array,
 * }} handlers
 * @param {{ api?: object, name?: string, storageSize?: number,
 *           version?: string, castFrom?: string[], castTo?: string[],
 *           functionNames?: string[] }} [opts]
 */
export function registerJsPlugin(typeId, handlers, opts = {}) {
  _plugins.set(typeId, { js: true, handlers, name: opts.name ?? '<js-plugin>' })
  if (opts.api && typeof opts.api.registerExtensionType === 'function') {
    const rc = opts.api.registerExtensionType(
      typeId, opts.name ?? '<js-plugin>', opts.storageSize ?? -1,
      opts.version ?? '0.0.0',
      JSON.stringify(opts.castFrom ?? []),
      JSON.stringify(opts.castTo ?? []),
      JSON.stringify(opts.functionNames ?? []))
    if (rc !== 0) {
      console.warn(`registerJsPlugin: api.registerExtensionType returned ${rc} for type_id=${typeId} name=${opts.name}`)
    }
  }
  return typeId
}

/** Drop a plugin from the registry. `opts.api` mirrors registerJsPlugin
 *  so the planner-side deregistration path is symmetric when landed. */
export function unregisterPlugin(typeId, opts = {}) {
  _plugins.delete(typeId)
  if (opts.api && typeof opts.api.unregisterExtensionType === 'function') {
    opts.api.unregisterExtensionType(typeId)
  }
}

// ---- extension-* dispatchers, js-plugin branch --------------------------

/** Extract the `.js` handlers object for `typeId`, or `null` if absent /
 *  not a js-plugin. Native-plugin branch (Slice 5b) forks off here. */
function _jsHandlers(typeId) {
  const p = _plugins.get(typeId)
  return p?.js ? p.handlers : null
}

export function extensionDisplay(typeId, bytes) {
  const h = _jsHandlers(typeId); if (!h) return null
  try { return h.display?.(bytes) ?? null }
  catch (e) { console.error(`extensionDisplay(js typeId=${typeId})`, e); return null }
}

export function extensionHash(typeId, bytes) {
  const h = _jsHandlers(typeId); if (!h) return null
  try { const v = h.hash?.(bytes); return v == null ? null : BigInt.asUintN(64, v) }
  catch (e) { console.error(`extensionHash(js typeId=${typeId})`, e); return null }
}

export function extensionCompare(typeId, a, b) {
  const h = _jsHandlers(typeId); if (!h) return null
  try { const v = h.compare?.(a, b); return v == null ? null : v }
  catch (e) { console.error(`extensionCompare(js typeId=${typeId})`, e); return null }
}

export function extensionParse(typeId, input) {
  const h = _jsHandlers(typeId); if (!h) return null
  try { return h.parse?.(input) ?? null }
  catch (e) { console.error(`extensionParse(js typeId=${typeId})`, e); return null }
}

export function extensionFunctionReturnType(typeId, name) {
  const h = _jsHandlers(typeId); if (!h) return null
  try { return h.returnType?.(name) ?? null }
  catch (e) { console.error(`extensionFunctionReturnType(js typeId=${typeId}, ${name})`, e); return null }
}

export function extensionFunctionI64(typeId, name, argBytes) {
  const h = _jsHandlers(typeId); if (!h) return null
  try {
    const v = h.invokeI64?.(name, [argBytes])
    return v == null ? null : (typeof v === 'bigint' ? v : BigInt(v))
  } catch (e) { console.error(`extensionFunctionI64(js typeId=${typeId}, ${name})`, e); return null }
}

export function extensionFunctionI64Multi(typeId, name, args) {
  const h = _jsHandlers(typeId); if (!h) return null
  try {
    const v = h.invokeI64?.(name, args)
    return v == null ? null : (typeof v === 'bigint' ? v : BigInt(v))
  } catch (e) { console.error(`extensionFunctionI64Multi(js typeId=${typeId}, ${name})`, e); return null }
}

export function extensionFunctionBlob(typeId, name, argBytes) {
  const h = _jsHandlers(typeId); if (!h) return null
  try { return h.invokeBlob?.(name, [argBytes]) ?? null }
  catch (e) { console.error(`extensionFunctionBlob(js typeId=${typeId}, ${name})`, e); return null }
}

export function extensionFunctionBlobMulti(typeId, name, args) {
  const h = _jsHandlers(typeId); if (!h) return null
  try { return h.invokeBlob?.(name, args) ?? null }
  catch (e) { console.error(`extensionFunctionBlobMulti(js typeId=${typeId}, ${name})`, e); return null }
}
