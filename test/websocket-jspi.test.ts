/**
 * Tests for the JSPI transport for `wasmos:host/websocket`.
 *
 * Structurally mirrors http-jspi.test.ts. Two layers of coverage:
 *
 *   1. Shape / mock tests — exercise `enableWebsocketForJspi` and
 *      `makeJspiWebsocketOpen` directly with a fake WebSocket. Verify
 *      the returned bundle has the right keys, the open handshake
 *      awaits the 'open' event, send/recv/close are async and honor
 *      rejectOpen, buffered frames satisfy immediate recvs, parked
 *      recvs get satisfied when a later frame arrives, and terminal
 *      close/error events break the recv loop cleanly.
 *
 *   2. JSPI availability — this suite runs the shape tests
 *      unconditionally (they don't need JSPI); a separate `describeJspi`
 *      block is reserved for future WebAssembly.Suspending checks
 *      matching the http-jspi pattern.
 */
import { describe, expect, test } from 'vitest'
import { makeHostJsImports } from '../src/host-js.js'
import {
  enableWebsocketForJspi,
  makeJspiWebsocketOpen,
  makeJspiWebsocketRecv,
  makeJspiWebsocketSend,
  makeJspiWebsocketClose,
  type JspiConnection,
} from '../src/jspi.js'
import type { WsFrame } from '../src/websocket-protocol.js'

// -----------------------------------------------------------------------------
// Fake WebSocket — same shape as the browser-transport test's fake,
// duplicated here so this suite doesn't cross-depend on the other.
// -----------------------------------------------------------------------------

class FakeWebSocket {
  binaryType = ''
  readyState = 0
  sent: Array<string | Uint8Array | ArrayBuffer> = []
  closed: { code?: number; reason?: string } | null = null
  private listeners = new Map<string, Array<(ev: unknown) => void>>()

  constructor(public url: string, public protocols?: string | readonly string[]) {
    setTimeout(() => this.dispatch('open', {}), 0)
  }
  send(data: string | Uint8Array | ArrayBuffer): void {
    this.sent.push(data)
  }
  close(code?: number, reason?: string): void {
    this.closed = { code, reason }
    setTimeout(() => this.dispatch('close', { code: code ?? 1000, reason: reason ?? '' }), 0)
  }
  addEventListener(type: string, listener: (ev: unknown) => void): void {
    let arr = this.listeners.get(type)
    if (!arr) {
      arr = []
      this.listeners.set(type, arr)
    }
    arr.push(listener)
  }
  removeEventListener(type: string, listener: (ev: unknown) => void): void {
    const arr = this.listeners.get(type)
    if (!arr) return
    const i = arr.indexOf(listener)
    if (i >= 0) arr.splice(i, 1)
  }
  emitMessage(data: string | Uint8Array): void {
    this.dispatch('message', { data })
  }
  emitClose(code: number, reason = ''): void {
    this.dispatch('close', { code, reason })
  }
  emitError(msg = 'transport error'): void {
    this.dispatch('error', { message: msg })
  }
  private dispatch(type: string, ev: unknown): void {
    const arr = this.listeners.get(type)
    if (!arr) return
    for (const l of arr.slice()) l(ev)
  }
}

function makeCtor(): {
  ctor: unknown
  latest: () => FakeWebSocket | undefined
  all: () => FakeWebSocket[]
} {
  const created: FakeWebSocket[] = []
  const ctor = function (this: unknown, url: string, protocols?: string | readonly string[]) {
    const ws = new FakeWebSocket(url, protocols)
    created.push(ws)
    return ws
  }
  return {
    ctor,
    latest: () => created[created.length - 1],
    all: () => created,
  }
}

// -----------------------------------------------------------------------------
// Shape tests
// -----------------------------------------------------------------------------

