/**
 * Web Worker for the v86 WASM component.
 *
 * Uses SharedArrayBuffer for stdin so the main thread can write
 * keystrokes while the synchronous run loop blocks this thread.
 */

let stdinRing = null
let pushStdinFn = null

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
  }
}

async function startMachine({ genDir, env, filesystem, initialStdin }) {
  try {
    self.postMessage({ type: 'status', msg: 'Loading component...' })

    // Create SharedArrayBuffer for stdin ring
    if (typeof SharedArrayBuffer !== 'undefined') {
      stdinRing = new SharedArrayBuffer(4096)
      // Zero the indices
      new Int32Array(stdinRing).fill(0)
      self.postMessage({ type: 'stdin-ring', ring: stdinRing })
    }

    const { loadMachine } = await import('./loader.js')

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
