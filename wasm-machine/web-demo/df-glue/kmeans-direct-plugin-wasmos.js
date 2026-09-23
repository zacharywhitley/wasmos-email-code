// scipy/Python `kmeans` for the GEOMETRY type — wasmos-side sibling of
// kmeans-direct-plugin.js.
//
// Slice 4 of the wasi-polyfill → wasmos port. Same public surface:
//   setKmeansAssetBase, loadKmeans, registerKmeansDirect
// Under the hood: no jco, no wasi-polyfill. The CPython kmeans reactor
// component is loaded through `bootWasmosComponent`.
//
// # Component identity — decision needed
//
// The legacy plugin loads a CPython REACTOR component that exports a
// synchronous `kmeans(points, k) -> centroids`. Two paths for wasmos:
//
//   A. **CPython reactor** — preserve semantics. Requires the raw wasm
//      component (pre-jco). If the current build only produces the
//      jco-transpiled `kmeans.js` bundle, we need the underlying
//      `kmeans-reactor.wasm` (or equivalent) staged alongside.
//
//   B. **Rust kmeans-wasm** — `~/git/kmeans-wasm` is a Rust component
//      that would replace CPython entirely. Different semantics (no
//      resident interpreter — pure compute), simpler runtime, faster
//      cold-start, no encodings-FS bootstrap. Requires building the
//      component + confirming numerical parity vs. the scipy path.
//
// Slice 4 goes with path A to keep behavior parity. TODO(kmeans-runtime)
// tracks the path B alternative; consumer can flip by pointing
// `setKmeansComponentFile` at the Rust artifact once it lands.
//
// # Encodings bootstrap
//
// CPython needs pure-Python codec files at /lib/encodings/. Under
// wasi-polyfill this landed via MemoryFileSystem + preopens override.
// Under wasmos the equivalent belongs in the host-js imports bag: pass
// an `imports` entry that binds `wasi:filesystem/preopens@0.2.x` to a
// provider that serves the encodings tree. TODO(encodings-fs) below.

import { bootWasmosComponent } from './runtime-shim-wasmos.js'
import { registerGeometryFns } from './postgis-plugin-wasmos.js'
import { wkbToPoints, pointsToMultiPointWkb } from './geometry-wkb.js'

let ASSET_BASE = '.'
let COMPONENT_FILE = 'kmeans-reactor.wasm'
export function setKmeansAssetBase(base) { ASSET_BASE = base.replace(/\/$/, '') }
export function setKmeansComponentFile(name) { COMPONENT_FILE = name }

const ENCODINGS_FILES = ['__init__.py', 'aliases.py', 'ascii.py', 'utf_8.py']

let root = null // reactor facade — see loadKmeans for construction

/**
 * Boot the wasmos runtime-guest and load the CPython kmeans reactor.
 * Idempotent — repeat calls return the cached facade.
 *
 * @param {(msg: string) => void} [onProgress]
 * @param {{ runtimeGuestUrl?: string, runtimeGuestBytes?: Uint8Array,
 *           runtimeGuest?: object, componentBytes?: Uint8Array,
 *           imports?: Array<{interfaceName: string, providerHandle: number}> }} [opts]
 */
export async function loadKmeans(onProgress, opts = {}) {
  if (root) return root
  onProgress?.('Booting wasmos runtime-guest + kmeans reactor…')

  // TODO(encodings-fs): build an in-memory filesystem provider whose
  // preopens serve the ENCODINGS_FILES set (fetched from
  // `${ASSET_BASE}/lib/encodings/*.py`) under /lib/encodings/, then
  // register it via wasmos-host-js and push its providerHandle into
  // `imports` here. Until then the reactor will fail its Python stdio
  // bring-up because the codec modules aren't reachable on
  // module_search_paths=["/lib"].

  const boot = await bootWasmosComponent({
    componentBytes: opts.componentBytes,
    componentUrl: opts.componentBytes ? undefined : `${ASSET_BASE}/${COMPONENT_FILE}`,
    runtimeGuestUrl: opts.runtimeGuestUrl,
    runtimeGuestBytes: opts.runtimeGuestBytes,
    runtimeGuest: opts.runtimeGuest,
    imports: opts.imports ?? [],
  })
  const { driver, instanceHandle } = boot

  // Facade preserves the jco method-name shape (root.kmeans(pts, k))
  // that kmeans-direct-plugin.js's kmeansWkb() calls. The reactor's
  // export interface is TODO(kmeans-export-name) — confirm at first
  // boot via `wasm-tools component wit <reactor>.wasm`. Pattern will
  // be `<pkg>:<ns>/<iface>@<ver>#kmeans`.
  root = {
    kmeans: (pts, k) =>
      driver.callExport(instanceHandle, 'kmeans:reactor/api@0.1.0#kmeans', [pts, k]),
  }
  onProgress?.('CPython kmeans ready')
  return root
}

// Synchronous kmeans — byte-identical to kmeans-direct-plugin.js by
// design. Delegates the actual compute to the reactor via the facade.

function kmeansWkb(geomWkb, kBytes) {
  const pts = wkbToPoints(geomWkb)
  const k = Math.max(1, readCount(kBytes))
  if (pts.length <= k) return pointsToMultiPointWkb(pts)
  const centroids = root.kmeans(pts, k)
  return pointsToMultiPointWkb(centroids)
}

function readCount(bytes) {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const asInt = Number(dv.getBigInt64(0, true))
  const asF64 = dv.getFloat64(0, true)
  const sane = (v) => Number.isFinite(v) && v >= 1 && v < 1e6
  if (sane(asInt) && Number.isInteger(asInt)) return asInt
  if (sane(asF64)) return Math.round(asF64)
  return 1
}

/**
 * Load the resident kmeans reactor and contribute the KMEANS function
 * to the GEOMETRY type. Must be called before `registerPostgis`.
 * Public surface matches kmeans-direct-plugin.js `registerKmeansDirect`.
 */
export async function registerKmeansDirect({
  onProgress,
  runtimeGuestUrl,
  runtimeGuestBytes,
  runtimeGuest,
  componentBytes,
  imports,
} = {}) {
  await loadKmeans(onProgress, {
    runtimeGuestUrl,
    runtimeGuestBytes,
    runtimeGuest,
    componentBytes,
    imports,
  })
  registerGeometryFns({
    KMEANS: { ret: 'blob', call: (a) => kmeansWkb(a[0], a[1]) },
  })
  onProgress?.('KMEANS function registered (direct sync)')
}
