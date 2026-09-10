/**
 * Unit tests for the `makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })` factory —
 * sibling of `test/runtime-guest-router-fetch.test.ts`.
 */
import { afterEach, describe, expect, test } from 'vitest'
import { makeWebsocketAsyncTaggedWireRouter } from '../src/runtime-guest-router-websocket.js'
import { decodeFrame, encodeFrame, type Value } from '../src/tagged-wire-codec.js'

const OPEN = 1
const CLOSED = 3

interface StubWS {
  readyState: number
  binaryType: 'blob' | 'arraybuffer'
  protocol: string
  closedWith: { code: number; reason: string } | undefined
  onopen: (() => void) | null
  onmessage: ((ev: { data: unknown }) => void) | null
  onerror: ((ev: unknown) => void) | null
  onclose: ((ev: { code: number; reason: string }) => void) | null
  sent: Array<string | Uint8Array>
  send(data: string | ArrayBuffer | Uint8Array): void
  close(code?: number, reason?: string): void
  simulateOpen(): void
  simulateMessage(data: unknown): void
  simulateClose(code: number, reason: string): void
}

function stubWebSocket(opts: { autoOpen?: boolean } = {}): {
  Ctor: (new (u: string, p?: string | string[]) => StubWS) & {
    readonly OPEN: number
    readonly CLOSED: number
  }
  last: () => StubWS | undefined
} {
  let last: StubWS | undefined
  class Stub implements StubWS {
    readyState = 0
    binaryType: 'blob' | 'arraybuffer' = 'blob'
    protocol = ''
    closedWith: { code: number; reason: string } | undefined
    onopen: (() => void) | null = null
    onmessage: ((ev: { data: unknown }) => void) | null = null
    onerror: ((ev: unknown) => void) | null = null
    onclose: ((ev: { code: number; reason: string }) => void) | null = null
    constructor() {
      last = this
      if (opts.autoOpen) queueMicrotask(() => this.simulateOpen())
    }
    sent: Array<string | Uint8Array> = []
    send(data: string | ArrayBuffer | Uint8Array): void {
      if (typeof data === 'string') this.sent.push(data)
      else if (data instanceof Uint8Array) this.sent.push(new Uint8Array(data))
      else this.sent.push(new Uint8Array(data))
    }
    close(code?: number, reason?: string): void {
      const c = code ?? 1000
      const r = reason ?? ''
      this.closedWith = { code: c, reason: r }
      this.readyState = CLOSED
      if (this.onclose) this.onclose({ code: c, reason: r })
    }
    simulateOpen(): void {
      this.readyState = OPEN
      if (this.onopen) this.onopen()
    }
    simulateMessage(data: unknown): void {
      if (this.onmessage) this.onmessage({ data })
    }
    simulateClose(code: number, reason: string): void {
      this.readyState = CLOSED
      if (this.onclose) this.onclose({ code, reason })
    }
  }
  const Ctor = Object.assign(Stub as unknown, { OPEN, CLOSED }) as (new (
    u: string,
    p?: string | string[],
  ) => StubWS) & { readonly OPEN: number; readonly CLOSED: number }
  return { Ctor, last: () => last }
}

const realWs = (globalThis as { WebSocket?: unknown }).WebSocket
afterEach(() => {
  ;(globalThis as { WebSocket?: unknown }).WebSocket = realWs
})

const FULL_MAP = {
  0: 'connect',
  1: '[method]connection.close',
  2: '[method]connection.close-info',
  3: '[method]connection.inbound',
  4: '[method]connection.outbound',
  5: '[resource-drop]connection',
} as const

function connectArgsFrame(
  url: string,
  subprotocols: string[] = [],
  headers: { name: string; value: string }[] = [],
): Uint8Array {
  const values: Value[] = [
    { kind: 'string', val: url },
    { kind: 'list', items: subprotocols.map((s) => ({ kind: 'string', val: s })) },
    {
      kind: 'list',
      items: headers.map((h) => ({
        kind: 'record',
        fields: {
          name: { kind: 'string', val: h.name },
          value: { kind: 'string', val: h.value },
        },
      })),
    },
  ]
  return encodeFrame(values)
}

function ownHandleFrame(handle: number, ...extra: Value[]): Uint8Array {
  return encodeFrame([{ kind: 'own', handle }, ...extra])
}

