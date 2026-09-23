// PostGIS-backed extension type — wasmos-side sibling of postgis-plugin.js.
//
// Slice 2 of the wasi-polyfill → wasmos port. Same public surface as
// postgis-plugin.js:
//   setPostgisAssetBase, loadPostgis, registerGeometryFns,
//   makePostgisPlugin, registerPostgis
// Under the hood: no jco, no wasi-polyfill. The PostGIS component is
// loaded through `@tegmentum/wasmos-browser`'s bootComponentGuest,
// which in turn drives `wasmcm_runtime_guest.wasm` — the wasmos target
// runtime.
//
// # Prerequisites
//
// **Runtime-guest URL wired at consumer boot.** Vite / bundler stamps
// the URL for `@tegmentum/wasmos-browser/runtime-guest.wasm`; consumer
// passes it through `loadPostgis(onProgress, { runtimeGuestUrl })`.
//
// **Postgis component:** `~/git/postgis-wasm/postgis-composed.wasm` is
// already a wasi-p2 component (wasm-cm-compatible, magic `\0asm 0x0d`).
// No rebuild required — the wasmos runtime-guest loads any wasi-p2
// component. The `postgis-wasm` repo does not need to change for this
// port; only the runtime-side loader does.
//
// # Design invariant
//
// The `root` object here has the exact same method shape jco emitted
// for postgis-plugin.js (root.postgisConstructors.stGeomFromWkb(wkb),
// root.postgisPredicates.stDwithin(...), etc.). This keeps the FUNCS
// map + makePostgisPlugin() bit-identical to the legacy file — the
// only diff is how root gets built.
//
// The hand-written facade below collapses to a single import once
// `wit-js-bindgen`'s typed-client emitter (`src/emit/typed_client.rs`,
// "D-003") is run against postgis's .wit files to produce a
// `postgis.client.mjs`. See TODO(typed-client) below.
//
// The extras registry state (EXTRA + registerGeometryFns) IS shared with
// the legacy postgis-plugin.js during the parallel-path phase (Slices 2–5),
// so route-plugin and kmeans-direct-plugin can register against whichever
// runtime is booted. The last plugin to register wins if both boot paths
// run in the same process — but that's fine because the parallel path is
// dev-only; production picks one.

import { bootWasmosComponent, registerJsPlugin } from './runtime-shim-wasmos.js'

// Component-model artifact. Default assumes it's staged as
// `./postgis-composed.wasm` beside the demo's other assets; consumers
// that stage it elsewhere (cesium demo, postgis-wasm repo) override
// via setPostgisAssetBase.
let ASSET_BASE = '.'
let COMPONENT_FILE = 'postgis-composed.wasm'
export function setPostgisAssetBase(base) { ASSET_BASE = base.replace(/\/$/, '') }
export function setPostgisComponentFile(name) { COMPONENT_FILE = name }

let root = null // the postgis facade — see loadPostgis for construction

/**
 * Boot the wasmos runtime-guest and load the PostGIS wasm-cm component.
 * Idempotent — repeat calls return the cached facade.
 *
 * @param {(msg: string) => void} [onProgress] progress callback.
 * @param {{ runtimeGuestUrl?: string, runtimeGuestBytes?: Uint8Array,
 *           componentBytes?: Uint8Array }} [opts]
 *   `runtimeGuestUrl` / `runtimeGuestBytes`: mutually exclusive, one is
 *   required. See runtime-shim-wasmos.js `bootWasmosRuntime`.
 *   `componentBytes`: optional pre-fetched postgis component bytes.
 *   Falls through to `fetch(${ASSET_BASE}/postgis-cm.wasm)` otherwise.
 */
