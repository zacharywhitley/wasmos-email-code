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

// `configureHostJs` and `makeHostJsImports` live on the package root,
// not the `/browser` subpath — the `/browser` entrypoint ships only
// the continuity-protocol constants + FenceGuard. Importing from `/`
// works in Node and browser alike since neither symbol touches DOM
// APIs.
import {
  configureHostJs,
  makeHostJsImports,
} from '@tegmentum/wasmos-host-js'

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

/**
 * Adapter that presents a `LiveInstance`-shaped facade over the raw
 * runtime-guest driver, so wit-js-bindgen `--typed-client` output
 * (which imports `@wasmos/codec`'s encodeFrame/decodeFrame and calls
 * `live.callTopLevel(name, frame)`) runs unchanged on top of a
 * `bootWasmosComponent` boot.
 *
 * Wire-format identity: the driver's `callExport(instanceHandle,
 * name, argFrame: Uint8Array) -> Uint8Array` already speaks the exact
 * byte-frame codec `@wasmos/codec` produces — verified against
 * `wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`. So the adapter
 * is a one-method shim; no re-encoding needed.
 *
 * # Usage
 *
 *   const boot = await bootWasmosComponent({ componentUrl, runtimeGuestUrl })
 *   const live = makeLiveInstance(boot.driver, boot.instanceHandle)
 *   // Now typed-client output works over the runtime-guest driver:
 *   import { init, execute } from './browser-host.client.mjs'
 *   const rc = await init(live)
 *   const rowsJson = await execute(live, sessionHandle, sql)
 *
 * @param {object} driver — runtime-guest driver from
 *   `bootRuntimeGuest` / `bootComponentGuest`.
 * @param {number} instanceHandle — the componentised instance to
 *   drive; from `bootComponentGuest(...).instanceHandle`.
 * @returns {{ callTopLevel: (name: string, frame: Uint8Array) => Promise<Uint8Array> }}
 */
export function makeLiveInstance(driver, instanceHandle) {
  return {
    callTopLevel: async (name, argFrame) =>
      driver.callExport(instanceHandle, name, argFrame),
  }
}

// ============================================================================
// Slice 5b — full runtime-shim.js port (verbatim from the legacy file)
// ============================================================================
//
// The block below is the complete legacy runtime-shim.js content — the
// module cache, native-ABI plugin registration (registerPlugin +
// registerPluginFromUrl), instance management (instantiate / drop /
// memorySize / memoryRead / memoryWrite / memoryGrow / reset), cached-
// function dispatch (cacheFunc / callCached / dropCached), the spill-
// store hook, per-op stats, and the full extension-* dispatcher pack
// with BOTH js-plugin and native-ABI branches.
//
// It replaces the js-only Slice 5a block above so that a wasmos-side
// consumer picking up df-glue via `@wasmos/df-glue/wasmos` gets the
// SAME dispatch surface the legacy jco path had — modulo the boot
// scaffolding at the top of this file. `registerJsPlugin` and the 9
// extension-* dispatchers below are byte-identical to the legacy
// versions.
//
// Slice 6 replaces the top-level function exports below with a
// `registerDfRuntimeShim({ driver, providerHandle })` helper that
// binds them into wasmos-browser's router; see SLICE-6-DESIGN.md.

// runtime-shim.js — JS implementation of the `df:runtime/shim@0.1.0`
// WIT interface (see crates/df-runtime/wit/runtime-shim.wit).
//
// The browser-host (wasm32-wasip2 component, transpiled by jco) imports
// these functions to JIT-instantiate per-query guest wasm modules. The
// Component Model marshals byte buffers and strings for us — every
// function below works in JS-native types only (Uint8Array, string,
// BigInt64Array, number).
//
// One guest instance per non-zero u32 handle. Per `WIT result<T, E>`,
// failure is signalled by throwing a string; jco lifts that into an
// `Err(string)` on the Rust side.

const instances = new Map(); // handle → { instance, memory, cached, nextCachedId }
let nextHandle = 1;

// 3.1-light: process-wide cache of compiled WebAssembly.Module objects
// keyed by content hash. Browser has no equivalent of the native L2
// disk cache; without this every `instantiate(bytes)` re-runs
// `new WebAssembly.Module(bytes)` even when the same kernel bytes
// have been compiled earlier in the run. WebAssembly.Module compile
// is the dominant cost on cold-cache scorecard runs — 6+ seconds on
// Q49's 215 distinct kernels at ~50ms each. Cache hits skip the
// compile entirely; only the cheap `WebAssembly.Instance` step runs.
//
// Cache key: 64-bit FNV-1a hash computed as two parallel 32-bit
// passes via Math.imul (different seeds), concatenated as hex.
// Math.imul does 32-bit signed multiply in ~1 ns; processing a
// 378 KB module takes ~1-2 ms vs ~75 ms for BigInt FNV.
// Collision probability across our workload (≤1M distinct
// kernels lifetime) is ~5e-7 by birthday paradox — well below
// any other failure mode in this stack. Hashing is O(bytes) but
// happens at most once per unique kernel; subsequent identical
// instantiates are pure Map lookups.
//
// Resident-bytes accounting (`moduleCacheResidentBytes`) tracks
// the cumulative wasm-bytes size of cached modules so future LRU
// eviction has a budget signal. The compiled-form size held by
// V8 isn't directly inspectable from JS — wasm bytes are a
// reasonable proxy that correlates linearly with compiled size.
const moduleCache = new Map(); // hex hash → WebAssembly.Module
let moduleCacheHits = 0;
let moduleCacheMisses = 0;
let moduleCacheResidentBytes = 0;

/// FNV-1a 64-bit over `bytes`, computed as two parallel 32-bit
/// passes via Math.imul. Returns a 16-char hex string suitable
/// as a Map key. Math.imul is the JS idiom for fast 32-bit
/// multiplication; without it the multiply would round-trip
/// through f64 and cost ~10× more.
///
/// The two halves use different FNV seeds so they're
/// independent — a collision requires BOTH 32-bit hashes to
/// collide simultaneously. Effective key space is ~2^64.
function moduleHash(bytes) {
  // Seeds chosen so the two halves produce statistically
  // independent outputs (different starting values, same FNV
  // prime). Standard FNV-1a 32-bit prime is 0x01000193.
  let h1 = 0x811c9dc5 | 0;  // standard FNV-1a 32-bit offset basis
  let h2 = 0x21edd99c | 0;  // arbitrary non-zero seed
  const PRIME = 0x01000193;
  const n = bytes.length;
  for (let i = 0; i < n; i++) {
    const b = bytes[i];
    h1 = (h1 ^ b) | 0;
    h1 = Math.imul(h1, PRIME);
    h2 = (h2 ^ b) | 0;
    h2 = Math.imul(h2, PRIME);
  }
  // Convert each 32-bit signed int to unsigned hex.
  const u1 = (h1 >>> 0).toString(16).padStart(8, '0');
  const u2 = (h2 >>> 0).toString(16).padStart(8, '0');
  return u1 + u2;
}

/// Diagnostic accessor used by tests + scorecards to verify the
/// cache is actually doing something. Returns
/// {hits, misses, size, residentBytes}. `residentBytes` is the
/// cumulative wasm-byte size of cached modules — a proxy for
/// memory pressure when a future LRU eviction policy lands.
export function moduleCacheStats() {
  return {
    hits: moduleCacheHits,
    misses: moduleCacheMisses,
    size: moduleCache.size,
    residentBytes: moduleCacheResidentBytes,
  };
}

/// Reset the per-process counters (not the cache itself). Useful
/// between scorecard queries to attribute hits/misses per query.
export function resetModuleCacheCounters() {
  moduleCacheHits = 0;
  moduleCacheMisses = 0;
  instantiateTotalMs = 0;
  instantiateCount = 0;
  callCachedTotalMs = 0;
  callCachedCount = 0;
  memoryReadTotalMs = 0;
  memoryReadCount = 0;
  memoryReadBytes = 0;
  memoryReadBuckets.fill(0);
  for (let i = 0; i < memoryReadBucketBytes.length; i++) memoryReadBucketBytes[i] = 0;
  memoryWriteTotalMs = 0;
  memoryWriteCount = 0;
  memoryWriteBytes = 0;
}

// Process-wide blob store backing the guest-side spill ABI. Mirrors the
// native `InMemoryBlobStore` semantics: monotonic u32 ids, owning Uint8Array
// per blob, drop releases the array. A single Map across all guest instances
// works because the host's wasmtime path uses one BlobStore per ArtifactState
// too — kernel modules never share blob ids with each other.
const blobStore = new Map(); // u32 → Uint8Array
let nextBlobId = 1;

