/**
 * End-to-end test for the Node worker-threads sync HTTP bridge.
 *
 * Spins up:
 *   1. A local Node http server (the "backend") — echoes headers and
 *      body so we can assert byte-for-byte round trips.
 *   2. A Node Worker that consumes the shared package: it calls
 *      `enableHttpForNodeWorker()`, then invokes the sync fetch impl
 *      wired into `makeHttpImports()`.
 *   3. The vitest main thread — installs `runHttpNodeMainHandler`
 *      on the worker, orchestrates the requests, and asserts.
 *
 * This is the "wasm-side lives in a worker; parent does the async
 * fetch" architecture the module docs describe, exercised without
 * an actual wasm engine in the loop. The wasm engine's role is just
 * to call the sync JS `fetch(req)` — which is exactly what the
 * worker fixture does.
 *
 * Requires `dist/` to be built (`npm run build`, which `prepare`
 * runs automatically on `npm install`). The fixture bails cleanly
 * with a helpful message if dist is missing.
 */
import http from 'node:http'
import type { AddressInfo } from 'node:net'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { existsSync } from 'node:fs'
import { Worker } from 'node:worker_threads'
import { afterAll, beforeAll, describe, expect, test } from 'vitest'
import { runHttpNodeMainHandler } from '../src/node.js'

const here = dirname(fileURLToPath(import.meta.url))
const workerScript = resolve(here, 'fixtures', 'http-node-worker.mjs')
const distIndex = resolve(here, '..', 'dist', 'index.js')

// If dist is missing (never built), skip the whole suite with a
// clear diagnostic. Building on the fly here would slow the whole
// test run and hide "did you forget to build?" issues.
const distReady = existsSync(distIndex)
const describeE2E = distReady ? describe : describe.skip

interface WorkerResultOk {
  type: 'result'
  id: number
  ok: true
  resp: {
    status: number
    headers: Array<[string, Uint8Array]>
    body: Uint8Array
  }
}
interface WorkerResultErr {
  type: 'result'
  id: number
  ok: false
  err: string
}
type WorkerResult = WorkerResultOk | WorkerResultErr

/** Send one request to the worker and await its posted result. */
function callWorker(worker: Worker, id: number, req: unknown): Promise<WorkerResult> {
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
    worker.postMessage({ type: 'call', id, req })
  })
}

/** Await the worker's initial 'ready' handshake. */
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