export async function loadPostgis(onProgress, opts = {}) {
  if (root) return root
  onProgress?.('Booting wasmos runtime-guest + PostGIS component…')
  const boot = await bootWasmosComponent({
    componentBytes: opts.componentBytes,
    componentUrl: opts.componentBytes ? undefined : `${ASSET_BASE}/${COMPONENT_FILE}`,
    runtimeGuestUrl: opts.runtimeGuestUrl,
    runtimeGuestBytes: opts.runtimeGuestBytes,
    runtimeGuest: opts.runtimeGuest,
    imports: opts.imports ?? [],
  })
  const { driver, instanceHandle } = boot

  // Facade: method-name-preserving proxy so the FUNCS map + makePostgisPlugin
  // below stay byte-identical to postgis-plugin.js. Each method delegates
  // to `driver.callExport(instanceHandle, exportName, args)`.
  //
  // The `exportName` string is the fully-qualified WIT export the postgis
  // component publishes. Format: `<pkg:namespace/interface>#<fn>` for a
  // named-interface export, or bare `<fn>` for a world-level function.
  //
  // Interface names verified against the real component export table:
  //   $ wasm-tools component wit ~/git/postgis-wasm/postgis-composed.wasm
  //   world root {
  //     export postgis:wasm/postgis-constructors@0.1.0;
  //     export postgis:wasm/postgis-predicates@0.1.0;
  //     export postgis:wasm/postgis-processing@0.1.0;
  //     export postgis:wasm/postgis-output@0.1.0;
  //     ...
  //   }
  //
  // TODO(typed-client): replace this hand-written facade with the
  // wit-js-bindgen typed-client emitter output. As of 2026-09-23 the
  // emitter generates cleanly for the postgis-world:
  //   wit-js-bindgen ~/git/postgis-wasm/wit -w postgis-world \
  //     --typed-client -o <out>
  // yields postgis-world.client.mjs (~17k LOC of typed bindings).
  // Swapping the facade is verification work — it needs the browser
  // demo to confirm behavioural equivalence against this hand-shaped
  // proxy. Until that lands the hand-written facade stays as the
  // parallel-path scaffold.
  root = {
    postgisConstructors: {
      stGeomFromWkb: (wkb) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-constructors@0.1.0#st-geom-from-wkb', [wkb]),
      stGeomFromText: (str) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-constructors@0.1.0#st-geom-from-text', [str]),
      stMakeLineTwo: (g1, g2) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-constructors@0.1.0#st-make-line-two', [g1, g2]),
    },
    postgisPredicates: {
      stDwithin: (g1, g2, d) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-predicates@0.1.0#st-dwithin', [g1, g2, d]),
      stIntersects: (g1, g2) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-predicates@0.1.0#st-intersects', [g1, g2]),
      stContains: (g1, g2) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-predicates@0.1.0#st-contains', [g1, g2]),
    },
    postgisProcessing: {
      stBuffer: (g, d) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-processing@0.1.0#st-buffer', [g, d]),
      stUnaryUnion: (g) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-processing@0.1.0#st-unary-union', [g]),
      stConvexHull: (g) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-processing@0.1.0#st-convex-hull', [g]),
      stCentroid: (g) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-processing@0.1.0#st-centroid', [g]),
    },
    postgisOutput: {
      stAsBinary: (g) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-output@0.1.0#st-as-binary', [g]),
      stAsText: (g) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-output@0.1.0#st-as-text', [g]),
      stAsGeojson: (g) =>
        driver.callExport(instanceHandle, 'postgis:wasm/postgis-output@0.1.0#st-as-geojson', [g]),
    },
  }
  onProgress?.('PostGIS ready')
  return root
}

// --- Geometry facade: WKB <-> spatial op, with resource lifetime managed ---
//
// The block below is byte-identical to postgis-plugin.js by design — it
// operates on `root`'s method shape, which the facade above preserves.
// Any divergence here means the wasmos port has drifted from jco parity;
// keep the two files in lockstep until Slice 6 deletes the legacy.

const dispose = (g) => { try { g?.[Symbol.dispose]?.() } catch { /* ignore */ } }

function geomFromWkb(wkb) {
  return root.postgisConstructors.stGeomFromWkb(wkb)
}
function toWkb(g) { return root.postgisOutput.stAsBinary(g) }

const f64 = (bytes) => new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getFloat64(0, true)
const wkbOf = (bytes) => geomFromWkb(bytes)

const FUNCS = {
  ST_DWITHIN:  { ret: 'bool', call: (a) => withGeoms([a[0], a[1]], (g1, g2) => root.postgisPredicates.stDwithin(g1, g2, f64(a[2]))) },
  ST_INTERSECTS: { ret: 'bool', call: (a) => withGeoms([a[0], a[1]], (g1, g2) => root.postgisPredicates.stIntersects(g1, g2)) },
  ST_CONTAINS: { ret: 'bool', call: (a) => withGeoms([a[0], a[1]], (g1, g2) => root.postgisPredicates.stContains(g1, g2)) },
  ST_BUFFER:     { ret: 'blob', call: (a) => withGeoms([a[0]], (g) => toWkbDispose(root.postgisProcessing.stBuffer(g, f64(a[1])))) },
  ST_UNARYUNION: { ret: 'blob', call: (a) => withGeoms([a[0]], (g) => toWkbDispose(root.postgisProcessing.stUnaryUnion(g))) },
  ST_CONVEXHULL: { ret: 'blob', call: (a) => withGeoms([a[0]], (g) => toWkbDispose(root.postgisProcessing.stConvexHull(g))) },
  ST_CENTROID:   { ret: 'blob', call: (a) => withGeoms([a[0]], (g) => toWkbDispose(root.postgisProcessing.stCentroid(g))) },
  ST_MAKELINE:   { ret: 'blob', call: (a) => withGeoms([a[0], a[1]], (g1, g2) => toWkbDispose(root.postgisConstructors.stMakeLineTwo(g1, g2))) },
  ST_ASGEOJSON:  { ret: 'text', call: (a) => withGeoms([a[0]], (g) => root.postgisOutput.stAsGeojson(g)) },
  ST_ASTEXT:     { ret: 'text', call: (a) => withGeoms([a[0]], (g) => root.postgisOutput.stAsText(g)) },
}