// Build the guest-side env imports the host's JIT'd kernel modules need.
// Mirrors crates/df-runtime/src/linker.rs.
// Exported so Phase F's smoke tests (and any future direct-kernel
// drivers) can build their own kernel instance with the same env.
export function buildGuestEnvImports(getGuestMemory) {
  // tvm-wrapped kernels export `mem0`; standard kernels export `memory`.
  // The getter `getGuestMemory()` returns whichever was found at
  // instantiate-time. Blob copies always go through that single memory.
  const guestBytes = () => new Uint8Array(getGuestMemory().buffer);
  // Bind the module-level helpers (_readKernel/_writeKernel/…) to this
  // call's guest-memory getter so the JS-backed-plugin env dispatchers work.
  _ggm = getGuestMemory;

  return {
    // ----- plugin aggregates ----------------------------------
    plugin_agg_scalar(_typeCode, _inputPtr, _colIdx, _numRows, _isFloat, _outPtr) {
      console.warn('plugin_agg_scalar reached — browser path expected ' +
                   'native-bypass to handle this');
      return 1;
    },
    plugin_agg_grouped(_typeCode, _inputPtr, _keysPtr, _numRows, _isFloat,
                       _outPtr, _outCap) {
      console.warn('plugin_agg_grouped reached — not implemented in browser shim');
      return 1;
    },

    // ----- blob (spill) interface -----------------------------
    // The guest-kernel ABI uses (buf_ptr, len) pointers into guest
    // memory. We route the actual storage through the spill-store
    // router so the wasm MicroOp kernel's spills land in the same
    // place as the browser-host's spill (OPFS-backed in browser,
    // in-memory in Node). Falls back to runtime-shim's internal Map
    // when no spill-store backend is installed (e.g. before
    // setBackend was called).
    spill_blob(bufPtr, len) {
      try {
        const data = guestBytes().slice(bufPtr, bufPtr + len);
        if (_spillStoreBackend) {
          return _spillStoreBackend.storeBlob(data);
        }
        const id = nextBlobId++;
        blobStore.set(id, data);
        return id;
      } catch (e) {
        console.error('spill_blob failed:', e);
        return -1;
      }
    },
    load_blob(id, dstPtr, maxLen) {
      try {
        let blob;
        if (_spillStoreBackend) {
          blob = _spillStoreBackend.loadBlob(id);
        } else {
          blob = blobStore.get(id);
          if (!blob) return -1;
        }
        const n = Math.min(blob.length, maxLen);
        guestBytes().set(blob.subarray(0, n), dstPtr);
        return n;
      } catch (e) {
        console.error('load_blob failed:', e);
        return -1;
      }
    },
    drop_blob(id) {
      try {
        if (_spillStoreBackend) {
          _spillStoreBackend.dropBlob(id);
        } else {
          blobStore.delete(id);
        }
      } catch (_) { /* idempotent — missing id is OK */ }
    },
    // load_blob_size(id) -> i32 bytes (or -1 unknown). Lets the
    // grouped-aggregate kernel size its load buffer exactly.
    load_blob_size(id) {
      try {
        if (_spillStoreBackend) {
          // Spill-store backends expose `lifetimeStats().currentBlobs`
          // but not per-blob size directly; fall back to loading.
          // OPFS backend tracks `len` per-slot internally so this
          // could be cheap there — wire if profiling shows it.
          const blob = _spillStoreBackend.loadBlob(id);
          return blob ? blob.byteLength : -1;
        }
        const blob = blobStore.get(id);
        return blob ? blob.byteLength : -1;
      } catch (_) {
        return -1;
      }
    },

    // ----- TVM region multi-memory family (all stubs) ---------
    tvm_create_region(_purpose, _capacity) { return 0; },
    tvm_destroy_region(_region) {},
    tvm_alloc_or_demote(_region, _size, _demoteTarget) { return -1; },
    tvm_region_pool(_region) { return -1; },
    tvm_load_u8(_pool, _off) { return 0; },
    tvm_load_u32(_pool, _off) { return 0; },
    tvm_load_i64(_pool, _off) { return 0n; },
    tvm_store_u8(_pool, _off, _v) {},
    tvm_store_u32(_pool, _off, _v) {},
    tvm_store_i64(_pool, _off, _v) {},

    // ----- debug-log (temporary; flipped on by DF_DEBUG_LOG) ---
    // Tag-and-value pair the wasm guest can call to trace state
    // from inside a JIT'd kernel. Goes to console.log so Node
    // prints to stderr/stdout. Stays quiet unless the guest calls
    // it — production builds of the guest don't emit calls.
    __df_debug_log(tag, val) {
      console.log(`[wasm:${tag}] ${val}`);
    },

    // ----- memory_budget — workstream A of microop spill ------
    // The grouped-aggregate kernel polls this at table-init time
    // to decide when to spill. The host (browser-host) installs
    // the budget via the spill-store router's `setBudget(bytes)`
    // when the page calls `sessionNewWithSpill(budget)`.
    // Wasm signature is i64 — JS must return BigInt.
    memory_budget() {
      const b = memBudgetForGuest();
      return typeof b === 'bigint' ? b : BigInt(b);
    },

    // ----- extension_* host imports (#407, #414, #428) --------
    // The native linker dispatches these through an installed
    // ExtensionTypeOps; on the browser path the dispatchers below
    // route into plugins registered via `registerPlugin(wasmBytes)`.
    // Each dispatcher follows the same shape as the native impl:
    //   1. Look up the plugin by type_id (registered by
    //      `plugin_type_id()` at registration time).
    //   2. If no plugin / missing export, return the no-plugin
    //      sentinel (matches linker.rs's behavior with no
    //      ExtensionTypeOps installed; kernels have no-plugin
    //      fallback paths).
    //   3. Copy the kernel's input bytes into the plugin's memory
    //      via `plugin_alloc`.
    //   4. Call the plugin's export with the (ptr, len) shape.
    //   5. For bytes-returning calls, copy the result back to the
    //      kernel's `out_ptr` (bounded by `out_cap`).
    // See PLAN-browser-host-followups-tail.md Phase F.
    extension_hash(typeId, dataPtr, dataLen) {
      const plugin = _plugins.get(typeId);
      if (plugin?.js) {
        try { return plugin.handlers.hash?.(_readKernel(dataPtr, dataLen)) ?? -1n; }
        catch (e) { console.error(`extension_hash(js typeId=${typeId})`, e); return -1n; }
      }
      if (!plugin || !plugin.exports.plugin_hash) return -1n;
      try {
        const ptr = _copyKernelToPlugin(getGuestMemory(), plugin, dataPtr, dataLen);
        const h = plugin.exports.plugin_hash(ptr, dataLen);
        return typeof h === 'bigint' ? h : BigInt(h);
      } catch (e) {
        console.error(`extension_hash(typeId=${typeId}) failed:`, e);
        return -1n;
      }
    },
    extension_compare(typeId, aPtr, aLen, bPtr, bLen) {
      const plugin = _plugins.get(typeId);
      if (plugin?.js) {
        try { return plugin.handlers.compare?.(_readKernel(aPtr, aLen), _readKernel(bPtr, bLen)) ?? -2147483648; }
        catch (e) { console.error(`extension_compare(js typeId=${typeId})`, e); return -2147483648; }
      }
      if (!plugin || !plugin.exports.plugin_compare) return -2147483648;
      try {
        const aP = _copyKernelToPlugin(getGuestMemory(), plugin, aPtr, aLen);
        const bP = _copyKernelToPlugin(getGuestMemory(), plugin, bPtr, bLen);
        return plugin.exports.plugin_compare(aP, aLen, bP, bLen);
      } catch (e) {
        console.error(`extension_compare(typeId=${typeId}) failed:`, e);
        return -2147483648;
      }
    },
    extension_display(typeId, dataPtr, dataLen, outPtr, outCap) {
      const plugin = _plugins.get(typeId);
      if (plugin?.js) {
        try {
          const s = plugin.handlers.display?.(_readKernel(dataPtr, dataLen));
          if (s == null) return -1;
          const bytes = _jsEnc.encode(s);
          if (bytes.length > outCap) return -1;
          return _writeKernel(bytes, outPtr, outCap);
        } catch (e) { console.error(`extension_display(js typeId=${typeId})`, e); return -1; }
      }
      if (!plugin || !plugin.exports.plugin_display) return -1;
      try {
        const ptr = _copyKernelToPlugin(getGuestMemory(), plugin, dataPtr, dataLen);
        // plugin_display returns (i32, i32) — JS multi-return is an
        // array on the multivalue extension; jco-transpiled wasm
        // supports it. Older runtimes that don't return packed via
        // a return area instead would need the result extracted
        // differently — handled by the try/catch.
        const [rPtr, rLen] = plugin.exports.plugin_display(ptr, dataLen);
        if (rLen > outCap) return -1;
        _copyPluginToKernel(getGuestMemory(), plugin, rPtr, outPtr, rLen);
        return rLen;
      } catch (e) {
        console.error(`extension_display(typeId=${typeId}) failed:`, e);
        return -1;
      }
    },
    extension_parse(typeId, inPtr, inLen, outPtr, outCap) {
      const plugin = _plugins.get(typeId);
      if (plugin?.js) {
        try {
          const out = plugin.handlers.parse?.(_jsDec.decode(_readKernel(inPtr, inLen)));
          if (out == null) return -1;
          if (out.length > outCap) return -1;
          return _writeKernel(out, outPtr, outCap);
        } catch (e) { console.error(`extension_parse(js typeId=${typeId})`, e); return -1; }
      }
      if (!plugin || !plugin.exports.plugin_parse) return -1;
      try {
        const ptr = _copyKernelToPlugin(getGuestMemory(), plugin, inPtr, inLen);
        const [rPtr, rLen] = plugin.exports.plugin_parse(ptr, inLen);
        if (rLen > outCap) return -1;
        _copyPluginToKernel(getGuestMemory(), plugin, rPtr, outPtr, rLen);
        return rLen;
      } catch (e) {
        console.error(`extension_parse(typeId=${typeId}) failed:`, e);
        return -1;
      }
    },
    extension_function_i64(typeId, namePtr, nameLen, argPtr, argLen,
                           outLoPtr, outHiPtr) {
      const plugin = _plugins.get(typeId);
      if (!plugin) return -1;
      if (plugin.js) {
        try {
          const name = _jsDec.decode(_readKernel(namePtr, nameLen));
          const big = plugin.handlers.invokeI64?.(name, [_readKernel(argPtr, argLen)]);
          if (big == null) return -1;
          _packI64ToKernel(typeof big === 'bigint' ? big : BigInt(big), outLoPtr, outHiPtr);
          return 0;
        } catch (e) { console.error(`extension_function_i64(js typeId=${typeId})`, e); return -1; }
      }
      try {
        const kernelMem = new Uint8Array(getGuestMemory().buffer);
        const name = new TextDecoder().decode(
          kernelMem.subarray(namePtr, namePtr + nameLen));
        const fn = plugin.exports[name];
        if (typeof fn !== 'function') return -1;
        // Single-arg dispatch (matches the native Phase-4 shape).
        const aP = _copyKernelToPlugin(getGuestMemory(), plugin, argPtr, argLen);
        const result = fn(aP, argLen);
        // Pack i64 → (lo i32, hi i32) and write back to kernel mem.
        const big = typeof result === 'bigint' ? result : BigInt(result);
        const lo = Number(BigInt.asUintN(32, big));
        const hi = Number(BigInt.asUintN(32, big >> 32n));
        const dv = new DataView(getGuestMemory().buffer);
        dv.setInt32(outLoPtr, lo | 0, true);
        dv.setInt32(outHiPtr, hi | 0, true);
        return 0;
      } catch (e) {
        console.error(`extension_function_i64(typeId=${typeId}) failed:`, e);
        return -1;
      }
    },
    /// PLAN-multiarg-codegen.md Phase B. Kernel-direction
    /// dispatcher (separate from the WIT-direction
    /// `extensionFunctionI64Multi` shipped in Phase D
    /// infrastructure). The kernel emits a single env import
    /// call with a pre-packed blob; we unpack from kernel
    /// memory, copy each arg into the plugin's memory, repack
    /// in plugin memory layout, and dispatch to the plugin's
    /// `plugin_invoke_i64_multi` export.
    extension_function_i64_multi(typeId, namePtr, nameLen,
                                  blobPtr, blobLen,
                                  outLoPtr, outHiPtr) {
      const plugin = _plugins.get(typeId);
      if (!plugin) return -1;
      if (plugin.js) {
        try {
          const name = _jsDec.decode(_readKernel(namePtr, nameLen));
          const args = _parseMultiArgs(blobPtr, blobLen);
          if (args == null) return -1;
          const big = plugin.handlers.invokeI64?.(name, args);
          if (big == null) return -1;
          _packI64ToKernel(typeof big === 'bigint' ? big : BigInt(big), outLoPtr, outHiPtr);
          return 0;
        } catch (e) { console.error(`extension_function_i64_multi(js typeId=${typeId})`, e); return -1; }
      }
      const fn = plugin.exports.plugin_invoke_i64_multi;
      if (typeof fn !== 'function') return -1;
      try {
        // Parse name + blob from kernel memory.
        const kernelMem = new Uint8Array(getGuestMemory().buffer);
        const name = new TextDecoder().decode(
          kernelMem.subarray(namePtr, namePtr + nameLen));
        if (blobLen < 4) return -1;
        const blobView = new DataView(
          getGuestMemory().buffer, blobPtr, blobLen);
        const count = blobView.getUint32(0, true);
        const lensEnd = 4 + count * 4;
        if (lensEnd > blobLen) return -1;
        const lens = [];
        for (let i = 0; i < count; i++) {
          lens.push(blobView.getUint32(4 + i * 4, true));
        }
        const totalBytes = lens.reduce((s, l) => s + l, 0);
        if (lensEnd + totalBytes > blobLen) return -1;
        const args = [];
        let cursor = lensEnd;
        for (const l of lens) {
          args.push(kernelMem.subarray(
            blobPtr + cursor, blobPtr + cursor + l).slice());
          cursor += l;
        }
        // Repack into plugin memory (matches the WIT-direction
        // handler's layout so plugin's invoke_multi parses
        // identically regardless of caller).
        const namePluginPtr = plugin.exports.plugin_alloc(name.length);
        new Uint8Array(plugin.memory.buffer, namePluginPtr, name.length)
          .set(new TextEncoder().encode(name));
        const pluginBlobLen = 4 + count * 4 + totalBytes;
        const pluginBlobPtr = plugin.exports.plugin_alloc(pluginBlobLen);
        const pluginView = new DataView(
          plugin.memory.buffer, pluginBlobPtr, pluginBlobLen);
        pluginView.setUint32(0, count, true);
        for (let i = 0; i < count; i++) {
          pluginView.setUint32(4 + i * 4, lens[i], true);
        }
        let pluginCursor = lensEnd;
        for (const a of args) {
          new Uint8Array(plugin.memory.buffer,
            pluginBlobPtr + pluginCursor, a.length).set(a);
          pluginCursor += a.length;
        }
        const result = fn(namePluginPtr, name.length,
                          pluginBlobPtr, pluginBlobLen);
        const big = typeof result === 'bigint' ? result : BigInt(result);
        const lo = Number(BigInt.asUintN(32, big));
        const hi = Number(BigInt.asUintN(32, big >> 32n));
        const dv = new DataView(getGuestMemory().buffer);
        dv.setInt32(outLoPtr, lo | 0, true);
        dv.setInt32(outHiPtr, hi | 0, true);
        return 0;
      } catch (e) {
        console.error(`extension_function_i64_multi(typeId=${typeId}) failed:`, e);
        return -1;
      }
    },
    // Blob-returning scalar dispatch (#extension-function-blob). The
    // kernel passes an out buffer (outPtr/outCap); we write the result
    // bytes and return the byte length. Returning a length > outCap is
    // the size-then-fill signal: the guest re-allocs and calls again.
    // Only JS-backed plugins (registerJsPlugin) implement this today.
    extension_function_blob(typeId, namePtr, nameLen, argPtr, argLen, outPtr, outCap) {
      const plugin = _plugins.get(typeId);
      if (!plugin || !plugin.js) return -1;
      try {
        const name = _jsDec.decode(_readKernel(namePtr, nameLen));
        const out = plugin.handlers.invokeBlob?.(name, [_readKernel(argPtr, argLen)]);
        if (out == null) return -1;
        return _writeKernel(out, outPtr, outCap);
      } catch (e) { console.error(`extension_function_blob(typeId=${typeId})`, e); return -1; }
    },
    extension_function_blob_multi(typeId, namePtr, nameLen, blobPtr, blobLen, outPtr, outCap) {
      const plugin = _plugins.get(typeId);
      if (!plugin || !plugin.js) return -1;
      try {
        const name = _jsDec.decode(_readKernel(namePtr, nameLen));
        const args = _parseMultiArgs(blobPtr, blobLen);
        if (args == null) return -1;
        const out = plugin.handlers.invokeBlob?.(name, args);
        if (out == null) return -1;
        return _writeKernel(out, outPtr, outCap);
      } catch (e) { console.error(`extension_function_blob_multi(typeId=${typeId})`, e); return -1; }
    },
  };
}

