/**
 * Browser Web-Worker transport for `wasmos:host/websocket`.
 *
 * Sibling to `http-browser.ts`. Implements the SAB proxy pattern
 * described in `websocket-protocol.ts` on browsers: the wasm side
 * runs in a dedicated Web Worker (Worker A); a second dedicated Web
 * Worker (Worker B) owns real `WebSocket` instances and shuttles
 * frames back to A via one SAB per wasm-side call.
 *
 * ## Hard prerequisite: cross-origin isolation
 *
 * SharedArrayBuffer is only constructable on pages served with
 * COOP: same-origin + COEP: require-corp. See the http-browser
 * module docs for the full failure-mode discussion; the WebSocket
 * transport shares the same prerequisites.
 *
 * ## Contract
 *
 * Three setup calls — one on the main page, one on each worker.
 * Structurally identical to the HTTP transport; only the discriminator
 * changes:
 *
 *   // Main page (cross-origin isolated), once:
 *   const wasm = new Worker('./wasm-worker.js',  { type: 'module' })
 *   const wsW  = new Worker('./ws-worker.js',    { type: 'module' })
 *   const chan = new MessageChannel()
 *   wasm.postMessage({ __wasmosWs: 'init', port: chan.port1 }, [chan.port1])
 *   wsW.postMessage( { __wasmosWs: 'init', port: chan.port2 }, [chan.port2])
 *
 *   // Worker A (wasm worker):
 *   import { enableWebsocketForBrowserWorker } from '@tegmentum/wasmos-host-js/browser'
 *   self.addEventListener('message', (ev) => {
 *     if (ev.data?.__wasmosWs === 'init') {
 *       enableWebsocketForBrowserWorker({ port: ev.data.port })
 *     }
 *   })
 *
 *   // Worker B (websocket worker):
 *   import { runWebsocketBrowserWorker } from '@tegmentum/wasmos-host-js/browser'
 *   self.addEventListener('message', (ev) => {
 *     if (ev.data?.__wasmosWs === 'init') {
 *       runWebsocketBrowserWorker({ port: ev.data.port })
 *     }
 *   })
 *
 * `runWebsocketBrowserWorker` also accepts no arguments; in that
 * shape it listens on `self` directly (useful when Worker A owns
 * Worker B as a nested worker).
 *
 * ## The bidirectional-buffer challenge
 *
 * Identical shape to the Node backend — see `websocket-node.ts` for
 * the full discussion. Per-connection frame queue + pending-recv
 * slot; wasm-side is single-threaded so at most one pending recv
 * per connection.
 *
 * ## Not covered
 *
 *  - Main-thread wasm. `Atomics.wait` is spec-forbidden on the
 *    browser main thread. Wasm MUST live in a Worker.
 *  - Streaming frames. WIT `frame` is a whole payload today
 *    (ADR-0007 §Consequences).
 *  - Cloudflare Workers. Use the JSPI transport (`./jspi`).
 */

import { setWebsocketConnectionCls } from './host-js.js'
import {
  WS_CTRL_SIGNAL,
  WS_CTRL_SLOTS,
  WS_DEFAULT_BUFFER_BYTES,
  WS_ERR_CLOSED,
  WS_ERR_INVALID_ARG,
  WS_ERR_NETWORK,
  WS_ERR_OTHER,
  WS_MIN_BUFFER_BYTES,
  WS_SIGNAL_PENDING,
  WS_SIGNAL_READY,
  decodeOpenResponse,
  decodeRecvResponse,
  decodeVoidResponse,
  encodeOpenSuccess,
  encodeRecvSuccess,
  encodeVoidSuccess,
  isWsRequestMessage,
  writeWsErrorInto,
  type WebsocketCtor,
  type WebsocketInstance,
  type WsConnectionCls,
  type WsConnectionInstance,
  type WsFrame,
} from './websocket-protocol.js'