describe('enableWebsocketForJspi (shape)', () => {
  test('returns a full makeHostJsImports-shaped bundle', () => {
    const { ctor } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const bundle = enableWebsocketForJspi({ WebSocket: ctor as any })
    expect(bundle['host:js/component']).toBeDefined()
    expect(bundle['host:js/engine']).toBeDefined()
    expect(bundle['wasmos:host/websocket']).toBeDefined()
    const ws = bundle['wasmos:host/websocket'] as { open?: unknown }
    expect(typeof ws.open).toBe('function')
  })

  test('open returns a Promise resolving to a JspiConnection', async () => {
    const { ctor, latest } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeJspiWebsocketOpen({ WebSocket: ctor as any })
    const promise = open('ws://example.test/x')
    expect(promise).toBeInstanceOf(Promise)
    const conn = await promise
    expect(typeof conn.send).toBe('function')
    expect(typeof conn.recv).toBe('function')
    expect(typeof conn.close).toBe('function')
    expect(latest()!.url).toBe('ws://example.test/x')
  })

  test('send + recv round-trip a text frame', async () => {
    const { ctor, latest } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeJspiWebsocketOpen({ WebSocket: ctor as any })
    const conn = await open('ws://example.test/x')
    await conn.send({ tag: 'text', val: 'ping' })
    expect(latest()!.sent).toEqual(['ping'])
    latest()!.emitMessage('pong')
    const frame = await conn.recv()
    expect(frame.tag).toBe('text')
    if (frame.tag === 'text') expect(frame.val).toBe('pong')
  })

  test('send + recv round-trip a binary frame', async () => {
    const { ctor, latest } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeJspiWebsocketOpen({ WebSocket: ctor as any })
    const conn = await open('ws://example.test/x')
    const payload = new Uint8Array([1, 2, 3, 4, 5])
    await conn.send({ tag: 'binary', val: payload })
    expect(latest()!.sent).toEqual([payload])
    const respBytes = new Uint8Array([9, 8, 7])
    latest()!.emitMessage(respBytes)
    const frame = await conn.recv()
    expect(frame.tag).toBe('binary')
    if (frame.tag === 'binary') expect(Array.from(frame.val)).toEqual([9, 8, 7])
  })

  test('recv posted BEFORE frame arrives — resolves when frame lands', async () => {
    const { ctor, latest } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeJspiWebsocketOpen({ WebSocket: ctor as any })
    const conn = await open('ws://example.test/x')
    const recvP = conn.recv()
    // Delay the frame arrival.
    setTimeout(() => latest()!.emitMessage('late'), 10)
    const frame = await recvP
    expect(frame.tag).toBe('text')
    if (frame.tag === 'text') expect(frame.val).toBe('late')
  })

  test('close event terminates a pending recv with a network error', async () => {
    const { ctor, latest } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeJspiWebsocketOpen({ WebSocket: ctor as any })
    const conn = await open('ws://example.test/x')
    const recvP = conn.recv()
    setTimeout(() => latest()!.emitClose(1006), 10)
    await expect(recvP).rejects.toThrow(/closed|network/i)
  })

  test('rejectOpen short-circuits with invalid-argument', async () => {
    const { ctor, all } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeJspiWebsocketOpen({
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      WebSocket: ctor as any,
      rejectOpen: (u) => (u.startsWith('ws://blocked/') ? 'blocked-by-policy' : null),
    })
    await expect(open('ws://blocked/thing')).rejects.toThrow(/invalid-argument|blocked-by-policy/)
    expect(all().length).toBe(0)
  })

  test('non-ws scheme classifies as invalid-argument', async () => {
    const { ctor, all } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeJspiWebsocketOpen({ WebSocket: ctor as any })
    await expect(open('http://example.test/x')).rejects.toThrow(/ws:|wss:/i)
    expect(all().length).toBe(0)
  })

  test('bare accessors return bound async functions', async () => {
    const { ctor, latest } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeJspiWebsocketOpen({ WebSocket: ctor as any })
    const conn: JspiConnection = await open('ws://example.test/x')
    const send = makeJspiWebsocketSend(conn)
    const recv = makeJspiWebsocketRecv(conn)
    const close = makeJspiWebsocketClose(conn)
    expect(typeof send).toBe('function')
    expect(typeof recv).toBe('function')
    expect(typeof close).toBe('function')
    await send({ tag: 'text', val: 'hi' })
    expect(latest()!.sent).toEqual(['hi'])
    await close(1000, 'bye')
    expect(latest()!.closed).toEqual({ code: 1000, reason: 'bye' })
  })

  test('makeHostJsImports jspiWebsocket flag plugs open in directly', async () => {
    const { ctor } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const bundle = makeHostJsImports({ jspiWebsocket: makeJspiWebsocketOpen({ WebSocket: ctor as any }) })
    const ws = bundle['wasmos:host/websocket'] as { open: (url: string) => Promise<unknown> }
    const conn = (await ws.open('ws://example.test/x')) as JspiConnection
    expect(typeof conn.send).toBe('function')
  })

  test('default stub (no jspi flag, no SAB transport enabled) throws unsupported', () => {
    const bundle = makeHostJsImports()
    const ws = bundle['wasmos:host/websocket'] as {
      Connection: { open: (u: string) => unknown }
    }
    expect(() => ws.Connection.open('ws://example.test/x')).toThrow(/unsupported/)
  })
})

// Keep WsFrame in scope so the type import doesn't drop.
void ({ tag: 'text', val: '' } as WsFrame)
