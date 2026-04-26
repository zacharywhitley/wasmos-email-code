/**
 * WasmMachine web demo — loads demo manifest, fetches snapshot
 * segments, and instantiates the v86 WASM component via loader.js.
 */
import { createBackend } from './terminal-backend.js'

const statusEl = document.getElementById('status')
const logEl = document.getElementById('log')
const entrySelect = document.getElementById('entry-select')
const btnStart = document.getElementById('btn-start')
const btnStop = document.getElementById('btn-stop')

let terminal = null
let currentInstance = null

function log(msg) {
  console.log('[demo]', msg)
}

function setStatus(msg) { statusEl.textContent = msg }

// ---- Terminal ----

async function setupTerminal() {
  const backendName = new URLSearchParams(window.location.search).get('terminal') || 'auto'
  terminal = createBackend(backendName)
  await terminal.mount(document.getElementById('terminal-container'))
  terminal.writeln('\x1b[1;36mWasmMachine\x1b[0m v0.1.0\r\n')
  log(`Terminal initialized (${terminal.name})`)
}

// ---- Manifest ----

let demoManifest = null
let demoBaseUrl = ''

async function loadManifest(url) {
  log(`Loading manifest from ${url}`)
  const resp = await fetch(url)
  if (!resp.ok) throw new Error(`Manifest: ${resp.status}`)
  demoManifest = await resp.json()
  demoBaseUrl = url.replace(/\/[^/]*$/, '')
  log(`Manifest: "${demoManifest.name}" (${demoManifest.entries.length} entries)`)
  entrySelect.innerHTML = ''
  for (const entry of demoManifest.entries) {
    const opt = document.createElement('option')
    opt.value = entry.id
    opt.textContent = entry.label
    if (entry.default) opt.selected = true
    entrySelect.appendChild(opt)
  }
  btnStart.disabled = false
  setStatus('Ready')
}

// ---- Snapshot fetch ----

// Unpack a snapshot bundle (single .bin file) into an in-memory file map.
// Supports v1 (uncompressed) and v2 (gzip-compressed) formats.
//
// v1: [path_len:u32, path:utf8, data_len:u32, data:bytes]*, path_len=0 terminator
// v2: magic "WMSN" + version:u32, then [path_len:u32, path:utf8, raw_len:u32,
//     compressed_len:u32, data:bytes]*, path_len=0 terminator
//     compressed_len=0 means stored uncompressed.
async function unpackBundle(buffer, prefix) {
  const view = new DataView(buffer)
  const dec = new TextDecoder()

  // Detect format version
  const magic = dec.decode(new Uint8Array(buffer, 0, 4))
  if (magic === 'WMSN') {
    return await unpackV2(buffer, prefix, view, dec)
  }
  return unpackV1(buffer, prefix, view, dec)
}

function unpackV1(buffer, prefix, view, dec) {
  const files = {}
  let offset = 0
  while (offset < buffer.byteLength) {
    const pathLen = view.getUint32(offset, true); offset += 4
    if (pathLen === 0) break
    const path = dec.decode(new Uint8Array(buffer, offset, pathLen)); offset += pathLen
    const dataLen = view.getUint32(offset, true); offset += 4
    const data = new Uint8Array(buffer, offset, dataLen); offset += dataLen
    files[`${prefix}/${path}`] = data
  }
  return files
}

