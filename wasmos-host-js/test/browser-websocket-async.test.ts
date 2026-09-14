/**
 * Unit tests for the `browser:websocket-async@0.3.0` JS reference
 * implementation. Uses a stubbed `WebSocket` global so tests don't
 * need a live server.
 */
import { afterEach, describe, expect, test } from 'vitest'
import {
  websocketConnect,
  type WebsocketFrame,
} from '../src/browser-websocket-async.js'

// -----------------------------------------------------------------
// Stub WebSocket — reproduces enough of the WHATWG surface for the
// reference impl to exercise. Tests drive open/message/close events
// via the returned handle.
// -----------------------------------------------------------------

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
  simulateError(err: unknown): void
  simulateClose(code: number, reason: string): void
}

// Constant exposed on the ctor — matches WHATWG.
const OPEN = 1
const CLOSED = 3

function makeStubCtor(options: {
  synchronousOpen?: boolean
  throwOnConstruct?: unknown
  errorBeforeOpen?: unknown
  closeBeforeOpen?: { code: number; reason: string }
} = {}): {
  Ctor: (new (url: string, protocols?: string | string[]) => StubWS) & {
    readonly OPEN: number
    readonly CLOSED: number
  }
  lastInstance: () => StubWS | undefined
} {
  let lastInstance: StubWS | undefined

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
    constructor(url: string, protocols?: string | string[]) {
      void url
      void protocols
      if (options.throwOnConstruct !== undefined) throw options.throwOnConstruct
      lastInstance = this
      if (options.synchronousOpen) {
        // Fire onopen after the microtask that installs handlers.
        queueMicrotask(() => this.simulateOpen())
      } else if (options.errorBeforeOpen !== undefined) {
        queueMicrotask(() => this.simulateError(options.errorBeforeOpen))
      } else if (options.closeBeforeOpen) {
        queueMicrotask(() =>
          this.simulateClose(
            options.closeBeforeOpen!.code,
            options.closeBeforeOpen!.reason,
          ),
        )
      }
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
    simulateError(err: unknown): void {
      if (this.onerror) this.onerror(err)
    }
    simulateClose(code: number, reason: string): void {
      this.readyState = CLOSED
      if (this.onclose) this.onclose({ code, reason })
    }
  }
  const Ctor = Object.assign(Stub as unknown, {
    OPEN,
    CLOSED,
  }) as (new (url: string, protocols?: string | string[]) => StubWS) & {
    readonly OPEN: number
    readonly CLOSED: number
  }
  return { Ctor, lastInstance: () => lastInstance }
}

// Install/uninstall a stub globalThis.WebSocket per-test.
const realWs = (globalThis as { WebSocket?: unknown }).WebSocket
afterEach(() => {
  ;(globalThis as { WebSocket?: unknown }).WebSocket = realWs
})

// -----------------------------------------------------------------
// Tests
// -----------------------------------------------------------------

