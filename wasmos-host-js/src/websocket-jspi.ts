/**
 * JSPI (JavaScript Promise Integration) transport for
 * `wasmos:host/websocket`.
 *
 * Sibling to the SAB transports (`websocket-node.ts`,
 * `websocket-browser.ts`) and to `http-jspi.ts`. Where SAB spans two
 * threads plus a shared buffer to bridge sync-wasm → async-WebSocket,
 * JSPI does it on a single thread by letting the wasm call itself
 * suspend on an async JS return. The bindings the wasm side is
 * instantiated through come from our own
 * [wit-js-bindgen](https://github.com/tegmentum/wit-js-bindgen)
 * (NOT jco), and per its design the JSPI scheduler is caller-supplied
 * — this module exposes the ordinary async functions the caller wraps
 * in `new WebAssembly.Suspending(...)` before plugging into the
 * imports bag.
 *
 * ## Subtlety: bidirectional streams under Suspending
 *
 * HTTP fetch is one-shot: request → Suspending → await → response.
 * WebSocket is long-lived and bidirectional; the `recv` call blocks
 * indefinitely waiting for the peer's next frame. Under Suspending
 * that translates to a Promise that stays unresolved for potentially
 * seconds or hours. That works fine — the wasm stack stays suspended
 * on the JS heap until the Promise settles — but callers need to be
 * aware that:
 *
 *   1. **Every `recv` call parks a wasm stack.** In workerd each
 *      parked stack costs a fixed amount of CPU-time metering
 *      accounting; long-lived idle websockets are cheaper on
 *      hibernation-aware transports than pure JSPI.
 *   2. **No cancellation channel exists.** Wasm can't cancel a
 *      pending `recv` — it can only call `close` (which the peer will
 *      eventually observe, but might not before another frame lands).
 *      Callers wanting cancellation must layer a select/race in wasm
 *      themselves (a spec `wasi:io/poll`-shaped pattern) or reach for
 *      the streaming variant slated for v2.
 *   3. **Suspending is not re-entrant on the same wasm stack.** A
 *      guest whose `recv` handler synchronously calls back into wasm
 *      that itself calls a Suspending import will fail — V8's JSPI
 *      spec forbids nesting. The Layer-2 impl in adapter-wasm-cm
 *      keeps `recv` at the leaf of the call graph, so this is a
 *      constraint on future refactors rather than a bug today.
 *
 * ## Contract
 *
 * Same shape as http-jspi's `enableHttpForJspi` /
 * `makeJspiHttpFetch`: `enableWebsocketForJspi(opts)` returns a
 * `makeHostJsImports`-shaped bundle whose `wasmos:host/websocket`
 * entry holds an async-shaped Connection resource; the individual
 * `makeJspiWebsocketOpen/Send/Recv/Close` helpers return bare async
 * functions callers can `Suspending`-wrap directly.
 */

import {
  makeHostJsImports,
  type MakeHostJsImportsOptions,
} from './host-js.js'
import type { WsFrame } from './websocket-protocol.js'

/**
 * Options for `enableWebsocketForJspi`. Shape mirrors
 * `WebsocketNodeHandlerOptions` / `WebsocketBrowserWorkerOptions`
 * so callers can swap between transports with minimal diff.
 */
export interface WebsocketJspiOptions {
  /**
   * WebSocket constructor. Defaults to `globalThis.WebSocket` —
   * workerd, browsers, Node 22+, Deno, Bun all ship one. Tests inject
   * a mock. Older Node MUST pass a constructor here (typically
   * `import WebSocket from 'ws'`).
   */
  readonly WebSocket?: WebsocketCtor
  /**
   * Additional per-open URL/scheme guard. Return `null` to allow;
   * return a string reason to reject as
   * `error-category::invalid-argument`.
   */
  readonly rejectOpen?: (url: string) => string | null
  /**
   * Accepted for API symmetry with the SAB transports; has no effect
   * here. JSPI has no shared buffer to size.
   */
  readonly bufferBytes?: number
}

/**
 * Local duck-typed WebSocket ctor / instance types. The
 * websocket-protocol.ts variants live there because both SAB
 * transports need them, but this module is JSPI-only and lives on
 * runtimes that ship the DOM WebSocket globally — re-declaring the
 * shape here avoids a runtime import of the protocol module (which
 * only exists for the SAB path).
 */
interface WebsocketCtor {
  new (
    url: string,
    protocols?: string | readonly string[],
  ): WebsocketInstance
}