async function unpackV2(buffer, prefix, view, dec) {
  const files = {}
  const decompressJobs = []
  let offset = 8  // skip magic (4) + version (4)

  // First pass: parse entries, queue decompression
  while (offset < buffer.byteLength) {
    const pathLen = view.getUint32(offset, true); offset += 4
    if (pathLen === 0) break
    const path = dec.decode(new Uint8Array(buffer, offset, pathLen)); offset += pathLen
    const rawLen = view.getUint32(offset, true); offset += 4
    const compressedLen = view.getUint32(offset, true); offset += 4
    const fullPath = `${prefix}/${path}`

    if (compressedLen > 0) {
      // Copy compressed bytes (can't use view after async)
      const compressed = new Uint8Array(buffer.slice(offset, offset + compressedLen))
      offset += compressedLen
      decompressJobs.push({ fullPath, compressed, rawLen })
    } else {
      files[fullPath] = new Uint8Array(buffer, offset, rawLen)
      offset += rawLen
    }
  }

  // Decompress all gzipped entries in parallel
  if (decompressJobs.length > 0) {
    const results = await Promise.all(decompressJobs.map(async ({ fullPath, compressed, rawLen }) => {
      const decompressed = await decompressGzip(compressed)
      return { fullPath, data: decompressed }
    }))
    for (const { fullPath, data } of results) {
      files[fullPath] = data
    }
  }

  return files
}

// Decompress gzip using DecompressionStream (modern browsers).
async function decompressGzip(compressed) {
  const ds = new DecompressionStream('gzip')
  const writer = ds.writable.getWriter()
  writer.write(compressed)
  writer.close()
  const reader = ds.readable.getReader()
  const chunks = []
  while (true) {
    const { done, value } = await reader.read()
    if (done) break
    chunks.push(value)
  }
  const total = chunks.reduce((s, c) => s + c.length, 0)
  const result = new Uint8Array(total)
  let off = 0
  for (const chunk of chunks) {
    result.set(chunk, off)
    off += chunk.length
  }
  return result
}

async function fetchSnapshotFiles(snapshotPath) {
  // Try single-bundle fetch first (fast path — one HTTP request).
  const bundleUrl = `${demoBaseUrl}/snapshot.bin`
  const bundleResp = await fetch(bundleUrl)
  if (!bundleResp.ok) throw new Error(`Snapshot bundle: ${bundleResp.status}`)

  setStatus('Loading snapshot...')
  const buffer = await bundleResp.arrayBuffer()

  // Read manifest.json from the bundle to get machine/snapshot IDs.
  const dec = new TextDecoder()
  // Quick parse: unpack with a temporary prefix, find manifest.json
  const tmpFiles = await unpackBundle(buffer, '')
  const manifestBytes = tmpFiles['/manifest.json']
  if (!manifestBytes) throw new Error('No manifest.json in snapshot bundle')
  const snapManifest = JSON.parse(dec.decode(manifestBytes))

  const prefix = `/snapshots/${snapManifest.machine_id}/${snapManifest.snapshot_id}`
  const files = await unpackBundle(buffer, prefix)

  log(`Loaded snapshot bundle: ${Object.keys(files).length} files, ${(buffer.byteLength / 1048576).toFixed(1)} MiB`)
  return { files, machineId: snapManifest.machine_id, snapshotId: snapManifest.snapshot_id, snapManifest }
}

// ---- Base artifact fetch (for cold boot) ----

async function fetchBaseArtifacts() {
  const files = {}
  if (demoManifest.base_artifacts) {
    for (const art of demoManifest.base_artifacts) {
      const resp = await fetch(`${demoBaseUrl}/${art.path}`)
      if (!resp.ok) { log(`Artifact ${art.id} not available (${resp.status})`); continue }
      // Use guest_path if available (the path the component expects),
      // otherwise fall back to the fetch path.
      const guestPath = art.guest_path || `/${art.path}`
      files[guestPath] = new Uint8Array(await resp.arrayBuffer())
      log(`Loaded artifact: ${art.id} → ${guestPath}`)
    }
  }
  return files
}

// ---- Machine start ----

