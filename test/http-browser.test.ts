/**
 * Tests for the browser Web-Worker + SAB transport.
 *
 * Real browser testing needs Playwright / headless-chrome (which
 * we don't have here). Instead, we exercise the transport on Node
 * using stand-ins for the browser primitives it needs:
 *
 *   - `SharedArrayBuffer` + `Atomics` — Node has both natively.
 *   - `MessagePort` — Node's global `MessageChannel` (since v15)
 *     produces DOM-compatible ports that support `addEventListener`
 *     and `removeEventListener`. That's exactly the shape the
 *     browser transport expects.
 *   - `Worker` — for the wasm-side round-trip we spawn a
 *     `node:worker_threads.Worker` (its `postMessage` shape is
 *     identical enough), which lets `Atomics.wait` block a real
 *     other thread while the fetch worker (on the vitest main
 *     thread) services the request.
 *
 * The protocol wire format itself is covered by
 * `http-protocol.test.ts`; here we focus on the topology — that
 * `runHttpBrowserFetchWorker` correctly wires an incoming port,
 * services envelopes, encodes responses, and honors timeouts /
 * error taxonomy.
 *
 * Requires `dist/` to be built (`npm run build`) for the wasm-worker
 * round-trip test; the fixture bails cleanly with a helpful message
 * if dist is missing.
 */
import http from 'node:http'
import type { AddressInfo } from 'node:net'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { existsSync } from 'node:fs'
import { Worker } from 'node:worker_threads'
import { afterAll, afterEach, beforeAll, describe, expect, test } from 'vitest'
import { runHttpBrowserFetchWorker } from '../src/browser.js'
import {
  CTRL_ERR_CODE,
  CTRL_SIGNAL,
  CTRL_SLOTS,
  DEFAULT_BUFFER_BYTES,
  ERR_OK,
  ERR_TIMEOUT,
  ERR_INVALID_ARG,
  ERR_TOO_LARGE,
  SIGNAL_READY,
  decodeResponse,
} from '../src/http-protocol.js'

const here = dirname(fileURLToPath(import.meta.url))
const wasmWorkerScript = resolve(here, 'fixtures', 'http-browser-wasm-worker.mjs')
const distIndex = resolve(here, '..', 'dist', 'index.js')
const distBrowser = resolve(here, '..', 'dist', 'browser.js')

// -----------------------------------------------------------------------------
// Fetch-worker service tests — drive the handler side directly using
// Node's global MessageChannel (DOM-compatible ports). No wasm worker,
// no Atomics.wait blocking; we assert what the handler wrote into the
// SAB after servicing each request.
// -----------------------------------------------------------------------------

/** Wait until the SAB signal flips to SIGNAL_READY, or reject on deadline. */
function awaitReady(sab: SharedArrayBuffer, timeoutMs = 2000): Promise<void> {
  return new Promise((resolvePromise, reject) => {
    const start = Date.now()
    const check = (): void => {
      const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
      if (Atomics.load(ctrl, CTRL_SIGNAL) === SIGNAL_READY) {
        resolvePromise()
        return
      }
      if (Date.now() - start > timeoutMs) {
        reject(new Error(`SAB signal never flipped within ${timeoutMs}ms`))
        return
      }
      setTimeout(check, 5)
    }
    check()
  })
}

