/**
 * E2E test for the browser:websocket-async wire adapter — verifies
 * the WIT resource shape (connect -> Connection with inbound /
 * outbound / close / closeInfo) correctly maps to `websocketConnect`
 * and drives a round-trip against a stubbed `globalThis.WebSocket`.
 *
 * Sibling of `test/fetch-async-wire.test.ts`.
 */
import { afterEach, describe, expect, test } from 'vitest'
import {
  makeWebsocketAsyncWireImpl,
  WireConnection,
  type FrameWire,
} from '../src/websocket-async-wire.js'

// -----------------------------------------------------------------
// Stub WebSocket — same shape as test/browser-websocket-async.test.ts.
// -----------------------------------------------------------------

const OPEN = 1
const CLOSED = 3

interface StubWS {
  readyState: number
  binaryType: 'blob' | 'arraybuffer'
  protocol: string
  sent: Array<string | Uint8Array>
  closedWith: { code: number; reason: string } | undefined
  onopen: (() => void) | null
  onmessage: ((ev: { data: unknown }) => void) | null
  onerror: ((ev: unknown) => void) | null
  onclose: ((ev: { code: number; reason: string }) => void) | null
  send(data: string | ArrayBuffer | Uint8Array): void
  close(code?: number, reason?: string): void
  simulateOpen(): void
  simulateMessage(data: unknown): void
  simulateClose(code: number, reason: string): void
}

function makeStubCtor(opts: { autoOpen?: boolean } = {}): {
  Ctor: (new (url: string, protocols?: string | string[]) => StubWS) & {
    readonly OPEN: number
    readonly CLOSED: number
  }
  lastInstance: () => StubWS | undefined
} {
  let last: StubWS | undefined
  class Stub implements StubWS {
    readyState = 0
    binaryType: 'blob' | 'arraybuffer' = 'blob'
    protocol = ''
    sent: Array<string | Uint8Array> = []
    closedWith: { code: number; reason: string } | undefined
    onopen: (() => void) | null = null
    onmessage: ((ev: { data: unknown }) => void) | null = null
    onerror: ((ev: unknown) => void) | null = null
    onclose: ((ev: { code: number; reason: string }) => void) | null = null
    constructor(_url: string, _protocols?: string | string[]) {
      last = this
      if (opts.autoOpen) queueMicrotask(() => this.simulateOpen())
    }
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
    url: string,
    protocols?: string | string[],
  ) => StubWS) & { readonly OPEN: number; readonly CLOSED: number }
  return { Ctor, lastInstance: () => last }
}

const realWs = (globalThis as { WebSocket?: unknown }).WebSocket
afterEach(() => {
  ;(globalThis as { WebSocket?: unknown }).WebSocket = realWs
})

async function collectInbound(iter: AsyncIterable<FrameWire>): Promise<FrameWire[]> {
  const out: FrameWire[] = []
  for await (const f of iter) out.push(f)
  return out
}

// -----------------------------------------------------------------
// Tests
// -----------------------------------------------------------------

describe('websocketAsyncWireImpl', () => {
  test('connect returns invalid-url synchronously for a bogus URL', () => {
    const impl = makeWebsocketAsyncWireImpl()
    const res = impl.connect('not a url', [], [])
    expect(res.tag).toBe('err')
    if (res.tag !== 'err') return
    expect(res.val).toEqual({ tag: 'invalid-url' })
  })

  test('connect returns invalid-url for non-ws scheme', () => {
    const impl = makeWebsocketAsyncWireImpl()
    const res = impl.connect('https://example.test/', [], [])
    expect(res.tag).toBe('err')
    if (res.tag !== 'err') return
    expect(res.val).toEqual({ tag: 'invalid-url' })
  })

  test('connect returns ok + drives inbound frames through the wire', async () => {
    const stub = makeStubCtor({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor

    const impl = makeWebsocketAsyncWireImpl()
    const res = impl.connect('wss://example.test/', [], [])
    expect(res.tag).toBe('ok')
    if (res.tag !== 'ok') return
    const conn = res.val as WireConnection

    // Simulate the server sending two frames + a graceful close.
    await conn.awaitCompletion()
    const ws = stub.lastInstance()!
    ws.simulateMessage('hello')
    ws.simulateMessage(new Uint8Array([1, 2, 3]).buffer)
    ws.simulateClose(1000, 'bye')

    const frames = await collectInbound(conn.inbound())
    expect(frames).toEqual([
      { tag: 'text', val: 'hello' },
      { tag: 'binary', val: [1, 2, 3] },
    ])
    expect(conn.closeInfo()).toEqual({ code: 1000, reason: 'bye' })
  })

  test('pushOutboundFrame delivers text + binary frames via the WebSocket', async () => {
    const stub = makeStubCtor({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor

    const impl = makeWebsocketAsyncWireImpl()
    const res = impl.connect('ws://example.test/', [], [])
    if (res.tag !== 'ok') throw new Error('expected ok')
    const conn = res.val as WireConnection

    await conn.awaitCompletion()
    await conn.pushOutboundFrame({ tag: 'text', val: 'ping' })
    await conn.pushOutboundFrame({ tag: 'binary', val: [0xaa, 0xbb] })
    await conn.closeOutbound()

    const ws = stub.lastInstance()!
    expect(ws.sent[0]).toBe('ping')
    expect(ws.sent[1]).toBeInstanceOf(Uint8Array)
    expect(Array.from(ws.sent[1] as Uint8Array)).toEqual([0xaa, 0xbb])
    // closeOutbound triggers close(1000, "").
    expect(ws.closedWith).toEqual({ code: 1000, reason: '' })
  })

  test('close(code, reason) surfaces to the WebSocket close call', async () => {
    const stub = makeStubCtor({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor

    const impl = makeWebsocketAsyncWireImpl()
    const res = impl.connect('ws://example.test/', [], [])
    if (res.tag !== 'ok') throw new Error('expected ok')
    const conn = res.val as WireConnection

    await conn.awaitCompletion()
    conn.close(1002, 'protocol error')
    // The close is async — await a microtask.
    await new Promise((r) => queueMicrotask(() => r(undefined)))
    const ws = stub.lastInstance()!
    expect(ws.closedWith).toEqual({ code: 1002, reason: 'protocol error' })
  })

  test('drop() cancels the inbound stream + aborts outbound', async () => {
    const stub = makeStubCtor({ autoOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor

    const impl = makeWebsocketAsyncWireImpl()
    const res = impl.connect('ws://example.test/', [], [])
    if (res.tag !== 'ok') throw new Error('expected ok')
    const conn = res.val as WireConnection

    await conn.awaitCompletion()
    conn.drop()
    await new Promise((r) => queueMicrotask(() => r(undefined)))
    const ws = stub.lastInstance()!
    // drop() calls connection.close() with no args (defaults to 1000/"").
    expect(ws.closedWith).toEqual({ code: 1000, reason: '' })
  })
})