async function startMachine(entryId) {
  const entry = demoManifest.entries.find(e => e.id === entryId)
  if (!entry) { log(`Entry ${entryId} not found`); return }
  setStatus(`Starting: ${entry.label}...`)
  btnStart.disabled = true
  btnStop.disabled = false
  terminal.clear()
  terminal.writeln(`\x1b[1;33mStarting: ${entry.label}\x1b[0m\r\n`)

  try {
    if (entry.kind === 'snapshot-restore' && entry.snapshot_path) {
      await doSnapshotRestore(entry)
    } else {
      await doColdBoot(entry)
    }
  } catch (err) {
    log(`Error: ${err.message}`)
    console.error(err)
    terminal.writeln(`\r\n\x1b[1;31mError: ${err.message}\x1b[0m`)
    setStatus('Error')
    btnStart.disabled = false
    btnStop.disabled = true
  }
}

async function doSnapshotRestore(entry) {
  const t0 = performance.now()
  const { files, machineId, snapshotId, snapManifest } =
    await fetchSnapshotFiles(entry.snapshot_path)
  log(`${Object.keys(files).length} files fetched in ${(performance.now() - t0).toFixed(0)}ms`)

  terminal.writeln(`Snapshot: ${snapshotId}`)
  terminal.writeln(`Devices:  ${snapManifest.segments.devices.length}`)
  terminal.writeln(`Root:     ${snapManifest.integrity.root.slice(0, 40)}...`)
  terminal.writeln('')

  // Determine V86_MODE from the demo manifest
  let mode = 'test'
  if (demoManifest.name.toLowerCase().includes('seabios')) mode = 'seabios'
  else if (demoManifest.name.toLowerCase().includes('linux')) mode = 'linux'

  // Add disk image to snapshot filesystem if manifest declares one
  const env = {
    V86_MODE: mode,
    V86_RESTORE_SNAPSHOT: `${machineId}/${snapshotId}`,
    V86_SNAPSHOT_DIR: '/snapshots',
    V86_QUIET: '1',
    V86_SKIP_COLD_VERIFY: '1',
  }
  if (demoManifest.base_artifacts) {
    const disk = demoManifest.base_artifacts.find(a => a.id === 'disk')
    if (disk) {
      const diskResp = await fetch(`${demoBaseUrl}/${disk.path}`)
      if (diskResp.ok) {
        files[disk.guest_path] = new Uint8Array(await diskResp.arrayBuffer())
        env.V86_DISK = disk.guest_path
        log(`Loaded disk: ${disk.guest_path}`)
      }
    }
  }

  await instantiateComponent({
    env,
    filesystem: files,
  }, t0)
}

async function doColdBoot(entry) {
  const t0 = performance.now()
  terminal.writeln('Preparing cold boot...')

  // Determine V86_MODE from the demo name/manifest
  let mode = 'test'
  if (demoManifest.name.toLowerCase().includes('seabios')) mode = 'seabios'
  else if (demoManifest.name.toLowerCase().includes('linux')) mode = 'linux'

  // Fetch any base artifacts (firmware, kernel, etc.)
  const files = await fetchBaseArtifacts()
  terminal.writeln(`Mode: ${mode}`)
  terminal.writeln(`Artifacts: ${Object.keys(files).length}`)
  terminal.writeln('')

  // Build env with artifact paths
  const env = { V86_MODE: mode }
  if (demoManifest.base_artifacts) {
    const bzimage = demoManifest.base_artifacts.find(a => a.id === 'bzimage')
    if (bzimage?.guest_path) env.V86_BZIMAGE = bzimage.guest_path
    const disk = demoManifest.base_artifacts.find(a => a.id === 'disk')
    if (disk?.guest_path) env.V86_DISK = disk.guest_path
  }

  await instantiateComponent({
    env,
    filesystem: files,
  }, t0)
}