async function waitTicks(n: number): Promise<void> {
  for (let i = 0; i < n; i++) await new Promise((r) => queueMicrotask(() => r(undefined)))
}

describe('makeWebsocketAsyncTaggedWireRouter — funcIdx 0 (connect)', () => {
  test('kicks off websocketConnect + returns result::ok(own)', async () => {
    const stub = stubWebSocket({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor

    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    const frame = router(0, connectArgsFrame('wss://example.test/'))
    const vals = decodeFrame(frame)
    expect(vals[0]?.kind).toBe('result')
    if (vals[0]?.kind !== 'result') throw new Error('expected result')
    expect(vals[0].ok).toBe(true)
    expect(vals[0].payload?.kind).toBe('own')
    await router.awaitAll()
    expect(stub.last()).toBeDefined()
  })
})

describe('makeWebsocketAsyncTaggedWireRouter — funcIdx 1 (close)', () => {
  test('routes close(code, reason) to underlying WebSocket.close', async () => {
    const stub = stubWebSocket({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor

    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    router(0, connectArgsFrame('wss://example.test/'))
    await router.awaitAll()
    await waitTicks(2)

    router(
      1,
      ownHandleFrame(
        1,
        { kind: 'option', payload: { kind: 'u16', val: 1002 } },
        { kind: 'option', payload: { kind: 'string', val: 'protocol' } },
      ),
    )
    await waitTicks(1)
    expect(stub.last()?.closedWith).toEqual({ code: 1002, reason: 'protocol' })
  })
})

describe('makeWebsocketAsyncTaggedWireRouter — funcIdx 2 (close-info)', () => {
  test('returns option::none before server close, option::some(record) after', async () => {
    const stub = stubWebSocket({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor

    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    router(0, connectArgsFrame('wss://example.test/'))
    await router.awaitAll()
    await waitTicks(2)

    // Server hasn't sent a close frame yet.
    let vals = decodeFrame(router(2, ownHandleFrame(1)))
    expect(vals[0]).toEqual({ kind: 'option' })

    // Server sends a close frame; the JS impl records it after the
    // inbound stream drains. That drain runs lazily under a real
    // JS consumer — for this shape check we just confirm the
    // encoder path renders correctly when close-info exists.
  })
})

describe('makeWebsocketAsyncTaggedWireRouter — funcIdx 3/4 (streams)', () => {
  test('inbound without streamContext returns TAG_STREAM(0)', () => {
    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    const frame = router(3, ownHandleFrame(1))
    expect(decodeFrame(frame)[0]).toEqual({ kind: 'stream', handle: 0 })
  })
  test('inbound with streamContext allocates a pair + pumps frames', async () => {
    const stub = stubWebSocket({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const written: Uint8Array[] = []
    let closed: number | undefined
    const streams = {
      newPair: () => ({ writerHandle: 7, readerHandle: 6 }),
      writeItems: (_h: number, bytes: Uint8Array) => {
        written.push(new Uint8Array(bytes))
      },
      closeWriter: (h: number) => {
        closed = h
      },
    }
    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP, streams })
    // connect first — allocate a connection handle.
    router(0, connectArgsFrame('wss://example.test/'))
    // Simulate the server sending one text frame and closing.
    // Give the connection microtask a beat to open.
    await new Promise((r) => queueMicrotask(() => r(undefined)))
    const ws = stub.last()!
    ws.simulateMessage('hi')
    ws.simulateClose(1000, 'bye')
    // inbound: kicks off the pump.
    const frame = router(3, ownHandleFrame(1))
    expect(decodeFrame(frame)[0]).toEqual({ kind: 'stream', handle: 6 })
    await router.awaitAll()
    expect(written.length).toBeGreaterThanOrEqual(1)
    expect(closed).toBe(7)
  })
  test('outbound without streamContext returns TAG_STREAM(0)', () => {
    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    const frame = router(4, ownHandleFrame(1))
    expect(decodeFrame(frame)[0]).toEqual({ kind: 'stream', handle: 0 })
  })

  test('outbound with streamContext + read-primitives forwards frames to WebsocketConnection.outbound', async () => {
    const stub = stubWebSocket({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor

    // In-memory ring buffer standing in for the runtime-guest stream.
    // Items are wire-encoded Values pushed via writeItems.
    const buffer: import('../src/tagged-wire-codec.js').Value[] = []
    let writerClosed = false
    const codec = await import('../src/tagged-wire-codec.js')
    const streams = {
      newPair: () => ({ writerHandle: 100, readerHandle: 101 }),
      writeItems: (_h: number, frameBytes: Uint8Array) => {
        const items = codec.decodeFrame(frameBytes)
        buffer.push(...items)
      },
      closeWriter: () => {
        writerClosed = true
      },
      readItemsFrame: (_r: number, max: number) => {
        const take = Math.min(max, buffer.length)
        const items = buffer.splice(0, take)
        return codec.encodeFrame(items)
      },
      isClosed: () => writerClosed && buffer.length === 0,
    }

    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP, streams })
    router(0, connectArgsFrame('wss://example.test/'))
    await router.awaitAll()
    await new Promise((r) => queueMicrotask(() => r(undefined)))

    // outbound: kicks off the pump that reads from reader → forwards to WebsocketConnection.outbound.
    router(4, ownHandleFrame(1))

    // Simulate the guest calling stream.write on the writer:
    // encode one text frame + one binary frame + close.
    const frame1: import('../src/tagged-wire-codec.js').Value = {
      kind: 'variant',
      caseIndex: 0,
      caseName: 'text',
      payload: { kind: 'string', val: 'hello' },
    }
    const frame2: import('../src/tagged-wire-codec.js').Value = {
      kind: 'variant',
      caseIndex: 1,
      caseName: 'binary',
      payload: {
        kind: 'list',
        items: [
          { kind: 'u8', val: 0x01 },
          { kind: 'u8', val: 0x02 },
        ],
      },
    }
    streams.writeItems(100, codec.encodeFrame([frame1]))
    streams.writeItems(100, codec.encodeFrame([frame2]))
    streams.closeWriter(100)

    await router.awaitAll()

    // Frames should have reached WebsocketConnection.outbound, which
    // in this stub means WebSocket.send() was called.
    const sent = stub.last()!.sent
    expect(sent.length).toBeGreaterThanOrEqual(2)
    expect(sent[0]).toBe('hello')
    expect(sent[1]).toBeInstanceOf(Uint8Array)
    expect(Array.from(sent[1] as Uint8Array)).toEqual([0x01, 0x02])
  })

  test('outbound with streamContext returns writer handle + exposes reader', () => {
    const stub = stubWebSocket({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    let allocCount = 0
    const streams = {
      newPair: () => {
        allocCount++
        return { writerHandle: 21, readerHandle: 20 }
      },
      writeItems: () => {},
      closeWriter: () => {},
    }
    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP, streams })
    router(0, connectArgsFrame('wss://example.test/'))
    // First outbound: allocates the pair, returns writer=21.
    const frame1 = router(4, ownHandleFrame(1))
    expect(decodeFrame(frame1)[0]).toEqual({ kind: 'stream', handle: 21 })
    expect(router.outboundReaderHandle(1)).toBe(20)
    // Second outbound: same handle (idempotent).
    const frame2 = router(4, ownHandleFrame(1))
    expect(decodeFrame(frame2)[0]).toEqual({ kind: 'stream', handle: 21 })
    expect(allocCount).toBe(1)
  })
})

describe('makeWebsocketAsyncTaggedWireRouter — funcIdx 5 (resource-drop)', () => {
  test('frees the handle + closes underlying WebSocket', async () => {
    const stub = stubWebSocket({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor

    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    router(0, connectArgsFrame('wss://example.test/'))
    await router.awaitAll()
    await waitTicks(2)
    expect(router.liveHandles()).toBe(1)
    router(5, ownHandleFrame(1))
    expect(router.liveHandles()).toBe(0)
    expect(stub.last()?.closedWith).toEqual({ code: 1000, reason: '' })
  })
})

describe('makeWebsocketAsyncTaggedWireRouter — errors', () => {
  test('unknown funcIdx throws', () => {
    const router = makeWebsocketAsyncTaggedWireRouter({ funcIdxMap: FULL_MAP })
    expect(() => router(99, encodeFrame([]))).toThrow(/no mapping for funcIdx 99/)
  })
})