/** Duck-typed EventTarget-with-postMessage (matches http-browser). */
interface WsPostTarget {
  postMessage(message: unknown, transfer?: readonly Transferable[]): void
  addEventListener(
    type: 'message',
    listener: (ev: MessageEvent) => void,
    options?: boolean | AddEventListenerOptions,
  ): void
  removeEventListener(
    type: 'message',
    listener: (ev: MessageEvent) => void,
    options?: boolean | EventListenerOptions,
  ): void
  start?(): void
}

// -----------------------------------------------------------------------------
// Client (Worker A / wasm worker) — the sync WsConnection swapped in.
// -----------------------------------------------------------------------------

export interface WebsocketBrowserClientOptions {
  /** Where to postMessage WebSocket ops. See http-browser for shape. */
  readonly port: MessagePort | Worker
  /** SAB size in bytes. Default 4 MiB. */
  readonly bufferBytes?: number
  /** Open handshake wait cap in millis. Default 30_000. */
  readonly openTimeoutMs?: number
}

export function enableWebsocketForBrowserWorker(
  options: WebsocketBrowserClientOptions,
): void {
  if (typeof SharedArrayBuffer !== 'function') {
    throw new Error(
      'wasmos:host/websocket: SharedArrayBuffer is unavailable — the hosting page must be ' +
        'cross-origin isolated (COOP: same-origin, COEP: require-corp) for the SAB transport.',
    )
  }
  if (typeof Atomics === 'undefined' || typeof Atomics.wait !== 'function') {
    throw new Error(
      'wasmos:host/websocket: Atomics.wait is unavailable in this environment; ' +
        'the SAB transport cannot bridge sync wasm to async WebSocket here.',
    )
  }
  const target = options.port as WsPostTarget | null | undefined
  if (target == null || typeof target.postMessage !== 'function') {
    throw new Error(
      'wasmos:host/websocket: enableWebsocketForBrowserWorker requires a MessagePort or Worker ' +
        `as \`port\` — got ${target === null ? 'null' : typeof target}.`,
    )
  }
  if (typeof target.start === 'function') {
    try {
      target.start()
    } catch {
      /* already started */
    }
  }
  const bufferBytes = Math.max(
    WS_MIN_BUFFER_BYTES,
    options.bufferBytes ?? WS_DEFAULT_BUFFER_BYTES,
  )
  const openTimeoutMs = options.openTimeoutMs ?? 30_000
  setWebsocketConnectionCls(
    makeWebsocketBrowserConnectionCls(target, bufferBytes, openTimeoutMs),
  )
}

function makeWebsocketBrowserConnectionCls(
  target: WsPostTarget,
  bufferBytes: number,
  openTimeoutMs: number,
): WsConnectionCls {
  const roundtrip = (msg: unknown, waitMs: number): SharedArrayBuffer => {
    const sab = new SharedArrayBuffer(bufferBytes)
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    Atomics.store(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_PENDING)
    target.postMessage({ ...(msg as object), sab })
    const outcome =
      waitMs === Infinity
        ? Atomics.wait(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_PENDING)
        : Atomics.wait(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_PENDING, waitMs)
    if (outcome === 'timed-out') {
      throw new Error(
        `wasmos:host/websocket: timed out waiting ${waitMs}ms for websocket worker to respond. ` +
          `Confirm runWebsocketBrowserWorker was installed on the other end of the port.`,
      )
    }
    return sab
  }

  class WsConnectionBrowser implements WsConnectionInstance {
    constructor(private readonly connId: number) {}

    static open(
      url: string,
      subprotocols?: readonly string[],
      headers?: ReadonlyArray<readonly [string, Uint8Array]>,
    ): WsConnectionBrowser {
      const sab = roundtrip(
        { __wasmosWs: 'open', url, subprotocols, headers },
        openTimeoutMs,
      )
      const id = decodeOpenResponse(sab)
      return new WsConnectionBrowser(id)
    }

    send(frame: WsFrame): void {
      const sab = roundtrip(
        { __wasmosWs: 'send', connId: this.connId, frame },
        Infinity,
      )
      decodeVoidResponse(sab)
    }

    recv(): WsFrame {
      const sab = roundtrip(
        { __wasmosWs: 'recv', connId: this.connId },
        Infinity,
      )
      return decodeRecvResponse(sab)
    }

    close(code?: number, reason?: string): void {
      const sab = roundtrip(
        { __wasmosWs: 'close', connId: this.connId, code, reason },
        openTimeoutMs,
      )
      decodeVoidResponse(sab)
    }
  }
  return WsConnectionBrowser
}