describeE2E('wasmos:host/http Node worker end-to-end', () => {
  let server: http.Server
  let baseUrl: string
  let worker: Worker
  let stopHandler: () => void
  // Latest server-observed request — populated per request so tests can
  // assert what the server actually saw (method, headers, body bytes).
  let lastSeen: {
    method?: string
    url?: string
    headers: Record<string, string | string[]>
    body: Buffer
  } | null = null

  beforeAll(async () => {
    server = http.createServer((req, res) => {
      const chunks: Buffer[] = []
      req.on('data', (c: Buffer) => chunks.push(c))
      req.on('end', () => {
        lastSeen = {
          method: req.method,
          url: req.url,
          headers: req.headers as Record<string, string | string[]>,
          body: Buffer.concat(chunks),
        }
        // Route handling by pathname.
        const url = new URL(req.url ?? '/', 'http://localhost')
        if (url.pathname === '/slow') {
          // Sleep server-side; used to exercise the AbortController path.
          const ms = Number(url.searchParams.get('ms') ?? '5000')
          setTimeout(() => {
            res.writeHead(200, { 'content-type': 'text/plain' })
            res.end('late')
          }, ms)
          return
        }
        if (url.pathname === '/binary') {
          const buf = Buffer.alloc(256)
          for (let i = 0; i < 256; i++) buf[i] = i
          res.writeHead(200, {
            'content-type': 'application/octet-stream',
            'x-len': String(buf.length),
          })
          res.end(buf)
          return
        }
        // Default: echo. Reflect the body in the response, mirror
        // headers under `x-echo-*`, and encode metadata as JSON in the
        // body when no body was sent.
        const echoHeaders: Record<string, string> = {
          'content-type': 'application/octet-stream',
          'x-echo-method': String(req.method ?? ''),
          'x-echo-url': String(req.url ?? ''),
        }
        for (const [k, v] of Object.entries(req.headers)) {
          if (k.startsWith('x-')) echoHeaders[`x-echo-${k}`] = String(v)
        }
        const respBody = Buffer.concat(chunks)
        res.writeHead(201, echoHeaders)
        res.end(respBody)
      })
    })
    await new Promise<void>((r) => server.listen(0, '127.0.0.1', r))
    const port = (server.address() as AddressInfo).port
    baseUrl = `http://127.0.0.1:${port}`

    worker = new Worker(workerScript)
    stopHandler = runHttpNodeMainHandler(worker)
    await awaitReady(worker)
  }, 30_000)

  afterAll(async () => {
    stopHandler?.()
    await worker?.terminate()
    await new Promise<void>((r) => server.close(() => r()))
  })

  test('GET round-trips status + headers + empty body', async () => {
    const result = await callWorker(worker, 1, {
      method: 'GET',
      url: `${baseUrl}/echo`,
      headers: [['x-marker', new TextEncoder().encode('one')]],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(result.ok).toBe(true)
    if (!result.ok) return
    expect(result.resp.status).toBe(201)
    // Server saw our custom header.
    expect(lastSeen?.method).toBe('GET')
    expect(lastSeen?.headers['x-marker']).toBe('one')
    // Response headers include the echoed request URL.
    const headerMap = new Map(
      result.resp.headers.map(([k, v]) => [k.toLowerCase(), new TextDecoder().decode(v)]),
    )
    expect(headerMap.get('x-echo-method')).toBe('GET')
    expect(headerMap.get('x-echo-url')).toBe('/echo')
    // Echo body — GETs don't carry a body, so this is empty.
    expect(result.resp.body.length).toBe(0)
  })

  test('POST round-trips a binary body byte-for-byte', async () => {
    const body = new Uint8Array(1024)
    for (let i = 0; i < body.length; i++) body[i] = (i * 7 + 3) & 0xff
    const result = await callWorker(worker, 2, {
      method: 'POST',
      url: `${baseUrl}/echo`,
      headers: [['x-thing', new TextEncoder().encode('yes')]],
      body,
      timeoutNs: 0n,
    })
    expect(result.ok).toBe(true)
    if (!result.ok) return
    // Server saw the whole body.
    expect(lastSeen?.body.length).toBe(body.length)
    for (let i = 0; i < body.length; i++) expect(lastSeen!.body[i]).toBe(body[i])
    // Response echoes the same bytes.
    expect(result.resp.body.length).toBe(body.length)
    for (let i = 0; i < body.length; i++) expect(result.resp.body[i]).toBe(body[i])
  })

  test('binary response with every byte value survives the round trip', async () => {
    const result = await callWorker(worker, 3, {
      method: 'GET',
      url: `${baseUrl}/binary`,
      headers: [],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(result.ok).toBe(true)
    if (!result.ok) return
    expect(result.resp.status).toBe(200)
    expect(result.resp.body.length).toBe(256)
    for (let i = 0; i < 256; i++) expect(result.resp.body[i]).toBe(i)
    const headerMap = new Map(
      result.resp.headers.map(([k, v]) => [k.toLowerCase(), new TextDecoder().decode(v)]),
    )
    expect(headerMap.get('x-len')).toBe('256')
  })

  test('timeout-ns triggers an abort with reasonable slop', async () => {
    const start = Date.now()
    // Server sleeps 5s; caller allows 200ms. Expect abort well
    // inside 5s (a few hundred ms of scheduler slop).
    const result = await callWorker(worker, 4, {
      method: 'GET',
      url: `${baseUrl}/slow?ms=5000`,
      headers: [],
      body: new Uint8Array(),
      timeoutNs: 200_000_000n, // 200 ms
    })
    const elapsed = Date.now() - start
    expect(result.ok).toBe(false)
    if (result.ok) return
    // Sentinel — adapter-wasm-cm will pattern-match "timed out" into
    // error-category::timeout.
    expect(result.err.toLowerCase()).toMatch(/timed out|timeout/)
    // Abort landed well inside the server's 5s sleep.
    expect(elapsed).toBeLessThan(3000)
  }, 10_000)

  test('invalid URL classifies as invalid-argument', async () => {
    const result = await callWorker(worker, 5, {
      method: 'GET',
      url: 'not-a-real-url',
      headers: [],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(result.ok).toBe(false)
    if (result.ok) return
    expect(result.err.toLowerCase()).toMatch(/invalid|url|parse/)
  })

  test('response too large surfaces ERR_TOO_LARGE through the throw', async () => {
    // Worker was built with bufferBytes = 256 KiB (see fixture).
    // Ask for a route that returns a 1 MiB response — well over.
    // The `/echo` route reflects the request body, so we send a
    // 300 KiB body: server echoes it verbatim, response overflows.
    const body = new Uint8Array(300 * 1024)
    for (let i = 0; i < body.length; i++) body[i] = (i * 13) & 0xff
    const result = await callWorker(worker, 6, {
      method: 'POST',
      url: `${baseUrl}/echo`,
      headers: [],
      body,
      timeoutNs: 0n,
    })
    expect(result.ok).toBe(false)
    if (result.ok) return
    expect(result.err.toLowerCase()).toMatch(/too large|bufferbytes/)
  })
})