describe('runHttpBrowserFetchWorker (protocol-level, mocked port)', () => {
  const stops: Array<() => void> = []

  afterEach(() => {
    while (stops.length) stops.pop()!()
  })

  test('services a successful fetch and encodes the response into the SAB', async () => {
    const { port1, port2 } = new MessageChannel()
    const bodyText = 'hello browser world'
    const fakeFetch = async (
      _url: string | URL | Request,
      _init?: RequestInit,
    ): Promise<Response> => {
      return new Response(bodyText, {
        status: 201,
        headers: {
          'content-type': 'text/plain',
          'x-marker': 'ok',
        },
      })
    }
    stops.push(
      runHttpBrowserFetchWorker({
        port: port2 as unknown as MessagePort,
        fetch: fakeFetch as unknown as typeof fetch,
      }),
    )
    const sab = new SharedArrayBuffer(64 * 1024)
    port1.postMessage({
      __wasmosHttp: 'fetch',
      sab,
      req: {
        method: 'GET',
        url: 'https://example.test/foo',
        headers: [] as [string, Uint8Array][],
        body: new Uint8Array(),
        timeoutNs: 0n,
      },
    })
    await awaitReady(sab)
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
    expect(ctrl[CTRL_ERR_CODE]).toBe(ERR_OK)
    const decoded = decodeResponse(sab)
    expect(decoded.status).toBe(201)
    const headerMap = new Map(
      decoded.headers.map(([k, v]) => [k.toLowerCase(), new TextDecoder().decode(v)]),
    )
    expect(headerMap.get('content-type')).toBe('text/plain')
    expect(headerMap.get('x-marker')).toBe('ok')
    expect(new TextDecoder().decode(decoded.body)).toBe(bodyText)
  })

  test('POST binary body reaches the injected fetch verbatim', async () => {
    const { port1, port2 } = new MessageChannel()
    const body = new Uint8Array(300)
    for (let i = 0; i < body.length; i++) body[i] = (i * 11 + 5) & 0xff
    let observedBody: Uint8Array | undefined
    let observedMethod: string | undefined
    const fakeFetch = async (
      _url: string | URL | Request,
      init?: RequestInit,
    ): Promise<Response> => {
      observedMethod = init?.method
      const bi = init?.body
      if (bi instanceof Uint8Array) observedBody = bi
      else if (bi instanceof ArrayBuffer) observedBody = new Uint8Array(bi)
      return new Response(new Uint8Array([9, 8, 7]), { status: 200 })
    }
    stops.push(
      runHttpBrowserFetchWorker({
        port: port2 as unknown as MessagePort,
        fetch: fakeFetch as unknown as typeof fetch,
      }),
    )
    const sab = new SharedArrayBuffer(16 * 1024)
    port1.postMessage({
      __wasmosHttp: 'fetch',
      sab,
      req: {
        method: 'POST',
        url: 'https://example.test/echo',
        headers: [] as [string, Uint8Array][],
        body,
        timeoutNs: 0n,
      },
    })
    await awaitReady(sab)
    expect(observedMethod).toBe('POST')
    expect(observedBody).toBeDefined()
    expect(observedBody!.length).toBe(body.length)
    for (let i = 0; i < body.length; i++) expect(observedBody![i]).toBe(body[i])
    const decoded = decodeResponse(sab)
    expect(Array.from(decoded.body)).toEqual([9, 8, 7])
  })

  test('GET with a body drops the body (Fetch spec forbids it)', async () => {
    const { port1, port2 } = new MessageChannel()
    let observedBody: unknown
    const fakeFetch = async (
      _url: string | URL | Request,
      init?: RequestInit,
    ): Promise<Response> => {
      observedBody = init?.body
      return new Response('', { status: 204 })
    }
    stops.push(
      runHttpBrowserFetchWorker({
        port: port2 as unknown as MessagePort,
        fetch: fakeFetch as unknown as typeof fetch,
      }),
    )
    const sab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosHttp: 'fetch',
      sab,
      req: {
        method: 'GET',
        url: 'https://example.test/thing',
        headers: [] as [string, Uint8Array][],
        body: new TextEncoder().encode('should be dropped'),
        timeoutNs: 0n,
      },
    })
    await awaitReady(sab)
    expect(observedBody).toBeUndefined()
  })

  test('rejectRequest hook lands ERR_INVALID_ARG without calling fetch', async () => {
    const { port1, port2 } = new MessageChannel()
    let fetchCalled = false
    const fakeFetch = async (): Promise<Response> => {
      fetchCalled = true
      return new Response('', { status: 200 })
    }
    stops.push(
      runHttpBrowserFetchWorker({
        port: port2 as unknown as MessagePort,
        fetch: fakeFetch as unknown as typeof fetch,
        rejectRequest: (req) =>
          req.url.startsWith('https://blocked/') ? 'blocked-by-policy' : null,
      }),
    )
    const sab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosHttp: 'fetch',
      sab,
      req: {
        method: 'GET',
        url: 'https://blocked/thing',
        headers: [] as [string, Uint8Array][],
        body: new Uint8Array(),
        timeoutNs: 0n,
      },
    })
    await awaitReady(sab)
    expect(fetchCalled).toBe(false)
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
    expect(ctrl[CTRL_ERR_CODE]).toBe(ERR_INVALID_ARG)
    expect(() => decodeResponse(sab)).toThrow(/blocked-by-policy/)
  })

  test('AbortController-triggered timeout writes ERR_TIMEOUT', async () => {
    const { port1, port2 } = new MessageChannel()
    // Fake fetch honors AbortSignal — never resolves unless aborted.
    const fakeFetch = async (
      _url: string | URL | Request,
      init?: RequestInit,
    ): Promise<Response> => {
      return await new Promise<Response>((_res, reject) => {
        const sig = init?.signal
        sig?.addEventListener('abort', () => {
          const reason = (sig as AbortSignal & { reason?: unknown }).reason
          reject(reason ?? new DOMException('aborted', 'AbortError'))
        })
      })
    }
    stops.push(
      runHttpBrowserFetchWorker({
        port: port2 as unknown as MessagePort,
        fetch: fakeFetch as unknown as typeof fetch,
      }),
    )
    const sab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosHttp: 'fetch',
      sab,
      req: {
        method: 'GET',
        url: 'https://slow.test/x',
        headers: [] as [string, Uint8Array][],
        body: new Uint8Array(),
        timeoutNs: 100_000_000n, // 100 ms
      },
    })
    await awaitReady(sab, 3000)
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
    expect(ctrl[CTRL_ERR_CODE]).toBe(ERR_TIMEOUT)
    expect(() => decodeResponse(sab)).toThrow(/timed out|timeout/i)
  })

  test('response larger than the SAB surfaces ERR_TOO_LARGE', async () => {
    const { port1, port2 } = new MessageChannel()
    // Give a tiny SAB and a much-bigger fetch response.
    const big = new Uint8Array(4096)
    for (let i = 0; i < big.length; i++) big[i] = i & 0xff
    const fakeFetch = async (): Promise<Response> =>
      new Response(big, { status: 200 })
    stops.push(
      runHttpBrowserFetchWorker({
        port: port2 as unknown as MessagePort,
        fetch: fakeFetch as unknown as typeof fetch,
      }),
    )
    const sab = new SharedArrayBuffer(512)
    port1.postMessage({
      __wasmosHttp: 'fetch',
      sab,
      req: {
        method: 'GET',
        url: 'https://example.test/big',
        headers: [] as [string, Uint8Array][],
        body: new Uint8Array(),
        timeoutNs: 0n,
      },
    })
    await awaitReady(sab)
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
    expect(ctrl[CTRL_ERR_CODE]).toBe(ERR_TOO_LARGE)
    expect(() => decodeResponse(sab)).toThrow(/too large/i)
  })

  test('unrelated messages on the port are ignored', async () => {
    const { port1, port2 } = new MessageChannel()
    let fetchCalls = 0
    const fakeFetch = async (): Promise<Response> => {
      fetchCalls++
      return new Response('', { status: 200 })
    }
    stops.push(
      runHttpBrowserFetchWorker({
        port: port2 as unknown as MessagePort,
        fetch: fakeFetch as unknown as typeof fetch,
      }),
    )
    port1.postMessage({ type: 'not-us' })
    port1.postMessage({ __wasmosHttp: 'other' })
    // Give the event loop a couple of turns to process any accidental
    // dispatch — the handler is async so a bug would surface here.
    await new Promise((r) => setTimeout(r, 20))
    expect(fetchCalls).toBe(0)
  })

  test('missing addEventListener surfaces a clear error', () => {
    // Simulate an environment where a bogus source was passed.
    const bogus = { postMessage: () => {} } as unknown as MessagePort
    expect(() => runHttpBrowserFetchWorker({ port: bogus })).toThrow(
      /addEventListener|must run inside a Worker/,
    )
  })

  test('unsubscribe stops further servicing', async () => {
    const { port1, port2 } = new MessageChannel()
    let fetchCalls = 0
    const fakeFetch = async (): Promise<Response> => {
      fetchCalls++
      return new Response('', { status: 200 })
    }
    const stop = runHttpBrowserFetchWorker({
      port: port2 as unknown as MessagePort,
      fetch: fakeFetch as unknown as typeof fetch,
    })
    stop()
    port1.postMessage({
      __wasmosHttp: 'fetch',
      sab: new SharedArrayBuffer(1024),
      req: {
        method: 'GET',
        url: 'https://example.test/x',
        headers: [] as [string, Uint8Array][],
        body: new Uint8Array(),
        timeoutNs: 0n,
      },
    })
    await new Promise((r) => setTimeout(r, 30))
    expect(fetchCalls).toBe(0)
  })
})

