// PostGIS-backed extension type for the datafission browser-host.
//
// This wires the standalone PostGIS spatial component (postgis-wasm's
// `postgis-composed.wasm`, jco-transpiled into ./postgis-transpiled/) into
// datafission's SQL engine as a `GEOMETRY` extension type. Geometry column
// VALUES travel as WKB bytes (`ScalarValue::Extension`); each SQL spatial
// function call is marshalled WKB-in / scalar-or-WKB-out into the PostGIS
// component, which the engine reaches through the `df:runtime/shim`
// extension callbacks (see runtime-shim.js `registerJsPlugin`).
//
// Reusable: any datafission browser host (not just this demo) can call
// `registerPostgis(api)` to gain PostGIS spatial SQL in the browser.
//
// Two tiers of function, split by what they return:
//   - scalar/bool returns (ST_Distance, ST_Area, ST_DWithin, ST_Intersects,
//     ST_Contains)  -> the existing `extension-function-i64[-multi]` path.
//   - geometry/text returns (ST_Buffer, ST_UnaryUnion, ST_AsGeoJSON,
//     ST_AsText) -> the `extension-function-blob` path (added to the shim).
// Both dispatch through the same `invoke` here, keyed by SQL function name.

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
import { registerJsPlugin } from './runtime-shim.js'

// postgis-composed imports the standard Preview-2 surface at @0.2.6; jcoCompat
// bridges the version skew against the 0.2.0 names the polyfill registers.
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

// Where the transpiled component is served from. Overridable so the cesium
// demo (which stages assets under its own /public) can point elsewhere.
let ASSET_BASE = './postgis-transpiled'
export function setPostgisAssetBase(base) { ASSET_BASE = base.replace(/\/$/, '') }

let root = null // the instantiated postgis-world exports

/** Instantiate the PostGIS component once under the wasi-polyfill host.
 *  TODO(refactor): port to wasmos vela + wit-js-bindgen; wasi-polyfill is deprecated. */
export async function loadPostgis(onProgress) {
  if (root) return root
  onProgress?.('Registering WASI plugins…')
  await registerCorePlugins()
  for (const plugin of socketPlugins) registerPlugin(plugin)

  resetGlobalFilesystem()
  const fs = new MemoryFileSystem()
  if (fs.getNode('/tmp').tag === 'err') fs.createDirectory('/tmp')
  setGlobalFilesystem(fs)

  onProgress?.('Loading PostGIS component (~99 MB)…')
  const resp = await fetch(`${ASSET_BASE}/postgis.js`)
  const text = await resp.text()
  const url = URL.createObjectURL(new Blob([text], { type: 'application/javascript' }))
  const mod = await import(/* @vite-ignore */ url)
  URL.revokeObjectURL(url)

  // TMPDIR=/ keeps GDAL/flatgeobuf's tempfile path off the WASI temp_dir()
  // panic (mirrors the native host's component.rs).
  const policy = createPolicy({
    defaultAllow: true,
    env: { TMPDIR: '/' },
    args: ['postgis'],
    overrides: [
      { interface: 'wasi:filesystem/preopens@0.2.0', implementation: 'memory', options: { preopens: [{ path: '/' }] } },
      { interface: 'wasi:filesystem/types@0.2.0', implementation: 'memory' },
    ],
  })
  const polyfill = new Polyfill({ policy })
  const { imports } = await polyfill.forInterfaces(WASI_INTERFACES, { jcoCompat: true })
  const getCoreModule = (name) => WebAssembly.compileStreaming(fetch(`${ASSET_BASE}/${name}`))
  root = await mod.instantiate(getCoreModule, imports)
  onProgress?.('PostGIS ready')
  return root
}

// --- Geometry facade: WKB <-> spatial op, with resource lifetime managed ---

const dispose = (g) => { try { g?.[Symbol.dispose]?.() } catch { /* ignore */ } }

/** Parse a geometry from a WKB byte payload (the GEOMETRY column value). */
function geomFromWkb(wkb) {
  // st-geom-from-wkb accepts ISO WKB; the value bytes are produced by stAsBinary.
  return root.postgisConstructors.stGeomFromWkb(wkb)
}
function toWkb(g) { return root.postgisOutput.stAsBinary(g) }

const f64 = (bytes) => new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getFloat64(0, true)
const wkbOf = (bytes) => geomFromWkb(bytes)

// Each entry: (args: Uint8Array[]) -> result. Result kind per `RETURNS`.
// Geometry args arrive as WKB byte payloads; scalar args as little-endian f64.
//
// NOTE: FLOAT64-returning functions (ST_Distance/ST_Area) are intentionally
// absent. The i64 extension-function path carries an integer, not f64 bits —
// datafission renders the bit pattern as Int64, so a float can't round-trip
// there. True float results need the blob path to carry an 8-byte f64 and the
// engine to route fixed-width extension returns through it (a follow-on to the
// Stage-2 blob dispatch). Predicates (bool) and geometry/text producers cover
// the coverage-map demo without it.
const FUNCS = {
  // ---- bool returns (i64 path) ----
  ST_DWITHIN:  { ret: 'bool', call: (a) => withGeoms([a[0], a[1]], (g1, g2) => root.postgisPredicates.stDwithin(g1, g2, f64(a[2]))) },
  ST_INTERSECTS: { ret: 'bool', call: (a) => withGeoms([a[0], a[1]], (g1, g2) => root.postgisPredicates.stIntersects(g1, g2)) },
  ST_CONTAINS: { ret: 'bool', call: (a) => withGeoms([a[0], a[1]], (g1, g2) => root.postgisPredicates.stContains(g1, g2)) },
  // ---- geometry / text returns (blob path) ----
  ST_BUFFER:     { ret: 'blob', call: (a) => withGeoms([a[0]], (g) => toWkbDispose(root.postgisProcessing.stBuffer(g, f64(a[1])))) },
  ST_UNARYUNION: { ret: 'blob', call: (a) => withGeoms([a[0]], (g) => toWkbDispose(root.postgisProcessing.stUnaryUnion(g))) },
  ST_CONVEXHULL: { ret: 'blob', call: (a) => withGeoms([a[0]], (g) => toWkbDispose(root.postgisProcessing.stConvexHull(g))) },
  ST_CENTROID:   { ret: 'blob', call: (a) => withGeoms([a[0]], (g) => toWkbDispose(root.postgisProcessing.stCentroid(g))) },
  ST_MAKELINE:   { ret: 'blob', call: (a) => withGeoms([a[0], a[1]], (g1, g2) => toWkbDispose(root.postgisConstructors.stMakeLineTwo(g1, g2))) },
  ST_ASGEOJSON:  { ret: 'text', call: (a) => withGeoms([a[0]], (g) => root.postgisOutput.stAsGeojson(g)) },
  ST_ASTEXT:     { ret: 'text', call: (a) => withGeoms([a[0]], (g) => root.postgisOutput.stAsText(g)) },
}

