// OR-Tools-backed `route` function — wasmos-side sibling of route-plugin.js.
//
// Slice 3 of the wasi-polyfill → wasmos port. Same public surface:
//   setOrtoolsAssetBase, loadOrtools, registerRoute
// Under the hood: no jco, no wasi-polyfill. The OR-Tools solver
// component is loaded through `bootWasmosComponent` (wraps
// `bootComponentGuest` — parse + instantiate on the runtime-guest).
//
// # Component identity
//
// Loads `ortools-solvers.wasm` (at ~/git/or-tools-wasm/dist/). Verified
// via `wasm-tools component wit`:
//   world root {
//     export ortools:solver/solve@0.1.0;
//     export ortools:solver/routing@0.1.0;
//     ...
//   }
// `routing` is the interface route-plugin.js's `solver.routing.solveVrp`
// call resolves to.
//
// # Design invariant
//
// `solver.routing.solveVrp(...)` shape mirrors what jco emits for
// route-plugin.js so `routeWkb()` stays byte-identical to the legacy
// file. TODO(typed-client) below points at wit-js-bindgen's D-003
// emitter to replace the hand-written wrapper.
//
// # Parallel-path note
//
// During Slices 2-5, this file registers the ROUTE function against
// postgis-plugin-wasmos.js's `registerGeometryFns` — NOT the legacy
// postgis-plugin.js. Consumers pick a boot path (wasmos vs. jco) and
// stick to it; mixing the two would fork the EXTRA registry state.

import { bootWasmosComponent } from './runtime-shim-wasmos.js'
import { registerGeometryFns } from './postgis-plugin-wasmos.js'
import {
  wkbToPoints,
  pointsToLineStringWkb,
  haversineMeters,
} from './geometry-wkb.js'

let ASSET_BASE = '.'
let COMPONENT_FILE = 'ortools-solvers.wasm'
export function setOrtoolsAssetBase(base) { ASSET_BASE = base.replace(/\/$/, '') }
export function setOrtoolsComponentFile(name) { COMPONENT_FILE = name }

let solver = null // the OR-Tools facade — see loadOrtools for construction

/**
 * Boot the wasmos runtime-guest and load the OR-Tools solvers component.
 * Idempotent — repeat calls return the cached facade.
 *
 * @param {(msg: string) => void} [onProgress]
 * @param {{ runtimeGuestUrl?: string, runtimeGuestBytes?: Uint8Array,
 *           runtimeGuest?: object, componentBytes?: Uint8Array,
 *           imports?: Array<{interfaceName: string, providerHandle: number}> }} [opts]
 */
export async function loadOrtools(onProgress, opts = {}) {
  if (solver) return solver
  onProgress?.('Booting wasmos runtime-guest + OR-Tools component…')
  const boot = await bootWasmosComponent({
    componentBytes: opts.componentBytes,
    componentUrl: opts.componentBytes ? undefined : `${ASSET_BASE}/${COMPONENT_FILE}`,
    runtimeGuestUrl: opts.runtimeGuestUrl,
    runtimeGuestBytes: opts.runtimeGuestBytes,
    runtimeGuest: opts.runtimeGuest,
    imports: opts.imports ?? [],
  })
  const { driver, instanceHandle } = boot

  // Facade preserves the jco method-name shape (solver.routing.solveVrp)
  // that route-plugin.js's routeWkb() calls. TODO(typed-client): swap
  // for wit-js-bindgen typed-client output (see runtime-shim-wasmos.js
  // notes on the D-003 emitter).
  solver = {
    routing: {
      solveVrp: (req) =>
        driver.callExport(instanceHandle, 'ortools:solver/routing@0.1.0#solve-vrp', [req]),
    },
  }
  onProgress?.('OR-Tools ready')
  return solver
}

// The routing algorithm itself — byte-identical to route-plugin.js by
// design. Consumes/produces the same WKB shapes; delegates the actual
// VRP solve to the facade above.

function routeWkb(geomWkb) {
  const pts = wkbToPoints(geomWkb)
  const n = pts.length
  if (n <= 2) return pointsToLineStringWkb(pts)

  const matrix = []
  for (let i = 0; i < n; i++)
    for (let k = 0; k < n; k++)
      matrix.push(BigInt(Math.round(haversineMeters(pts[i], pts[k]))))

  const sol = solver.routing.solveVrp({
    numLocations: n,
    distanceMatrix: matrix,
    numVehicles: 1,
    depot: 0,
    vehicleCapacity: BigInt(n),
    demands: pts.map(() => 0n),
    maxSeconds: 2.0,
    timeMatrix: [],
    timeWindows: [],
    serviceTimes: [],
    pickupDeliveryPairs: [],
    nodePenalties: [],
    vehicleCapacities: [],
    vehicleFixedCosts: [],
  })

  const order = sol?.routes?.[0] && sol.routes[0].length > 0
    ? Array.from(sol.routes[0])
    : pts.map((_, i) => i)
  return pointsToLineStringWkb(order.map((i) => pts[i]))
}

/**
 * Load OR-Tools via wasmos and contribute the ROUTE function to the
 * GEOMETRY type. Must be called before `registerPostgis` (which registers
 * the combined function set). Public surface matches route-plugin.js
 * `registerRoute`; the opts bag grows the wasmos boot fields.
 */
export async function registerRoute({
  onProgress,
  runtimeGuestUrl,
  runtimeGuestBytes,
  runtimeGuest,
  componentBytes,
  imports,
} = {}) {
  await loadOrtools(onProgress, {
    runtimeGuestUrl,
    runtimeGuestBytes,
    runtimeGuest,
    componentBytes,
    imports,
  })
  registerGeometryFns({
    ROUTE: { ret: 'blob', call: (a) => routeWkb(a[0]) },
  })
  onProgress?.('ROUTE function registered')
}
