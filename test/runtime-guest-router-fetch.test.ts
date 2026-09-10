/**
 * Unit tests for the `makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })` factory.
 * Exercises each funcIdx path directly with synthetic value-frame
 * args — no runtime-guest boot required. Complements the integration
 * test that drives it through wasmos-browser's scaffold.
 */
import { afterEach, describe, expect, test } from 'vitest'
import { makeFetchAsyncTaggedWireRouter } from '../src/runtime-guest-router-fetch.js'
import { decodeFrame, encodeFrame, type Value } from '../src/tagged-wire-codec.js'

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

// Full 6-slot mapping — unit tests exercise every funcIdx path;
// end-to-end tests over tree-shaken guests supply their guest's
// specific tree-shaken subset.
const FULL_MAP = {
  0: 'send-open',
  1: '[method]in-flight.error',
  2: '[method]in-flight.head',
  3: '[method]in-flight.inbound',
  4: '[method]in-flight.outbound',
  5: '[resource-drop]in-flight',
} as const

function requestHeadFrame(url: string, methodName = 'get'): Uint8Array {
  const rh: Value = {
    kind: 'record',
    fields: {
      method: { kind: 'variant', caseIndex: 0, caseName: methodName },
      url: { kind: 'string', val: url },
      headers: { kind: 'list', items: [] },
      'timeout-ns': { kind: 'option' },
    },
  }
  return encodeFrame([rh])
}

function ownHandleFrame(handle: number): Uint8Array {
  return encodeFrame([{ kind: 'own', handle }])
}

async function waitTicks(n: number): Promise<void> {
  for (let i = 0; i < n; i++) await new Promise((r) => queueMicrotask(() => r(undefined)))
}

describe('makeFetchAsyncTaggedWireRouter — funcIdx 0 (send-open)', () => {
  test('decodes request-head, invokes fetchAsyncSend, returns own handle', async () => {
    let seenUrl: string | undefined
    globalThis.fetch = (async (url: string) => {
      seenUrl = url
      return new Response(new Uint8Array([1, 2, 3]), { status: 200 })
    }) as typeof fetch

    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    const frame = router(0, requestHeadFrame('https://example.test/x'))
    const values = decodeFrame(frame)
    expect(values.length).toBe(1)
    expect(values[0]!.kind).toBe('own')
    if (values[0]!.kind === 'own') expect(values[0]!.handle).toBe(1)
    await router.awaitAll()
    expect(seenUrl).toBe('https://example.test/x')
  })

  test('allocates sequential handles', () => {
    globalThis.fetch = (async () => new Response('')) as typeof fetch
    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    const h1 = decodeFrame(router(0, requestHeadFrame('https://a.test/')))[0]!
    const h2 = decodeFrame(router(0, requestHeadFrame('https://b.test/')))[0]!
    if (h1.kind !== 'own' || h2.kind !== 'own') throw new Error('expected own')
    expect(h1.handle).toBe(1)
    expect(h2.handle).toBe(2)
    expect(router.liveHandles()).toBe(2)
  })
})

describe('makeFetchAsyncTaggedWireRouter — funcIdx 2 (head)', () => {
  test('returns option::none while fetch pending, option::some(record) after settle', async () => {
    let resolveFetch!: (v: Response) => void
    globalThis.fetch = (() =>
      new Promise<Response>((r) => {
        resolveFetch = r
      })) as typeof fetch

    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    router(0, requestHeadFrame('https://example.test/x'))

    // Before resolution: head returns option::none. Also gives the
    // browser-fetch-async drain step a chance to run + hit our stub.
    let vals = decodeFrame(router(2, ownHandleFrame(1)))
    expect(vals[0]).toEqual({ kind: 'option' })
    await waitTicks(4)

    // Resolve the fetch + await settle.
    resolveFetch(new Response(new Uint8Array([1, 2]), { status: 201, headers: { 'x-y': 'z' } }))
    await router.awaitAll()
    await waitTicks(2)

    // After settle: option::some(response-head with status = 201).
    vals = decodeFrame(router(2, ownHandleFrame(1)))
    expect(vals.length).toBe(1)
    if (vals[0]!.kind !== 'option' || !vals[0]!.payload) throw new Error('expected option::some')
    const rec = vals[0]!.payload
    if (rec.kind !== 'record') throw new Error('expected record')
    expect(rec.fields.status).toEqual({ kind: 'u16', val: 201 })
  })
})