async function instantiateComponent(opts, t0) {
  terminal.writeln(`Fetch: ${(performance.now() - t0).toFixed(0)}ms`)
  terminal.writeln('Starting worker...')

  // Serialize filesystem entries for transfer to worker
  const fsEntries = {}
  for (const [path, bytes] of Object.entries(opts.filesystem || {})) {
    fsEntries[path] = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes)
  }

  const worker = new Worker('./worker.js', { type: 'module' })
  currentInstance = { worker }

  let machineRunning = false
  let stdinRing = null

  function writeStdin(data) {
    const bytes = typeof data === 'string' ? new TextEncoder().encode(data) : data
    if (stdinRing) {
      const view = new Int32Array(stdinRing)
      const buf = new Uint8Array(stdinRing, 8, 4088)
      for (const b of bytes) {
        const wi = Atomics.load(view, 0)
        const next = (wi + 1) % 4088
        if (next === Atomics.load(view, 1)) continue
        buf[wi] = b
        Atomics.store(view, 0, next)
      }
    } else {
      worker.postMessage({ type: 'stdin', data })
    }
  }

  worker.onmessage = (e) => {
    const msg = e.data
    switch (msg.type) {
      case 'stdout':
        // Pass guest serial output directly — the kernel tty layer
        // already sends \r\n for newlines.  xterm.js handles raw
        // terminal sequences natively.
        terminal.write(msg.text)
        break
      case 'stderr': {
        // stderr carries restore diagnostics — send to log, not terminal.
        // Only log lines that contain meaningful content (skip tiny fragments).
        const text = msg.text.trimEnd()
        if (text.length > 2) {
          for (const line of text.split('\n')) {
            if (line.trim()) log(line)
          }
        }
        // When we see "entering run loop" from a snapshot restore,
        // mark as running. The initialStdin newline already triggers
        // a prompt — no extra newline needed.
        if (!machineRunning && msg.text.includes('entering run loop')) {
          machineRunning = true
          setStatus('Running')
        }
        break
      }
      case 'stdin-ring':
        stdinRing = msg.ring
        log('SharedArrayBuffer stdin ring connected')
        break
      case 'status':
        setStatus(msg.msg)
        log(msg.msg)
        break
      case 'exit':
        setStatus('Machine exited')
        log(`Machine exited (code ${msg.code})`)
        btnStart.disabled = false
        btnStop.disabled = true
        break
      case 'error':
        log(`Worker error: ${msg.message}`)
        terminal.writeln(`\r\n\x1b[31mError: ${msg.message}\x1b[0m`)
        setStatus('Error')
        btnStart.disabled = false
        btnStop.disabled = true
        break
    }
  }

  // Connect xterm.js input → stdin (via SAB or message).
  // No local echo — the guest kernel tty driver echoes via UART TX.
  terminal.onInput((data) => writeStdin(data))

  // Start the machine in the worker.  No initial stdin — the
  // loader's blockingRead fallback returns a null byte (ignored
  // by serial terminals) to prevent fd_read from signaling EOF.
  worker.postMessage({
    type: 'start',
    genDir: './gen',
    env: opts.env,
    filesystem: fsEntries,
  })

  setStatus(`Loading — ${Object.keys(fsEntries).length} files`)
}

function stopMachine() {
  if (currentInstance?.worker) {
    currentInstance.worker.terminate()
  }
  currentInstance = null
  setStatus('Stopped')
  btnStart.disabled = false
  btnStop.disabled = true
  log('Machine stopped')
}

// ---- Events ----

btnStart.addEventListener('click', () => {
  const id = entrySelect.value
  if (id) startMachine(id)
})
btnStop.addEventListener('click', stopMachine)

// ---- Init ----

async function init() {
  try {
    await setupTerminal()
    try {
      await loadManifest('./demo-manifest.json')
    } catch {
      log('No local manifest, trying demo/test-payload...')
      try { await loadManifest('../demo/test-payload/demo-manifest.json') }
      catch {
        setStatus('No demo manifest found')
        terminal.writeln('\x1b[33mNo demo manifest. Run: scripts/demo-build.sh\x1b[0m')
      }
    }
  } catch (err) {
    log(`Init error: ${err.message}`)
    setStatus('Init failed')
  }
}

init()
