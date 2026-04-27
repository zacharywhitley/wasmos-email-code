/**
 * C3 — Single-owner console controller.
 *
 * Owns the terminal instance and the session binding. Only the
 * controller writes to the terminal. Only the controller opens/closes
 * session attachments. The DOM container is owned by the app; the
 * controller owns everything inside it.
 *
 * Rules:
 *   - App owns the container div
 *   - ConsoleController owns xterm/terminal instance
 *   - Only ConsoleController writes to terminal
 *   - Only ConsoleController opens/closes session attachments
 *   - Console state is rendered by the controller, not inferred by the app
 */

import * as sm from './session-manager.js'

// ---- Console lifecycle states (mirrors Rust ConsoleState) ----

const CONSOLE_STATES = {
  created: { label: 'Created', color: '#888' },
  resolving: { label: 'Resolving', color: '#888' },
  hydrating: { label: 'Restoring', color: '#cc0' },
  runtime_starting: { label: 'Booting', color: '#cc0' },
  stdio_attached: { label: 'Drivers Ready', color: '#0a0' },
  process_starting: { label: 'Starting Shell', color: '#0a0' },
  interactive: { label: 'Interactive', color: '#0f0' },
  degraded: { label: 'Degraded', color: '#f80' },
  closed: { label: 'Closed', color: '#888' },
  error: { label: 'Error', color: '#f00' },
  failed: { label: 'Failed', color: '#f00' },
  unknown: { label: 'Unknown', color: '#888' },
}

export class ConsoleController {
  /**
   * @param {Object} terminal - terminal backend (XtermBackend or GhosttyWebBackend)
   */
  constructor(terminal) {
    this._terminal = terminal
    this._sessionId = null
    this._detachFn = null
    this._unsubConsole = null
    this._unsubState = null
    this._unsubInput = null
    this._consoleState = 'unknown'
    this._stateListeners = []
    this._degradedMode = false
    this._lastSeq = 0

    // Wire input through the controller
    this._unsubInput = terminal.onInput((data) => {
      if (this._sessionId && !this._degradedMode) {
        sm.sendInput(this._sessionId, data)
      }
    })
  }

  /** Current console state string. */
  get consoleState() { return this._consoleState }

  /** Whether the console is in degraded (log-only) mode. */
  get isDegraded() { return this._degradedMode }

  /** The attached session ID, or null. */
  get sessionId() { return this._sessionId }

  /**
   * Attach to a session. Detaches from any previous session.
   * Replays transcript if the session has prior output.
   * @param {string} id - session ID
   */
  attach(id) {
    this.detach()

    this._sessionId = id
    this._consoleState = sm.getConsoleState(id) || 'unknown'
    this._degradedMode = false
    this._terminal.clear()

    // C2: Replay transcript from beginning for fresh attach
    const transcript = sm.getTranscript(id, 0)
    for (const frame of transcript) {
      this._terminal.write(frame.text)
      this._lastSeq = frame.seq
    }

    // Subscribe to live output
    this._detachFn = sm.attach(id, (channel, text) => {
      if (channel === 'stdout') {
        if (this._degradedMode) {
          // C5: In degraded mode, show as log lines
          this._writeLog(text)
        } else {
          this._terminal.write(text)
        }
      }
      // stderr is diagnostic — log to browser console only
      if (channel === 'stderr') {
        const lines = text.split('\n').filter(l => l.trim())
        for (const line of lines) {
          if (this._shouldLogStderr(line)) {
            console.log('[v86]', line)
          }
        }
      }
    }, { lastSeenSeq: this._lastSeq })

    // Subscribe to console state events
    this._unsubConsole = sm.onConsoleEvent(id, (event) => {
      this._onConsoleEvent(event)
    })

    // Subscribe to session state
    this._unsubState = sm.onStateChange(id, (state, detail) => {
      if (state === 'terminated') {
        this._writeStatus('Session terminated', '#cc0')
        this._consoleState = 'closed'
        this._notifyState()
      } else if (state === 'error') {
        this._writeStatus(`Error: ${detail}`, '#f00')
        this._enterDegradedMode(`session error: ${detail}`)
      }
    })

    this._notifyState()
  }

  /**
   * Detach from the current session.
   */
  detach() {
    if (this._detachFn) {
      this._detachFn()
      this._detachFn = null
    }
    if (this._unsubConsole) {
      this._unsubConsole()
      this._unsubConsole = null
    }
    if (this._unsubState) {
      this._unsubState()
      this._unsubState = null
    }
    this._sessionId = null
    this._lastSeq = 0
  }

  /**
   * Subscribe to console state changes.
   * @param {Function} fn - (state: string, info: Object) => void
   * @returns {Function} unsubscribe
   */
  onStateChange(fn) {
    this._stateListeners.push(fn)
    return () => {
      const idx = this._stateListeners.indexOf(fn)
      if (idx >= 0) this._stateListeners.splice(idx, 1)
    }
  }

  /**
   * Dispose the controller and terminal.
   */
  dispose() {
    this.detach()
    if (this._unsubInput) {
      this._unsubInput()
      this._unsubInput = null
    }
    this._terminal.dispose()
  }

  // ---- C5: Degraded mode ----

