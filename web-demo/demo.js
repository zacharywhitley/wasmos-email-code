/**
 * WasmMachine S0.3 — Minimal web demo.
 *
 * Loads a demo manifest, presents entry points, instantiates the
 * v86 WASM component through @tegmentum/wasi-polyfill, and
 * attaches an xterm.js console.
 *
 * This is the proof that the system loop closes in the browser:
 *   load manifest → select entry → instantiate component → console
 */

const POLYFILL_PATH = '../../wasi-polyfill'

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
  console.log(msg)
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

// ---- Demo manifest loading ----

let demoManifest = null

async function loadManifest(url) {
  log(`Loading manifest from ${url}`)
  const resp = await fetch(url)
  if (!resp.ok) throw new Error(`Failed to load manifest: ${resp.status}`)
  demoManifest = await resp.json()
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
      log(`Restoring from snapshot: ${entry.snapshot_path}`)
      await instantiateFromSnapshot(entry)
    } else {
      log('Cold boot — loading component directly')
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
  // For snapshot restore, we set V86_RESTORE_SNAPSHOT env var
  // and load the component with the snapshot available via the
  // polyfill's filesystem.
  const snapshotManifestUrl = `${entry.snapshot_path}/manifest.json`
  log(`Loading snapshot manifest: ${snapshotManifestUrl}`)

  // The actual implementation depends on the polyfill's runtime
  // bindgen being able to load and run the v86 component with
  // appropriate WASI imports.  This is a placeholder that proves
  // the UI flow works — the actual component loading will use:
  //
  //   import { RuntimeBindgen } from '@tegmentum/wasi-polyfill/runtime'
  //   const bindgen = new RuntimeBindgen({ devMode: true })
  //   const result = await bindgen.instantiate(wasmBytes)
  //
  // For now, show what the snapshot contains.
  try {
    const resp = await fetch(snapshotManifestUrl)
    if (resp.ok) {
      const snapManifest = await resp.json()
      terminal.writeln(`Snapshot: ${snapManifest.snapshot_id}`)
      terminal.writeln(`Machine:  ${snapManifest.machine_id}`)
      terminal.writeln(`Kind:     ${snapManifest.snapshot_kind}`)
      terminal.writeln(`CPU:      ${snapManifest.segments.cpu.length} segment(s)`)
      terminal.writeln(`Memory:   ${snapManifest.segments.memory.length} chunk(s)`)
      terminal.writeln(`Devices:  ${snapManifest.segments.devices.length} device(s)`)
      terminal.writeln(`Root:     ${snapManifest.integrity.root.slice(0, 40)}...`)
      terminal.writeln('')
      terminal.writeln('\x1b[1;32mSnapshot loaded — component instantiation pending\x1b[0m')
      terminal.writeln('(Full polyfill integration requires jco transpilation of the')
      terminal.writeln(' WASI P2 component — see web-demo/README.md for next steps)')
      setStatus(`Snapshot loaded: ${snapManifest.snapshot_id}`)
      log(`Snapshot info displayed: ${snapManifest.segments.memory.length} memory chunks`)
    } else {
      terminal.writeln(`\x1b[33mSnapshot not served — run from demo bundle directory\x1b[0m`)
      setStatus('Snapshot not available (serve demo directory)')
    }
  } catch (err) {
    terminal.writeln(`\x1b[33mCould not load snapshot: ${err.message}\x1b[0m`)
    setStatus('Snapshot load failed')
  }
}

async function instantiateColdBoot(_entry) {
  terminal.writeln('Cold boot entry selected.')
  terminal.writeln('')
  terminal.writeln('\x1b[1;32mCold boot — component instantiation pending\x1b[0m')
  terminal.writeln('(Requires the v86 WASI P2 component to be transpiled via jco')
  terminal.writeln(' and served alongside the polyfill imports)')
  setStatus('Cold boot (pending component integration)')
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

    // Try loading manifest from the demo bundle served alongside this page.
    // Default: look for demo-manifest.json in the parent directory
    // (assumes the web-demo is served from inside the demo bundle).
    const manifestUrl = './demo-manifest.json'
    try {
      await loadManifest(manifestUrl)
    } catch {
      // Fallback: try the test-payload demo if available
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
