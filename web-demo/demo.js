/**
 * WasmMachine S0.3 — Web demo with @tegmentum/wasi-polyfill.
 *
 * Loads a demo manifest, fetches snapshot segments into a
 * pre-populated MemoryFileSystem, instantiates the v86 WASM
 * component through the polyfill with xterm.js console attached.
 *
 * System loop: manifest → fetch segments → populate FS →
 *   set env vars → connect stdio → instantiate component → console
 */

const statusEl = document.getElementById('status')
const logEl = document.getElementById('log')
const entrySelect = document.getElementById('entry-select')
const btnStart = document.getElementById('btn-start')
const btnStop = document.getElementById('btn-stop')

let terminal = null
let currentInstance = null

function log(msg) {
  const line = document.createElement('div')
  line.textContent = `[${new Date().toISOString().slice(11, 23)}] ${msg}`
  logEl.appendChild(line)
  logEl.scrollTop = logEl.scrollHeight
  console.log('[demo]', msg)
}

function setStatus(msg) {
  statusEl.textContent = msg
}

// ---- Terminal setup ----

async function setupTerminal() {
  const { Terminal } = await import('https://cdn.jsdelivr.net/npm/xterm@5.3.0/+esm')
  const { FitAddon } = await import('https://cdn.jsdelivr.net/npm/xterm-addon-fit@0.8.0/+esm')
  const container = document.getElementById('terminal-container')

  terminal = new Terminal({
    cursorBlink: true,
    fontSize: 14,
    fontFamily: '"JetBrains Mono", "Fira Code", monospace',
    theme: {
      background: '#1a1a2e',
      foreground: '#e0e0e0',
      cursor: '#533483',
    },
  })

  const fitAddon = new FitAddon()
  terminal.loadAddon(fitAddon)
  terminal.open(container)
  fitAddon.fit()
  window.addEventListener('resize', () => fitAddon.fit())

  terminal.writeln('\x1b[1;36mWasmMachine\x1b[0m v0.1.0')
  terminal.writeln('Waiting for demo selection...\r\n')
  log('Terminal initialized')
}

// ---- Demo manifest ----

let demoManifest = null
let demoBaseUrl = ''

