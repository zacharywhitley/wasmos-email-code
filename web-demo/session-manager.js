/**
 * W1.2 — Browser session manager.
 *
 * Manages multiple WASM sessions, each running in its own Web Worker.
 * Provides create/attach/detach/terminate lifecycle control.
 *
 * Message protocol (main ↔ worker):
 *
 * Main → Worker:
 *   { type: 'start', genDir, env, filesystem, initialStdin }
 *   { type: 'stdin', data }         // fallback for non-SAB
 *
 * Worker → Main:
 *   { type: 'stdout', text }
 *   { type: 'stderr', text }
 *   { type: 'stdin-ring', ring }    // SharedArrayBuffer for stdin
 *   { type: 'status', msg }
 *   { type: 'exit', code }
 *   { type: 'error', message }
 */

// ---- Session state ----

const sessions = new Map()
let nextSessionNum = 1

/**
 * @typedef {Object} Session
 * @property {string} id
 * @property {string} state - 'created'|'running'|'terminated'
 * @property {string} workloadName
 * @property {Worker} worker
 * @property {SharedArrayBuffer|null} stdinRing
 * @property {Function|null} pushStdinFn
 * @property {string[]} events
 * @property {string} createdAt
 * @property {Function[]} outputListeners - callbacks for stdout
 * @property {Function[]} stateListeners - callbacks for state changes
 */

function generateSessionId() {
  const num = nextSessionNum++
  const ts = Date.now().toString(36)
  return `ses-${ts}-${num}`
}

// ---- Public API ----

/**
 * Create a new session from a workload config.
 * @param {Object} opts
 * @param {string} opts.workloadName
 * @param {Object} opts.env - environment variables for the WASM component
 * @param {Object} opts.filesystem - in-memory filesystem entries
 * @param {string} [opts.genDir='./gen']
 * @returns {string} session ID
 */
export function createSession(opts) {
  const id = generateSessionId()
  const session = {
    id,
    state: 'created',
    workloadName: opts.workloadName || 'anonymous',
    env: opts.env || {},
    filesystem: opts.filesystem || {},
    genDir: opts.genDir || './gen',
    worker: null,
    stdinRing: null,
    pushStdinFn: null,
    events: [{ type: 'created', time: Date.now() }],
    createdAt: new Date().toISOString(),
    outputListeners: [],
    stateListeners: [],
    // C0: Console lifecycle
    consoleState: 'created',
    consoleEvents: [],
    consoleStateListeners: [],
    // C2: Replayable transcript
    transcriptBuffer: { frames: [], totalBytes: 0, maxBytes: 65536 },
  }
  sessions.set(id, session)
  return id
}

/**
 * Start a session (launches Worker, begins restore/boot).
 * @param {string} id
 */
export function startSession(id) {
  const session = sessions.get(id)
  if (!session) throw new Error(`Session not found: ${id}`)
  if (session.state !== 'created') throw new Error(`Session ${id} is ${session.state}, cannot start`)

  const worker = new Worker('./worker.js', { type: 'module' })
  session.worker = worker

  // Set up SharedArrayBuffer for stdin
  if (typeof SharedArrayBuffer !== 'undefined') {
    session.stdinRing = new SharedArrayBuffer(4096)
    new Int32Array(session.stdinRing).fill(0)
  }

  worker.onmessage = (e) => {
    const msg = e.data
    switch (msg.type) {
      case 'stdout': {
        // C2: Record in transcript buffer
        const tb = session.transcriptBuffer
        const seq = msg.seq || 0
        if (msg.text) {
          const size = typeof msg.text === 'string' ? msg.text.length : msg.text.byteLength
          tb.frames.push({ seq, text: msg.text })
          tb.totalBytes += size
          // Evict oldest frames when over capacity
          while (tb.totalBytes > tb.maxBytes && tb.frames.length > 1) {
            const old = tb.frames.shift()
            tb.totalBytes -= (typeof old.text === 'string' ? old.text.length : old.text.byteLength)
          }
        }
        session.outputListeners.forEach(fn => fn('stdout', msg.text))
        break
      }
      case 'stderr':
        session.outputListeners.forEach(fn => fn('stderr', msg.text))
        break
      case 'console-event': {
        // C0: Console lifecycle events from backend
        const event = msg.event
        session.consoleEvents.push(event)
        if (event.kind) {
          session.consoleState = event.kind
        }
        session.consoleStateListeners.forEach(fn => fn(event))
        break
      }
      case 'stdin-ring':
        session.stdinRing = msg.ring
        break
      case 'status':
        session.events.push({ type: 'status', msg: msg.msg, time: Date.now() })
        break
      case 'exit':
        session.state = 'terminated'
        session.events.push({ type: 'terminated', code: msg.code, time: Date.now() })
        session.stateListeners.forEach(fn => fn('terminated'))
        break
      case 'error':
        session.state = 'terminated'
        session.events.push({ type: 'error', msg: msg.message, time: Date.now() })
        session.stateListeners.forEach(fn => fn('error', msg.message))
        break
      case 'file-data':
        if (session._fileCallbacks?.has(msg.requestId)) {
          session._fileCallbacks.get(msg.requestId)(msg.data)
          session._fileCallbacks.delete(msg.requestId)
        }
        break
      case 'workspace-write':
        // Guest wrote a file via virtiofs — track it for persistence
        if (!session.workspaceFiles) session.workspaceFiles = new Map()
        session.workspaceFiles.set(msg.path, new Uint8Array(msg.data))
        break
    }
  }
  session._fileCallbacks = new Map()
  session.workspaceFiles = new Map()

  // Serialize filesystem for transfer
  const fsEntries = {}
  for (const [path, bytes] of Object.entries(session.filesystem)) {
    fsEntries[path] = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes)
  }

  worker.postMessage({
    type: 'start',
    genDir: session.genDir,
    env: session.env,
    filesystem: fsEntries,
    initialStdin: '',  // WASM restore loop injects newline at cycle 2
  })

  session.state = 'running'
  session.events.push({ type: 'started', time: Date.now() })
  session.stateListeners.forEach(fn => fn('running'))
}

