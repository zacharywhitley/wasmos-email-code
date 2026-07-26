/**
 * End-to-end test for the Node worker-threads sync WebSocket bridge.
 *
 * Spins up:
 *   1. A local `ws` WebSocket server on 127.0.0.1 — echoes messages
 *      back so we can assert byte-for-byte round trips.
 *   2. A Node Worker that consumes the built dist: enables the sync
 *      WebSocket client, then drives Connection.open / send / recv /
 *      close on behalf of the test.
 *   3. The vitest main thread — installs `runWebsocketNodeMainHandler`
 *      on the worker, orchestrates the ops, and asserts.
 *
 * This is the "wasm-side lives in a worker; parent drives the real
 * async WebSocket" architecture the module docs describe, exercised
 * without an actual wasm engine in the loop.
 *
 * Requires `dist/` to be built (`npm run build`). Fixture bails
 * cleanly if dist is missing.
 */
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { existsSync } from 'node:fs'
import { Worker } from 'node:worker_threads'
import { afterAll, beforeAll, describe, expect, test } from 'vitest'
import { WebSocketServer, WebSocket as WsClient, type WebSocket as WsClientType } from 'ws'
import type { AddressInfo } from 'node:net'
import { runWebsocketNodeMainHandler } from '../src/node.js'

const here = dirname(fileURLToPath(import.meta.url))
const workerScript = resolve(here, 'fixtures', 'websocket-node-worker.mjs')
const distIndex = resolve(here, '..', 'dist', 'index.js')

const distReady = existsSync(distIndex)
const describeE2E = distReady ? describe : describe.skip

interface WorkerResultOk {
  type: 'result'
  id: number
  ok: true
  out: string
  frame?: { tag: 'text' | 'binary'; val: string | Uint8Array }
}
interface WorkerResultErr {
  type: 'result'
  id: number
  ok: false
  err: string
}
type WorkerResult = WorkerResultOk | WorkerResultErr

function callWorker(worker: Worker, id: number, op: unknown): Promise<WorkerResult> {
  return new Promise((resolvePromise, reject) => {
    const onMessage = (msg: unknown): void => {
      const m = msg as { type?: string; id?: number }
      if (m.type !== 'result' || m.id !== id) return
      worker.off('message', onMessage)
      worker.off('error', onError)
      resolvePromise(msg as WorkerResult)
    }
    const onError = (err: Error): void => {
      worker.off('message', onMessage)
      worker.off('error', onError)
      reject(err)
    }
    worker.on('message', onMessage)
    worker.on('error', onError)
    worker.postMessage({ type: 'call', id, op })
  })
}

function awaitReady(worker: Worker): Promise<void> {
  return new Promise((resolvePromise, reject) => {
    const onMessage = (msg: unknown): void => {
      const m = msg as { type?: string; ok?: boolean; err?: string }
      if (m.type !== 'ready') return
      worker.off('message', onMessage)
      worker.off('error', onError)
      if (m.ok) resolvePromise()
      else reject(new Error(`worker startup failed: ${m.err}`))
    }
    const onError = (err: Error): void => {
      worker.off('message', onMessage)
      worker.off('error', onError)
      reject(err)
    }
    worker.on('message', onMessage)
    worker.on('error', onError)
  })
}