// Extension point: GEOMETRY functions whose compute lives in *another*
// component (OR-Tools `route`, scipy `kmeans`) register here, so the engine
// sees one GEOMETRY type with one combined function set. Each entry mirrors a
// FUNCS entry: { ret: 'blob'|'text'|'bool', call: (args: Uint8Array[]) => ... }.
// Populate these BEFORE `registerPostgis` runs — it registers the union of
// FUNCS + EXTRA with the planner.
const EXTRA = {}
/** Register additional GEOMETRY functions (name -> { ret, call }). */
export function registerGeometryFns(funcs) {
  for (const [name, def] of Object.entries(funcs)) EXTRA[name.toUpperCase()] = def
}
/** Look up a function by SQL name across PostGIS built-ins and extras. */
function lookupFn(name) {
  const u = name?.toUpperCase()
  return FUNCS[u] ?? EXTRA[u]
}
/** All registered GEOMETRY function names (PostGIS + extras). */
function allFunctionNames() {
  return [...Object.keys(FUNCS), ...Object.keys(EXTRA)]
}

// Parse each WKB arg, run fn, dispose all parsed geoms.
function withGeoms(wkbArgs, fn) {
  const geoms = wkbArgs.map(wkbOf)
  try { return fn(...geoms) } finally { geoms.forEach(dispose) }
}
// Serialize a freshly-produced geometry to WKB then dispose it.
function toWkbDispose(g) { try { return toWkb(g) } finally { dispose(g) } }

const enc = new TextEncoder()
const dec = new TextDecoder()

/** Build the JS-backed plugin handlers for the runtime-shim registry. */
export function makePostgisPlugin() {
  return {
    // ORDER BY / GROUP BY on geometry: lexicographic on WKB bytes (stable).
    hash: (wkb) => { let h = 1469598103934665603n; for (const b of wkb) { h ^= BigInt(b); h = (h * 1099511628211n) & 0xffffffffffffffffn } return BigInt.asIntN(64, h) },
    compare: (a, b) => { const n = Math.min(a.length, b.length); for (let i = 0; i < n; i++) { if (a[i] !== b[i]) return a[i] - b[i] } return a.length - b.length },
    // Render a geometry value: WKT (the default SELECT rendering).
    display: (wkb) => withGeoms([wkb], (g) => root.postgisOutput.stAsText(g)),
    // CAST('POINT(..)' AS GEOMETRY): WKT string -> WKB value bytes.
    parse: (str) => withGeomsParse(str),
    returnType: (name) => {
      const r = lookupFn(name)?.ret
      return r === 'blob' ? 'GEOMETRY' : r === 'text' ? 'TEXT' : r === 'bool' ? 'INT64' : 'FLOAT64'
    },
    // i64-path dispatch: returns BigInt (f64 reinterpreted, or 0/1 for bool).
    invokeI64: (name, args) => {
      const f = lookupFn(name)
      if (!f) throw new Error(`unknown geometry fn ${name}`)
      const v = f.call(args)
      if (f.ret === 'bool') return v ? 1n : 0n
      const buf = new ArrayBuffer(8); new DataView(buf).setFloat64(0, v, true)
      return new DataView(buf).getBigInt64(0, true)
    },
    // blob-path dispatch: returns Uint8Array (WKB geometry, or UTF-8 text).
    invokeBlob: (name, args) => {
      const f = lookupFn(name)
      if (!f) throw new Error(`unknown geometry fn ${name}`)
      const v = f.call(args)
      return f.ret === 'text' ? enc.encode(v) : v // v already Uint8Array for blob
    },
  }
}
function withGeomsParse(str) {
  const g = root.postgisConstructors.stGeomFromText(str)
  try { return toWkb(g) } finally { dispose(g) }
}

/**
 * Load PostGIS and register the GEOMETRY extension type with a datafission
 * browser-host `api`. Returns the assigned type_id.
 */
export async function registerPostgis(api, { typeId = 0x47454F4D /* 'GEOM' */, onProgress } = {}) {
  await loadPostgis(onProgress)
  const handlers = makePostgisPlugin()
  registerJsPlugin(typeId, handlers, {
    api,
    name: 'GEOMETRY',
    storageSize: -1, // variable-length (WKB)
    version: '0.1.0',
    castFrom: ['TEXT'],
    castTo: ['TEXT', 'BINARY'],
    functionNames: allFunctionNames(), // PostGIS built-ins + any registered extras
  })
  onProgress?.('GEOMETRY type registered')
  return typeId
}
