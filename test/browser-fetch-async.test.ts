/**
 * Unit tests for the `browser:fetch-async@0.3.0` JS reference
 * implementation. Runs against a stubbed `globalThis.fetch` so the
 * tests don't need network access.
 */
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest'
import {
  fetchAsyncSend,
  hasDuplexFetch,
  type FetchRequest,
} from '../src/browser-fetch-async.js'

// Stream helpers — keep close to the test data so intent is obvious.
function bodyOf(bytes: number[] = []): ReadableStream<Uint8Array> {
  return new ReadableStream<Uint8Array>({
    start(c) {
      if (bytes.length > 0) c.enqueue(new Uint8Array(bytes))
      c.close()
    },
  })
}

function textResponseStream(text: string): ReadableStream<Uint8Array> {
  return new ReadableStream<Uint8Array>({
    start(c) {
      c.enqueue(new TextEncoder().encode(text))
      c.close()
    },
  })
}

async function drainToText(stream: ReadableStream<Uint8Array>): Promise<string> {
  const chunks: Uint8Array[] = []
  const reader = stream.getReader()
  for (;;) {
    const { done, value } = await reader.read()
    if (done) break
    if (value) chunks.push(value)
  }
  let total = 0
  for (const c of chunks) total += c.byteLength
  const buf = new Uint8Array(total)
  let offset = 0
  for (const c of chunks) {
    buf.set(c, offset)
    offset += c.byteLength
  }
  return new TextDecoder().decode(buf)
}

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

describe('fetchAsyncSend', () => {
  test('GET returns response head + body stream', async () => {
    globalThis.fetch = vi.fn(async () => {
      return new Response(textResponseStream('hello'), {
        status: 200,
        headers: { 'content-type': 'text/plain' },
      })
    }) as typeof fetch

    const req: FetchRequest = {
      method: { kind: 'get' },
      url: 'https://example.test/x',
      headers: [],
      body: bodyOf(),
    }
    const res = await fetchAsyncSend(req)
    expect(res.ok).toBe(true)
    if (!res.ok) return
    expect(res.head.status).toBe(200)
    expect(res.head.headers).toContainEqual({
      name: 'content-type',
      value: 'text/plain',
    })
    expect(await drainToText(res.body)).toBe('hello')
  })

  test('invalid URL returns invalid-url', async () => {
    const req: FetchRequest = {
      method: { kind: 'get' },
      url: 'not a url',
      headers: [],
      body: bodyOf(),
    }
    const res = await fetchAsyncSend(req)
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('invalid-url')
  })

  test('POST with body — buffered path passes bytes through', async () => {
    const captured: { body?: unknown } = {}
    globalThis.fetch = vi.fn(async (_url, init?: RequestInit) => {
      captured.body = init?.body
      return new Response(textResponseStream('ok'), { status: 200 })
    }) as typeof fetch

    const req: FetchRequest = {
      method: { kind: 'post' },
      url: 'https://example.test/x',
      headers: [{ name: 'x-foo', value: 'bar' }],
      body: bodyOf([1, 2, 3, 4]),
    }
    const res = await fetchAsyncSend(req)
    expect(res.ok).toBe(true)
    // On Node without duplex fetch, buffered path yields a Uint8Array.
    if (!hasDuplexFetch()) {
      expect(captured.body).toBeInstanceOf(Uint8Array)
      expect((captured.body as Uint8Array).byteLength).toBe(4)
    }
  })

  test('custom method (WebDAV) passes as uppercased string', async () => {
    let seenMethod: string | undefined
    globalThis.fetch = vi.fn(async (_url, init?: RequestInit) => {
      seenMethod = init?.method
      return new Response(textResponseStream(''), { status: 200 })
    }) as typeof fetch

    const req: FetchRequest = {
      method: { kind: 'other', name: 'propfind' },
      url: 'https://example.test/x',
      headers: [],
      body: bodyOf(),
    }
    await fetchAsyncSend(req)
    expect(seenMethod).toBe('PROPFIND')
  })

  test('network error classifies as { kind: "network" }', async () => {
    globalThis.fetch = vi.fn(async () => {
      throw new TypeError('failed to fetch')
    }) as typeof fetch

    const req: FetchRequest = {
      method: { kind: 'get' },
      url: 'https://example.test/x',
      headers: [],
      body: bodyOf(),
    }
    const res = await fetchAsyncSend(req)
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('network')
  })

  test('abort during fetch classifies as timeout when signalled that way', async () => {
    globalThis.fetch = vi.fn(async () => {
      throw new DOMException('The operation was aborted', 'TimeoutError')
    }) as typeof fetch

    const req: FetchRequest = {
      method: { kind: 'get' },
      url: 'https://example.test/x',
      headers: [],
      body: bodyOf(),
    }
    const res = await fetchAsyncSend(req)
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('timeout')
  })

  test('DNS-style error classifies as { kind: "dns", host }', async () => {
    globalThis.fetch = vi.fn(async () => {
      const err = new TypeError('getaddrinfo ENOTFOUND example.test')
      throw err
    }) as typeof fetch

    const req: FetchRequest = {
      method: { kind: 'get' },
      url: 'https://example.test/x',
      headers: [],
      body: bodyOf(),
    }
    const res = await fetchAsyncSend(req)
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('dns')
    if (res.error.kind !== 'dns') return
    expect(res.error.host).toBe('example.test')
  })

  test('HEAD drops caller body without forwarding', async () => {
    let seenBody: unknown = 'not-passed'
    globalThis.fetch = vi.fn(async (_url, init?: RequestInit) => {
      seenBody = init?.body ?? 'not-passed'
      return new Response(null, { status: 200 })
    }) as typeof fetch

    const req: FetchRequest = {
      method: { kind: 'head' },
      url: 'https://example.test/x',
      headers: [],
      body: bodyOf([9, 9, 9]),
    }
    const res = await fetchAsyncSend(req)
    expect(res.ok).toBe(true)
    expect(seenBody).toBe('not-passed')
  })

  test('null response body returns an empty ReadableStream', async () => {
    globalThis.fetch = vi.fn(async () => {
      return new Response(null, { status: 204 })
    }) as typeof fetch

    const req: FetchRequest = {
      method: { kind: 'get' },
      url: 'https://example.test/x',
      headers: [],
      body: bodyOf(),
    }
    const res = await fetchAsyncSend(req)
    expect(res.ok).toBe(true)
    if (!res.ok) return
    expect(await drainToText(res.body)).toBe('')
  })
})
