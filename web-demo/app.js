/**
 * W1.2 — WasmMachine browser app with session control.
 *
 * Replaces single-shot demo.js with a multi-session interface.
 * Uses session-manager.js for Worker orchestration.
 */

import * as sm from './session-manager.js'

// ---- DOM refs ----
const terminalContainer = document.getElementById('terminal-container')
const sessionList = document.getElementById('session-list')
const btnNew = document.getElementById('btn-new')
const btnTerminate = document.getElementById('btn-terminate')
const btnReset = document.getElementById('btn-reset')
const statusEl = document.getElementById('status')

let terminal = null
let activeSessionId = null
let detachFn = null
let spinnerInterval = null
const SPINNER_FRAMES = ['|', '/', '-', '\\']
let spinnerIdx = 0

// ---- Terminal ----

async function setupTerminal() {
  const { Terminal } = await import('https://cdn.jsdelivr.net/npm/xterm@5.3.0/+esm')
  const { FitAddon } = await import('https://cdn.jsdelivr.net/npm/xterm-addon-fit@0.8.0/+esm')
  terminal = new Terminal({
    cursorBlink: true, fontSize: 14,
    fontFamily: '"JetBrains Mono", "Fira Code", monospace',
    theme: { background: '#1a1a2e', foreground: '#e0e0e0', cursor: '#533483' },
  })
  const fitAddon = new FitAddon()
  terminal.loadAddon(fitAddon)
  terminal.open(terminalContainer)
  fitAddon.fit()
  window.addEventListener('resize', () => fitAddon.fit())

  // Route keyboard input to active session
  terminal.onData((data) => {
    if (activeSessionId) {
      sm.sendInput(activeSessionId, data)
    }
  })
}

// ---- Manifest + snapshot loading ----

let demoManifest = null
let snapshotFiles = null

async function loadManifest() {
  const resp = await fetch('./demo-manifest.json')
  if (!resp.ok) throw new Error(`Manifest: ${resp.status}`)
  demoManifest = await resp.json()

  // Load snapshot bundle
  const bundleResp = await fetch('./snapshot.bin')
  if (bundleResp.ok) {
    const buffer = await bundleResp.arrayBuffer()
    snapshotFiles = unpackBundle(buffer)
    setStatus(`Ready — ${demoManifest.name}`)
    btnNew.disabled = false
  } else {
    setStatus('No snapshot bundle')
  }
}

function unpackBundle(buffer) {
  const view = new DataView(buffer)
  const dec = new TextDecoder()
  const files = {}
  let offset = 0
  // First pass: find manifest.json to get IDs
  let manifestData = null
  const tmpFiles = {}
  while (offset < buffer.byteLength) {
    const pathLen = view.getUint32(offset, true); offset += 4
    if (pathLen === 0) break
    const path = dec.decode(new Uint8Array(buffer, offset, pathLen)); offset += pathLen
    const dataLen = view.getUint32(offset, true); offset += 4
    const data = new Uint8Array(buffer.slice(offset, offset + dataLen)); offset += dataLen
    tmpFiles[path] = data
    if (path === 'manifest.json') manifestData = data
  }
  if (!manifestData) return tmpFiles

  const snapManifest = JSON.parse(dec.decode(manifestData))
  const prefix = `/snapshots/${snapManifest.machine_id}/${snapManifest.snapshot_id}`
  for (const [path, data] of Object.entries(tmpFiles)) {
    files[`${prefix}/${path}`] = data
  }
  return files
}

// ---- Session operations ----

function createAndStartSession() {
  if (!snapshotFiles || !demoManifest) return

  // Find default entry
  const entry = demoManifest.entries.find(e => e.default) || demoManifest.entries[0]
  if (!entry || entry.kind !== 'snapshot-restore') return

  // Get snapshot IDs from the loaded files
  const prefix = Object.keys(snapshotFiles).find(k => k.endsWith('/manifest.json'))
  if (!prefix) return
  const snapManifest = JSON.parse(new TextDecoder().decode(snapshotFiles[prefix]))

  const env = {
    V86_MODE: demoManifest.name.toLowerCase().includes('linux') ? 'linux' : 'test',
    V86_RESTORE_SNAPSHOT: `${snapManifest.machine_id}/${snapManifest.snapshot_id}`,
    V86_SNAPSHOT_DIR: '/snapshots',
    V86_QUIET: '1',
    V86_SKIP_COLD_VERIFY: '1',
  }

  const id = sm.createSession({
    workloadName: demoManifest.name,
    env,
    filesystem: snapshotFiles,
  })

  sm.startSession(id)
  attachToSession(id)
  updateSessionList()
}

