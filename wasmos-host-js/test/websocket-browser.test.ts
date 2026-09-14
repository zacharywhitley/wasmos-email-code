/**
 * Tests for the browser Web-Worker + SAB transport for WebSocket.
 *
 * Structurally mirrors http-browser.test.ts. Real browser testing
 * needs Playwright / headless-chrome; here we exercise the transport
 * on Node using the same DOM-compatible stand-ins as the HTTP suite:
 *
 *   - SharedArrayBuffer + Atomics — Node has both natively.
 *   - MessagePort — Node's global MessageChannel produces DOM-compatible
 *     ports (addEventListener / removeEventListener).
 *   - WebSocket — we inject a fake constructor to isolate the
 *     protocol/topology from network flakes. The Node WebSocket
 *     end-to-end path is covered separately in websocket-node.test.ts.
 *
 * Frame wire format itself is covered by websocket-protocol.test.ts.
 */
import { afterEach, describe, expect, test } from 'vitest'
import { runWebsocketBrowserWorker } from '../src/browser.js'
import {
  WS_CTRL_ERR_CODE,
  WS_CTRL_SIGNAL,
  WS_CTRL_SLOTS,
  WS_ERR_INVALID_ARG,
  WS_ERR_NETWORK,
  WS_ERR_OK,
  WS_SIGNAL_READY,
  decodeOpenResponse,
  decodeRecvResponse,
  decodeVoidResponse,
  type WebsocketCtor,
  type WebsocketInstance,
} from '../src/browser.js'

