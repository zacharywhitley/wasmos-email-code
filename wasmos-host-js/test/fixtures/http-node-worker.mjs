/**
 * Wasm-side worker fixture for `test/http-node.test.ts`.
 *
 * Runs in a `node:worker_threads` Worker. Enables the real synchronous
 * `wasmos:host/http` fetch impl (which speaks the SAB protocol to the
 * parent), then listens for `{type: 'call', req}` messages from the
 * test, invokes `fetch(req)` synchronously, and posts the result (or
 * caught error) back to the test.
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
const distNode = resolve(here, '..', '..', 'dist', 'node.js')

if (!existsSync(distIndex) || !existsSync(distNode)) {
  parentPort.postMessage({
    type: 'ready',
    ok: false,
    err: `dist/ missing (${distIndex}); run \`npm run build\` first`,
  })
  process.exit(1)
}

const { makeHttpImports } = await import(distIndex)
const { enableHttpForNodeWorker } = await import(distNode)

enableHttpForNodeWorker({ bufferBytes: 256 * 1024 })

const { fetch } = makeHttpImports()

parentPort.on('message', (msg) => {
  if (msg?.type !== 'call') return
  const { id, req } = msg
  try {
    const resp = fetch(req)
    parentPort.postMessage({ type: 'result', id, ok: true, resp })
  } catch (e) {
    parentPort.postMessage({
      type: 'result',
      id,
      ok: false,
      err: e instanceof Error ? e.message : String(e),
    })
  }
})

parentPort.postMessage({ type: 'ready', ok: true })