/**
 * Send input to a session.
 * @param {string} id
 * @param {string|Uint8Array} data
 */
export function sendInput(id, data) {
  const session = sessions.get(id)
  if (!session || session.state !== 'running') return

  // C1: Defense-in-depth — buffer input until console is interactive.
  // Backend gate is authoritative; this prevents unnecessary SAB writes.
  if (session.consoleState !== 'interactive') {
    if (!session._pendingInput) session._pendingInput = []
    session._pendingInput.push(data)
    return
  }
  // Flush any pending pre-Interactive input
  if (session._pendingInput?.length) {
    const pending = session._pendingInput
    session._pendingInput = []
    for (const p of pending) sendInput(id, p)
  }

  const bytes = typeof data === 'string' ? new TextEncoder().encode(data) : data

  if (session.stdinRing) {
    const view = new Int32Array(session.stdinRing)
    const buf = new Uint8Array(session.stdinRing, 8, 4088)
    for (const b of bytes) {
      const wi = Atomics.load(view, 0)
      const next = (wi + 1) % 4088
      if (next === Atomics.load(view, 1)) continue // full
      buf[wi] = b
      Atomics.store(view, 0, next)
    }
  } else if (session.worker) {
    session.worker.postMessage({ type: 'stdin', data })
  }
}

/**
 * Attach an output listener to a session.
 * @param {string} id
 * @param {Function} listener - (channel: 'stdout'|'stderr', text: string) => void
 * @returns {Function} detach function
 */
/**
 * @param {string} id
 * @param {Function} listener
 * @param {Object} [opts]
 * @param {number} [opts.lastSeenSeq] - replay transcript from this seq
 */
export function attach(id, listener, opts = {}) {
  const session = sessions.get(id)
  if (!session) throw new Error(`Session not found: ${id}`)

  // C2: Replay transcript on attach
  if (opts.lastSeenSeq != null) {
    const tb = session.transcriptBuffer
    for (const frame of tb.frames) {
      if (frame.seq > opts.lastSeenSeq) {
        listener('stdout', frame.text)
      }
    }
  }

  session.outputListeners.push(listener)
  session.events.push({ type: 'attached', time: Date.now() })

  // Return detach function
  return () => {
    const idx = session.outputListeners.indexOf(listener)
    if (idx >= 0) session.outputListeners.splice(idx, 1)
    session.events.push({ type: 'detached', time: Date.now() })
  }
}

/**
 * Listen for state changes.
 * @param {string} id
 * @param {Function} listener - (state: string, detail?: string) => void
 * @returns {Function} unsubscribe function
 */
export function onStateChange(id, listener) {
  const session = sessions.get(id)
  if (!session) throw new Error(`Session not found: ${id}`)
  session.stateListeners.push(listener)
  return () => {
    const idx = session.stateListeners.indexOf(listener)
    if (idx >= 0) session.stateListeners.splice(idx, 1)
  }
}

