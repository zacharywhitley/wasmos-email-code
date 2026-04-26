/**
 * WasmMachine browser app with session control.
 *
 * Uses session-manager.js for Worker orchestration.
 * Terminal rendering via pluggable backend (xterm.js or ghostty-web).
 */

import * as sm from './session-manager.js'
import { createBackend } from './terminal-backend.js'

// ---- DOM refs ----
const terminalContainer = document.getElementById('terminal-container')
const sessionList = document.getElementById('session-list')
const btnNew = document.getElementById('btn-new')
const btnTerminate = document.getElementById('btn-terminate')
const btnReset = document.getElementById('btn-reset')
const statusEl = document.getElementById('status')

let terminal = null  // DemoTerminalBackend instance
let activeSessionId = null
let detachFn = null
let unsubInput = null
let spinnerInterval = null
const SPINNER_FRAMES = ['|', '/', '-', '\\']
let spinnerIdx = 0

// Terminal backend selection: 'auto', 'xterm', or 'ghostty'
const TERMINAL_BACKEND = new URLSearchParams(window.location.search).get('terminal') || 'auto'

// ---- Terminal ----

async function setupTerminal() {
  terminal = createBackend(TERMINAL_BACKEND)
  await terminal.mount(terminalContainer)
  console.log(`[demo] terminal backend: ${terminal.name}`)

  // Route keyboard input to active session
  unsubInput = terminal.onInput((data) => {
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
    snapshotFiles = await unpackBundle(buffer)
    setStatus(`Ready — ${demoManifest.name}`)
    btnNew.disabled = false
  } else {
    setStatus('No snapshot bundle')
  }
}

async function unpackBundle(buffer) {
  const view = new DataView(buffer)
  const dec = new TextDecoder()

  // Detect v2 (compressed) format: magic "WMSN"
  const magic = dec.decode(new Uint8Array(buffer, 0, 4))
  const isV2 = magic === 'WMSN'

  let manifestData = null
  const tmpFiles = {}
  let offset = isV2 ? 8 : 0  // skip magic + version for v2

  while (offset < buffer.byteLength) {
    const pathLen = view.getUint32(offset, true); offset += 4
    if (pathLen === 0) break
    const path = dec.decode(new Uint8Array(buffer, offset, pathLen)); offset += pathLen

    if (isV2) {
      const rawLen = view.getUint32(offset, true); offset += 4
      const compressedLen = view.getUint32(offset, true); offset += 4
      if (compressedLen > 0) {
        const compressed = new Uint8Array(buffer.slice(offset, offset + compressedLen)); offset += compressedLen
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
        for (const chunk of chunks) { result.set(chunk, off); off += chunk.length }
        tmpFiles[path] = result
      } else {
        tmpFiles[path] = new Uint8Array(buffer.slice(offset, offset + rawLen)); offset += rawLen
      }
    } else {
      const dataLen = view.getUint32(offset, true); offset += 4
      tmpFiles[path] = new Uint8Array(buffer.slice(offset, offset + dataLen)); offset += dataLen
    }

    if (path === 'manifest.json') manifestData = tmpFiles[path]
  }

  if (!manifestData) return tmpFiles

  const snapManifest = JSON.parse(dec.decode(manifestData))
  const prefix = `/snapshots/${snapManifest.machine_id}/${snapManifest.snapshot_id}`
  const files = {}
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

  attachToSession(id)
  sm.startSession(id)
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

  // Only show spinner for sessions that haven't produced output yet
  const session = sm.listSessions().find(s => s.id === id)
  const isNew = !session || session.state !== 'running'
  let gotOutput = !isNew  // already-running sessions skip the spinner

  if (isNew) {
    startSpinner('Restoring snapshot')
  } else {
    // Already running — send newline to get a fresh prompt
    setTimeout(() => sm.sendInput(id, '\n'), 100)
  }

  // Attach output listener
  detachFn = sm.attach(id, (channel, text) => {
    if (!gotOutput && (channel === 'stdout' || text.includes('entering run loop'))) {
      gotOutput = true
      stopSpinner()
    }
    if (channel === 'stdout') {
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
  const items = sm.listSessions().filter(s => s.state !== 'terminated')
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
    terminal.write('\x1b[2K\r')  // erase entire line, cursor to start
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
