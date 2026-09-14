/**
 * Wasm-side worker fixture for `test/websocket-node.test.ts`.
 *
 * Runs in a `node:worker_threads` Worker. Enables the real synchronous
 * `wasmos:host/websocket` client (which speaks the SAB protocol to the
 * parent), then listens for orchestration messages from the test and
 * drives the sync Connection API.
 *
 * Imports the built `dist/` — vitest can't transpile Node-worker
 * scripts on the fly, and `npm test` runs after `npm run build`.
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
    err: `dist/ missing (${distNode}); run \`npm run build\` first`,
  })
  process.exit(1)
}

const { makeHostJsImports } = await import(distIndex)
const { enableWebsocketForNodeWorker } = await import(distNode)

enableWebsocketForNodeWorker({ bufferBytes: 256 * 1024 })

const imports = makeHostJsImports()
const { Connection } = imports['wasmos:host/websocket']

// Track open connections by test-supplied id so multiple round trips
// can share the fixture without stomping.
const conns = new Map()

parentPort.on('message', (msg) => {
  if (msg?.type !== 'call') return
  const { id, op } = msg
  try {
    switch (op.kind) {
      case 'open': {
        const conn = Connection.open(op.url, op.subprotocols, op.headers)
        conns.set(op.local, conn)
        parentPort.postMessage({ type: 'result', id, ok: true, out: 'opened' })
        return
      }
      case 'send': {
        const c = conns.get(op.local)
        if (!c) throw new Error(`no local conn id ${op.local}`)
        c.send(op.frame)
        parentPort.postMessage({ type: 'result', id, ok: true, out: 'sent' })
        return
      }
      case 'recv': {
        const c = conns.get(op.local)
        if (!c) throw new Error(`no local conn id ${op.local}`)
        const frame = c.recv()
        // Copy Uint8Array to a fresh array so it survives postMessage
        // structured clone as-is.
        parentPort.postMessage({
          type: 'result',
          id,
          ok: true,
          out: 'received',
          frame,
        })
        return
      }
      case 'close': {
        const c = conns.get(op.local)
        if (!c) throw new Error(`no local conn id ${op.local}`)
        c.close(op.code, op.reason)
        conns.delete(op.local)
        parentPort.postMessage({ type: 'result', id, ok: true, out: 'closed' })
        return
      }
      default:
        throw new Error(`unknown op ${op.kind}`)
    }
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
