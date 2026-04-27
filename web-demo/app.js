/**
 * WasmMachine browser app with session control.
 *
 * Uses session-manager.js for Worker orchestration.
 * Terminal rendering via pluggable backend (xterm.js or ghostty-web).
 */

import * as sm from './session-manager.js'
import { createBackend } from './terminal-backend.js'
import * as diskStore from './disk-store.js'
import { backend } from './disk-store.js'

// ---- DOM refs ----
const terminalContainer = document.getElementById('terminal-container')
const sessionList = document.getElementById('session-list')
const btnNew = document.getElementById('btn-new')
const btnTerminate = document.getElementById('btn-terminate')
const btnReset = document.getElementById('btn-reset')
const statusEl = document.getElementById('status')
const storageList = document.getElementById('storage-list')
const cfgMemory = document.getElementById('cfg-memory')
const cfgBoot = document.getElementById('cfg-boot')

let terminal = null  // DemoTerminalBackend instance
let activeSessionId = null
let selectedDisk = null  // name of disk to attach to new sessions
let availableDisks = []  // [{ name, size, created, modified }]
// (sessionDiskSABs removed — workspace persistence uses virtiofs writeFile messages)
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

// ---- Manifest + spec + snapshot loading ----

let demoManifest = null
let machineSpec = null
let snapshotFiles = null

async function loadManifest() {
  const resp = await fetch('./demo-manifest.json')
  if (!resp.ok) throw new Error(`Manifest: ${resp.status}`)
  demoManifest = await resp.json()

  // Load machine spec if available
  try {
    const specResp = await fetch('./machine-spec.json')
    if (specResp.ok) {
      machineSpec = await specResp.json()
      console.log(`[demo] machine spec: ${machineSpec.name} (profile: ${machineSpec.kernel_profile?.profile_name || 'none'})`)
    }
  } catch { /* spec is optional */ }

  // Load snapshot bundle
  const bundleResp = await fetch('./snapshot.bin')
  if (bundleResp.ok) {
    const buffer = await bundleResp.arrayBuffer()
    snapshotFiles = await unpackBundle(buffer)
    const specName = machineSpec?.name || demoManifest.name
    const profile = machineSpec?.kernel_profile?.profile_name || ''
    setStatus(`Ready — ${specName}${profile ? ` (${profile})` : ''}`)
    btnNew.disabled = false
  } else {
    setStatus('No snapshot bundle')
  }

  // Load saved disks from IndexedDB
  await refreshDiskList()

  // If no saved disks exist but the demo ships one, import it
  if (availableDisks.length === 0 && demoManifest.base_artifacts) {
    const diskArt = demoManifest.base_artifacts.find(a => a.id === 'disk')
    if (diskArt) {
      const diskResp = await fetch(`./${diskArt.path}`)
      if (diskResp.ok) {
        const data = new Uint8Array(await diskResp.arrayBuffer())
        await diskStore.saveDisk('workspace', data)
        console.log(`[demo] imported default disk: workspace (${(data.length / 1024 / 1024).toFixed(1)} MiB)`)
        await refreshDiskList()
      }
    }
  }

  if (availableDisks.length > 0 && !selectedDisk) {
    selectedDisk = availableDisks[0].name
  }

  updateStoragePanel()
}

async function refreshDiskList() {
  availableDisks = await diskStore.listDisks()
}