describeE2E('wasmos:host/websocket Node worker end-to-end', () => {
  let wss: WebSocketServer
  let baseUrl: string
  let worker: Worker
  let stopHandler: () => void
  // Track the most-recent server-side socket so tests can push frames
  // at will.
  let lastServerSocket: WsClientType | null = null
  const serverMessages: Array<string | Buffer> = []

  beforeAll(async () => {
    wss = new WebSocketServer({ host: '127.0.0.1', port: 0 })
    await new Promise<void>((r) => wss.once('listening', () => r()))
    const port = (wss.address() as AddressInfo).port
    baseUrl = `ws://127.0.0.1:${port}`
    wss.on('connection', (sock) => {
      lastServerSocket = sock
      sock.on('message', (data) => {
        // `ws` passes Buffer for binary, string for text via
        // isBinary flag; normalize into serverMessages.
        serverMessages.push(data as Buffer | string)
      })
    })

    worker = new Worker(workerScript)
    // Inject the `ws` package's client — Node has a global WebSocket
    // since v22 but the WebSocketServer needs the `ws` package
    // regardless, so we might as well use it on both sides for
    // symmetry.
    stopHandler = runWebsocketNodeMainHandler(worker, {
      WebSocket: WsClient as unknown as import('../src/websocket-protocol.js').WebsocketCtor,
    })
    await awaitReady(worker)
  }, 30_000)

  afterAll(async () => {
    stopHandler?.()
    await worker?.terminate()
    await new Promise<void>((r) => wss.close(() => r()))
  })

  test('open + send text + server-echo recv round trip', async () => {
    serverMessages.length = 0
    lastServerSocket = null

    const r1 = await callWorker(worker, 1, {
      kind: 'open',
      local: 'a',
      url: `${baseUrl}/`,
    })
    expect(r1.ok).toBe(true)
    // Give the server a beat to see the connection.
    await new Promise((r) => setTimeout(r, 30))
    expect(lastServerSocket).not.toBeNull()

    // Send from the wasm-worker side.
    const r2 = await callWorker(worker, 2, {
      kind: 'send',
      local: 'a',
      frame: { tag: 'text', val: 'hello server' },
    })
    expect(r2.ok).toBe(true)

    // Wait until the server's on-message handler observes the frame.
    for (let i = 0; i < 100 && serverMessages.length === 0; i++) {
      await new Promise((r) => setTimeout(r, 10))
    }
    expect(serverMessages.length).toBe(1)
    const msg = serverMessages[0]
    // `ws` gives Buffer even for text unless we've configured otherwise;
    // decode for the assert.
    const asText = typeof msg === 'string' ? msg : (msg as Buffer).toString('utf8')
    expect(asText).toBe('hello server')

    // Server pushes back — the wasm side's recv should return it.
    lastServerSocket!.send('echo: hello server')
    const r3 = await callWorker(worker, 3, { kind: 'recv', local: 'a' })
    expect(r3.ok).toBe(true)
    if (!r3.ok) return
    expect(r3.frame?.tag).toBe('text')
    if (r3.frame?.tag === 'text') expect(r3.frame.val).toBe('echo: hello server')

    // Clean close.
    const r4 = await callWorker(worker, 4, {
      kind: 'close',
      local: 'a',
      code: 1000,
    })
    expect(r4.ok).toBe(true)
  }, 15_000)

  test('binary frame round trip byte-for-byte', async () => {
    const payload = new Uint8Array(512)
    for (let i = 0; i < payload.length; i++) payload[i] = (i * 7 + 3) & 0xff

    await callWorker(worker, 10, {
      kind: 'open',
      local: 'b',
      url: `${baseUrl}/`,
    })
    // Wait for the server-side socket to attach.
    for (let i = 0; i < 50 && !lastServerSocket; i++) {
      await new Promise((r) => setTimeout(r, 10))
    }
    // Grab the server socket that corresponds to THIS open (the last one).
    const sock = [...wss.clients][wss.clients.size - 1]!

    // Register an echo of binary frames so we assert both directions.
    const seen: Buffer[] = []
    sock.on('message', (d) => seen.push(d as Buffer))
    await callWorker(worker, 11, {
      kind: 'send',
      local: 'b',
      frame: { tag: 'binary', val: payload },
    })
    for (let i = 0; i < 100 && seen.length === 0; i++) {
      await new Promise((r) => setTimeout(r, 10))
    }
    expect(seen[0]!.length).toBe(payload.length)
    for (let i = 0; i < payload.length; i++) {
      expect(seen[0]![i]).toBe(payload[i])
    }

    // Send back a distinct binary blob and recv it.
    const respBytes = new Uint8Array(300)
    for (let i = 0; i < respBytes.length; i++) respBytes[i] = (i * 13 + 1) & 0xff
    sock.send(respBytes)
    const r = await callWorker(worker, 12, { kind: 'recv', local: 'b' })
    expect(r.ok).toBe(true)
    if (!r.ok) return
    expect(r.frame?.tag).toBe('binary')
    if (r.frame?.tag === 'binary') {
      expect(r.frame.val.length).toBe(respBytes.length)
      for (let i = 0; i < respBytes.length; i++) {
        expect((r.frame.val as Uint8Array)[i]).toBe(respBytes[i])
      }
    }

    await callWorker(worker, 13, { kind: 'close', local: 'b', code: 1000 })
  }, 15_000)

  test('invalid URL scheme lands as invalid-argument on open', async () => {
    const r = await callWorker(worker, 20, {
      kind: 'open',
      local: 'c',
      url: 'http://127.0.0.1/not-ws',
    })
    expect(r.ok).toBe(false)
    if (r.ok) return
    expect(r.err.toLowerCase()).toMatch(/invalid|ws:|wss:/)
  })

  test('recv after server-side close surfaces a terminal error', async () => {
    await callWorker(worker, 30, {
      kind: 'open',
      local: 'd',
      url: `${baseUrl}/`,
    })
    // Give the server-side socket time to attach.
    for (let i = 0; i < 50; i++) {
      if (wss.clients.size > 0) break
      await new Promise((r) => setTimeout(r, 10))
    }
    // Close from the server side. Use terminate() rather than close(1006, …) —
    // 1006 is reserved by RFC 6455 and `ws` refuses to send it explicitly;
    // terminate() forcibly closes without sending a close frame so the client
    // observes an abnormal close (code 1006 on the receive side).
    const sock = [...wss.clients][wss.clients.size - 1]!
    sock.terminate()
    // Small wait so the close propagates.
    await new Promise((r) => setTimeout(r, 50))
    const r = await callWorker(worker, 31, { kind: 'recv', local: 'd' })
    expect(r.ok).toBe(false)
    if (r.ok) return
    expect(r.err.toLowerCase()).toMatch(/closed|network/)
  }, 10_000)

  test('two concurrent connections are independent', async () => {
    await callWorker(worker, 40, {
      kind: 'open',
      local: 'e1',
      url: `${baseUrl}/`,
    })
    await callWorker(worker, 41, {
      kind: 'open',
      local: 'e2',
      url: `${baseUrl}/`,
    })
    // Grab the two most-recent server sockets.
    const socks = [...wss.clients].slice(-2)
    expect(socks.length).toBe(2)
    // Push a distinct message to each.
    socks[0]!.send('from-socket-0')
    socks[1]!.send('from-socket-1')
    const rA = await callWorker(worker, 42, { kind: 'recv', local: 'e1' })
    const rB = await callWorker(worker, 43, { kind: 'recv', local: 'e2' })
    expect(rA.ok).toBe(true)
    expect(rB.ok).toBe(true)
    // The mapping of local ids to sockets depends on the server's
    // acceptance order — assert set-equality instead.
    const received = [
      rA.ok && rA.frame?.tag === 'text' ? rA.frame.val : '',
      rB.ok && rB.frame?.tag === 'text' ? rB.frame.val : '',
    ].sort()
    expect(received).toEqual(['from-socket-0', 'from-socket-1'])
    await callWorker(worker, 44, { kind: 'close', local: 'e1', code: 1000 })
    await callWorker(worker, 45, { kind: 'close', local: 'e2', code: 1000 })
  }, 15_000)
})
