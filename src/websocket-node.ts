/**
 * Node worker-threads transport for `wasmos:host/websocket`.
 *
 * Sibling to `http-node.ts`. Implements the SAB proxy pattern
 * described in `websocket-protocol.ts` on Node: the wasm side runs
 * in a `worker_threads.Worker` (thread A); the parent process
 * (thread B) owns the real `WebSocket` instance and shuttles frames
 * back to A via one SAB per wasm-side call.
 *
 * ## Contract
 *
 * Two setup calls, one on each thread:
 *
 *   // Parent (main thread), once per worker:
 *   import { runWebsocketNodeMainHandler } from '@tegmentum/wasmos-host-js/node'
 *   const worker = new Worker(scriptPath)
 *   const stop = runWebsocketNodeMainHandler(worker)
 *
 *   // Wasm worker, before instantiating the composed component:
 *   import { enableWebsocketForNodeWorker } from '@tegmentum/wasmos-host-js/node'
 *   enableWebsocketForNodeWorker()
 *   const imports = { ...makeHostJsImports(), ... }
 *
 * The client-side connection class exposed to jco is `WsConnection`
 * (see `host-js.ts`). Its static `open` performs a synchronous
 * open handshake by allocating a SAB, posting an `open` envelope to
 * the parent, and `Atomics.wait`-ing for the parent's reply carrying
 * the assigned connection id. Subsequent `send` / `recv` / `close`
 * calls on the returned instance use the same SAB pattern keyed by
 * that connection id.
 *
 * ## The bidirectional-buffer challenge
 *
 * `WebSocket` is push-driven on the network side but the wasm side
 * pulls one frame at a time via `recv`. The parent maintains a
 * per-connection frame queue and a per-connection pending-recv slot:
 *   - On 'message' from the WebSocket: if a recv SAB is waiting,
 *     satisfy it directly; otherwise enqueue the frame.
 *   - On the next `recv` envelope: if the queue is non-empty, dequeue
 *     and satisfy; otherwise register the SAB as the pending recv.
 *   - On 'close' / 'error': satisfy any pending recv with the
 *     terminal error, drain future recvs from a cached error state.
 *
 * Because the wasm worker is single-threaded and its per-op
 * `Atomics.wait` is blocking, there's at most one pending recv per
 * connection at any given time.
 *
 * ## Not covered (yet)
 *
 *  - Streaming frames. WIT `frame` is a whole text/binary payload
 *    today; matches ADR-0007 §Consequences ("frame-buffered MVP").
 *  - Server-side (accepting upgrades). This client-only capability
 *    matches the ADR.
 *  - Cloudflare Workers. No SharedArrayBuffer and no nested workers;
 *    stays on the JSPI transport (see `./jspi`).
 */

