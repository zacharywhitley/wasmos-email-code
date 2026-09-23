// scipy/Python `kmeans` for the GEOMETRY type — wasmos-side sibling of
// kmeans-direct-plugin.js.
//
// Slice 4 of the wasi-polyfill → wasmos port. Same public surface:
//   setKmeansAssetBase, loadKmeans, registerKmeansDirect
// Under the hood: no jco, no wasi-polyfill. The CPython kmeans reactor
// component is loaded through `bootWasmosComponent`.
//
// # Component identity — Path 2 (Rust kmeans-wasm)
//
// This file targets `~/git/kmeans-wasm/`, a Rust wasm-cm component
// backed by linfa/linfa-clustering. Semantics differ from the legacy
// CPython reactor:
//
//   - Legacy: `kmeans(points: [[x,y]…], k) -> centroids: [[cx,cy]…]`
//     (scipy). Points untyped, no ids.
//   - kmeans-wasm: `kmeans-cluster(points: list<cluster-point{id,
//     x, y}>, k, max-iterations, tolerance, seed) -> kmeans-result`
//     where `kmeans-result.centroids: list<cluster-centroid{
//     cluster-id, centroid-x, centroid-y, point-count, inertia}>`.
//
// The wrapper below assigns synthetic point ids `0..N`, forwards the
// call, and pulls `(centroid-x, centroid-y)` back out into the plain
// `[[cx,cy]…]` shape the legacy kmeansWkb() below already speaks.
//
// # Build (verified 2026-09-23)
//
//   cd ~/git/kmeans-wasm && cargo component build --release
//   # → target/wasm32-wasip1/release/kmeans_wasm.wasm (~240 KB)
//   # cargo-component emits to wasip1/ regardless of the wit-bindgen
//   # world's wasi@0.2 imports (see cargo-component#XXX). The output
//   # IS a proper wasi-p2 component — wasm-tools component wit shows
//   #   world root { export kmeans:wasm/kmeans-api@0.1.0; ... }
//   # verifying the export-name my facade below dispatches to.
//   # Stage that file at `${ASSET_BASE}/${COMPONENT_FILE}` for the demo.

import { bootWasmosComponent } from './runtime-shim-wasmos.js'
import { registerGeometryFns } from './postgis-plugin-wasmos.js'
import { wkbToPoints, pointsToMultiPointWkb } from './geometry-wkb.js'

let ASSET_BASE = '.'
let COMPONENT_FILE = 'kmeans_wasm.wasm'
export function setKmeansAssetBase(base) { ASSET_BASE = base.replace(/\/$/, '') }
export function setKmeansComponentFile(name) { COMPONENT_FILE = name }

// Defaults matching the legacy scipy path's implicit behavior. Overridable
// via registerKmeansDirect opts if a caller wants to tune convergence.
const DEFAULT_MAX_ITER = 100
const DEFAULT_TOLERANCE = 1e-4
const DEFAULT_SEED = 0n // 0 → linfa uses a random seed

let root = null // kmeans facade — see loadKmeans for construction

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
  onProgress?.('Booting wasmos runtime-guest + kmeans-wasm component…')

  const boot = await bootWasmosComponent({
    componentBytes: opts.componentBytes,
    componentUrl: opts.componentBytes ? undefined : `${ASSET_BASE}/${COMPONENT_FILE}`,
    runtimeGuestUrl: opts.runtimeGuestUrl,
    runtimeGuestBytes: opts.runtimeGuestBytes,
    runtimeGuest: opts.runtimeGuest,
    imports: opts.imports ?? [],
  })
  const { driver, instanceHandle } = boot

  // Facade preserves the legacy `root.kmeans(pts, k)` shape so
  // kmeansWkb() below stays byte-identical to the legacy file. Under
  // the hood: convert [x,y] pairs into cluster-point{id, x, y}, call
  // kmeans-cluster, extract [centroid-x, centroid-y] pairs from the
  // returned centroids list.
  //
  // TODO(typed-client): swap this hand-written wrapper for the
  // wit-js-bindgen typed-client output against ~/git/kmeans-wasm/wit
  // once the generator's tuple limitation is fixed (Slice 2c).
  const maxIter = opts.maxIterations ?? DEFAULT_MAX_ITER
  const tolerance = opts.tolerance ?? DEFAULT_TOLERANCE
  const seed = opts.seed ?? DEFAULT_SEED
  root = {
    kmeans: (pts, k) => {
      const clusterPoints = pts.map(([x, y], i) => ({ id: BigInt(i), x, y }))
      const res = driver.callExport(
        instanceHandle,
        'kmeans:wasm/kmeans-api@0.1.0#kmeans-cluster',
        [clusterPoints, k, maxIter, tolerance, seed],
      )
      // kmeans-result.centroids: list<cluster-centroid>
      return res.centroids.map((c) => [c.centroidX ?? c['centroid-x'], c.centroidY ?? c['centroid-y']])
    },
  }
  onProgress?.('kmeans-wasm ready')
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