// -----------------------------------------------------------------------------
// Handler (Worker B / websocket worker) — owns the real WebSocket
// instances, buffers frames, services envelopes.
// -----------------------------------------------------------------------------

export interface WebsocketBrowserWorkerOptions {
  readonly port?: MessagePort
  /**
   * WebSocket constructor. Defaults to `globalThis.WebSocket` — in
   * browsers that's the DOM WebSocket. Tests inject an alternative.
   */
  readonly WebSocket?: WebsocketCtor
  /** Same shape as the Node transport's rejectOpen. */
  readonly rejectOpen?: (url: string) => string | null
}

interface ConnectionState {
  readonly id: number
  readonly ws: WebsocketInstance
  readonly frameQueue: WsFrame[]
  pendingRecv: SharedArrayBuffer | null
  terminalError: { code: number; message: string } | null
}

export function runWebsocketBrowserWorker(
  options: WebsocketBrowserWorkerOptions = {},
): () => void {
  const Ctor =
    options.WebSocket ??
    ((globalThis as unknown as { WebSocket?: WebsocketCtor }).WebSocket)
  if (typeof Ctor !== 'function') {
    throw new Error(
      'wasmos:host/websocket: runWebsocketBrowserWorker needs a WebSocket constructor. ' +
        'Browsers ship one on globalThis; pass options.WebSocket to inject a mock.',
    )
  }
  const source: WsPostTarget =
    (options.port as WsPostTarget | undefined) ??
    (globalThis as unknown as WsPostTarget)
  if (typeof source.addEventListener !== 'function') {
    throw new Error(
      'wasmos:host/websocket: runWebsocketBrowserWorker: source has no addEventListener — ' +
        'must run inside a Worker (so `self` is a DedicatedWorkerGlobalScope) or be ' +
        'given a MessagePort via options.port.',
    )
  }
  if (typeof source.start === 'function') {
    try {
      source.start()
    } catch {
      /* already started */
    }
  }
  const rejectOpen = options.rejectOpen

  const conns = new Map<number, ConnectionState>()
  let nextId = 1

  const handler = (ev: MessageEvent): void => {
    const msg = ev.data
    if (!isWsRequestMessage(msg)) return
    switch (msg.__wasmosWs) {
      case 'open':
        void serviceOpen(
          msg.sab,
          msg.url,
          msg.subprotocols,
          Ctor,
          rejectOpen,
          conns,
          () => nextId++,
        )
        return
      case 'send':
        void serviceSend(msg.sab, msg.connId, msg.frame, conns)
        return
      case 'recv':
        serviceRecv(msg.sab, msg.connId, conns)
        return
      case 'close':
        serviceClose(msg.sab, msg.connId, msg.code, msg.reason, conns)
        return
    }
  }
  source.addEventListener('message', handler)
  return (): void => {
    source.removeEventListener('message', handler)
    for (const st of conns.values()) {
      try {
        st.ws.close(1001, 'worker teardown')
      } catch {
        /* ignore */
      }
    }
    conns.clear()
  }
}