describe('websocketConnect', () => {
  test('invalid URL returns invalid-url without touching WebSocket', async () => {
    const stub = makeStubCtor()
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'not a url',
      subprotocols: [],
      headers: [],
    })
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('invalid-url')
    expect(stub.lastInstance()).toBeUndefined()
  })

  test('non-ws scheme returns invalid-url', async () => {
    const stub = makeStubCtor()
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'https://example.test/',
      subprotocols: [],
      headers: [],
    })
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('invalid-url')
  })

  test('unsupported environment (no WebSocket global) returns unsupported', async () => {
    ;(globalThis as { WebSocket?: unknown }).WebSocket = undefined
    const res = await websocketConnect({
      url: 'wss://example.test/',
      subprotocols: [],
      headers: [],
    })
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('unsupported')
  })

  test('ctor throwing surfaces as network (best-effort classify)', async () => {
    const stub = makeStubCtor({ throwOnConstruct: new Error('boom') })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'wss://example.test/',
      subprotocols: [],
      headers: [],
    })
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('network')
  })

  test('successful open yields connection + streams', async () => {
    const stub = makeStubCtor({ synchronousOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'wss://example.test/',
      subprotocols: [],
      headers: [],
    })
    expect(res.ok).toBe(true)
    if (!res.ok) return
    expect(res.inbound).toBeInstanceOf(ReadableStream)
    expect(res.outbound).toBeInstanceOf(WritableStream)
  })

  test('inbound stream yields text + binary frames as WebsocketFrame', async () => {
    const stub = makeStubCtor({ synchronousOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'wss://example.test/',
      subprotocols: [],
      headers: [],
    })
    if (!res.ok) throw new Error('connect failed')

    const ws = stub.lastInstance()!
    // Simulate two incoming frames.
    ws.simulateMessage('hello')
    ws.simulateMessage(new Uint8Array([1, 2, 3]).buffer)

    const reader = res.inbound.getReader()
    const first = await reader.read()
    expect(first.done).toBe(false)
    const firstFrame = first.value as WebsocketFrame
    expect(firstFrame.kind).toBe('text')
    if (firstFrame.kind === 'text') expect(firstFrame.text).toBe('hello')

    const second = await reader.read()
    expect(second.done).toBe(false)
    const secondFrame = second.value as WebsocketFrame
    expect(secondFrame.kind).toBe('binary')
    if (secondFrame.kind === 'binary') {
      expect(Array.from(secondFrame.data)).toEqual([1, 2, 3])
    }

    // Server closes; reader sees done.
    ws.simulateClose(1000, 'bye')
    const third = await reader.read()
    expect(third.done).toBe(true)
    expect(res.connection.closeInfo).toEqual({ code: 1000, reason: 'bye' })
  })

  test('outbound WritableStream funnels frames into ws.send', async () => {
    const stub = makeStubCtor({ synchronousOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'wss://example.test/',
      subprotocols: [],
      headers: [],
    })
    if (!res.ok) throw new Error('connect failed')

    const ws = stub.lastInstance()!
    const writer = res.outbound.getWriter()
    await writer.write({ kind: 'text', text: 'ping' })
    await writer.write({ kind: 'binary', data: new Uint8Array([9, 8, 7]) })

    expect(ws.sent[0]).toBe('ping')
    expect(ws.sent[1]).toBeInstanceOf(Uint8Array)
    expect(Array.from(ws.sent[1] as Uint8Array)).toEqual([9, 8, 7])
  })

  test('close() propagates code + reason', async () => {
    const stub = makeStubCtor({ synchronousOpen: true })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'wss://example.test/',
      subprotocols: [],
      headers: [],
    })
    if (!res.ok) throw new Error('connect failed')
    const ws = stub.lastInstance()!
    res.connection.close(1011, 'server-error')
    expect(ws.closedWith).toEqual({ code: 1011, reason: 'server-error' })
  })

  test('close before open returns handshake-failed for protocol codes', async () => {
    const stub = makeStubCtor({ closeBeforeOpen: { code: 1002, reason: 'nope' } })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'wss://example.test/',
      subprotocols: [],
      headers: [],
    })
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('handshake-failed')
    if (res.error.kind !== 'handshake-failed') return
    expect(res.error.status).toBe(1002)
  })

  test('close before open with TLS code returns tls arm', async () => {
    const stub = makeStubCtor({ closeBeforeOpen: { code: 1015, reason: 'cert expired' } })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'wss://example.test/',
      subprotocols: [],
      headers: [],
    })
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('tls')
  })

  test('error before open classifies to network by default', async () => {
    const stub = makeStubCtor({ errorBeforeOpen: new Error('socket died') })
    ;(globalThis as { WebSocket?: unknown }).WebSocket = stub.Ctor
    const res = await websocketConnect({
      url: 'wss://example.test/',
      subprotocols: [],
      headers: [],
    })
    expect(res.ok).toBe(false)
    if (res.ok) return
    expect(res.error.kind).toBe('network')
  })
})