// ---------------------------------------------------------------
// Extension-plugin registration (PLAN-browser-host-followups-tail.md
// Phase F). Plugins are wasm modules exporting the standard plugin
// ABI (plugin_alloc, plugin_type_id, plugin_hash, plugin_compare,
// plugin_display, plugin_parse, plus optionally named scalar
// functions). The page-side bootstrap calls registerPlugin(bytes)
// once per plugin BEFORE the first SQL that uses the plugin's type.
// ---------------------------------------------------------------

const _plugins = new Map(); // type_id → { instance, exports, memory, name }

/// Register an extension-type plugin. Instantiates the wasm module
/// (it must export the plugin ABI — minimum: plugin_alloc,
/// plugin_type_id, plus whichever of plugin_hash / compare /
/// display / parse the queries need), reads the type_id, and
/// stores the resulting handle so the runtime-shim's extension_*
/// dispatchers can route into it.
///
/// Returns the plugin's reported type_id (so the caller can use it
/// when constructing SQL `CAST(... AS Extension(<type_id>))` shapes).
/// Throws if instantiation fails or required exports are missing.
export function registerPlugin(wasmBytes, opts = {}) {
  const mod = new WebAssembly.Module(wasmBytes);
  // Plugins are leaf wasm modules; today's test plugins import
  // nothing. If a plugin requires imports (e.g., a logger), this
  // is the place to wire them — keep the surface minimal until
  // there's an actual need.
  const inst = new WebAssembly.Instance(mod, {});
  const e = inst.exports;
  if (typeof e.plugin_alloc !== 'function') {
    throw new Error('registerPlugin: missing plugin_alloc export');
  }
  if (typeof e.plugin_type_id !== 'function') {
    throw new Error('registerPlugin: missing plugin_type_id export');
  }
  if (!(e.memory instanceof WebAssembly.Memory)) {
    throw new Error('registerPlugin: missing memory export');
  }
  const typeId = e.plugin_type_id();
  const name = _readPluginString(e, 'plugin_name') ?? '<unnamed>';
  _plugins.set(typeId, { instance: inst, exports: e, memory: e.memory, name });

  // PLAN-browser-extension-types-planner.md Phase D: also tell the
  // Rust-side TypeRegistry about the plugin so the SQL planner can
  // resolve CAST(... AS <name>) etc. The dispatcher state above is
  // what the kernel uses at execution time; the metadata below is
  // what the planner uses at parse/plan time.
  //
  // `opts.api` is the api object from the transpiled browser-host
  // bundle. Pass it explicitly because runtime-shim has no static
  // reference to the bundle (avoids a circular-import). Callers
  // typically: `import { api } from './transpiled/...'; await
  // registerPlugin(bytes, { api })`. If omitted, the planner-side
  // registration is skipped silently — kernel-side dispatch still
  // works, but SQL using the type won't plan.
  if (opts.api && typeof opts.api.registerExtensionType === 'function') {
    const storageSize = typeof e.plugin_storage_size === 'function'
      ? e.plugin_storage_size() : -1;
    const version = _readPluginString(e, 'plugin_version') ?? '0.0.0';
    const castFromJson = _readPluginString(e, 'plugin_cast_from') ?? '[]';
    const castToJson = _readPluginString(e, 'plugin_cast_to') ?? '[]';
    // Function names: convention is plugin_fn_* exports. None for
    // the existing test plugins; the dispatcher will accept anything
    // the plugin exports under its real name (see
    // extension_function_i64).
    const functionNamesJson = JSON.stringify(
      Object.keys(e)
        .filter(k => k.startsWith('plugin_fn_'))
        .map(k => k.slice('plugin_fn_'.length)));
    const rc = opts.api.registerExtensionType(
      typeId, name, storageSize, version,
      castFromJson, castToJson, functionNamesJson);
    if (rc !== 0) {
      // Don't throw — kernel-side dispatch is independent and
      // useful even when the planner-side registration fails.
      console.warn(`registerPlugin: api.registerExtensionType ` +
                   `returned ${rc} for type_id=${typeId} name=${name}`);
    }
  }
  return typeId;
}