async function serviceOpen(
  sab: SharedArrayBuffer,
  url: string,
  subprotocols: readonly string[] | undefined,
  Ctor: WebsocketCtor,
  rejectOpen: WebsocketBrowserWorkerOptions['rejectOpen'],
  conns: Map<number, ConnectionState>,
  allocId: () => number,
): Promise<void> {
  try {
    if (rejectOpen) {
      const why = rejectOpen(url)
      if (why !== null && why !== undefined) {
        writeWsErrorInto(
          sab,
          WS_ERR_INVALID_ARG,
          `wasmos:host/websocket: invalid-argument: ${why}`,
        )
        wake(sab)
        return
      }
    }
    let parsed: URL
    try {
      parsed = new URL(url)
    } catch (e) {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: ${errText(e)}`,
      )
      wake(sab)
      return
    }
    if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: url must be ws: or wss:, got ${parsed.protocol}`,
      )
      wake(sab)
      return
    }
    // Browser WebSocket signature: (url, subprotocols). It doesn't
    // accept a headers arg; the browser sends fixed headers derived
    // from the page origin + subprotocols. Callers who need custom
    // headers must use the Node / JSPI / server-side backends.
    let ws: WebsocketInstance
    try {
      ws = new Ctor(
        url,
        subprotocols && subprotocols.length > 0 ? [...subprotocols] : undefined,
      )
    } catch (e) {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: ${errText(e)}`,
      )
      wake(sab)
      return
    }
    try {
      ws.binaryType = 'arraybuffer'
    } catch {
      /* ignore */
    }
    const opened: Promise<Error | null> = new Promise((res) => {
      const onOpen = (): void => {
        ws.removeEventListener('open', onOpen)
        ws.removeEventListener('error', onError)
        res(null)
      }
      const onError = (ev: unknown): void => {
        ws.removeEventListener('open', onOpen)
        ws.removeEventListener('error', onError)
        res(new Error(extractErrorText(ev, 'connect')))
      }
      ws.addEventListener('open', onOpen)
      ws.addEventListener('error', onError)
    })
    const err = await opened
    if (err) {
      writeWsErrorInto(
        sab,
        WS_ERR_NETWORK,
        `wasmos:host/websocket: network error: ${err.message}`,
      )
      wake(sab)
      return
    }
    const id = allocId()
    const state: ConnectionState = {
      id,
      ws,
      frameQueue: [],
      pendingRecv: null,
      terminalError: null,
    }
    conns.set(id, state)
    ws.addEventListener('message', (ev: unknown) => {
      const frame = messageEventToFrame(ev)
      if (state.pendingRecv) {
        const target = state.pendingRecv
        state.pendingRecv = null
        encodeRecvSuccess(target, frame)
        wake(target)
      } else {
        state.frameQueue.push(frame)
      }
    })
    const terminate = (code: number, msg: string): void => {
      if (state.terminalError) return
      state.terminalError = { code, message: msg }
      if (state.pendingRecv) {
        const target = state.pendingRecv
        state.pendingRecv = null
        writeWsErrorInto(target, code, msg)
        wake(target)
      }
    }
    ws.addEventListener('close', (ev: unknown) => {
      const { code: closeCode, reason } = extractCloseInfo(ev)
      const isClean =
        closeCode === 1000 || closeCode === 1005 || closeCode === 0
      terminate(
        isClean ? WS_ERR_CLOSED : WS_ERR_NETWORK,
        `wasmos:host/websocket: connection closed (code=${closeCode}${reason ? `, reason=${JSON.stringify(reason)}` : ''})`,
      )
    })
    ws.addEventListener('error', (ev: unknown) => {
      terminate(
        WS_ERR_NETWORK,
        `wasmos:host/websocket: network error: ${extractErrorText(ev, 'transport')}`,
      )
    })
    encodeOpenSuccess(sab, id)
    wake(sab)
  } catch (e) {
    writeWsErrorInto(sab, WS_ERR_OTHER, `wasmos:host/websocket: ${errText(e)}`)
    wake(sab)
  }
}

async function serviceSend(
  sab: SharedArrayBuffer,
  connId: number,
  frame: WsFrame,
  conns: Map<number, ConnectionState>,
): Promise<void> {
  try {
    const st = conns.get(connId)
    if (!st) {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: no connection with id ${connId}`,
      )
      wake(sab)
      return
    }
    if (st.terminalError) {
      writeWsErrorInto(sab, st.terminalError.code, st.terminalError.message)
      wake(sab)
      return
    }
    try {
      if (frame.tag === 'text') st.ws.send(frame.val)
      else st.ws.send(frame.val)
      encodeVoidSuccess(sab)
    } catch (e) {
      writeWsErrorInto(
        sab,
        WS_ERR_NETWORK,
        `wasmos:host/websocket: network error on send: ${errText(e)}`,
      )
    }
    wake(sab)
  } catch (e) {
    writeWsErrorInto(sab, WS_ERR_OTHER, `wasmos:host/websocket: ${errText(e)}`)
    wake(sab)
  }
}

