// scipy/Python `kmeans` for the GEOMETRY type — DIRECT SYNCHRONOUS variant.
//
// This replaces the sync-over-async bridge (kmeans-plugin.js + kmeans-worker.js
// + SharedArrayBuffer + Atomics) with a plain synchronous call. It loads a
// CPython REACTOR component (python-wasm spike/poc-kmeans) that exports a
// synchronous `kmeans(points, k) -> centroids` over a RESIDENT interpreter
// (initialized once). Because the export is synchronous — like PostGIS or
// OR-Tools — the kernel's synchronous `invokeBlob` calls it directly: no worker,
// no Atomics.wait, no cross-origin isolation requirement, and no per-call
// re-instantiation (so the old jco re-instantiation flake can't occur).
//
// The interpreter is a reactor, not a one-shot `wasi:cli/run` command: it is
// instantiated ONCE at registration and `instance.kmeans(...)` is called per
// query. This is the "pylon as a synchronous in-engine call" model.

import {
  registerCorePlugins,
  Polyfill,
  createPolicy,
} from './node_modules/@tegmentum/wasi-polyfill/dist/index.js'
import {
  EmptyInputStream,
  createCustomStdio,
  setGlobalStdioProvider,
  resetGlobalStdioState,
} from './node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/cli/index.js'
import {
  MemoryFileSystem,
  setGlobalFilesystem,
  resetGlobalFilesystem,
} from './node_modules/@tegmentum/wasi-polyfill/dist/wasip2/plugins/filesystem/index.js'
import { registerGeometryFns } from './postgis-plugin.js'
import { wkbToPoints, pointsToMultiPointWkb } from './geometry-wkb.js'

// The reactor imports a synchronous Preview-2 surface (no sockets — pure
// compute). jcoCompat bridges the @0.2.0 names the polyfill registers to the
// @0.2.6 the component imports.
const WASI_INTERFACES = [
  'wasi:cli/environment@0.2.0', 'wasi:cli/stdin@0.2.0', 'wasi:cli/stdout@0.2.0',
  'wasi:cli/stderr@0.2.0', 'wasi:cli/exit@0.2.0',
  'wasi:cli/terminal-input@0.2.0', 'wasi:cli/terminal-output@0.2.0',
  'wasi:cli/terminal-stdin@0.2.0', 'wasi:cli/terminal-stdout@0.2.0',
  'wasi:cli/terminal-stderr@0.2.0',
  'wasi:io/streams@0.2.0', 'wasi:io/poll@0.2.0', 'wasi:io/error@0.2.0',
  'wasi:clocks/monotonic-clock@0.2.0', 'wasi:clocks/wall-clock@0.2.0',
  'wasi:random/random@0.2.0',
  'wasi:filesystem/types@0.2.0', 'wasi:filesystem/preopens@0.2.0',
]

// CPython needs these pure-Python codec modules on its search path (/lib) to
// finish stdio bring-up. The reactor sets module_search_paths=["/lib"], so they
// must live at /lib/encodings/. (Minimal set, empirically bisected.)
const ENCODINGS_FILES = ['__init__.py', 'aliases.py', 'ascii.py', 'utf_8.py']

let ASSET_BASE = './kmeans-transpiled'
export function setKmeansAssetBase(base) { ASSET_BASE = base.replace(/\/$/, '') }

let root = null // the instantiated reactor exports ({ kmeans })

// Discard CPython's stdio (e.g. the one-time init marker) cleanly.
class NullSink {
  isTTY = false
  write() { return Promise.resolve() }
  flush() { return Promise.resolve() }
}

async function buildEncodingsFs() {
  const fs = new MemoryFileSystem()
  for (const dir of ['/lib', '/lib/encodings']) {
    if (fs.getNode(dir).tag === 'err') fs.createDirectory(dir)
  }
  for (const name of ENCODINGS_FILES) {
    const resp = await fetch(`${ASSET_BASE}/lib/encodings/${name}`)
    if (!resp.ok) throw new Error(`kmeans: missing ${ASSET_BASE}/lib/encodings/${name} (${resp.status})`)
    const bytes = new Uint8Array(await resp.arrayBuffer())
    const created = fs.createFile(`/lib/encodings/${name}`, { create: true, truncate: true })
    if (created.tag === 'ok') created.val.content = bytes
  }
  return fs
}

/** Instantiate the resident CPython kmeans reactor once. */
export async function loadKmeans(onProgress) {
  if (root) return root
  onProgress?.('Registering WASI plugins…')
  await registerCorePlugins()

  resetGlobalStdioState()
  setGlobalStdioProvider(createCustomStdio(new EmptyInputStream(), new NullSink(), new NullSink()))
  resetGlobalFilesystem()
  setGlobalFilesystem(await buildEncodingsFs())

  onProgress?.('Loading CPython kmeans reactor (~21 MB)…')
  const resp = await fetch(`${ASSET_BASE}/kmeans.js`)
  const text = await resp.text()
  const url = URL.createObjectURL(new Blob([text], { type: 'application/javascript' }))
  const mod = await import(/* @vite-ignore */ url)
  URL.revokeObjectURL(url)

  const policy = createPolicy({
    defaultAllow: true,
    env: { PYTHONHOME: '/', PYTHONPATH: '/lib' },
    args: ['kmeans'],
    overrides: [
      { interface: 'wasi:filesystem/preopens@0.2.0', implementation: 'memory', options: { preopens: [{ path: '/' }] } },
      { interface: 'wasi:filesystem/types@0.2.0', implementation: 'memory' },
    ],
  })
  const polyfill = new Polyfill({ policy })
  const { imports } = await polyfill.forInterfaces(WASI_INTERFACES, { jcoCompat: true })
  const getCoreModule = (name) => WebAssembly.compileStreaming(fetch(`${ASSET_BASE}/${name}`))
  root = await mod.instantiate(getCoreModule, imports)
  onProgress?.('CPython kmeans ready')
  return root
}

/**
 * Synchronous kmeans: parse the MULTIPOINT, call the resident interpreter
 * directly, emit the centroids as a MULTIPOINT. No bridge — this is an ordinary
 * synchronous call, the whole point of the reactor export.
 */
function kmeansWkb(geomWkb, kBytes) {
  const pts = wkbToPoints(geomWkb)
  const k = Math.max(1, readCount(kBytes))
  if (pts.length <= k) return pointsToMultiPointWkb(pts)
  const centroids = root.kmeans(pts, k) // pts/centroids are [[x,y],…]; SYNCHRONOUS
  return pointsToMultiPointWkb(centroids)
}

// k may arrive as an 8-byte int64 (SQL integer literal) or f64 (float literal);
// decode both and pick the sane value (see kmeans-plugin.js for the rationale).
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
 * Load the resident kmeans reactor and contribute the KMEANS function to the
 * GEOMETRY type. Must be called before `registerPostgis` (which registers the
 * combined function set).
 */
export async function registerKmeansDirect({ onProgress } = {}) {
  await loadKmeans(onProgress)
  registerGeometryFns({
    KMEANS: { ret: 'blob', call: (a) => kmeansWkb(a[0], a[1]) },
  })
  onProgress?.('KMEANS function registered (direct sync)')
}