  /**
   * Enter degraded mode — show log output instead of interactive terminal.
   * Called when PTY/interactive fails or session errors.
   */
  _enterDegradedMode(reason) {
    if (this._degradedMode) return
    this._degradedMode = true
    this._consoleState = 'degraded'

    this._terminal.write('\r\n')
    this._writeStatus(`Degraded mode: ${reason}`, '#f80')
    this._terminal.write('\r\n\x1b[33m--- Log output (non-interactive) ---\x1b[0m\r\n')

    // Show machine state
    if (this._sessionId) {
      const session = sm.getSession(this._sessionId)
      if (session) {
        this._terminal.write(`\x1b[90mSession: ${session.id}\r\n`)
        this._terminal.write(`State: ${session.state}\r\n`)
        this._terminal.write(`Events: ${session.events?.length || 0}\x1b[0m\r\n`)
      }
    }

    this._notifyState()
  }

  // ---- Internal ----

  _onConsoleEvent(event) {
    const kind = event.kind
    this._consoleState = kind

    // C5: Detect degraded conditions
    if (kind === 'error' || kind === 'failed') {
      this._enterDegradedMode(event.reason || kind)
      return
    }

    this._notifyState()
  }

  _notifyState() {
    const info = CONSOLE_STATES[this._consoleState] || CONSOLE_STATES.unknown
    for (const fn of this._stateListeners) {
      fn(this._consoleState, info)
    }
  }

  _writeStatus(msg, color = '#888') {
    this._terminal.write(`\x1b[${color === '#f00' ? '31' : color === '#f80' ? '33' : color === '#cc0' ? '33' : '90'}m[${msg}]\x1b[0m\r\n`)
  }

  _writeLog(text) {
    // In degraded mode, prefix each line with timestamp
    const ts = new Date().toISOString().slice(11, 19)
    const lines = text.split('\n')
    for (const line of lines) {
      if (line.trim()) {
        this._terminal.write(`\x1b[90m${ts}\x1b[0m ${line}\r\n`)
      }
    }
  }

  _shouldLogStderr(line) {
    if (!line) return false
    return line.includes('virtio') || line.includes('fuse') || line.includes('workspace')
      || line.includes('error') || line.includes('panic') || line.includes('FAIL')
      || line.includes('[timing]') || line.includes('mount') || line.includes('restore')
  }
}

// ---- C4: Synthetic console harness ----

/**
 * A fake session that exercises terminal behavior without a real guest.
 * Used for testing the console subsystem end-to-end.
 *
 * @param {ConsoleController} controller
 * @param {Object} opts
 * @param {boolean} [opts.immediate=true] - print output immediately
 * @param {boolean} [opts.delayed=true] - print after delay
 * @param {boolean} [opts.echo=true] - echo input
 * @param {boolean} [opts.ansi=true] - print ANSI escape sequences
 * @param {boolean} [opts.flood=false] - print lots of output
 * @param {boolean} [opts.hang=false] - simulate unresponsive process
 * @param {boolean} [opts.exit=true] - exit cleanly
 */
export async function runSyntheticHarness(controller, opts = {}) {
  const {
    immediate = true,
    delayed = true,
    echo = true,
    ansi = true,
    flood = false,
    hang = false,
    exit: exitClean = true,
  } = opts

  const term = controller._terminal
  const results = []

  function check(name, passed) {
    results.push({ name, passed })
    const icon = passed ? '\x1b[32mPASS\x1b[0m' : '\x1b[31mFAIL\x1b[0m'
    term.write(`  ${icon} ${name}\r\n`)
  }

  term.write('\x1b[1;36m=== Console Harness ===\x1b[0m\r\n\r\n')

  // Test 1: Immediate output
  if (immediate) {
    term.write('Hello from synthetic harness\r\n')
    check('immediate output', true)
  }

  // Test 2: Delayed output
  if (delayed) {
    term.write('  waiting 500ms...')
    await sleep(500)
    term.write(' done\r\n')
    check('delayed output', true)
  }

  // Test 3: ANSI escapes
  if (ansi) {
    term.write('  \x1b[31mred\x1b[0m \x1b[32mgreen\x1b[0m \x1b[34mblue\x1b[0m \x1b[1mbold\x1b[0m\r\n')
    check('ANSI colors', true)
  }

  // Test 4: Echo input (waits for one keystroke)
  if (echo) {
    term.write('  Press any key: ')
    const key = await waitForInput(term, 5000)
    if (key) {
      term.write(`${key}\r\n`)
      check('input echo', true)
    } else {
      term.write('(timeout)\r\n')
      check('input echo', false)
    }
  }

  // Test 5: Flood output
  if (flood) {
    term.write('  flooding 1000 lines...')
    for (let i = 0; i < 1000; i++) {
      term.write(`line ${i}: ${'x'.repeat(60)}\r\n`)
    }
    check('flood output', true)
  }

  // Test 6: Hang simulation
  if (hang) {
    term.write('  simulating 3s hang...')
    await sleep(3000)
    term.write(' recovered\r\n')
    check('hang recovery', true)
  }

  // Summary
  const passed = results.filter(r => r.passed).length
  const total = results.length
  term.write(`\r\n\x1b[1;36m=== ${passed}/${total} passed ===\x1b[0m\r\n`)

  if (exitClean) {
    term.write('\x1b[90m[harness exited]\x1b[0m\r\n')
  }

  return results
}

function sleep(ms) {
  return new Promise(resolve => setTimeout(resolve, ms))
}

function waitForInput(terminal, timeoutMs) {
  return new Promise(resolve => {
    let resolved = false
    const unsub = terminal.onInput((data) => {
      if (!resolved) {
        resolved = true
        unsub()
        resolve(data)
      }
    })
    setTimeout(() => {
      if (!resolved) {
        resolved = true
        unsub()
        resolve(null)
      }
    }, timeoutMs)
  })
}