import { parentPort, isMainThread, type MessagePort, type Worker } from 'node:worker_threads'
import { setWebsocketConnectionCls } from './host-js.js'
import {
  WS_CTRL_SIGNAL,
  WS_CTRL_SLOTS,
  WS_DEFAULT_BUFFER_BYTES,
  WS_ERR_CLOSED,
  WS_ERR_INVALID_ARG,
  WS_ERR_NETWORK,
  WS_ERR_OTHER,
  WS_ERR_TIMEOUT,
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
export type {
  WebsocketCtor,
  WebsocketInstance,
  WsConnectionCls,
  WsConnectionInstance,
} from './websocket-protocol.js'

// -----------------------------------------------------------------------------
// Client (wasm-worker side) — the sync WsConnection swapped in for
// the stub.
// -----------------------------------------------------------------------------

export interface WebsocketNodeClientOptions {
  /**
   * SAB size in bytes. Each wasm-side call allocates one. Default
   * 4 MiB — matches the HTTP transport. Recv frames larger than this
   * trip WS_ERR_TOO_LARGE.
   */
  readonly bufferBytes?: number
  /**
   * Extra millis added to the caller's timeout when computing the
   * SAB `Atomics.wait` deadline. Guards against a hung parent.
   * Default 5000. Applied to open (bounded by handshake budget); for
   * send / recv / close there's no caller-supplied timeout in the
   * v1 WIT, so we wait forever (Infinity) with the intent that a
   * misbehaving parent throws the whole worker away.
   */
  readonly waitSlackMs?: number
  /**
   * Open-handshake budget in millis. WebSocket has no
   * caller-supplied timeout in the Layer-1 WIT (open blocks); this
   * knob caps how long `Atomics.wait` will block for the assign-id
   * reply so a broken parent doesn't strand the worker forever.
   * Default 30_000. Set to Infinity to disable.
   */
  readonly openTimeoutMs?: number
}

/**
 * Enable synchronous `wasmos:host/websocket` on this Node worker.
 * Replaces the built-in "unsupported" stub Connection class with one
 * that speaks the SAB protocol to the parent. Idempotent — a second
 * call rebuilds the class with the new options and rewires it.
 */
export function enableWebsocketForNodeWorker(
  options: WebsocketNodeClientOptions = {},
): void {
  if (isMainThread || parentPort == null) {
    throw new Error(
      'wasmos:host/websocket: enableWebsocketForNodeWorker must be called from a Node worker thread; ' +
        'the main thread has no parentPort to proxy WebSocket calls through.',
    )
  }
  const port = parentPort
  const bufferBytes = Math.max(
    WS_MIN_BUFFER_BYTES,
    options.bufferBytes ?? WS_DEFAULT_BUFFER_BYTES,
  )
  const openTimeoutMs = options.openTimeoutMs ?? 30_000
  const cls = makeWebsocketNodeConnectionCls(port, bufferBytes, openTimeoutMs)
  setWebsocketConnectionCls(cls)
}

function makeWebsocketNodeConnectionCls(
  port: MessagePort,
  bufferBytes: number,
  openTimeoutMs: number,
): WsConnectionCls {
  // Per-call SAB helpers — every op allocates a fresh buffer so
  // per-call state is entirely stack-scoped. That mirrors http-node.
  const roundtrip = (
    msg: unknown,
    waitMs: number,
  ): SharedArrayBuffer => {
    const sab = new SharedArrayBuffer(bufferBytes)
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    Atomics.store(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_PENDING)
    // The message carries the SAB reference; the parent writes into
    // it and Atomics.notifies the signal slot when done.
    port.postMessage({ ...(msg as object), sab })
    const outcome =
      waitMs === Infinity
        ? Atomics.wait(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_PENDING)
        : Atomics.wait(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_PENDING, waitMs)
    if (outcome === 'timed-out') {
      throw new Error(
        `wasmos:host/websocket: timed out waiting ${waitMs}ms for parent-side reply. ` +
          `Confirm runWebsocketNodeMainHandler(worker) was installed on the parent.`,
      )
    }
    return sab
  }

  class WsConnectionNode implements WsConnectionInstance {
    constructor(private readonly connId: number) {}

    static open(
      url: string,
      subprotocols?: readonly string[],
      headers?: ReadonlyArray<readonly [string, Uint8Array]>,
    ): WsConnectionNode {
      const sab = roundtrip(
        { __wasmosWs: 'open', url, subprotocols, headers },
        openTimeoutMs,
      )
      const connId = decodeOpenResponse(sab)
      return new WsConnectionNode(connId)
    }

    send(frame: WsFrame): void {
      const sab = roundtrip(
        { __wasmosWs: 'send', connId: this.connId, frame },
        Infinity,
      )
      decodeVoidResponse(sab)
    }

    recv(): WsFrame {
      // recv blocks indefinitely (until a frame arrives or the peer
      // closes). No caller-supplied timeout in the v1 WIT — matches
      // ADR-0007's Layer-3 sync-shaped `receive` semantics.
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

  return WsConnectionNode
}

// -----------------------------------------------------------------------------
// Handler (main-thread side) — owns the real WebSocket, dispatches
// per-op traffic, buffers received frames.
// -----------------------------------------------------------------------------

export interface WebsocketNodeHandlerOptions {
  /**
   * WebSocket constructor. Defaults to `globalThis.WebSocket` — Node
   * 22+ ships one on globalThis (undici-backed). Tests inject the
   * `ws` package directly. Callers on older Node MUST pass a
   * constructor here (typically `import WebSocket from 'ws'`).
   */
  readonly WebSocket?: WebsocketCtor
  /**
   * Additional per-open URL/scheme guard. Return `null` to allow;
   * return a string reason to reject as `error-category::invalid-argument`.
   * Same shape as HTTP's `rejectRequest`.
   */
  readonly rejectOpen?: (url: string) => string | null
}

interface ConnectionState {
  readonly id: number
  readonly ws: WebsocketInstance
  /** Frames buffered from 'message' events waiting for a `recv`. */
  readonly frameQueue: WsFrame[]
  /**
   * At most one SAB is waiting on recv at any given time (wasm side
   * is single-threaded). When set, the next 'message' / 'close' /
   * 'error' event satisfies this SAB instead of enqueueing / storing.
   */
  pendingRecv: SharedArrayBuffer | null
  /**
   * Once the socket has closed or errored, subsequent recvs get
   * this cached terminal error immediately rather than blocking.
   * null means "still open".
   */
  terminalError: { code: number; message: string } | null
}

/**
 * Install a `'message'` listener on `worker` that services WebSocket
 * envelopes posted by the wasm side. Non-WebSocket messages are
 * ignored (so this can share the port with HTTP / test-orchestration
 * traffic). Returns an unsubscribe function that also closes any
 * connections still open at teardown time.
 */
export function runWebsocketNodeMainHandler(
  worker: Worker,
  options: WebsocketNodeHandlerOptions = {},
): () => void {
  const Ctor =
    options.WebSocket ??
    ((globalThis as unknown as { WebSocket?: WebsocketCtor }).WebSocket)
  if (typeof Ctor !== 'function') {
    throw new Error(
      'wasmos:host/websocket: runWebsocketNodeMainHandler needs a WebSocket constructor. ' +
        'Node 22+ ships one on globalThis; on older Node pass options.WebSocket ' +
        '(e.g. from the `ws` npm package).',
    )
  }
  const rejectOpen = options.rejectOpen

  const conns = new Map<number, ConnectionState>()
  let nextId = 1

  const handler = (msg: unknown): void => {
    if (!isWsRequestMessage(msg)) return
    switch (msg.__wasmosWs) {
      case 'open':
        void serviceOpen(
          msg.sab,
          msg.url,
          msg.subprotocols,
          msg.headers,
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
  worker.on('message', handler)
  return (): void => {
    worker.off('message', handler)
    // Best-effort teardown — the wasm side may still be blocked on
    // Atomics.wait for a SAB that will now never flip. Close each
    // socket so 'close' events fire (and wake any pending recvs).
    for (const st of conns.values()) {
      try {
        st.ws.close(1001, 'handler teardown')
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
  headers: ReadonlyArray<readonly [string, Uint8Array]> | undefined,
  Ctor: WebsocketCtor,
  rejectOpen: WebsocketNodeHandlerOptions['rejectOpen'],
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
    // Very light URL sanity — reject obvious non-ws schemes here
    // rather than after we've torn through the constructor and gotten
    // a hostile error back.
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

    // Third arg (headers) is `ws`-specific — browser WebSocket
    // ignores it. `ws` accepts { headers: { name: value } }. Decode
    // list<u8> values as UTF-8 for the string-typed API.
    let ctorOpts: { headers?: Record<string, string> } | undefined
    if (headers && headers.length > 0) {
      const hMap: Record<string, string> = {}
      const dec = new TextDecoder()
      for (const [name, value] of headers) {
        hMap[name] = dec.decode(value)
      }
      ctorOpts = { headers: hMap }
    }

    let ws: WebsocketInstance
    try {
      ws = new Ctor(
        url,
        subprotocols && subprotocols.length > 0 ? [...subprotocols] : undefined,
        ctorOpts,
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
    // Prefer Uint8Array for binary messages on runtimes that let us
    // pick (Node's `ws` supports 'nodebuffer' | 'arraybuffer' |
    // 'fragments'; browser WebSocket accepts 'blob' | 'arraybuffer').
    // ArrayBuffer is the closest cross-runtime match.
    try {
      ws.binaryType = 'arraybuffer'
    } catch {
      /* ignore — some runtimes reject the assignment silently */
    }

    // Wait for open or error before assigning an id and replying.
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

    // Wire per-connection listeners for the lifetime of the socket.
    // Frame arrivals either satisfy a pending recv immediately, or
    // land in the queue for a subsequent recv to pick up.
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
    const terminate = (
      code: number,
      msg: string,
    ): void => {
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
      // Normal close is 1000 or 1005 (no status) — surface as
      // ERR_CLOSED. Abnormal close (1006, 1011, ...) surfaces as
      // ERR_NETWORK so the taxonomy carries the intent.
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
      if (frame.tag === 'text') {
        st.ws.send(frame.val)
      } else {
        // Some runtimes (`ws` at least) accept ArrayBufferView; the
        // DOM WebSocket types accept ArrayBufferLike | Blob. Passing
        // the Uint8Array directly works on both `ws` and the WHATWG
        // constructor in Node 22+.
        st.ws.send(frame.val)
      }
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
  // Drain the queue first — a buffered frame always wins over the
  // terminal error (peer's frames sent BEFORE the close still count).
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
  // Register as the pending recv — an incoming 'message' /
  // terminate() will satisfy this SAB. At most one pending recv per
  // connection (wasm side is single-threaded and blocks on wait).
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
      // WebSocket.close is idempotent — calling on an already-closed
      // socket is a no-op per the spec. That matches the WIT
      // semantics ("initiate a client-side close").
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
    void WS_ERR_TIMEOUT // keep taxonomy import in scope for readers
  }
}

/**
 * Coerce a WebSocket `message` event into our WsFrame variant.
 * Browser events carry `.data`; the `ws` package emits a plain
 * Buffer / string / ArrayBuffer / Blob depending on `binaryType`.
 * We set binaryType='arraybuffer' at open time, so binary lands as
 * ArrayBuffer (or on `ws`, a Buffer if binaryType wasn't honored).
 */
function messageEventToFrame(ev: unknown): WsFrame {
  const data =
    typeof ev === 'object' && ev !== null && 'data' in (ev as object)
      ? (ev as { data: unknown }).data
      : ev
  if (typeof data === 'string') {
    return { tag: 'text', val: data }
  }
  if (data instanceof Uint8Array) {
    // Copy defensively — `ws` sometimes hands back a shared Buffer
    // slice; we don't want later frames to overwrite the payload.
    const copy = new Uint8Array(data.length)
    copy.set(data)
    return { tag: 'binary', val: copy }
  }
  if (data instanceof ArrayBuffer) {
    return { tag: 'binary', val: new Uint8Array(data) }
  }
  // Blob (browser) — needs async .arrayBuffer(), which we can't do
  // synchronously here. In practice binaryType='arraybuffer' avoids
  // this path in the browser; fall back with a diagnostic on paths
  // we didn't anticipate.
  return {
    tag: 'binary',
    val: new TextEncoder().encode(
      `wasmos:host/websocket: unsupported message data shape (${typeof data})`,
    ),
  }
}

/** Extract a close code + reason from a 'close' event. */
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

/** Extract a human error message from an 'error' event. */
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