function attachToSession(id) {
  // Detach from current
  if (detachFn) {
    detachFn()
    detachFn = null
  }

  activeSessionId = id
  terminal.clear()
  terminal.writeln(`\x1b[1;36mSession: ${id}\x1b[0m`)
  terminal.writeln('')

  // Show spinner while restoring
  let gotOutput = false
  startSpinner('Restoring snapshot')

  // Attach output listener
  detachFn = sm.attach(id, (channel, text) => {
    if (channel === 'stdout') {
      if (!gotOutput) {
        gotOutput = true
        stopSpinner()
      }
      terminal.write(text)
    }
  })

  // Watch for state changes
  sm.onStateChange(id, (state, detail) => {
    if (state === 'terminated') {
      terminal.writeln('\r\n\x1b[33m[session terminated]\x1b[0m')
      setStatus(`Session ${id} terminated`)
      updateSessionList()
    } else if (state === 'error') {
      terminal.writeln(`\r\n\x1b[31m[error: ${detail}]\x1b[0m`)
    }
  })

  // The WASM restore loop injects a newline at cycle 2 to
  // prompt the shell — no additional injection needed here.

  setStatus(`Attached to ${id}`)
  btnTerminate.disabled = false
  btnReset.disabled = false
  updateSessionList()
}

function terminateActive() {
  if (!activeSessionId) return
  sm.terminateSession(activeSessionId)
  activeSessionId = null
  detachFn = null
  btnTerminate.disabled = true
  btnReset.disabled = true
  updateSessionList()
}

function resetActive() {
  if (!activeSessionId) return
  const oldId = activeSessionId
  terminateActive()
  // Create a fresh session (hard reset = terminate + restore)
  createAndStartSession()
}

// ---- UI updates ----

function updateSessionList() {
  const items = sm.listSessions()
  sessionList.innerHTML = ''
  for (const s of items) {
    const li = document.createElement('div')
    li.className = `session-item ${s.id === activeSessionId ? 'active' : ''} ${s.state}`
    li.innerHTML = `
      <span class="session-id">${s.id}</span>
      <span class="session-state">${s.state}</span>
      <span class="session-workload">${s.workloadName}</span>
    `
    if (s.state === 'running' && s.id !== activeSessionId) {
      li.style.cursor = 'pointer'
      li.onclick = () => attachToSession(s.id)
    }
    sessionList.appendChild(li)
  }
}

function setStatus(msg) {
  statusEl.textContent = msg
}

function startSpinner(label) {
  stopSpinner()
  spinnerIdx = 0
  terminal.write(`\x1b[90m${label} `)
  spinnerInterval = setInterval(() => {
    terminal.write(`\b${SPINNER_FRAMES[spinnerIdx++ % SPINNER_FRAMES.length]}`)
  }, 100)
}

function stopSpinner() {
  if (spinnerInterval) {
    clearInterval(spinnerInterval)
    spinnerInterval = null
    terminal.write('\b \r\n')
  }
}

// ---- Events ----

btnNew.addEventListener('click', createAndStartSession)
btnTerminate.addEventListener('click', terminateActive)
btnReset.addEventListener('click', resetActive)

// ---- Init ----

async function init() {
  await setupTerminal()
  terminal.writeln('\x1b[1;36mWasmMachine\x1b[0m')
  terminal.writeln('Loading...')
  try {
    await loadManifest()
    terminal.writeln('Ready. Click [New Session] to start.')
  } catch (err) {
    terminal.writeln(`\x1b[31mError: ${err.message}\x1b[0m`)
    setStatus('Init failed')
  }
}

init()