/**
 * Terminate a session.
 * @param {string} id
 */
export function terminateSession(id) {
  const session = sessions.get(id)
  if (!session) return
  if (session.worker) {
    session.worker.terminate()
    session.worker = null
  }
  session.state = 'terminated'
  session.events.push({ type: 'terminated', time: Date.now() })
  session.stateListeners.forEach(fn => fn('terminated'))
}

/**
 * Get session info.
 * @param {string} id
 * @returns {Object|null}
 */
export function getSession(id) {
  const session = sessions.get(id)
  if (!session) return null
  return {
    id: session.id,
    state: session.state,
    workloadName: session.workloadName,
    createdAt: session.createdAt,
    events: session.events,
  }
}

/**
 * List all sessions.
 * @returns {Object[]}
 */
export function listSessions() {
  return Array.from(sessions.values()).map(s => ({
    id: s.id,
    state: s.state,
    workloadName: s.workloadName,
    createdAt: s.createdAt,
    eventCount: s.events.length,
  }))
}

/**
 * Remove terminated sessions.
 * @param {number} keep - number of terminated sessions to keep
 */
/**
 * Get workspace files from a session (written via virtiofs).
 * Returns Map<path, Uint8Array> or empty Map.
 */
export function getWorkspaceFiles(id) {
  const session = sessions.get(id)
  return session?.workspaceFiles || new Map()
}

export function pruneSessions(keep = 5) {
  const terminated = Array.from(sessions.entries())
    .filter(([_, s]) => s.state === 'terminated')
    .sort(([_, a], [__, b]) => a.events[0]?.time - b.events[0]?.time)
  const toRemove = terminated.slice(0, Math.max(0, terminated.length - keep))
  for (const [id] of toRemove) sessions.delete(id)
}

/**
 * Read a file from a session's in-memory WASI filesystem.
 * Returns a Promise<Uint8Array|null>.
 * Only works while the machine's run loop is yielding (e.g., in HLT).
 */
export function readFile(id, path) {
  const session = sessions.get(id)
  if (!session?.worker) return Promise.resolve(null)
  const requestId = `rf-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
  return new Promise((resolve) => {
    session._fileCallbacks.set(requestId, resolve)
    session.worker.postMessage({ type: 'read-file', path, requestId })
    // Timeout in case the worker can't respond (blocked in run loop)
    setTimeout(() => {
      if (session._fileCallbacks.has(requestId)) {
        session._fileCallbacks.delete(requestId)
        resolve(null)
      }
    }, 3000)
  })
}

// ---- C0: Console lifecycle queries ----

/**
 * Get the current console state for a session.
 * @param {string} id
 * @returns {string} console state kind (e.g. 'interactive', 'created')
 */
export function getConsoleState(id) {
  const session = sessions.get(id)
  return session?.consoleState || 'unknown'
}

/**
 * Subscribe to console lifecycle events.
 * @param {string} id
 * @param {Function} listener - (event: Object) => void
 * @returns {Function} unsubscribe
 */
export function onConsoleEvent(id, listener) {
  const session = sessions.get(id)
  if (!session) throw new Error(`Session not found: ${id}`)
  session.consoleStateListeners.push(listener)
  return () => {
    const idx = session.consoleStateListeners.indexOf(listener)
    if (idx >= 0) session.consoleStateListeners.splice(idx, 1)
  }
}

/**
 * Whether the console is interactive (input allowed).
 * @param {string} id
 * @returns {boolean}
 */
export function isConsoleInteractive(id) {
  return getConsoleState(id) === 'interactive'
}

// ---- C2: Transcript queries ----

/**
 * Get transcript frames since a given sequence number.
 * @param {string} id
 * @param {number} sinceSeq
 * @returns {Array<{seq: number, text: string}>}
 */
export function getTranscript(id, sinceSeq = 0) {
  const session = sessions.get(id)
  if (!session) return []
  return session.transcriptBuffer.frames.filter(f => f.seq > sinceSeq)
}

/**
 * Get the current (latest) transcript sequence number.
 * @param {string} id
 * @returns {number}
 */
export function getCurrentSeq(id) {
  const session = sessions.get(id)
  if (!session) return 0
  const frames = session.transcriptBuffer.frames
  return frames.length > 0 ? frames[frames.length - 1].seq : 0
}