interface WebsocketInstance {
  binaryType: string
  readyState: number
  send(data: string | Uint8Array | ArrayBuffer): void
  close(code?: number, reason?: string): void
  addEventListener(
    type: 'open' | 'message' | 'close' | 'error',
    listener: (ev: unknown) => void,
  ): void
  removeEventListener(
    type: 'open' | 'message' | 'close' | 'error',
    listener: (ev: unknown) => void,
  ): void
}

/**
 * Per-connection JSPI state. The Suspending-friendly Connection
 * object holds one of these and its 3 async methods (send/recv/close)
 * consult / mutate the state.
 *
 * Same bidirectional-buffer challenge as the SAB transports: frames
 * arrive on the 'message' event, but the wasm side pulls via `recv`.
 * The `recv` async function either resolves synchronously from the
 * queue or parks on `pendingRecvResolve` for the next 'message' /
 * terminate() to satisfy.
 */
interface JspiConnState {
  ws: WebsocketInstance
  frameQueue: WsFrame[]
  pendingRecvResolve:
    | ((v: { frame?: WsFrame; err?: Error }) => void)
    | null
  terminalError: Error | null
}

export interface JspiConnection {
  send(frame: WsFrame): Promise<void>
  recv(): Promise<WsFrame>
  close(code?: number, reason?: string): Promise<void>
}

/**
 * Build an async `open` that returns a JspiConnection. Exported so
 * callers who want to plug the pieces into their own imports bundle
 * (bypassing `enableWebsocketForJspi`) can do so.
 *
 * The returned function is an ordinary async function. Callers wrap
 * it in `new WebAssembly.Suspending(...)` before feeding it into the
 * imports bag wit-js-bindgen's `instantiate()` consumes; V8 then
 * suspends the wasm stack on each call and resumes when the Promise
 * settles.
 */
export function makeJspiWebsocketOpen(
  options: WebsocketJspiOptions = {},
): (
  url: string,
  subprotocols?: readonly string[],
  headers?: ReadonlyArray<readonly [string, Uint8Array]>,
) => Promise<JspiConnection> {
  const Ctor =
    options.WebSocket ??
    ((globalThis as unknown as { WebSocket?: WebsocketCtor }).WebSocket)
  if (typeof Ctor !== 'function') {
    throw new Error(
      'wasmos:host/websocket: makeJspiWebsocketOpen needs a WebSocket constructor. ' +
        'Modern browsers, Node 22+, workerd, Deno, and Bun all ship one on globalThis; ' +
        'pass options.WebSocket to inject a mock (or the `ws` npm package on older Node).',
    )
  }
  const rejectOpen = options.rejectOpen

  return async (url, subprotocols) => {
    if (rejectOpen) {
      const why = rejectOpen(url)
      if (why !== null && why !== undefined) {
        throw new Error(`wasmos:host/websocket: invalid-argument: ${why}`)
      }
    }
    let parsed: URL
    try {
      parsed = new URL(url)
    } catch (e) {
      throw new Error(
        `wasmos:host/websocket: invalid-argument: ${errText(e)}`,
      )
    }
    if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') {
      throw new Error(
        `wasmos:host/websocket: invalid-argument: url must be ws: or wss:, got ${parsed.protocol}`,
      )
    }
    let ws: WebsocketInstance
    try {
      ws = new Ctor(
        url,
        subprotocols && subprotocols.length > 0 ? [...subprotocols] : undefined,
      )
    } catch (e) {
      throw new Error(
        `wasmos:host/websocket: invalid-argument: ${errText(e)}`,
      )
    }
    try {
      ws.binaryType = 'arraybuffer'
    } catch {
      /* ignore */
    }
    await new Promise<void>((res, rej) => {
      const onOpen = (): void => {
        ws.removeEventListener('open', onOpen)
        ws.removeEventListener('error', onError)
        res()
      }
      const onError = (ev: unknown): void => {
        ws.removeEventListener('open', onOpen)
        ws.removeEventListener('error', onError)
        rej(
          new Error(
            `wasmos:host/websocket: network error: ${extractErrorText(ev, 'connect')}`,
          ),
        )
      }
      ws.addEventListener('open', onOpen)
      ws.addEventListener('error', onError)
    })

    const state: JspiConnState = {
      ws,
      frameQueue: [],
      pendingRecvResolve: null,
      terminalError: null,
    }
    ws.addEventListener('message', (ev: unknown) => {
      const frame = messageEventToFrame(ev)
      if (state.pendingRecvResolve) {
        const r = state.pendingRecvResolve
        state.pendingRecvResolve = null
        r({ frame })
      } else {
        state.frameQueue.push(frame)
      }
    })
    const terminate = (msg: string): void => {
      if (state.terminalError) return
      state.terminalError = new Error(msg)
      if (state.pendingRecvResolve) {
        const r = state.pendingRecvResolve
        state.pendingRecvResolve = null
        r({ err: state.terminalError })
      }
    }
    ws.addEventListener('close', (ev: unknown) => {
      const { code, reason } = extractCloseInfo(ev)
      terminate(
        `wasmos:host/websocket: connection closed (code=${code}${reason ? `, reason=${JSON.stringify(reason)}` : ''})`,
      )
    })
    ws.addEventListener('error', (ev: unknown) => {
      terminate(
        `wasmos:host/websocket: network error: ${extractErrorText(ev, 'transport')}`,
      )
    })

    return makeJspiConnection(state)
  }
}