/// Register a JS-backed extension-type plugin. Unlike `registerPlugin`
/// (which instantiates a flat-ABI wasm module and reads its linear
/// memory), this registers a plain JS handler object — used when the
/// type's compute lives in *another* component the host already holds
/// (e.g. the jco-transpiled PostGIS component; see postgis-plugin.js).
///
/// `handlers` may provide any of: hash(bytes)->bigint,
/// compare(a,b)->i32, display(bytes)->string, parse(str)->Uint8Array,
/// invokeI64(name, args[])->bigint, invokeBlob(name, args[])->Uint8Array,
/// returnType(name)->string. The kernel-direction `extension_*`
/// dispatchers below route into these when the registered entry is
/// `{ js: true }`. `opts.api` (the transpiled browser-host api) is used
/// for planner-side `registerExtensionType`, same as `registerPlugin`.
export function registerJsPlugin(typeId, handlers, opts = {}) {
  _plugins.set(typeId, { js: true, handlers, name: opts.name ?? '<js-plugin>' });
  if (opts.api && typeof opts.api.registerExtensionType === 'function') {
    const rc = opts.api.registerExtensionType(
      typeId, opts.name ?? '<js-plugin>', opts.storageSize ?? -1,
      opts.version ?? '0.0.0',
      JSON.stringify(opts.castFrom ?? []),
      JSON.stringify(opts.castTo ?? []),
      JSON.stringify(opts.functionNames ?? []));
    if (rc !== 0) {
      console.warn(`registerJsPlugin: api.registerExtensionType ` +
                   `returned ${rc} for type_id=${typeId} name=${opts.name}`);
    }
  }
  return typeId;
}

/// Pull a (ptr, len) string from a plugin export. Returns null if
/// the export is missing, traps, or yields invalid utf-8.
function _readPluginString(exports, name) {
  if (typeof exports[name] !== 'function') return null;
  try {
    const [ptr, len] = exports[name]();
    return new TextDecoder().decode(
      new Uint8Array(exports.memory.buffer, ptr, len));
  } catch (_) {
    return null;
  }
}

/// Fetch a plugin's wasm bytes from `url` and register it. Thin
/// wrapper over `registerPlugin(bytes, opts)` for the common case
/// of loading a plugin published at a URL (HTTP, file://, blob://,
/// data URI, …). PLAN-browser-plugin-implement-all.md Phase C.
///
/// Uses the host's native `fetch` — Node 18+ has it built-in;
/// browser implements it natively. Returns the plugin's reported
/// type_id (same as `registerPlugin`). Throws on fetch failure or
/// missing required exports.
export async function registerPluginFromUrl(url, opts = {}) {
  const resp = await fetch(url);
  if (!resp.ok) {
    throw new Error(`registerPluginFromUrl(${url}): HTTP ${resp.status}`);
  }
  const buf = await resp.arrayBuffer();
  return registerPlugin(new Uint8Array(buf), opts);
}

// Connector adapter registration (registerConnectorAdapter +
// listTables/getTableSchema/fetchBatch handlers + _connectors
// Map) was removed 2026-06-06 by `docs/connector-doctrine.md`.
// Browser connectors must run as wasm components, not JS
// adapters dispatched via WIT. See PLAN-wasm-connector-
// component.md for the forward path.

/// Forget a previously-registered plugin. Removes the JS-side
/// kernel-dispatcher state and (if `opts.api` is passed) also
/// asks the Rust planner to drop the type from its registry —
/// enabling hot reload of plugins during a single session.
///
/// PLAN-browser-plugin-implement-all.md Phase B. `opts.api` is
/// optional; without it, kernel-side dispatch sentinels return
/// after this call but the planner still resolves the type.
export function unregisterPlugin(typeId, opts = {}) {
  _plugins.delete(typeId);
  if (opts.api && typeof opts.api.unregisterExtensionType === 'function') {
    const rc = opts.api.unregisterExtensionType(typeId);
    if (rc !== 0) {
      console.warn(`unregisterPlugin: api.unregisterExtensionType ` +
                   `returned ${rc} for type_id=${typeId}`);
    }
  }
}

