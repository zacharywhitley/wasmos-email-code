/**
 * Web Worker that runs the v86 WASM component off the main thread.
 *
 * Messages:
 *   main → worker: { type: 'start', genDir, env, filesystem }
 *   main → worker: { type: 'stdin', data }  (Uint8Array or string)
 *   worker → main: { type: 'stdout', text }
 *   worker → main: { type: 'stderr', text }
 *   worker → main: { type: 'status', msg }
 *   worker → main: { type: 'exit', code }
 *   worker → main: { type: 'error', message }
 */

self.onmessage = async (e) => {
  const msg = e.data
  if (msg.type === 'start') {
    await startMachine(msg)
  } else if (msg.type === 'stdin') {
    if (pushStdinFn) {
      pushStdinFn(msg.data)
    }
  }
}

let pushStdinFn = null

async function startMachine({ genDir, env, filesystem }) {
  try {
    self.postMessage({ type: 'status', msg: 'Loading component...' })

    // Import loader.js
    const { loadMachine } = await import('./loader.js')

    const machine = await loadMachine({
      genDir,
      env,
      filesystem,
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
    self.postMessage({ type: 'error', message: err.message })
  }
}