function makeJspiConnection(state: JspiConnState): JspiConnection {
  return {
    async send(frame: WsFrame): Promise<void> {
      if (state.terminalError) throw state.terminalError
      try {
        if (frame.tag === 'text') state.ws.send(frame.val)
        else state.ws.send(frame.val)
      } catch (e) {
        throw new Error(
          `wasmos:host/websocket: network error on send: ${errText(e)}`,
        )
      }
    },
    recv(): Promise<WsFrame> {
      // Fast paths: a buffered frame wins over the terminal error
      // (peer-sent frames that arrived before the close still count).
      if (state.frameQueue.length > 0) {
        return Promise.resolve(state.frameQueue.shift()!)
      }
      if (state.terminalError) return Promise.reject(state.terminalError)
      if (state.pendingRecvResolve) {
        return Promise.reject(
          new Error(
            'wasmos:host/websocket: concurrent recv (should be impossible under a sync-shaped wasm caller)',
          ),
        )
      }
      // Park until the next 'message' / terminate() resolves us.
      return new Promise<WsFrame>((res, rej) => {
        state.pendingRecvResolve = (result): void => {
          if (result.err) rej(result.err)
          else res(result.frame!)
        }
      })
    },
    async close(code?: number, reason?: string): Promise<void> {
      try {
        state.ws.close(code, reason)
      } catch (e) {
        throw new Error(
          `wasmos:host/websocket: network error on close: ${errText(e)}`,
        )
      }
    },
  }
}

/**
 * Return a full `makeHostJsImports`-shaped bundle configured for the
 * JSPI WebSocket transport. Drop-in replacement for
 * `enableHttpForJspi` when the composed component's WebSocket path is
 * being driven by wit-js-bindgen consumer bindings.
 *
 * The returned bundle's `wasmos:host/websocket.Connection.open` is
 * an async function the caller wraps in `new WebAssembly.Suspending`
 * before plugging into the imports bag. The `_websocketConnectionCls`
 * slot the SAB transports use is intentionally bypassed — Suspending
 * doesn't route through that indirection.
 *
 * Callers who want the bundle without a pre-configured impl (e.g. to
 * inject one via `setWebsocketConnectionCls`-like machinery elsewhere)
 * can call `makeHostJsImports({ jspiWebsocket: true })` directly for
 * the bare default (wraps `globalThis.WebSocket`).
 */
export function enableWebsocketForJspi(
  options: WebsocketJspiOptions = {},
): Record<string, Record<string, unknown>> {
  const open = makeJspiWebsocketOpen(options)
  const bundleOptions: MakeHostJsImportsOptions = { jspiWebsocket: open }
  return makeHostJsImports(bundleOptions)
}

/**
 * Convenience bare-function accessors — return async functions the
 * caller can Suspending-wrap directly, bypassing the JspiConnection
 * class wrap. Useful when the caller's wit-js-bindgen output expects
 * flat method imports rather than a resource-shaped one.
 *
 * `makeJspiWebsocketSend/Recv/Close` take a `JspiConnection` (as
 * returned by `makeJspiWebsocketOpen`) and hand back a bound async
 * method. Each is an ordinary async function; the caller Suspending-
 * wraps whichever ones the wit-js-bindgen shape requires.
 */
export function makeJspiWebsocketSend(
  conn: JspiConnection,
): (frame: WsFrame) => Promise<void> {
  return (frame) => conn.send(frame)
}

export function makeJspiWebsocketRecv(
  conn: JspiConnection,
): () => Promise<WsFrame> {
  return () => conn.recv()
}

export function makeJspiWebsocketClose(
  conn: JspiConnection,
): (code?: number, reason?: string) => Promise<void> {
  return (code, reason) => conn.close(code, reason)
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