function _copyKernelToPlugin(kernelMem, plugin, kernelPtr, len) {
  const ptr = plugin.exports.plugin_alloc(len);
  const dst = new Uint8Array(plugin.memory.buffer, ptr, len);
  const src = new Uint8Array(kernelMem.buffer, kernelPtr, len);
  dst.set(src);
  return ptr;
}

// ----- JS-backed plugin helpers (registerJsPlugin) -----------------
// These read/write kernel (guest) memory directly, bypassing any plugin
// linear memory, and hand plain byte arrays to the JS handler object.
const _jsEnc = new TextEncoder();
const _jsDec = new TextDecoder();
// `getGuestMemory` is a closure param of buildGuestEnvImports; these helpers
// are module-level, so they read the current getter through this binding,
// which buildGuestEnvImports sets on each call.
let _ggm = () => { throw new Error('guest memory getter not bound') };
function _readKernel(ptr, len) {
  return new Uint8Array(_ggm().buffer, ptr, len).slice();
}
// Write `bytes` to kernel mem at outPtr, bounded by outCap. Returns the
// number of bytes (always — even if it didn't fit, so the caller can
// size-then-fill); writes nothing when outCap is too small or 0.
function _writeKernel(bytes, outPtr, outCap) {
  if (outPtr !== 0 && bytes.length <= outCap) {
    new Uint8Array(_ggm().buffer, outPtr, bytes.length).set(bytes);
  }
  return bytes.length;
}
// Parse the multi-arg blob [count:u32, lens:u32×count, bytes…] from
// kernel memory into an array of Uint8Array.
function _parseMultiArgs(blobPtr, blobLen) {
  if (blobLen < 4) return null;
  const view = new DataView(_ggm().buffer, blobPtr, blobLen);
  const count = view.getUint32(0, true);
  const lensEnd = 4 + count * 4;
  if (lensEnd > blobLen) return null;
  const lens = [];
  for (let i = 0; i < count; i++) lens.push(view.getUint32(4 + i * 4, true));
  if (lensEnd + lens.reduce((s, l) => s + l, 0) > blobLen) return null;
  const km = new Uint8Array(_ggm().buffer);
  const args = [];
  let cursor = blobPtr + lensEnd;
  for (const l of lens) { args.push(km.subarray(cursor, cursor + l).slice()); cursor += l; }
  return args;
}
function _packI64ToKernel(big, outLoPtr, outHiPtr) {
  const dv = new DataView(_ggm().buffer);
  dv.setInt32(outLoPtr, Number(BigInt.asUintN(32, big)) | 0, true);
  dv.setInt32(outHiPtr, Number(BigInt.asUintN(32, big >> 32n)) | 0, true);
}

function _copyPluginToKernel(kernelMem, plugin, pluginPtr, kernelPtr, len) {
  const src = new Uint8Array(plugin.memory.buffer, pluginPtr, len);
  const dst = new Uint8Array(kernelMem.buffer, kernelPtr, len);
  dst.set(src);
}

/// Per-session budget for the JIT'd kernel.
///
/// PLAN-browser-host-followups.md Phase A unified the JS-side
/// budget cell — it lives in `spill-store.js`, served by the
/// WIT-side `memory-budget` import and updated by
/// `BrowserBackend::set_memory_budget` via the WIT-side
/// `set-budget` import. `memBudgetForGuest` (the env-import
/// `memory_budget()` handler used by JIT'd kernel modules)
/// reads from the same cell so the kernel sees a single
/// source of truth.
///
/// (PLAN-browser-host-followups-tail.md Phase E removed the
/// deprecated `setKernelBudget` alias — all callers now drive
/// the budget through `sessionNewWithSpill`.)
import { memoryBudget as _memBudgetFromStore } from './spill-store.js';
// node:fs / node:path back the DF_DUMP_KERNELS debug aid (writing each fresh
// kernel's bytes to disk). They exist ONLY in Node — a static `import 'node:fs'`
// would break loading this module in a browser/Worker (no `node:` scheme). Load
// them lazily, guarded on a real Node runtime; in browsers they stay null and
// the dump block below no-ops. The specifiers are built at runtime and marked
// @vite-ignore so bundlers don't try to resolve them.
let nodeFs = null, nodePath = null;
if (typeof process !== 'undefined' && process.versions?.node) {
  try {
    nodeFs = await import(/* @vite-ignore */ ('node:' + 'fs'));
    nodePath = await import(/* @vite-ignore */ ('node:' + 'path'));
  } catch { /* not Node, or modules unavailable — leave null */ }
}
function memBudgetForGuest() {
  return _memBudgetFromStore();
}

/// Spill-store backend the kernel routes spills through. When set,
/// the kernel's `spill_blob`/`load_blob`/`drop_blob` env imports
/// delegate to this backend (which can be the in-memory or
/// OPFS-backed JS impl from spill-store-memory.js /
/// spill-store-opfs.js). When unset, the kernel uses runtime-shim's
/// internal in-memory Map.
let _spillStoreBackend = null;
export function setSpillStoreBackend(b) {
  _spillStoreBackend = b;
}

// ---------------------------------------------------------------
// `df:runtime/shim@0.1.0` named exports.
// ---------------------------------------------------------------

// Optional debug ring buffer for OOB diagnosis. Enable with
// DF_TRACE_KERNEL=1 in the env; cap depth at 200 entries; dump on
// process exit. Useful when wasm traps from inside a cached fn —
// the JS-side knows only the trap module + function index, this
// records the kernel hash + cache-id + sig that was being driven.
const TRACE_KERNEL = typeof process !== 'undefined' && !!process.env?.DF_TRACE_KERNEL;
const KERNEL_TRACE = TRACE_KERNEL ? [] : null;
function _traceKernel(msg) {
  if (!KERNEL_TRACE) return;
  if (KERNEL_TRACE.length >= 200) KERNEL_TRACE.shift();
  KERNEL_TRACE.push(msg);
}
if (TRACE_KERNEL && typeof process !== 'undefined') {
  process.on('exit', () => {
    process.stderr.write('\n=== KERNEL TRACE (last 200) ===\n');
    for (const m of KERNEL_TRACE) process.stderr.write(m + '\n');
  });
  process.on('uncaughtException', (e) => {
    process.stderr.write(`\n=== KERNEL TRACE (last 200) on uncaught: ${e?.message ?? e} ===\n`);
    for (const m of KERNEL_TRACE) process.stderr.write(m + '\n');
    process.exit(1);
  });
}

// Per-instantiate timing accumulator for the q14-profile and
// similar perf bench scripts. Reset via resetModuleCacheCounters().
let instantiateTotalMs = 0;
let instantiateCount = 0;
let callCachedTotalMs = 0;
let callCachedCount = 0;
let memoryReadTotalMs = 0;
let memoryReadCount = 0;
let memoryReadBytes = 0;
let memoryWriteTotalMs = 0;
let memoryWriteCount = 0;
let memoryWriteBytes = 0;
export function instantiateStats() {
  return { totalMs: instantiateTotalMs, count: instantiateCount };
}
export function callCachedStats() {
  return { totalMs: callCachedTotalMs, count: callCachedCount };
}
export function memoryReadStats() {
  return { totalMs: memoryReadTotalMs, count: memoryReadCount, bytes: memoryReadBytes };
}
export function memoryWriteStats() {
  return { totalMs: memoryWriteTotalMs, count: memoryWriteCount, bytes: memoryWriteBytes };
}