async function loadManifest(url) {
  log(`Loading manifest from ${url}`)
  const resp = await fetch(url)
  if (!resp.ok) throw new Error(`Failed to load manifest: ${resp.status}`)
  demoManifest = await resp.json()
  demoBaseUrl = url.replace(/\/[^/]*$/, '')
  log(`Manifest loaded: "${demoManifest.name}" (${demoManifest.entries.length} entries)`)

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

// ---- Snapshot fetching ----

async function fetchSnapshotSegments(snapshotPath) {
  const baseUrl = `${demoBaseUrl}/${snapshotPath}`
  log(`Fetching snapshot manifest from ${baseUrl}/manifest.json`)

  const manifestResp = await fetch(`${baseUrl}/manifest.json`)
  if (!manifestResp.ok) throw new Error(`Snapshot manifest: ${manifestResp.status}`)
  const snapManifest = await manifestResp.json()

  const files = {}
  const enc = new TextEncoder()
  files[`/snapshots/${snapManifest.machine_id}/${snapManifest.snapshot_id}/manifest.json`] =
    enc.encode(JSON.stringify(snapManifest))

  const segments = [
    ...snapManifest.segments.cpu.map(s => ({ ...s, kind: 'cpu' })),
    ...snapManifest.segments.memory.map(s => ({ ...s, kind: 'memory' })),
    ...snapManifest.segments.devices.map(s => ({ ...s, kind: 'device' })),
    ...(snapManifest.segments.storage || []).map(s => ({ ...s, kind: 'storage' })),
  ]

  log(`Fetching ${segments.length} segments...`)
  setStatus(`Fetching ${segments.length} segments...`)

  let fetched = 0
  const batchSize = 8
  for (let i = 0; i < segments.length; i += batchSize) {
    const batch = segments.slice(i, i + batchSize)
    const results = await Promise.all(
      batch.map(async (seg) => {
        const url = `${baseUrl}/${seg.path}`
        const resp = await fetch(url)
        if (!resp.ok) throw new Error(`Segment ${seg.path}: ${resp.status}`)
        const bytes = new Uint8Array(await resp.arrayBuffer())
        return {
          path: `/snapshots/${snapManifest.machine_id}/${snapManifest.snapshot_id}/${seg.path}`,
          bytes,
        }
      })
    )
    for (const { path, bytes } of results) {
      files[path] = bytes
    }
    fetched += batch.length
    setStatus(`Fetching segments: ${fetched}/${segments.length}`)
  }

  log(`Fetched ${Object.keys(files).length} files (${segments.length} segments + manifest)`)
  return {
    files,
    machineId: snapManifest.machine_id,
    snapshotId: snapManifest.snapshot_id,
    snapManifest,
  }
}

// ---- Component instantiation ----

async function startMachine(entryId) {
  const entry = demoManifest.entries.find((e) => e.id === entryId)
  if (!entry) {
    log(`Entry ${entryId} not found`)
    return
  }

  setStatus(`Starting: ${entry.label}...`)
  btnStart.disabled = true
  btnStop.disabled = false
  terminal.clear()
  terminal.writeln(`\x1b[1;33mStarting: ${entry.label}\x1b[0m\r\n`)

  try {
    if (entry.kind === 'snapshot-restore' && entry.snapshot_path) {
      await instantiateFromSnapshot(entry)
    } else {
      await instantiateColdBoot(entry)
    }
  } catch (err) {
    log(`Error: ${err.message}`)
    terminal.writeln(`\r\n\x1b[1;31mError: ${err.message}\x1b[0m`)
    setStatus('Error')
    btnStart.disabled = false
    btnStop.disabled = true
  }
}

async function instantiateFromSnapshot(entry) {
  const t0 = performance.now()

  // Step 1: Fetch all snapshot segments
  const { files, machineId, snapshotId, snapManifest } =
    await fetchSnapshotSegments(entry.snapshot_path)
  const t1 = performance.now()
  log(`Segments fetched in ${(t1 - t0).toFixed(0)}ms`)

  // Step 2: Display snapshot info in terminal
  terminal.writeln(`Snapshot: ${snapshotId}`)
  terminal.writeln(`Machine:  ${machineId}`)
  terminal.writeln(`Kind:     ${snapManifest.snapshot_kind}`)
  terminal.writeln(`Memory:   ${snapManifest.segments.memory.length} chunks`)
  terminal.writeln(`Devices:  ${snapManifest.segments.devices.length}`)
  terminal.writeln(`Root:     ${snapManifest.integrity.root.slice(0, 40)}...`)
  terminal.writeln('')

  // Step 3: Pre-populate filesystem + instantiate via polyfill
  // This requires the polyfill to be importable — check if available
  try {
    const { MemoryFileSystem, setGlobalFilesystem, resetGlobalFilesystem } =
      await import('../../wasi-polyfill/src/wasip2/plugins/filesystem/index.js')

    resetGlobalFilesystem()
    const fs = MemoryFileSystem.fromEntries(files)
    setGlobalFilesystem(fs)
    log('Pre-populated filesystem with snapshot segments')

    terminal.writeln('\x1b[1;32mFilesystem populated\x1b[0m')
    terminal.writeln(`  ${Object.keys(files).length} files loaded`)
    terminal.writeln(`  Restore path: ${machineId}/${snapshotId}`)
    terminal.writeln('')
    terminal.writeln('Component instantiation requires jco transpilation.')
    terminal.writeln('Run: npx jco transpile target/wasm32-wasip2/release/v86.wasm -o web-demo/gen/')
    terminal.writeln('Then the RuntimeBindgen can load and run the component.')

    const t2 = performance.now()
    setStatus(`Snapshot loaded in ${(t2 - t0).toFixed(0)}ms — pending component transpilation`)
    log(`Total load time: ${(t2 - t0).toFixed(0)}ms`)
  } catch (importErr) {
    terminal.writeln('\x1b[33mPolyfill not available via direct import.\x1b[0m')
    terminal.writeln('Install @tegmentum/wasi-polyfill or serve from the repo root.')
    terminal.writeln('')
    terminal.writeln(`Snapshot data ready: ${Object.keys(files).length} files fetched`)
    setStatus('Snapshot fetched — polyfill import failed')
    log(`Polyfill import error: ${importErr.message}`)
  }
}

async function instantiateColdBoot(_entry) {
  terminal.writeln('Cold boot requires the v86 WASI component to be')
  terminal.writeln('transpiled via jco and loaded through the polyfill.')
  terminal.writeln('')
  terminal.writeln('Steps:')
  terminal.writeln('  1. cargo build -p v86-component --target wasm32-wasip2 --release')
  terminal.writeln('  2. npx jco transpile target/wasm32-wasip2/release/v86.wasm -o web-demo/gen/')
  terminal.writeln('  3. Reload this page')
  setStatus('Cold boot (pending jco transpilation)')
}

function stopMachine() {
  if (currentInstance) {
    currentInstance.destroy?.()
    currentInstance = null
  }
  setStatus('Stopped')
  btnStart.disabled = false
  btnStop.disabled = true
  log('Machine stopped')
}

// ---- Event handlers ----

btnStart.addEventListener('click', () => {
  const entryId = entrySelect.value
  if (entryId) startMachine(entryId)
})

btnStop.addEventListener('click', stopMachine)

// ---- Init ----

async function init() {
  try {
    await setupTerminal()

    const manifestUrl = './demo-manifest.json'
    try {
      await loadManifest(manifestUrl)
    } catch {
      log('No local manifest; trying demo/test-payload...')
      try {
        await loadManifest('../demo/test-payload/demo-manifest.json')
      } catch {
        setStatus('No demo manifest found')
        log('Serve a demo bundle or run scripts/demo-build.sh first')
        terminal.writeln('\x1b[33mNo demo manifest found.\x1b[0m')
        terminal.writeln('Run: scripts/demo-build.sh test-payload')
        terminal.writeln('Then serve from the demo directory.')
      }
    }
  } catch (err) {
    log(`Init error: ${err.message}`)
    setStatus('Init failed')
  }
}

init()
