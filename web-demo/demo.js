/**
 * WasmMachine web demo — loads demo manifest, fetches snapshot
 * segments, and instantiates the v86 WASM component via loader.js.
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

function setStatus(msg) { statusEl.textContent = msg }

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
  terminal.open(document.getElementById('terminal-container'))
  fitAddon.fit()
  window.addEventListener('resize', () => fitAddon.fit())
  terminal.writeln('\x1b[1;36mWasmMachine\x1b[0m v0.1.0\r\n')
  log('Terminal initialized')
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

async function fetchSnapshotFiles(snapshotPath) {
  const baseUrl = `${demoBaseUrl}/${snapshotPath}`
  const manifestResp = await fetch(`${baseUrl}/manifest.json`)
  if (!manifestResp.ok) throw new Error(`Snapshot manifest: ${manifestResp.status}`)
  const snapManifest = await manifestResp.json()
  const files = {}
  const enc = new TextEncoder()
  const prefix = `/snapshots/${snapManifest.machine_id}/${snapManifest.snapshot_id}`
  files[`${prefix}/manifest.json`] = enc.encode(JSON.stringify(snapManifest))

  const segments = [
    ...snapManifest.segments.cpu.map(s => s),
    ...snapManifest.segments.memory.filter(s => s.path).map(s => s),
    ...snapManifest.segments.devices.map(s => s),
    ...(snapManifest.segments.storage || []).map(s => s),
  ]
  log(`Fetching ${segments.length} segments...`)
  setStatus(`Fetching ${segments.length} segments...`)

  const batch = 8
  for (let i = 0; i < segments.length; i += batch) {
    const chunk = segments.slice(i, i + batch)
    const results = await Promise.all(chunk.map(async seg => {
      const resp = await fetch(`${baseUrl}/${seg.path}`)
      if (!resp.ok) throw new Error(`Segment ${seg.path}: ${resp.status}`)
      return { path: `${prefix}/${seg.path}`, bytes: new Uint8Array(await resp.arrayBuffer()) }
    }))
    for (const { path, bytes } of results) files[path] = bytes
    setStatus(`Fetching: ${Math.min(i + batch, segments.length)}/${segments.length}`)
  }
  return { files, machineId: snapManifest.machine_id, snapshotId: snapManifest.snapshot_id, snapManifest }
}

// ---- Base artifact fetch (for cold boot) ----

async function fetchBaseArtifacts() {
  const files = {}
  if (demoManifest.base_artifacts) {
    for (const art of demoManifest.base_artifacts) {
      const resp = await fetch(`${demoBaseUrl}/${art.path}`)
      if (!resp.ok) { log(`Artifact ${art.id} not available (${resp.status})`); continue }
      files[`/${art.path}`] = new Uint8Array(await resp.arrayBuffer())
      log(`Loaded artifact: ${art.id} (${art.path})`)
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

  await instantiateComponent({
    env: {
      V86_MODE: 'test',
      V86_NO_STDIN: '1',
      V86_RESTORE_SNAPSHOT: `${machineId}/${snapshotId}`,
      V86_SNAPSHOT_DIR: '/snapshots',
    },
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

  await instantiateComponent({
    env: { V86_MODE: mode, V86_NO_STDIN: '1' },
    filesystem: files,
  }, t0)
}

async function instantiateComponent(opts, t0) {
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
        terminal.write(msg.text.replace(/\n/g, '\r\n'))
        break
      case 'stderr': {
        terminal.write(msg.text.replace(/\n/g, '\r\n'))
        // When we see "entering run loop" from a snapshot restore,
        // send a newline to trigger a fresh shell prompt.
        if (!machineRunning && msg.text.includes('entering run loop')) {
          machineRunning = true
          setStatus('Running')
          // Small delay then send Enter to get a prompt
          setTimeout(() => writeStdin('\n'), 500)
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

  // Connect xterm.js input → stdin (via SAB or message)
  terminal.onData((data) => writeStdin(data))

  // Start the machine in the worker.  Pre-load stdin with a
  // newline so fd_read doesn't block (jco has no non-blocking IO).
  worker.postMessage({
    type: 'start',
    genDir: './gen',
    env: opts.env,
    filesystem: fsEntries,
    initialStdin: '\n',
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