const EXTRA = {}
export function registerGeometryFns(funcs) {
  for (const [name, def] of Object.entries(funcs)) EXTRA[name.toUpperCase()] = def
}
function lookupFn(name) {
  const u = name?.toUpperCase()
  return FUNCS[u] ?? EXTRA[u]
}
function allFunctionNames() {
  return [...Object.keys(FUNCS), ...Object.keys(EXTRA)]
}

function withGeoms(wkbArgs, fn) {
  const geoms = wkbArgs.map(wkbOf)
  try { return fn(...geoms) } finally { geoms.forEach(dispose) }
}
function toWkbDispose(g) { try { return toWkb(g) } finally { dispose(g) } }

const enc = new TextEncoder()

export function makePostgisPlugin() {
  return {
    hash: (wkb) => { let h = 1469598103934665603n; for (const b of wkb) { h ^= BigInt(b); h = (h * 1099511628211n) & 0xffffffffffffffffn } return BigInt.asIntN(64, h) },
    compare: (a, b) => { const n = Math.min(a.length, b.length); for (let i = 0; i < n; i++) { if (a[i] !== b[i]) return a[i] - b[i] } return a.length - b.length },
    display: (wkb) => withGeoms([wkb], (g) => root.postgisOutput.stAsText(g)),
    parse: (str) => withGeomsParse(str),
    returnType: (name) => {
      const r = lookupFn(name)?.ret
      return r === 'blob' ? 'GEOMETRY' : r === 'text' ? 'TEXT' : r === 'bool' ? 'INT64' : 'FLOAT64'
    },
    invokeI64: (name, args) => {
      const f = lookupFn(name)
      if (!f) throw new Error(`unknown geometry fn ${name}`)
      const v = f.call(args)
      if (f.ret === 'bool') return v ? 1n : 0n
      const buf = new ArrayBuffer(8); new DataView(buf).setFloat64(0, v, true)
      return new DataView(buf).getBigInt64(0, true)
    },
    invokeBlob: (name, args) => {
      const f = lookupFn(name)
      if (!f) throw new Error(`unknown geometry fn ${name}`)
      const v = f.call(args)
      return f.ret === 'text' ? enc.encode(v) : v
    },
  }
}
function withGeomsParse(str) {
  const g = root.postgisConstructors.stGeomFromText(str)
  try { return toWkb(g) } finally { dispose(g) }
}

/**
 * Load PostGIS via wasmos and register the GEOMETRY extension type with
 * a datafission browser-host `api`. Returns the assigned type_id.
 *
 * Public surface identical to postgis-plugin.js `registerPostgis`; only
 * the `opts` bag grows two wasmos-specific fields (`runtimeGuestUrl` /
 * `runtimeGuestBytes`) that plumb through to loadPostgis.
 */
export async function registerPostgis(api, {
  typeId = 0x47454F4D /* 'GEOM' */,
  onProgress,
  runtimeGuestUrl,
  runtimeGuestBytes,
  runtimeGuest,
  componentBytes,
  imports,
} = {}) {
  await loadPostgis(onProgress, {
    runtimeGuestUrl,
    runtimeGuestBytes,
    runtimeGuest,
    componentBytes,
    imports,
  })
  const handlers = makePostgisPlugin()
  // TODO(Slice 5): swap for the wasmos-side registerJsPlugin once
  // runtime-shim-wasmos.js ports the runtime-shim non-plugin exports.
  registerJsPlugin(typeId, handlers, {
    api,
    name: 'GEOMETRY',
    storageSize: -1,
    version: '0.1.0',
    castFrom: ['TEXT'],
    castTo: ['TEXT', 'BINARY'],
    functionNames: allFunctionNames(),
  })
  onProgress?.('GEOMETRY type registered')
  return typeId
}