function updateStoragePanel() {
  storageList.innerHTML = ''

  for (const disk of availableDisks) {
    const sizeKB = (disk.size / 1024).toFixed(0)
    const sizeMB = (disk.size / 1024 / 1024).toFixed(1)
    const sizeLabel = disk.size >= 1024 * 1024 ? `${sizeMB} MiB` : `${sizeKB} KiB`
    const isSelected = disk.name === selectedDisk
    const modified = disk.modified ? new Date(disk.modified).toLocaleString() : 'never saved'
    const item = document.createElement('div')
    item.className = `storage-item${isSelected ? ' active' : ''}`
    item.innerHTML = `
      <label>
        <input type="radio" name="disk-select" ${isSelected ? 'checked' : ''}>
        <span class="storage-name">${disk.name}</span>
        <span style="margin-left:auto;font-size:10px;color:#7a7a7a">${sizeLabel}</span>
      </label>
      <span class="storage-detail">${modified}</span>
      <button class="disk-delete" style="font-size:10px;width:auto;padding:2px 8px;margin-top:2px">delete</button>
    `
    storageList.appendChild(item)
    item.querySelector('input[type="radio"]').addEventListener('change', () => {
      selectedDisk = disk.name
      updateStoragePanel()
    })
    item.querySelector('.disk-delete').addEventListener('click', async (e) => {
      e.stopPropagation()
      await diskStore.deleteDisk(disk.name)
      if (selectedDisk === disk.name) selectedDisk = null
      await refreshDiskList()
      updateStoragePanel()
    })
  }

  // "None" option
  const noneItem = document.createElement('div')
  noneItem.className = `storage-item${!selectedDisk ? ' active' : ''}`
  noneItem.innerHTML = `
    <label>
      <input type="radio" name="disk-select" ${!selectedDisk ? 'checked' : ''}>
      <span class="storage-name">none</span>
    </label>
    <span class="storage-detail">no disk attached</span>
  `
  storageList.appendChild(noneItem)
  noneItem.querySelector('input[type="radio"]').addEventListener('change', () => {
    selectedDisk = null
    updateStoragePanel()
  })

  // New disk button
  const newBtn = document.createElement('div')
  newBtn.style.padding = '8px 12px'
  newBtn.innerHTML = `
    <button id="btn-new-disk" style="width:100%;margin-bottom:4px">New Disk</button>
    <button id="btn-save-disk" style="width:100%">Save Workspace</button>
  `
  storageList.appendChild(newBtn)
  newBtn.querySelector('#btn-new-disk').addEventListener('click', promptNewDisk)
  newBtn.querySelector('#btn-save-disk').addEventListener('click', saveWorkspace)

  // Backend indicator
  const backendEl = document.getElementById('storage-backend')
  if (backendEl) backendEl.textContent = `(${backend().id})`
}

async function saveWorkspace() {
  if (!activeSessionId) { setStatus('No active session'); return }
  if (!selectedDisk) { setStatus('No storage selected'); return }

  const files = sm.getWorkspaceFiles(activeSessionId)
  if (files.size === 0) {
    setStatus('No workspace files to save')
    return
  }

  setStatus('Saving workspace...')

  // Serialize workspace files as a simple bundle: JSON index + file data
  const index = {}
  let totalSize = 0
  for (const [path, data] of files) {
    index[path] = { size: data.length, offset: totalSize }
    totalSize += data.length
  }

  // Store as: JSON index (as metadata) + concatenated file data
  const indexJson = JSON.stringify(index)
  const indexBytes = new TextEncoder().encode(indexJson)
  const bundle = new Uint8Array(4 + indexBytes.length + totalSize)
  const view = new DataView(bundle.buffer)
  view.setUint32(0, indexBytes.length, true)
  bundle.set(indexBytes, 4)
  let offset = 4 + indexBytes.length
  for (const [path, data] of files) {
    bundle.set(data, offset)
    offset += data.length
  }

  await diskStore.saveDisk(selectedDisk, bundle)
  await refreshDiskList()
  updateStoragePanel()
  setStatus(`Workspace saved: ${files.size} files (${(bundle.length / 1024).toFixed(0)} KiB)`)
}