export function instantiate(bytes) {
  const _t0 = performance.now();
  // `bytes` is a Uint8Array per jco's `list<u8>` marshaling. Build the
  // module synchronously — kernel modules are KB–MB scale.
  // 3.1-light: dedup by 64-bit content hash so identical bytes
  // don't re-trigger `new WebAssembly.Module(bytes)`. See
  // PLAN-followups-roadmap.md item 3.1 + module cache comment at
  // top of this file.
  const key = moduleHash(bytes);
  let mod = moduleCache.get(key);
  if (mod) {
    moduleCacheHits++;
  } else {
    mod = new WebAssembly.Module(bytes);
    moduleCache.set(key, mod);
    moduleCacheResidentBytes += bytes.length;
    moduleCacheMisses++;
    // Optional dump for OOB diagnosis. When DF_DUMP_KERNELS=<dir> is
    // set, save each fresh kernel's bytes to <dir>/<hash>.wasm so it
    // can be disassembled with wasm-objdump.
    if (typeof process !== 'undefined' && process.env?.DF_DUMP_KERNELS) {
      try {
        const dir = process.env.DF_DUMP_KERNELS;
        nodeFs.mkdirSync(dir, { recursive: true });
        nodeFs.writeFileSync(
          nodePath.join(dir, `${key}.wasm`),
          Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength),
        );
      } catch (_e) { /* best-effort */ }
    }
  }
  const memSlot = { mem: null };
  const envImports = buildGuestEnvImports(() => memSlot.mem);
  const inst = new WebAssembly.Instance(mod, { env: envImports });
  // Standard kernels export `memory`; tvm-wrapped kernels export `mem0`
  // (the bump-allocator pool). The blob ABI walks whichever is present.
  const mem = inst.exports.memory ?? inst.exports.mem0;
  if (!(mem instanceof WebAssembly.Memory)) {
    throw 'guest instance missing memory/mem0 export';
  }
  memSlot.mem = mem;
  const h = nextHandle++;
  instances.set(h, { instance: inst, memory: mem, cached: new Map(), nextCachedId: 1, hash: key });
  _traceKernel(`instantiate handle=${h} hash=${key} bytes=${bytes.length} exports=[${Object.keys(inst.exports).slice(0, 8).join(',')}]`);
  instantiateTotalMs += performance.now() - _t0;
  instantiateCount++;
  return h;
}

export function drop(handle) {
  instances.delete(handle);
}

export function memorySize(handle) {
  const inst = instances.get(handle);
  return inst ? inst.memory.buffer.byteLength : 0;
}

// Per-read-size histogram for diagnostics. Buckets are
// log-scale-ish in MB: <1, 1-2, 2-4, 4-8, 8-16, 16-32, 32-64, 64+ MB.
const memoryReadBuckets = new Int32Array(8);
const memoryReadBucketBytes = [0, 0, 0, 0, 0, 0, 0, 0];
function _bucketIdx(bytes) {
  const mb = bytes / (1024 * 1024);
  if (mb < 1) return 0;
  if (mb < 2) return 1;
  if (mb < 4) return 2;
  if (mb < 8) return 3;
  if (mb < 16) return 4;
  if (mb < 32) return 5;
  if (mb < 64) return 6;
  return 7;
}
export function memoryReadHistogram() {
  return {
    bucketLabels: ['<1MB', '1-2MB', '2-4MB', '4-8MB', '8-16MB', '16-32MB', '32-64MB', '64+MB'],
    counts: Array.from(memoryReadBuckets),
    bytes: memoryReadBucketBytes.slice(),
  };
}

export function memoryRead(handle, guestOff, len) {
  const _t0 = performance.now();
  const inst = instances.get(handle);
  if (!inst || len === 0) { memoryReadTotalMs += performance.now() - _t0; memoryReadCount++; return new Uint8Array(0); }
  const buf = new Uint8Array(inst.memory.buffer);
  const end = Math.min(buf.length, guestOff + len);
  if (guestOff >= buf.length) { memoryReadTotalMs += performance.now() - _t0; memoryReadCount++; return new Uint8Array(0); }
  // .slice() returns a fresh copy detached from the wasm Memory buffer,
  // which matters because Memory.grow() invalidates outstanding views.
  const out = buf.slice(guestOff, end);
  const sz = end - guestOff;
  memoryReadTotalMs += performance.now() - _t0;
  memoryReadCount++;
  memoryReadBytes += sz;
  const b = _bucketIdx(sz);
  memoryReadBuckets[b]++;
  memoryReadBucketBytes[b] += sz;
  return out;
}

export function memoryWrite(handle, guestOff, bytes) {
  const _t0 = performance.now();
  const inst = instances.get(handle);
  if (!inst) throw `unknown handle ${handle}`;
  const buf = new Uint8Array(inst.memory.buffer);
  if (guestOff + bytes.length > buf.length) {
    throw `memoryWrite out of bounds: off=${guestOff} len=${bytes.length} cap=${buf.length}`;
  }
  buf.set(bytes, guestOff);
  memoryWriteTotalMs += performance.now() - _t0;
  memoryWriteCount++;
  memoryWriteBytes += bytes.length;
}

export function memoryGrow(handle, minBytes) {
  const inst = instances.get(handle);
  if (!inst) throw `unknown handle ${handle}`;
  const current = inst.memory.buffer.byteLength;
  if (current >= minBytes) return current;
  const pageSize = 65536;
  const needed = Math.ceil((minBytes - current) / pageSize);
  try {
    inst.memory.grow(needed);
    return inst.memory.buffer.byteLength;
  } catch (e) {
    throw `memoryGrow failed: ${e}`;
  }
}

export function reset(handle) {
  const inst = instances.get(handle);
  if (!inst) return 1;
  const r = inst.instance.exports['guest_reset_all'];
  if (typeof r === 'function') {
    try { r(); } catch (_e) { /* best-effort */ }
  }
  return 0;
}

export function cacheFunc(handle, name, sig) {
  const inst = instances.get(handle);
  if (!inst) throw `unknown handle ${handle}`;
  const fn = inst.instance.exports[name];
  if (typeof fn !== 'function') throw `export not found: ${name}`;
  const id = inst.nextCachedId++;
  inst.cached.set(id, { fn, sig, name });
  _traceKernel(`cacheFunc handle=${handle} id=${id} sig=${sig} name=${name}`);
  return id;
}

// CachedSig discriminants — must mirror the Rust enum
// `crates/df-runtime/src/runtime_backend.rs::CachedSig`.
const SIG = {
  VoidVoid: 0,
  I32ToI32: 1,
  I32x3ToI64: 2,
  I32x5ToVoid: 3,
  I32x5ToI32: 4,
  I64ToI32: 5,
  I64x3ToI32: 6,
  I32x2I64I32ToI32: 7,
  I32x2F64I32ToI32: 8,
  I32x6ToI32: 9,
  I32x2ToI32: 10,
  // #407 Phase 3/4 typed signatures (extension-keyed join + grouped-agg).
  I32x4ToI64: 11,
  I32x7ToVoid: 12,
  I32x7ToI32: 13,
  I32x8ToVoid: 14,
};

export function callCached(handle, cachedFnId, sig, args) {
  const _t0 = performance.now();
  const inst = instances.get(handle);
  if (!inst) throw `unknown handle ${handle}`;
  const slot = inst.cached.get(cachedFnId);
  if (!slot) throw `unknown cached fn ${cachedFnId}`;
  const fn = slot.fn;
  if (KERNEL_TRACE) {
    const argStr = Array.from(args ?? [], (a) => a.toString()).join(',');
    _traceKernel(`callCached handle=${handle} hash=${inst.hash} id=${cachedFnId} sig=${sig} name=${slot.name} args=[${argStr}]`);
  }
  // jco hands us `args` as a BigInt64Array. Per the WIT, every arg is
  // sign-extended into i64 on the way in. We re-coerce to the actual
  // wasm-side type based on `sig` so JS can pass i32 / f64 correctly.
  const u = (i) => Number(BigInt.asIntN(32, args[i])) | 0;
  const i64 = (i) => args[i];
  const f64 = (i) => {
    const tmp = new BigInt64Array(1); tmp[0] = args[i];
    return new Float64Array(tmp.buffer)[0];
  };
  let r;
  switch (sig) {
    case SIG.VoidVoid:        r = fn(); break;
    case SIG.I32ToI32:        r = fn(u(0)); break;
    case SIG.I32x3ToI64:      r = fn(u(0), u(1), u(2)); break;
    case SIG.I32x5ToVoid:
    case SIG.I32x5ToI32:      r = fn(u(0), u(1), u(2), u(3), u(4)); break;
    case SIG.I64ToI32:        r = fn(i64(0)); break;
    case SIG.I64x3ToI32:      r = fn(i64(0), i64(1), i64(2)); break;
    case SIG.I32x2I64I32ToI32: r = fn(u(0), u(1), i64(2), u(3)); break;
    case SIG.I32x2F64I32ToI32: r = fn(u(0), u(1), f64(2), u(3)); break;
    case SIG.I32x6ToI32:      r = fn(u(0), u(1), u(2), u(3), u(4), u(5)); break;
    case SIG.I32x2ToI32:      r = fn(u(0), u(1)); break;
    case SIG.I32x4ToI64:      r = fn(u(0), u(1), u(2), u(3)); break;
    case SIG.I32x7ToVoid:
    case SIG.I32x7ToI32:      r = fn(u(0), u(1), u(2), u(3), u(4), u(5), u(6)); break;
    case SIG.I32x8ToVoid:     r = fn(u(0), u(1), u(2), u(3), u(4), u(5), u(6), u(7)); break;
    default: throw `unknown CachedSig: ${sig}`;
  }
  // Lift every return to i64 — the WIT signature is `result<s64, string>`
  // and callers interpret per sig.
  let ret;
  if (sig === SIG.VoidVoid
      || sig === SIG.I32x5ToVoid
      || sig === SIG.I32x7ToVoid
      || sig === SIG.I32x8ToVoid) ret = 0n;
  else if (typeof r === 'bigint') ret = r;
  // i32 returns sign-extend into i64.
  else ret = BigInt(Number(r) | 0);
  callCachedTotalMs += performance.now() - _t0;
  callCachedCount++;
  return ret;
}