// -----------------------------------------------------------------------------
// End-to-end round trip: wasm worker (real Node worker_threads.Worker,
// standing in for a browser Web Worker) blocked on Atomics.wait against
// a SAB, serviced by `runHttpBrowserFetchWorker` on the vitest main
// thread. Real HTTP server on loopback so we exercise real fetch too.
// -----------------------------------------------------------------------------

const distReady = existsSync(distIndex) && existsSync(distBrowser)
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

/** Send one request to the wasm worker and await its posted result. */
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

/** Await the wasm worker's initial 'ready' handshake. */
function awaitWorkerReady(worker: Worker): Promise<void> {
  return new Promise((resolvePromise, reject) => {
    const onMessage = (msg: unknown): void => {
      const m = msg as { type?: string; ok?: boolean; err?: string }
      if (m.type !== 'ready') return
      worker.off('message', onMessage)
      worker.off('error', onError)
      if (m.ok) resolvePromise()
      else reject(new Error(`wasm worker startup failed: ${m.err}`))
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

describeE2E('wasmos:host/http browser worker end-to-end (Node stand-in)', () => {
  let server: http.Server
  let baseUrl: string
  let wasmWorker: Worker
  let stopHandler: () => void
  let fetchPort: MessagePort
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
        const url = new URL(req.url ?? '/', 'http://localhost')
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
        const echoHeaders: Record<string, string> = {
          'content-type': 'application/octet-stream',
          'x-echo-method': String(req.method ?? ''),
          'x-echo-url': String(req.url ?? ''),
        }
        for (const [k, v] of Object.entries(req.headers)) {
          if (k.startsWith('x-')) echoHeaders[`x-echo-${k}`] = String(v)
        }
        res.writeHead(201, echoHeaders)
        res.end(Buffer.concat(chunks))
      })
    })
    await new Promise<void>((r) => server.listen(0, '127.0.0.1', r))
    const port = (server.address() as AddressInfo).port
    baseUrl = `http://127.0.0.1:${port}`

    // Node's global MessageChannel gives DOM-compatible MessagePorts.
    // Transfer one end to the wasm worker; keep the other end here
    // and let the fetch worker (this thread) service it. That's the
    // same topology a browser page would set up.
    const { port1, port2 } = new MessageChannel()
    fetchPort = port2 as unknown as MessagePort

    wasmWorker = new Worker(wasmWorkerScript)
    // Send the port to the wasm worker BEFORE installing the fetch
    // handler so the worker has time to wire up before requests fly.
    wasmWorker.postMessage({ type: 'init', port: port1 }, [port1])
    await awaitWorkerReady(wasmWorker)
    stopHandler = runHttpBrowserFetchWorker({ port: fetchPort })
  }, 30_000)

  afterAll(async () => {
    stopHandler?.()
    await wasmWorker?.terminate()
    await new Promise<void>((r) => server.close(() => r()))
  })

  test('GET round-trips status + headers + empty body', async () => {
    const result = await callWorker(wasmWorker, 1, {
      method: 'GET',
      url: `${baseUrl}/echo`,
      headers: [['x-marker', new TextEncoder().encode('one')]],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(result.ok).toBe(true)
    if (!result.ok) return
    expect(result.resp.status).toBe(201)
    expect(lastSeen?.method).toBe('GET')
    expect(lastSeen?.headers['x-marker']).toBe('one')
    const headerMap = new Map(
      result.resp.headers.map(([k, v]) => [k.toLowerCase(), new TextDecoder().decode(v)]),
    )
    expect(headerMap.get('x-echo-method')).toBe('GET')
    expect(headerMap.get('x-echo-url')).toBe('/echo')
    expect(result.resp.body.length).toBe(0)
  })

  test('POST round-trips a binary body byte-for-byte', async () => {
    const body = new Uint8Array(1024)
    for (let i = 0; i < body.length; i++) body[i] = (i * 7 + 3) & 0xff
    const result = await callWorker(wasmWorker, 2, {
      method: 'POST',
      url: `${baseUrl}/echo`,
      headers: [['x-thing', new TextEncoder().encode('yes')]],
      body,
      timeoutNs: 0n,
    })
    expect(result.ok).toBe(true)
    if (!result.ok) return
    expect(lastSeen?.body.length).toBe(body.length)
    for (let i = 0; i < body.length; i++) expect(lastSeen!.body[i]).toBe(body[i])
    expect(result.resp.body.length).toBe(body.length)
    for (let i = 0; i < body.length; i++) expect(result.resp.body[i]).toBe(body[i])
  })

  test('binary response with every byte value survives the round trip', async () => {
    const result = await callWorker(wasmWorker, 3, {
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

  test('invalid URL classifies as invalid-argument', async () => {
    const result = await callWorker(wasmWorker, 4, {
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
})

// Suppress the unused-import warning for DEFAULT_BUFFER_BYTES — kept
// in scope so future readers can navigate the protocol constants from
// this file directly.
void DEFAULT_BUFFER_BYTES