async function promptNewDisk() {
  const name = prompt('Disk name:', `disk-${Date.now().toString(36)}`)
  if (!name) return
  const sizeStr = prompt('Size in MB:', '4')
  if (!sizeStr) return
  const sizeMB = parseInt(sizeStr, 10)
  if (isNaN(sizeMB) || sizeMB < 1 || sizeMB > 64) {
    alert('Size must be 1-64 MB')
    return
  }
  await diskStore.createDisk(name, sizeMB * 1024 * 1024)
  selectedDisk = name
  await refreshDiskList()
  updateStoragePanel()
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

async function createAndStartSession() {
  if (!demoManifest) return

  const bootMode = cfgBoot?.value || 'snapshot'
  const mode = demoManifest.name.toLowerCase().includes('linux') ? 'linux'
    : demoManifest.name.toLowerCase().includes('seabios') ? 'seabios' : 'test'

  const env = { V86_MODE: mode, V86_WORKSPACE: '/workspace' }
  let filesystem = {}

  if (bootMode === 'snapshot' && snapshotFiles) {
    // Snapshot restore
    const prefix = Object.keys(snapshotFiles).find(k => k.endsWith('/manifest.json'))
    if (!prefix) return
    const snapManifest = JSON.parse(new TextDecoder().decode(snapshotFiles[prefix]))
    env.V86_RESTORE_SNAPSHOT = `${snapManifest.machine_id}/${snapManifest.snapshot_id}`
    env.V86_SNAPSHOT_DIR = '/snapshots'
    env.V86_QUIET = '1'
    env.V86_SKIP_COLD_VERIFY = '1'
    filesystem = { ...snapshotFiles }
  } else {
    // Cold boot — fetch base artifacts
    if (demoManifest.base_artifacts) {
      for (const art of demoManifest.base_artifacts) {
        if (art.id === 'disk') continue // disk handled below
        const resp = await fetch(`./${art.path}`)
        if (resp.ok) {
          const guestPath = art.guest_path || `/${art.path}`
          filesystem[guestPath] = new Uint8Array(await resp.arrayBuffer())
          // Set kernel path if this is the bzimage
          if (art.id === 'bzimage' && art.guest_path) env.V86_BZIMAGE = art.guest_path
        }
      }
    }
  }

  // Load workspace files from storage and inject into WASI filesystem
  if (selectedDisk) {
    const stored = await diskStore.loadDisk(selectedDisk)
    if (stored && stored.data.length > 4) {
      const view = new DataView(stored.data.buffer, stored.data.byteOffset)
      const indexLen = view.getUint32(0, true)
      if (indexLen > 0 && indexLen < stored.data.length) {
        const indexJson = new TextDecoder().decode(stored.data.slice(4, 4 + indexLen))
        try {
          const index = JSON.parse(indexJson)
          const dataStart = 4 + indexLen
          for (const [path, meta] of Object.entries(index)) {
            filesystem[path] = stored.data.slice(dataStart + meta.offset, dataStart + meta.offset + meta.size)
          }
          console.log(`[demo] loaded workspace: ${Object.keys(index).length} files from "${selectedDisk}"`)
        } catch (e) {
          console.warn('[demo] workspace load failed:', e)
        }
      }
    }
  }

  const specName = machineSpec?.name || demoManifest.name
  const id = sm.createSession({
    workloadName: specName,
    env,
    filesystem,
  })
  attachToSession(id, bootMode === 'cold' ? 'Booting' : 'Restoring snapshot')
  sm.startSession(id)
  updateSessionList()
}

function attachToSession(id, spinnerLabel = null) {
  // Detach from current
  if (detachFn) {
    detachFn()
    detachFn = null
  }

  activeSessionId = id
  terminal.clear()

  // Only show spinner for sessions that haven't produced output yet
  const session = sm.listSessions().find(s => s.id === id)
  const isNew = !session || session.state !== 'running'
  let gotOutput = !isNew  // already-running sessions skip the spinner
  let stderrBuf = ''

  if (isNew) {
    startSpinner(spinnerLabel || 'Starting')
  }

  // Attach output listener
  detachFn = sm.attach(id, (channel, text) => {
    if (!gotOutput && (channel === 'stdout' || text.includes('entering run loop'))) {
      gotOutput = true
      stopSpinner()
    }
    if (channel === 'stdout') {
      terminal.write(text)
    } else if (channel === 'stderr') {
      stderrBuf += text
      while (stderrBuf.includes('\n')) {
        const nl = stderrBuf.indexOf('\n')
        const line = stderrBuf.slice(0, nl).trim()
        stderrBuf = stderrBuf.slice(nl + 1)
        // Only log important messages
        if (line && !line.includes('cycle ') && !line.includes('insns=')
            && (line.includes('virtio') || line.includes('fuse') || line.includes('workspace')
            || line.includes('error') || line.includes('panic') || line.includes('FAIL')
            || line.includes('[timing]') || line.includes('mount'))) {
          console.log('[v86]', line)
        }
      }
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

  setStatus(`Session: ${id}`)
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

btnNew.addEventListener('click', () => createAndStartSession())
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