export function dropCached(handle, cachedFnId) {
  const inst = instances.get(handle);
  if (inst) inst.cached.delete(cachedFnId);
}

/// PLAN-extension-display-wit.md: route Rust-side Extension
/// value rendering through the registered plugin's real
/// `plugin_display`. Mirrors the kernel-side `extension_display`
/// dispatcher above but takes bytes as a marshaled
/// `Uint8Array` (jco lowers WIT `list<u8>`) instead of pulling
/// from kernel memory. Returns `null` on no-plugin / no
/// plugin_display export / trap — jco renders that as WIT
/// `option<string> = none` which Rust receives as `Option::None`.
export function extensionDisplay(typeId, bytes) {
  const plugin = _plugins.get(typeId);
  if (plugin?.js) {
    try { return plugin.handlers.display?.(bytes) ?? null; }
    catch (e) { console.error(`extensionDisplay(js typeId=${typeId})`, e); return null; }
  }
  if (!plugin || typeof plugin.exports.plugin_display !== 'function') {
    return null;
  }
  try {
    const len = bytes.length;
    const ptr = plugin.exports.plugin_alloc(len);
    new Uint8Array(plugin.memory.buffer, ptr, len).set(bytes);
    const [rPtr, rLen] = plugin.exports.plugin_display(ptr, len);
    return new TextDecoder().decode(
      new Uint8Array(plugin.memory.buffer, rPtr, rLen));
  } catch (e) {
    console.error(`extensionDisplay(typeId=${typeId}) failed:`, e);
    return null;
  }
}

/// PLAN-browser-plugin-implement-all.md Phase A — sister
/// handlers to extensionDisplay. Same shape: lookup plugin,
/// plugin_alloc + memcpy, call typed export, decode result,
/// return null on any miss. Each returns the WIT option's
/// `some(...)` value or null for `none`.

export function extensionHash(typeId, bytes) {
  const plugin = _plugins.get(typeId);
  if (plugin?.js) {
    try { const h = plugin.handlers.hash?.(bytes); return h == null ? null : BigInt.asUintN(64, h); }
    catch (e) { console.error(`extensionHash(js typeId=${typeId})`, e); return null; }
  }
  if (!plugin || typeof plugin.exports.plugin_hash !== 'function') return null;
  try {
    const len = bytes.length;
    const ptr = plugin.exports.plugin_alloc(len);
    new Uint8Array(plugin.memory.buffer, ptr, len).set(bytes);
    const h = plugin.exports.plugin_hash(ptr, len);
    // plugin_hash returns i64 from the wasm side. WIT expects u64 —
    // BigInt operations on the negative bit pattern yield the
    // unsigned value when masked to 64 bits.
    return typeof h === 'bigint'
      ? BigInt.asUintN(64, h)
      : BigInt.asUintN(64, BigInt(h));
  } catch (e) {
    console.error(`extensionHash(typeId=${typeId}) failed:`, e);
    return null;
  }
}

export function extensionCompare(typeId, a, b) {
  const plugin = _plugins.get(typeId);
  if (plugin?.js) {
    try { const c = plugin.handlers.compare?.(a, b); return c == null ? null : c; }
    catch (e) { console.error(`extensionCompare(js typeId=${typeId})`, e); return null; }
  }
  if (!plugin || typeof plugin.exports.plugin_compare !== 'function') return null;
  try {
    const aLen = a.length;
    const bLen = b.length;
    const aPtr = plugin.exports.plugin_alloc(aLen);
    new Uint8Array(plugin.memory.buffer, aPtr, aLen).set(a);
    const bPtr = plugin.exports.plugin_alloc(bLen);
    new Uint8Array(plugin.memory.buffer, bPtr, bLen).set(b);
    return plugin.exports.plugin_compare(aPtr, aLen, bPtr, bLen);
  } catch (e) {
    console.error(`extensionCompare(typeId=${typeId}) failed:`, e);
    return null;
  }
}

export function extensionParse(typeId, input) {
  const plugin = _plugins.get(typeId);
  if (plugin?.js) {
    try { return plugin.handlers.parse?.(input) ?? null; }
    catch (e) { console.error(`extensionParse(js typeId=${typeId})`, e); return null; }
  }
  if (!plugin || typeof plugin.exports.plugin_parse !== 'function') return null;
  try {
    const inputBytes = new TextEncoder().encode(input);
    const len = inputBytes.length;
    const ptr = plugin.exports.plugin_alloc(len);
    new Uint8Array(plugin.memory.buffer, ptr, len).set(inputBytes);
    const [rPtr, rLen] = plugin.exports.plugin_parse(ptr, len);
    // Slice into a fresh Uint8Array — jco copies it across the WIT
    // boundary on the way back to Rust.
    return new Uint8Array(plugin.memory.buffer, rPtr, rLen).slice();
  } catch (e) {
    console.error(`extensionParse(typeId=${typeId}) failed:`, e);
    return null;
  }
}

export function extensionFunctionI64(typeId, name, argBytes) {
  const plugin = _plugins.get(typeId);
  if (!plugin) return null;
  if (plugin.js) {
    try { const v = plugin.handlers.invokeI64?.(name, [argBytes]); return v == null ? null : (typeof v === 'bigint' ? v : BigInt(v)); }
    catch (e) { console.error(`extensionFunctionI64(js typeId=${typeId}, ${name})`, e); return null; }
  }
  const fn = plugin.exports[name];
  if (typeof fn !== 'function') return null;
  try {
    const len = argBytes.length;
    const ptr = plugin.exports.plugin_alloc(len);
    new Uint8Array(plugin.memory.buffer, ptr, len).set(argBytes);
    const result = fn(ptr, len);
    return typeof result === 'bigint' ? result : BigInt(result);
  } catch (e) {
    console.error(`extensionFunctionI64(typeId=${typeId}, name=${name}) failed:`, e);
    return null;
  }
}

/// PLAN-followups-roadmap.md item 2.1: declared return type
/// of a plugin scalar function. The plugin's
/// `plugin_function_return_type(name_ptr, name_len)` export
/// returns `(str_ptr, str_len)` pointing at a type-name
/// string in the plugin's linear memory; we decode + return
/// to Rust where `parse_plugin_type_name` maps to a
/// `DataType`. Returns null on no-plugin / missing export /
/// trap (Rust receives WIT `option<string> = none`).
export function extensionFunctionReturnType(typeId, name) {
  const plugin = _plugins.get(typeId);
  if (plugin?.js) {
    try { return plugin.handlers.returnType?.(name) ?? null; }
    catch (e) { console.error(`extensionFunctionReturnType(js typeId=${typeId}, ${name})`, e); return null; }
  }
  if (!plugin
      || typeof plugin.exports.plugin_function_return_type !== 'function') {
    return null;
  }
  try {
    const nameBytes = new TextEncoder().encode(name);
    const ptr = plugin.exports.plugin_alloc(nameBytes.length);
    new Uint8Array(plugin.memory.buffer, ptr, nameBytes.length)
      .set(nameBytes);
    const [rPtr, rLen] = plugin.exports.plugin_function_return_type(
      ptr, nameBytes.length);
    if (rLen === 0) return null;
    return new TextDecoder().decode(
      new Uint8Array(plugin.memory.buffer, rPtr, rLen));
  } catch (e) {
    console.error(
      `extensionFunctionReturnType(typeId=${typeId}, name=${name}) failed:`, e);
    return null;
  }
}

