/**
 * E2E test for the browser:fetch-async wire adapter — verifies the
 * WIT resource shape (sendOpen -> InFlight -> head/error/inbound/
 * outbound) correctly maps to `fetchAsyncSend` and drives a
 * round-trip against a stubbed `globalThis.fetch`.
 *
 * This is the closest thing to a real E2E without an actual wasm
 * component: proves the algorithm + adapter compose correctly at
 * the shape the wit-js-bindgen-emitted `createImportBag` will feed.
 */
import { afterEach, describe, expect, test } from 'vitest'
import { makeFetchAsyncWireImpl, WireInFlight } from '../src/fetch-async-wire.js'

const realFetch = globalThis.fetch

afterEach(() => {
  globalThis.fetch = realFetch
})

function responseWithBody(bytes: number[], status = 200): Response {
  const stream = new ReadableStream<Uint8Array>({
    start(c) {
      c.enqueue(new Uint8Array(bytes))
      c.close()
    },
  })
  return new Response(stream, { status })
}

async function collectInbound(iter: AsyncIterable<number>): Promise<number[]> {
  const out: number[] = []
  for await (const b of iter) out.push(b)
  return out
}

describe('fetchAsyncWireImpl', () => {
  test('sendOpen returns an in-flight that reports head + inbound after the fetch', async () => {
    let seenReq: RequestInit | undefined
    globalThis.fetch = (async (_url: string, init?: RequestInit) => {
      seenReq = init
      return responseWithBody([1, 2, 3], 201)
    }) as typeof fetch

    const impl = makeFetchAsyncWireImpl()
    const inFlight = impl.sendOpen({
      method: { tag: 'get' },
      url: 'https://example.test/x',
      headers: [],
      timeoutNs: undefined,
    }) as WireInFlight

    // head + error are undefined synchronously — the fetch hasn't
    // resolved yet.
    expect(inFlight.head()).toBeUndefined()
    expect(inFlight.error()).toBeUndefined()

    // Drive inbound; it should await + then yield.
    const bytes = await collectInbound(inFlight.inbound())
    expect(bytes).toEqual([1, 2, 3])

    // After the fetch completes, head + error resolve.
    expect(inFlight.head()).toEqual({ status: 201, headers: [] })
    expect(inFlight.error()).toBeUndefined()
    expect(seenReq?.method).toBe('GET')
  })

  test('sendOpen surfaces fetch errors on the WIT error() side', async () => {
    globalThis.fetch = (async () => {
      throw new TypeError('offline')
    }) as typeof fetch

    const impl = makeFetchAsyncWireImpl()
    const inFlight = impl.sendOpen({
      method: { tag: 'get' },
      url: 'https://example.test/x',
      headers: [],
      timeoutNs: undefined,
    }) as WireInFlight

    // Awaiting inbound in the error case should terminate early.
    const bytes = await collectInbound(inFlight.inbound())
    expect(bytes).toEqual([])

    // Once completed, error() returns the classified variant.
    expect(inFlight.error()).toEqual({ tag: 'network', val: 'offline' })
    expect(inFlight.head()).toBeUndefined()
  })

  test('POST with pushOutboundByte sinks bytes into request body (buffered path)', async () => {
    let receivedBody: unknown
    globalThis.fetch = (async (_url: string, init?: RequestInit) => {
      receivedBody = init?.body
      return responseWithBody([9, 8], 200)
    }) as typeof fetch

    const impl = makeFetchAsyncWireImpl()
    const inFlight = impl.sendOpen({
      method: { tag: 'post' },
      url: 'https://example.test/x',
      headers: [{ name: 'x-y', value: 'z' }],
      timeoutNs: undefined,
    }) as WireInFlight

    // Simulate wit-js-bindgen driving outbound writes.
    await inFlight.pushOutboundByte(0x41) // 'A'
    await inFlight.pushOutboundByte(0x42) // 'B'
    await inFlight.closeOutbound()

    // Kick the inbound iterator to await the fetch.
    const bytes = await collectInbound(inFlight.inbound())
    expect(bytes).toEqual([9, 8])

    // Body may arrive as Uint8Array (buffered path) or ReadableStream
    // (duplex path on Node 20+); check contents in both shapes.
    let sent: number[]
    if (receivedBody instanceof Uint8Array) {
      sent = Array.from(receivedBody)
    } else {
      const rs = receivedBody as ReadableStream<Uint8Array>
      const reader = rs.getReader()
      const chunks: number[] = []
      for (;;) {
        const { done, value } = await reader.read()
        if (done) break
        if (value) chunks.push(...value)
      }
      sent = chunks
    }
    expect(sent).toEqual([0x41, 0x42])
  })

  test('invalid URL surfaces as invalid-url in error()', async () => {
    const impl = makeFetchAsyncWireImpl()
    const inFlight = impl.sendOpen({
      method: { tag: 'get' },
      url: 'not a url',
      headers: [],
      timeoutNs: undefined,
    }) as WireInFlight
    const bytes = await collectInbound(inFlight.inbound())
    expect(bytes).toEqual([])
    expect(inFlight.error()).toEqual({ tag: 'invalid-url' })
  })

  test('drop() cancels the inbound stream and outbound sink', async () => {
    let cancelled = false
    globalThis.fetch = (async () => {
      const stream = new ReadableStream<Uint8Array>({
        cancel() {
          cancelled = true
        },
      })
      return new Response(stream, { status: 200 })
    }) as typeof fetch

    const impl = makeFetchAsyncWireImpl()
    const inFlight = impl.sendOpen({
      method: { tag: 'get' },
      url: 'https://example.test/x',
      headers: [],
      timeoutNs: undefined,
    }) as WireInFlight

    // Kick off the fetch so `inboundStream` is present, then drop.
    await inFlight.awaitCompletion()
    inFlight.drop()

    // Give the microtask queue a beat to propagate the cancel.
    await new Promise((r) => queueMicrotask(() => r(undefined)))
    expect(cancelled).toBe(true)
  })

  test('other/custom method uppercased on the wire', async () => {
    let seenMethod: string | undefined
    globalThis.fetch = (async (_url: string, init?: RequestInit) => {
      seenMethod = init?.method
      return responseWithBody([], 200)
    }) as typeof fetch

    const impl = makeFetchAsyncWireImpl()
    const inFlight = impl.sendOpen({
      method: { tag: 'other', val: 'propfind' },
      url: 'https://example.test/x',
      headers: [],
      timeoutNs: undefined,
    }) as WireInFlight
    await collectInbound(inFlight.inbound())
    expect(seenMethod).toBe('PROPFIND')
  })
})
