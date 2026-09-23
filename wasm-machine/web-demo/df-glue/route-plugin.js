// OR-Tools-backed `route` function for the datafission GEOMETRY type.
//
// Adds one spatial SQL function — `route(geom)` — whose compute is Google
// OR-Tools (Rust→Wasm component `ortools:solver/routing.solve-vrp`). It takes a
// MULTIPOINT (or POINT) geometry, treats the points as stops, solves a single-
// vehicle TSP over great-circle distances, and returns the optimal visiting
// order as a LINESTRING geometry. Because the value stays GEOMETRY (WKB) in and
// out, it composes with PostGIS and scipy in one query, e.g.
//   SELECT ST_AsText(route(kmeans(geom, 4))) FROM points;
//
// `solve-vrp` is a SYNCHRONOUS component export (see demo/src/routing.ts), so it
// dispatches directly inside the kernel's synchronous `invokeBlob` — no bridge
// needed (unlike the async Python `kmeans`).
//
// Reusable: call `registerRoute({ api })` after the GEOMETRY type's PostGIS
// owner is set up; this only contributes the ROUTE function, leaving PostGIS to
// register the combined type (see postgis-plugin.js `registerGeometryFns`).

import {
  registerCorePlugins,
  registerPlugin,
  Polyfill,
  createPolicy,
} from './node_modules/@tegmentum/wasi-polyfill/dist/index.js'
import {
  MemoryFileSystem,
  setGlobalFilesystem,
  resetGlobalFilesystem,
} from './node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/filesystem/index.js'
import { socketPlugins } from './node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/sockets/index.js'
import { registerGeometryFns } from './postgis-plugin.js'
import {
  wkbToPoints,
  pointsToLineStringWkb,
  haversineMeters,
} from './geometry-wkb.js'

// OR-Tools imports the same Preview-2 surface as PostGIS (cli/io/clocks/
// filesystem/random) at @0.2.6; jcoCompat bridges to the 0.2.0 names.
const WASI_INTERFACES = [
  'wasi:cli/environment@0.2.0', 'wasi:cli/stdin@0.2.0', 'wasi:cli/stdout@0.2.0',
  'wasi:cli/stderr@0.2.0', 'wasi:cli/exit@0.2.0',
  'wasi:cli/terminal-input@0.2.0', 'wasi:cli/terminal-output@0.2.0',
  'wasi:cli/terminal-stdin@0.2.0', 'wasi:cli/terminal-stdout@0.2.0',
  'wasi:cli/terminal-stderr@0.2.0',
  'wasi:io/streams@0.2.0', 'wasi:io/poll@0.2.0', 'wasi:io/error@0.2.0',
  'wasi:clocks/monotonic-clock@0.2.0', 'wasi:clocks/wall-clock@0.2.0',
  'wasi:random/random@0.2.0', 'wasi:random/insecure@0.2.0',
  'wasi:random/insecure-seed@0.2.0',
  'wasi:filesystem/types@0.2.0', 'wasi:filesystem/preopens@0.2.0',
  'wasi:sockets/network@0.2.0', 'wasi:sockets/instance-network@0.2.0',
  'wasi:sockets/ip-name-lookup@0.2.0',
  'wasi:sockets/tcp@0.2.0', 'wasi:sockets/tcp-create-socket@0.2.0',
  'wasi:sockets/udp@0.2.0', 'wasi:sockets/udp-create-socket@0.2.0',
]

let ASSET_BASE = './ortools-transpiled'
export function setOrtoolsAssetBase(base) { ASSET_BASE = base.replace(/\/$/, '') }

let solver = null // the instantiated ortools-solver exports

/** Instantiate the OR-Tools component once under the wasi-polyfill host.
 *  TODO(refactor): port to wasmos vela + wit-js-bindgen; wasi-polyfill is deprecated. */
export async function loadOrtools(onProgress) {
  if (solver) return solver
  onProgress?.('Registering WASI plugins…')
  await registerCorePlugins()
  for (const plugin of socketPlugins) registerPlugin(plugin)

  resetGlobalFilesystem()
  const fs = new MemoryFileSystem()
  if (fs.getNode('/tmp').tag === 'err') fs.createDirectory('/tmp')
  setGlobalFilesystem(fs)

  onProgress?.('Loading OR-Tools component (~46 MB)…')
  const resp = await fetch(`${ASSET_BASE}/ortools_solver.js`)
  const text = await resp.text()
  const url = URL.createObjectURL(new Blob([text], { type: 'application/javascript' }))
  const mod = await import(/* @vite-ignore */ url)
  URL.revokeObjectURL(url)

  const policy = createPolicy({
    defaultAllow: true,
    env: { TMPDIR: '/' },
    args: ['ortools'],
    overrides: [
      { interface: 'wasi:filesystem/preopens@0.2.0', implementation: 'memory', options: { preopens: [{ path: '/' }] } },
      { interface: 'wasi:filesystem/types@0.2.0', implementation: 'memory' },
    ],
  })
  const polyfill = new Polyfill({ policy })
  const { imports } = await polyfill.forInterfaces(WASI_INTERFACES, { jcoCompat: true })
  const getCoreModule = (name) => WebAssembly.compileStreaming(fetch(`${ASSET_BASE}/${name}`))
  solver = await mod.instantiate(getCoreModule, imports)
  onProgress?.('OR-Tools ready')
  return solver
}

/**
 * Solve a single-vehicle TSP over the geometry's points and return the optimal
 * visiting order as a LINESTRING (WKB). Points are [lon, lat]; distances are
 * great-circle metres (integer, as OR-Tools wants s64).
 */
function routeWkb(geomWkb) {
  const pts = wkbToPoints(geomWkb)
  const n = pts.length
  // Degenerate inputs: a line through 0/1/2 points is just those points.
  if (n <= 2) return pointsToLineStringWkb(pts)

  // Row-major n×n great-circle distance matrix in metres.
  const matrix = []
  for (let i = 0; i < n; i++)
    for (let k = 0; k < n; k++)
      matrix.push(BigInt(Math.round(haversineMeters(pts[i], pts[k]))))

  const sol = solver.routing.solveVrp({
    numLocations: n,
    distanceMatrix: matrix,
    numVehicles: 1,
    depot: 0,
    vehicleCapacity: BigInt(n), // ample: single vehicle visits every stop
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

  // routes[0] is the depot-rooted node order, e.g. [0, 3, 1, 2, 0]. Map nodes
  // back to coordinates in tour order; keep the closing return-to-depot so the
  // LINESTRING is a full loop. Fall back to input order if the solve failed.
  const order = sol?.routes?.[0] && sol.routes[0].length > 0
    ? Array.from(sol.routes[0])
    : pts.map((_, i) => i)
  return pointsToLineStringWkb(order.map((i) => pts[i]))
}

/**
 * Load OR-Tools and contribute the ROUTE function to the GEOMETRY type. Must be
 * called before `registerPostgis` (which registers the combined function set).
 * `api` is accepted for symmetry but unused here — PostGIS owns the type
 * registration.
 */
export async function registerRoute({ onProgress } = {}) {
  await loadOrtools(onProgress)
  registerGeometryFns({
    ROUTE: { ret: 'blob', call: (a) => routeWkb(a[0]) },
  })
  onProgress?.('ROUTE function registered')
}