/// PLAN-browser-plugin-implement-all.md Phase D. Multi-arg
/// variant. Plugin must export
/// `plugin_invoke_i64_multi(name_ptr, name_len, blob_ptr,
/// blob_len) -> i64`. We pack args into the canonical blob
/// shape: `[count: u32, len_0..N: u32; count, bytes_0..N]`.
export function extensionFunctionI64Multi(typeId, name, args) {
  const plugin = _plugins.get(typeId);
  if (!plugin) return null;
  if (plugin.js) {
    try { const v = plugin.handlers.invokeI64?.(name, args); return v == null ? null : (typeof v === 'bigint' ? v : BigInt(v)); }
    catch (e) { console.error(`extensionFunctionI64Multi(js typeId=${typeId}, ${name})`, e); return null; }
  }
  const fn = plugin.exports.plugin_invoke_i64_multi;
  if (typeof fn !== 'function') return null;
  try {
    // Name bytes.
    const nameBytes = new TextEncoder().encode(name);
    const namePtr = plugin.exports.plugin_alloc(nameBytes.length);
    new Uint8Array(plugin.memory.buffer, namePtr, nameBytes.length).set(nameBytes);
    // Args blob.
    const count = args.length;
    const totalBytes = args.reduce((n, a) => n + a.length, 0);
    const blobLen = 4 + count * 4 + totalBytes;
    const blobPtr = plugin.exports.plugin_alloc(blobLen);
    const view = new DataView(plugin.memory.buffer, blobPtr, blobLen);
    view.setUint32(0, count, true);
    for (let i = 0; i < count; i++) {
      view.setUint32(4 + i * 4, args[i].length, true);
    }
    let bytesOff = 4 + count * 4;
    for (const a of args) {
      new Uint8Array(plugin.memory.buffer, blobPtr + bytesOff, a.length).set(a);
      bytesOff += a.length;
    }
    const result = fn(namePtr, nameBytes.length, blobPtr, blobLen);
    return typeof result === 'bigint' ? result : BigInt(result);
  } catch (e) {
    console.error(
      `extensionFunctionI64Multi(typeId=${typeId}, name=${name}) failed:`, e);
    return null;
  }
}

/// WIT-direction blob-returning scalar dispatch (#extension-function-blob).
/// Returns the result bytes (jco lowers to WIT `list<u8>`) or null on
/// no-plugin / unknown function / trap. Only JS-backed plugins implement
/// this today; flat-ABI wasm plugins fall through to null.
export function extensionFunctionBlob(typeId, name, argBytes) {
  const plugin = _plugins.get(typeId);
  if (!plugin || !plugin.js) return null;
  try { const r = plugin.handlers.invokeBlob?.(name, [argBytes]) ?? null; return r; }
  catch (e) { console.error(`extensionFunctionBlob(typeId=${typeId}, ${name})`, e); return null; }
}

export function extensionFunctionBlobMulti(typeId, name, args) {
  const plugin = _plugins.get(typeId);
  if (!plugin || !plugin.js) return null;
  try { return plugin.handlers.invokeBlob?.(name, args) ?? null; }
  catch (e) { console.error(`extensionFunctionBlobMulti(typeId=${typeId}, ${name})`, e); return null; }
}

// ============================================================================
// Slice 6 — df:runtime/shim@0.1.0 wasmos router binding
// ============================================================================
//
// registerDfRuntimeShim wires the 19 top-level function exports above into
// wasmos-browser's per-boot router as `df:runtime/shim@0.1.0`. Consumers
// pass a wasmos driver (from bootWasmosComponent) and get back the map of
// {iface -> providerHandle} that goes into a subsequent
// driver.instantiateWithImports call for the datafission browser-host.
//
// The generated file `_df-runtime-shim.gen.mjs` (produced by
// `wit-js-bindgen datafission/crates/df-runtime/wit -w runtime -o . --role
// runtime-guest`) does the byte-frame codec — it decodes argsFrame,
// dispatches to the impls entry keyed by the camelCased WIT name, and
// encodes the return value. Regenerate on any df-runtime WIT change.
//
// The world imports both `shim` and `spill-store`, so registerHostProviders
// registers TWO provider handles. Consumers that don't want spill-store
// omit the `spillStore` opt — its handlers still throw a clean error at
// runtime if the guest actually tries to call them.

import { registerHostProviders as _registerHostProviders } from './_df-runtime-shim.gen.mjs'

/** Wrap a jco-style export (returns T or throws string) into a WIT
 *  `result<T, string>`-shaped return the generated handler wants. */
function _wrapResult(fn) {
  return (...args) => {
    try { return { tag: 'ok', val: fn(...args) } }
    catch (e) { return { tag: 'err', val: String(e) } }
  }
}

/**
 * Bind the ported df:runtime/shim exports into a wasmos runtime-guest
 * driver's router. Idempotent per-boot: mint the shim (and optionally
 * spill-store) provider handles, install the routers, return the handle
 * map to the caller for downstream `instantiateWithImports`.
 *
 * @param {object} driver — wasmos runtime-guest driver, from
 *   `bootRuntimeGuest`/`bootWasmosRuntime`. Must expose
 *   `.registerHostProvider(interfaceName, funcCount)` and
 *   `.registerRouter(providerHandle, callback)`.
 * @param {object} [opts]
 * @param {object} [opts.shim] — override the shim impls bag. Default:
 *   this file's top-level exports, adapted (throw -> tagged Result)
 *   for the five Result-returning functions.
 * @param {object} [opts.spillStore] — impls for the spill-store
 *   interface. Omit to leave spill-store unbound (calls throw at
 *   runtime); pass a bag with camelCased keys
 *   {storeBlob, loadBlob, dropBlob, residentBytes, memoryBudget,
 *   setBudget}. spill-store-memory.js provides the first four; the
 *   remaining two live in spill-store.js.
 *
 * @returns {{[iface: string]: number}} — map from interface name to
 *   providerHandle. Feed into `driver.instantiateWithImports(handle,
 *   [{interfaceName, providerHandle}, ...])`.
 */
export function registerDfRuntimeShim(driver, opts = {}) {
  const shimImpl = opts.shim ?? {
    instantiate: _wrapResult(instantiate),
    drop,
    memorySize,
    memoryRead,
    memoryWrite: _wrapResult(memoryWrite),
    memoryGrow: _wrapResult(memoryGrow),
    reset,
    cacheFunc: _wrapResult(cacheFunc),
    callCached: _wrapResult(callCached),
    dropCached,
    extensionDisplay,
    extensionHash,
    extensionCompare,
    extensionParse,
    extensionFunctionI64,
    extensionFunctionI64Multi,
    extensionFunctionBlob,
    extensionFunctionBlobMulti,
    extensionFunctionReturnType,
  }
  const impls = { 'df:runtime/shim@0.1.0': shimImpl }
  if (opts.spillStore) {
    impls['df:runtime/spill-store@0.1.0'] = opts.spillStore
  }

  // resolveFuncNames — closes the `_positional` mis-alignment loop
  // documented in _df-runtime-shim.gen.mjs's header. On first
  // dispatch, the gen'd router calls this to look up the wasm's
  // ACTUAL import-order for a given interface (from
  // `driver.introspect(instanceHandle)`'s JSON body). Returns `null`
  // for interfaces we haven't cached, so the gen falls back to
  // `_positional` — which is fine when the wit-declared and wasm-
  // imported orderings happen to agree (they do for df:runtime/shim;
  // they disagree for df:runtime/spill-store because the wasm's
  // wit-bindgen dropped `memory-budget` as dead code).
  //
  // The caller wires the instance handle after `bootComponentGuest`
  // resolves via the returned `.setInstanceHandle(h)` method — see
  // check-call-wasmos.mjs / worker-main-wasmos.mjs.
  let cachedInstanceHandle = null
  let cachedIntrospect = null
  const resolveFuncNames = (iface) => {
    if (cachedInstanceHandle === null) return null
    if (cachedIntrospect === null) {
      try {
        cachedIntrospect = driver.introspect(cachedInstanceHandle)
      } catch (_e) {
        return null
      }
    }
    const importEntry = (cachedIntrospect?.imports || []).find(
      (e) => e.name === iface,
    )
    return (importEntry && importEntry.functions) || null
  }

  const handles = _registerHostProviders(driver, impls, { resolveFuncNames })
  Object.defineProperty(handles, 'setInstanceHandle', {
    value: (h) => {
      cachedInstanceHandle = h
      cachedIntrospect = null // force re-lookup on the new handle
    },
    enumerable: false,
  })
  return handles
}
