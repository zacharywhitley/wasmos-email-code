/**
 * Wasm-side worker fixture for `test/http-browser.test.ts`.
 *
 * Runs in a `node:worker_threads.Worker` — Node stands in for the
 * browser's dedicated Web Worker. Awaits an `{type: 'init', port}`
 * handshake from the test carrying a MessagePort (the far end of a
 * MessageChannel whose other end is serviced by
 * `runHttpBrowserFetchWorker` on the vitest main thread). Enables the
 * browser sync fetch impl bound to that port, then listens for
 * `{type: 'call', req}` messages, invokes `fetch(req)` synchronously
 * (blocking on Atomics.wait), and posts the result back.
 *
 * Imports the built `dist/` — vitest can't transpile Node-worker
 * scripts on the fly, and `npm test` runs after `npm run build`
 * (which prepare/prepublishOnly also invoke).
 */
import { parentPort } from 'node:worker_threads'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { existsSync } from 'node:fs'

const here = dirname(fileURLToPath(import.meta.url))
const distIndex = resolve(here, '..', '..', 'dist', 'index.js')
const distBrowser = resolve(here, '..', '..', 'dist', 'browser.js')

if (!existsSync(distIndex) || !existsSync(distBrowser)) {
  parentPort.postMessage({
    type: 'ready',
    ok: false,
    err: `dist/ missing (${distBrowser}); run \`npm run build\` first`,
  })
  process.exit(1)
}

const { makeHttpImports } = await import(distIndex)
const { enableHttpForBrowserWorker } = await import(distBrowser)

let fetchFn = null

parentPort.on('message', (msg) => {
  if (msg?.type === 'init' && msg?.port) {
    try {
      enableHttpForBrowserWorker({ port: msg.port, bufferBytes: 256 * 1024 })
      fetchFn = makeHttpImports().fetch
      parentPort.postMessage({ type: 'ready', ok: true })
    } catch (e) {
      parentPort.postMessage({
        type: 'ready',
        ok: false,
        err: e instanceof Error ? e.message : String(e),
      })
    }
    return
  }
  if (msg?.type === 'call') {
    const { id, req } = msg
    if (!fetchFn) {
      parentPort.postMessage({
        type: 'result',
        id,
        ok: false,
        err: 'wasm worker fixture: init message never arrived',
      })
      return
    }
    try {
      const resp = fetchFn(req)
      parentPort.postMessage({ type: 'result', id, ok: true, resp })
    } catch (e) {
      parentPort.postMessage({
        type: 'result',
        id,
        ok: false,
        err: e instanceof Error ? e.message : String(e),
      })
    }
  }
})