describe('makeFetchAsyncTaggedWireRouter — funcIdx 1 (error)', () => {
  test('returns option::none while pending; option::some(variant) on network failure', async () => {
    globalThis.fetch = (async () => {
      throw new TypeError('offline')
    }) as typeof fetch

    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    router(0, requestHeadFrame('https://example.test/x'))

    // Before settle:
    let vals = decodeFrame(router(1, ownHandleFrame(1)))
    expect(vals[0]).toEqual({ kind: 'option' })

    // After settle:
    await router.awaitAll()
    await waitTicks(2)
    vals = decodeFrame(router(1, ownHandleFrame(1)))
    if (vals[0]!.kind !== 'option' || !vals[0]!.payload) throw new Error('expected option::some')
    const err = vals[0]!.payload
    if (err.kind !== 'variant') throw new Error('expected variant')
    expect(err.caseName).toBe('network')
  })
})

describe('makeFetchAsyncTaggedWireRouter — funcIdx 3/4 (inbound/outbound)', () => {
  test('inbound with no streamContext returns TAG_STREAM(0)', () => {
    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    const frame = router(3, ownHandleFrame(1))
    const vals = decodeFrame(frame)
    expect(vals[0]).toEqual({ kind: 'stream', handle: 0 })
  })

  test('inbound with streamContext allocates a real pair + pumps body', async () => {
    let seenBytes: number[] = []
    let writerClosed = false
    const streams = {
      newPair: () => ({ writerHandle: 3, readerHandle: 2 }),
      writeBytes: (_h: number, bytes: Uint8Array) => {
        seenBytes.push(...bytes)
      },
      closeWriter: (_h: number) => {
        writerClosed = true
      },
    }
    globalThis.fetch = (async () => new Response(new Uint8Array([1, 2, 3]))) as typeof fetch
    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP, streams })
    // send-open first — populates the handle table with handle=1.
    router(0, requestHeadFrame('https://example.test/x'))
    // inbound: returns TAG_STREAM(readerHandle=2), pump kicks off async.
    const frame = router(3, ownHandleFrame(1))
    const vals = decodeFrame(frame)
    expect(vals[0]).toEqual({ kind: 'stream', handle: 2 })
    // Wait for the pump to drain the response body.
    await router.awaitAll()
    expect(seenBytes).toEqual([1, 2, 3])
    expect(writerClosed).toBe(true)
  })

  test('outbound with no streamContext returns TAG_STREAM(0)', () => {
    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    const frame = router(4, ownHandleFrame(1))
    const vals = decodeFrame(frame)
    expect(vals[0]).toEqual({ kind: 'stream', handle: 0 })
  })

  test('outbound with streamContext returns writer handle + exposes reader', () => {
    let allocCount = 0
    const streams = {
      newPair: () => {
        allocCount++
        return { writerHandle: 11, readerHandle: 10 }
      },
      writeBytes: () => {},
      closeWriter: () => {},
    }
    globalThis.fetch = (async () => new Response('')) as typeof fetch
    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP, streams })
    // send-open first to establish in-flight handle 1.
    router(0, requestHeadFrame('https://example.test/post', 'post'))
    // outbound: returns TAG_STREAM(writer=11), stashes reader=10.
    const frame = router(4, ownHandleFrame(1))
    const vals = decodeFrame(frame)
    expect(vals[0]).toEqual({ kind: 'stream', handle: 11 })
    expect(router.outboundReaderHandle(1)).toBe(10)
    // Calling outbound() a second time returns the same handle
    // (idempotent per WIT resource-method semantics).
    const frame2 = router(4, ownHandleFrame(1))
    expect(decodeFrame(frame2)[0]).toEqual({ kind: 'stream', handle: 11 })
    expect(allocCount).toBe(1)
  })
})

describe('makeFetchAsyncTaggedWireRouter — funcIdx 5 (resource-drop)', () => {
  test('frees the handle', () => {
    globalThis.fetch = (async () => new Response('')) as typeof fetch
    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    router(0, requestHeadFrame('https://example.test/x'))
    expect(router.liveHandles()).toBe(1)
    router(5, ownHandleFrame(1))
    expect(router.liveHandles()).toBe(0)
  })

  test('empty drop payload is tolerated', () => {
    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    const empty = encodeFrame([])
    // Should not throw.
    router(5, empty)
    expect(router.liveHandles()).toBe(0)
  })
})

describe('makeFetchAsyncTaggedWireRouter — errors', () => {
  test('unknown funcIdx throws', () => {
    const router = makeFetchAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    expect(() => router(99, encodeFrame([]))).toThrow(/no mapping for funcIdx 99/)
  })
})