function serviceRecv(
  sab: SharedArrayBuffer,
  connId: number,
  conns: Map<number, ConnectionState>,
): void {
  const st = conns.get(connId)
  if (!st) {
    writeWsErrorInto(
      sab,
      WS_ERR_INVALID_ARG,
      `wasmos:host/websocket: invalid-argument: no connection with id ${connId}`,
    )
    wake(sab)
    return
  }
  if (st.frameQueue.length > 0) {
    const frame = st.frameQueue.shift()!
    encodeRecvSuccess(sab, frame)
    wake(sab)
    return
  }
  if (st.terminalError) {
    writeWsErrorInto(sab, st.terminalError.code, st.terminalError.message)
    wake(sab)
    return
  }
  if (st.pendingRecv) {
    writeWsErrorInto(
      sab,
      WS_ERR_OTHER,
      `wasmos:host/websocket: concurrent recv on connection ${connId} (should be impossible)`,
    )
    wake(sab)
    return
  }
  st.pendingRecv = sab
}

function serviceClose(
  sab: SharedArrayBuffer,
  connId: number,
  code: number | undefined,
  reason: string | undefined,
  conns: Map<number, ConnectionState>,
): void {
  try {
    const st = conns.get(connId)
    if (!st) {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: no connection with id ${connId}`,
      )
      wake(sab)
      return
    }
    try {
      st.ws.close(code, reason)
      encodeVoidSuccess(sab)
    } catch (e) {
      writeWsErrorInto(
        sab,
        WS_ERR_NETWORK,
        `wasmos:host/websocket: network error on close: ${errText(e)}`,
      )
    }
    wake(sab)
  } catch (e) {
    writeWsErrorInto(sab, WS_ERR_OTHER, `wasmos:host/websocket: ${errText(e)}`)
    wake(sab)
  }
}

function messageEventToFrame(ev: unknown): WsFrame {
  const data =
    typeof ev === 'object' && ev !== null && 'data' in (ev as object)
      ? (ev as { data: unknown }).data
      : ev
  if (typeof data === 'string') return { tag: 'text', val: data }
  if (data instanceof Uint8Array) {
    const copy = new Uint8Array(data.length)
    copy.set(data)
    return { tag: 'binary', val: copy }
  }
  if (data instanceof ArrayBuffer) return { tag: 'binary', val: new Uint8Array(data) }
  return {
    tag: 'binary',
    val: new TextEncoder().encode(
      `wasmos:host/websocket: unsupported message data shape (${typeof data})`,
    ),
  }
}

function extractCloseInfo(ev: unknown): { code: number; reason: string } {
  if (typeof ev === 'object' && ev !== null) {
    const code = (ev as { code?: unknown }).code
    const reason = (ev as { reason?: unknown }).reason
    return {
      code: typeof code === 'number' ? code : 1006,
      reason: typeof reason === 'string' ? reason : '',
    }
  }
  return { code: 1006, reason: '' }
}

function extractErrorText(ev: unknown, fallback: string): string {
  if (ev instanceof Error) return ev.message
  if (typeof ev === 'object' && ev !== null) {
    const e = ev as { error?: unknown; message?: unknown }
    if (e.error instanceof Error) return e.error.message
    if (typeof e.message === 'string') return e.message
  }
  return fallback
}

function errText(e: unknown): string {
  if (e instanceof Error) return e.message
  return String(e)
}

function wake(sab: SharedArrayBuffer): void {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
  Atomics.store(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_READY)
  Atomics.notify(ctrl, WS_CTRL_SIGNAL, 1)
}