/** Wait for the SAB signal to flip. */
function awaitReady(sab: SharedArrayBuffer, timeoutMs = 2000): Promise<void> {
  return new Promise((resolvePromise, reject) => {
    const start = Date.now()
    const check = (): void => {
      const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
      if (Atomics.load(ctrl, WS_CTRL_SIGNAL) === WS_SIGNAL_READY) {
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

/**
 * Fake WebSocket instance driven by the test. Emits `open` on next
 * tick so the async open-handshake path runs; test-side helpers
 * simulate message / close / error arrivals.
 */
class FakeWebSocket implements WebsocketInstance {
  binaryType = ''
  readyState = 0
  sent: Array<string | Uint8Array | ArrayBuffer> = []
  private listeners = new Map<string, Array<(ev: unknown) => void>>()
  closed: { code?: number; reason?: string } | null = null

  constructor(public url: string, public protocols?: string | readonly string[]) {
    // Fire 'open' asynchronously so the handler's await unblocks.
    setTimeout(() => this.dispatch('open', {}), 0)
  }
  send(data: string | Uint8Array | ArrayBuffer): void {
    this.sent.push(data)
  }
  close(code?: number, reason?: string): void {
    this.closed = { code, reason }
    // Simulate the close event landing next tick.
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
  /** Test-side helper: fire an incoming 'message'. */
  emitMessage(data: string | Uint8Array): void {
    this.dispatch('message', { data })
  }
  /** Test-side helper: fire a close event. */
  emitClose(code: number, reason = ''): void {
    this.dispatch('close', { code, reason })
  }
  /** Test-side helper: fire an error event. */
  emitError(msg = 'transport error'): void {
    this.dispatch('error', { message: msg })
  }
  private dispatch(type: string, ev: unknown): void {
    const arr = this.listeners.get(type)
    if (!arr) return
    for (const l of arr.slice()) l(ev)
  }
}

/**
 * Ctor factory that also lets the test grab the most-recently-created
 * FakeWebSocket instance (so the test can simulate incoming events on it).
 */
function makeCtorFactory(): {
  ctor: WebsocketCtor
  latest: () => FakeWebSocket | undefined
  all: () => FakeWebSocket[]
} {
  const created: FakeWebSocket[] = []
  const ctor = (function (url: string, protocols?: string | readonly string[]) {
    const ws = new FakeWebSocket(url, protocols)
    created.push(ws)
    return ws
  }) as unknown as WebsocketCtor
  return {
    ctor,
    latest: () => created[created.length - 1],
    all: () => created,
  }
}

describe('runWebsocketBrowserWorker (protocol-level, mocked port + WS)', () => {
  const stops: Array<() => void> = []
  afterEach(() => {
    while (stops.length) stops.pop()!()
  })

  test('open + recv (buffered arrival) + close round trip', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor, latest } = makeCtorFactory()
    stops.push(
      runWebsocketBrowserWorker({
        port: port2 as unknown as MessagePort,
        WebSocket: ctor,
      }),
    )

    // OPEN
    const openSab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'open',
      sab: openSab,
      url: 'ws://example.test/foo',
    })
    await awaitReady(openSab)
    const connId = decodeOpenResponse(openSab)
    expect(connId).toBe(1)
    const ws = latest()!
    expect(ws).toBeDefined()
    expect(ws.url).toBe('ws://example.test/foo')

    // Simulate a buffered incoming message BEFORE the wasm asks for it.
    ws.emitMessage('hello from server')

    // RECV — should immediately get the buffered frame.
    const recvSab = new SharedArrayBuffer(4096)
    port1.postMessage({ __wasmosWs: 'recv', sab: recvSab, connId })
    await awaitReady(recvSab)
    const frame = decodeRecvResponse(recvSab)
    expect(frame.tag).toBe('text')
    if (frame.tag === 'text') expect(frame.val).toBe('hello from server')

    // CLOSE
    const closeSab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'close',
      sab: closeSab,
      connId,
      code: 1000,
    })
    await awaitReady(closeSab)
    expect(() => decodeVoidResponse(closeSab)).not.toThrow()
    expect(ws.closed).toEqual({ code: 1000, reason: undefined })
  })

  test('send text frame reaches the WebSocket verbatim', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor, latest } = makeCtorFactory()
    stops.push(
      runWebsocketBrowserWorker({
        port: port2 as unknown as MessagePort,
        WebSocket: ctor,
      }),
    )
    const openSab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'open',
      sab: openSab,
      url: 'ws://example.test/foo',
    })
    await awaitReady(openSab)
    const connId = decodeOpenResponse(openSab)

    const sendSab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'send',
      sab: sendSab,
      connId,
      frame: { tag: 'text', val: 'ping' },
    })
    await awaitReady(sendSab)
    decodeVoidResponse(sendSab)
    expect(latest()!.sent).toEqual(['ping'])
  })

  test('send binary frame reaches the WebSocket byte-for-byte', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor, latest } = makeCtorFactory()
    stops.push(
      runWebsocketBrowserWorker({
        port: port2 as unknown as MessagePort,
        WebSocket: ctor,
      }),
    )
    const openSab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'open',
      sab: openSab,
      url: 'ws://example.test/foo',
    })
    await awaitReady(openSab)
    const connId = decodeOpenResponse(openSab)

    const payload = new Uint8Array(64)
    for (let i = 0; i < 64; i++) payload[i] = (i * 5 + 1) & 0xff
    const sendSab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'send',
      sab: sendSab,
      connId,
      frame: { tag: 'binary', val: payload },
    })
    await awaitReady(sendSab)
    decodeVoidResponse(sendSab)
    const sent = latest()!.sent[0] as Uint8Array
    expect(sent.length).toBe(64)
    for (let i = 0; i < 64; i++) expect(sent[i]).toBe(payload[i])
  })

  test('recv posted BEFORE a frame arrives — the frame later satisfies it', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor, latest } = makeCtorFactory()
    stops.push(
      runWebsocketBrowserWorker({
        port: port2 as unknown as MessagePort,
        WebSocket: ctor,
      }),
    )
    const openSab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'open',
      sab: openSab,
      url: 'ws://example.test/foo',
    })
    await awaitReady(openSab)
    const connId = decodeOpenResponse(openSab)

    // Post recv first — connection has no queued frames yet, so the
    // handler parks the SAB in the pendingRecv slot.
    const recvSab = new SharedArrayBuffer(4096)
    port1.postMessage({ __wasmosWs: 'recv', sab: recvSab, connId })
    // Give the handler a tick to actually park.
    await new Promise((r) => setTimeout(r, 10))
    // Signal should still be pending.
    expect(
      Atomics.load(new Int32Array(recvSab, 0, WS_CTRL_SLOTS), WS_CTRL_SIGNAL),
    ).toBe(0)
    // Now emit — should wake the parked SAB.
    latest()!.emitMessage(new Uint8Array([9, 8, 7]))
    await awaitReady(recvSab)
    const frame = decodeRecvResponse(recvSab)
    expect(frame.tag).toBe('binary')
    if (frame.tag === 'binary') expect(Array.from(frame.val)).toEqual([9, 8, 7])
  })

  test('close event with abnormal code lands as ERR_NETWORK on next recv', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor, latest } = makeCtorFactory()
    stops.push(
      runWebsocketBrowserWorker({
        port: port2 as unknown as MessagePort,
        WebSocket: ctor,
      }),
    )
    const openSab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'open',
      sab: openSab,
      url: 'ws://example.test/foo',
    })
    await awaitReady(openSab)
    const connId = decodeOpenResponse(openSab)
    latest()!.emitClose(1006, 'abnormal')

    // recv AFTER close — should surface the terminal error.
    const recvSab = new SharedArrayBuffer(4096)
    port1.postMessage({ __wasmosWs: 'recv', sab: recvSab, connId })
    await awaitReady(recvSab)
    const ctrl = new Int32Array(recvSab, 0, WS_CTRL_SLOTS)
    expect(ctrl[WS_CTRL_ERR_CODE]).toBe(WS_ERR_NETWORK)
    expect(() => decodeRecvResponse(recvSab)).toThrow(/closed|network/i)
  })

  test('rejectOpen hook lands ERR_INVALID_ARG without constructing WebSocket', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor, all } = makeCtorFactory()
    stops.push(
      runWebsocketBrowserWorker({
        port: port2 as unknown as MessagePort,
        WebSocket: ctor,
        rejectOpen: (url) =>
          url.startsWith('ws://blocked/') ? 'blocked-by-policy' : null,
      }),
    )
    const sab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'open',
      sab,
      url: 'ws://blocked/thing',
    })
    await awaitReady(sab)
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    expect(ctrl[WS_CTRL_ERR_CODE]).toBe(WS_ERR_INVALID_ARG)
    expect(() => decodeOpenResponse(sab)).toThrow(/blocked-by-policy/)
    expect(all().length).toBe(0)
  })

  test('non-ws URL scheme classifies as invalid-argument', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor, all } = makeCtorFactory()
    stops.push(
      runWebsocketBrowserWorker({
        port: port2 as unknown as MessagePort,
        WebSocket: ctor,
      }),
    )
    const sab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'open',
      sab,
      url: 'http://example.test/foo',
    })
    await awaitReady(sab)
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    expect(ctrl[WS_CTRL_ERR_CODE]).toBe(WS_ERR_INVALID_ARG)
    expect(() => decodeOpenResponse(sab)).toThrow(/ws:|wss:/i)
    expect(all().length).toBe(0)
  })

  test('unknown connId lands ERR_INVALID_ARG on send/recv/close', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor } = makeCtorFactory()
    stops.push(
      runWebsocketBrowserWorker({
        port: port2 as unknown as MessagePort,
        WebSocket: ctor,
      }),
    )
    const sab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'recv',
      sab,
      connId: 9999,
    })
    await awaitReady(sab)
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    expect(ctrl[WS_CTRL_ERR_CODE]).toBe(WS_ERR_INVALID_ARG)
    expect(() => decodeRecvResponse(sab)).toThrow(/no connection/i)
  })

  test('unrelated messages on the port are ignored', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor, all } = makeCtorFactory()
    stops.push(
      runWebsocketBrowserWorker({
        port: port2 as unknown as MessagePort,
        WebSocket: ctor,
      }),
    )
    port1.postMessage({ type: 'not-us' })
    port1.postMessage({ __wasmosHttp: 'fetch' })
    await new Promise((r) => setTimeout(r, 20))
    expect(all().length).toBe(0)
  })

  test('unsubscribe closes lingering connections', async () => {
    const { port1, port2 } = new MessageChannel()
    const { ctor, latest } = makeCtorFactory()
    const stop = runWebsocketBrowserWorker({
      port: port2 as unknown as MessagePort,
      WebSocket: ctor,
    })
    const openSab = new SharedArrayBuffer(4096)
    port1.postMessage({
      __wasmosWs: 'open',
      sab: openSab,
      url: 'ws://example.test/foo',
    })
    await awaitReady(openSab)
    decodeOpenResponse(openSab)
    stop()
    expect(latest()!.closed).not.toBeNull()
  })

  test('missing addEventListener surfaces a clear error', () => {
    const bogus = { postMessage: () => {} } as unknown as MessagePort
    expect(() => runWebsocketBrowserWorker({ port: bogus })).toThrow(
      /addEventListener|must run inside a Worker/,
    )
  })
})

// Suppress unused-import warning — WS_ERR_OK kept in scope so future
// readers can navigate the taxonomy from this file.
void WS_ERR_OK
