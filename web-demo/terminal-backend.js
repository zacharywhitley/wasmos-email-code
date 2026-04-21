/**
 * GW.1 — Terminal backend abstraction.
 *
 * Provides a stable interface so the web demo doesn't depend
 * directly on any specific terminal library. Backends:
 *   - XtermBackend (current, using xterm.js)
 *   - GhosttyWebBackend (new, using ghostty-web)
 *
 * The demo code only interacts through this interface.
 */

// ---- Interface contract (documented, not enforced by JS) ----
//
// A DemoTerminalBackend must provide:
//   mount(container: HTMLElement): Promise<void>
//   dispose(): void
//   write(data: Uint8Array | string): void
//   writeln(text: string): void
//   clear(): void
//   focus(): void
//   onInput(cb: (data: string) => void): () => void  // returns unsubscribe
//   onResize(cb: (size: {cols, rows}) => void): () => void
//   cols: number
//   rows: number

// ---- Xterm.js Backend ----

export class XtermBackend {
  constructor(options = {}) {
    this._options = {
      cursorBlink: true,
      fontSize: 14,
      fontFamily: '"JetBrains Mono", "Fira Code", monospace',
      theme: {
        background: '#1a1a2e',
        foreground: '#e0e0e0',
        cursor: '#533483',
      },
      ...options,
    }
    this._terminal = null
    this._fitAddon = null
    this._inputCbs = []
    this._resizeCbs = []
    this._resizeObserver = null
  }

  get cols() { return this._terminal?.cols ?? 80 }
  get rows() { return this._terminal?.rows ?? 24 }
  get name() { return 'xterm' }

  async mount(container) {
    const { Terminal } = await import('https://cdn.jsdelivr.net/npm/xterm@5.3.0/+esm')
    const { FitAddon } = await import('https://cdn.jsdelivr.net/npm/xterm-addon-fit@0.8.0/+esm')

    this._terminal = new Terminal(this._options)
    this._fitAddon = new FitAddon()
    this._terminal.loadAddon(this._fitAddon)
    this._terminal.open(container)
    this._fitAddon.fit()

    // Route input
    this._terminal.onData((data) => {
      for (const cb of this._inputCbs) cb(data)
    })

    // Resize handling
    this._resizeObserver = new ResizeObserver(() => {
      this._fitAddon.fit()
      const size = { cols: this._terminal.cols, rows: this._terminal.rows }
      for (const cb of this._resizeCbs) cb(size)
    })
    this._resizeObserver.observe(container)
  }

  dispose() {
    if (this._resizeObserver) {
      this._resizeObserver.disconnect()
      this._resizeObserver = null
    }
    if (this._terminal) {
      this._terminal.dispose()
      this._terminal = null
    }
  }

  write(data) {
    if (this._terminal) this._terminal.write(data)
  }

  writeln(text) {
    if (this._terminal) this._terminal.writeln(text)
  }

  clear() {
    if (this._terminal) this._terminal.clear()
  }

  focus() {
    if (this._terminal) this._terminal.focus()
  }

  onInput(cb) {
    this._inputCbs.push(cb)
    return () => {
      const idx = this._inputCbs.indexOf(cb)
      if (idx >= 0) this._inputCbs.splice(idx, 1)
    }
  }

  onResize(cb) {
    this._resizeCbs.push(cb)
    return () => {
      const idx = this._resizeCbs.indexOf(cb)
      if (idx >= 0) this._resizeCbs.splice(idx, 1)
    }
  }
}

// ---- Ghostty-web Backend (placeholder — requires ghostty-web package) ----

export class GhosttyWebBackend {
  constructor(options = {}) {
    this._options = options
    this._instance = null
    this._inputCbs = []
    this._resizeCbs = []
    this._container = null
  }

  get cols() { return this._instance?.cols ?? 80 }
  get rows() { return this._instance?.rows ?? 24 }
  get name() { return 'ghostty' }

  async mount(container) {
    this._container = container

    // Dynamic import of ghostty-web
    // Expected: npm package or local build that exports a Terminal-like class
    try {
      const ghostty = await import('./ghostty-web/index.js')
      this._instance = new ghostty.Terminal({
        ...this._options,
        parent: container,
      })

      // Wire input
      if (this._instance.onInput) {
        this._instance.onInput((data) => {
          for (const cb of this._inputCbs) cb(data)
        })
      }

      // Wire resize
      if (this._instance.onResize) {
        this._instance.onResize((size) => {
          for (const cb of this._resizeCbs) cb(size)
        })
      }
    } catch (e) {
      console.error('[ghostty] Failed to load ghostty-web:', e.message)
      throw new Error(`Ghostty-web initialization failed: ${e.message}`)
    }
  }

  dispose() {
    if (this._instance?.dispose) this._instance.dispose()
    this._instance = null
  }

  write(data) {
    if (this._instance) this._instance.write(data)
  }

  writeln(text) {
    // ghostty-web may not have writeln — emulate with write + CRLF
    this.write(text + '\r\n')
  }

  clear() {
    if (this._instance?.clear) this._instance.clear()
    else this.write('\x1b[2J\x1b[H') // CSI erase + home
  }

  focus() {
    if (this._instance?.focus) this._instance.focus()
  }

  onInput(cb) {
    this._inputCbs.push(cb)
    return () => {
      const idx = this._inputCbs.indexOf(cb)
      if (idx >= 0) this._inputCbs.splice(idx, 1)
    }
  }

  onResize(cb) {
    this._resizeCbs.push(cb)
    return () => {
      const idx = this._resizeCbs.indexOf(cb)
      if (idx >= 0) this._resizeCbs.splice(idx, 1)
    }
  }
}

// ---- Factory ----

/**
 * Create a terminal backend by name.
 * @param {'auto'|'xterm'|'ghostty'} name
 * @param {Object} options
 * @returns {XtermBackend|GhosttyWebBackend}
 */
export function createBackend(name = 'auto', options = {}) {
  if (name === 'ghostty') {
    return new GhosttyWebBackend(options)
  }
  if (name === 'auto') {
    // Try ghostty first, fall back to xterm
    // For now, default to xterm since ghostty-web needs explicit setup
    return new XtermBackend(options)
  }
  return new XtermBackend(options)
}
