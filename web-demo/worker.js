/**
 * Web Worker for the v86 WASM component.
 *
 * Uses SharedArrayBuffer for stdin so the main thread can write
 * keystrokes while the synchronous run loop blocks this thread.
 */

let stdinRing = null
let pushStdinFn = null
let machineInstance = null  // reference to the loaded machine (has readFile)

self.onerror = (e) => {
  self.postMessage({ type: 'error', message: `Worker parse error: ${e.message} at ${e.filename}:${e.lineno}:${e.colno}` })
}

self.onmessage = async (e) => {
  const msg = e.data
  if (msg.type === 'start') {
    await startMachine(msg)
  } else if (msg.type === 'stdin') {
    // Fallback for environments without SAB
    if (pushStdinFn) pushStdinFn(msg.data)
  } else if (msg.type === 'read-file') {
    // Read a file from the in-memory WASI filesystem (includes writes)
    if (machineInstance) {
      const data = machineInstance.readFile(msg.path)
      if (data) {
        const copy = new Uint8Array(data.length)
        copy.set(data)
        self.postMessage({ type: 'file-data', path: msg.path, requestId: msg.requestId, data: copy }, [copy.buffer])
      } else {
        self.postMessage({ type: 'file-data', path: msg.path, requestId: msg.requestId, data: null })
      }
    } else {
      self.postMessage({ type: 'file-data', path: msg.path, requestId: msg.requestId, data: null })
    }
  }
}

async function startMachine({ genDir, env, filesystem, initialStdin }) {
  try {
    const t0 = performance.now()
    self.postMessage({ type: 'status', msg: 'Loading component...' })

    // Create SharedArrayBuffer for stdin ring
    if (typeof SharedArrayBuffer !== 'undefined') {
      stdinRing = new SharedArrayBuffer(4096)
      // Zero the indices
      new Int32Array(stdinRing).fill(0)
      self.postMessage({ type: 'stdin-ring', ring: stdinRing })
    }

    const { loadMachine } = await import('./loader.js')
    self.postMessage({ type: 'stderr', text: `[timing] loader import: ${(performance.now() - t0).toFixed(0)}ms\n` })

    const t1 = performance.now()
    const machine = await loadMachine({
      genDir,
      env,
      filesystem,
      stdinRing,
      initialStdin,
      onStdout: (text) => self.postMessage({ type: 'stdout', text }),
      onStderr: (text) => self.postMessage({ type: 'stderr', text }),
      onStdinReady: (fn) => { pushStdinFn = fn },
    })
    machineInstance = machine
    self.postMessage({ type: 'stderr', text: `[timing] loadMachine: ${(performance.now() - t1).toFixed(0)}ms (total: ${(performance.now() - t0).toFixed(0)}ms)\n` })

    self.postMessage({ type: 'status', msg: 'Running...' })
    try {
      await machine.run()
      self.postMessage({ type: 'exit', code: 0 })
    } catch (err) {
      if (err.message?.includes('unreachable')) {
        self.postMessage({ type: 'exit', code: 0 })
      } else {
        self.postMessage({ type: 'error', message: err.message })
      }
    }
  } catch (err) {
    self.postMessage({ type: 'error', message: `${err.message}\n${err.stack || ''}\nFile: ${err.sourceURL || err.fileName || 'unknown'}:${err.line || err.lineNumber || '?'}` })
  }
}
