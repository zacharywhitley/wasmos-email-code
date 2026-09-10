/**
 * JS-side reference implementation of `browser:websocket-async@0.3.0`
 * (browser-wit/websocket-async.wit).
 *
 * Streaming WebSocket API via `stream<frame>` on the wasm side and
 * `ReadableStream<Frame>` / `WritableStream<Frame>` on the JS side.
 * Standalone module — no SAB, no worker ceremony; wraps the standard
 * `WebSocket` global (browsers, Deno, Bun, Node 22+, workerd).
 *
 * ## Runtime target
 *
 * `globalThis.WebSocket` — every runtime with browser-parity APIs
 * provides it. Message discrimination (text vs binary) via
 * `ev.data instanceof ArrayBuffer` on incoming frames + explicit
 * `.send(string | Uint8Array)` on outbound.
 *
 * ## WIT surface + wire glue
 *
 * The current WIT (browser-wit `dca5f07`) uses `connect(url,
 * subprotocols, headers) -> result<connection, connect-error>`
 * where `connection` is a resource whose methods return the frame
 * streams: `outbound: func() -> stream<frame>` +
 * `inbound: func() -> stream<frame>`. `wit-js-bindgen` emits
 * bindings for `--world websocket-async-host` since the reshape.
 *
 * A wire adapter mapping the resource shape onto `websocketConnect`
 * here is the missing piece. Sibling of the fetch-async adapter
 * sketch in `./browser-fetch-async.ts`.
 *
 * @see /Users/zacharywhitley/git/browser-wit/websocket-async.wit
 * @see /Users/zacharywhitley/git/browser-wit/web-stream.wit
 * @see ./cm-stream-bridge.ts
 * @see docs/wasip3-plan.md §6 (browser-wit streaming variants)
 */

// -----------------------------------------------------------------
// Types — mirror the WIT shapes in
// browser-wit/websocket-async.wit + browser-wit/web-stream.wit.
// -----------------------------------------------------------------

/**
 * A discrete WebSocket-shaped frame. Mirrors
 * `browser:web-stream/types::frame` — the same discriminated union
 * WebSocket text/binary distinction uses on the wire.
 */
export type WebsocketFrame =
  | { kind: 'text'; text: string }
  | { kind: 'binary'; data: Uint8Array }

/** One key/value header pair for the WebSocket handshake. */
export interface WebsocketHeader {
  readonly name: string
  readonly value: string
}

/**
 * RFC 6455 close code + reason. Delivered by both sides when the
 * server sends a close frame or the client calls `.close()`.
 */
export interface WebsocketCloseInfo {
  readonly code: number
  readonly reason: string
}

/**
 * WebSocket connection failure — mirrors the WIT `variant
 * connect-error`. Bucketed to match the browser's observable error
 * surface.
 */
export type WebsocketConnectError =
  | { kind: 'handshake-failed'; status: number }
  | { kind: 'dns'; host: string }
  | { kind: 'tls'; message: string }
  | { kind: 'subprotocol-mismatch'; serverChose: string }
  | { kind: 'invalid-url' }
  | { kind: 'unsupported'; capability: string }
  | { kind: 'network'; message: string }

/**
 * Connect options. Subprotocols in caller preference order; headers
 * work only on server-shaped hosts (Node ws, workerd) — browsers
 * silently drop them via the standard `WebSocket` ctor.
 */
export interface WebsocketConnectRequest {
  readonly url: string
  readonly subprotocols: readonly string[]
  readonly headers: readonly WebsocketHeader[]
}

/**
 * Live connection handle. Mirrors the WIT `resource connection` —
 * `.close()` triggers a graceful close; `.closeInfo` yields the
 * server's close code + reason after the inbound stream drains.
 */
export interface WebsocketConnection {
  /**
   * Close the connection with an optional code + reason. Defaults
   * (1000 / "") when omitted — same as dropping the resource but
   * lets the caller signal a specific reason to the server.
   */
  close(code?: number, reason?: string): void
  /**
   * Available after the inbound stream drains. `undefined` before
   * that — the server hasn't sent a close frame yet.
   */
  readonly closeInfo: WebsocketCloseInfo | undefined
}

/**
 * Successful connection result — the three-tuple the WIT
 * `connect` returns: connection resource + inbound stream +
 * outbound stream. Wired together so a JS caller can drive both
 * halves independently.
 */
export interface WebsocketConnectOk {
  readonly ok: true
  readonly connection: WebsocketConnection
  readonly inbound: ReadableStream<WebsocketFrame>
  readonly outbound: WritableStream<WebsocketFrame>
}

export type WebsocketConnectResult =
  | WebsocketConnectOk
  | { readonly ok: false; readonly error: WebsocketConnectError }

// -----------------------------------------------------------------
// Runtime feature detection
// -----------------------------------------------------------------

/**
 * Does this runtime have a browser-parity `WebSocket` global? Feature
 * detection matches how the WHATWG WebSocket ctor is exposed across
 * environments — browsers + Deno + Bun + workerd + Node 22+.
 */
export function hasBrowserWebsocket(): boolean {
  try {
    return typeof (globalThis as { WebSocket?: unknown }).WebSocket === 'function'
  } catch {
    return false
  }
}

// -----------------------------------------------------------------
// Error categorisation
// -----------------------------------------------------------------

/**
 * Classify a caught error or a close-code into the WIT
 * `connect-error` taxonomy. The WebSocket ctor throws synchronously
 * for URL-parse issues + subprotocol mismatch; other failures
 * surface asynchronously via `error` / `close` events.
 */
function classifyConnectError(err: unknown, url: string): WebsocketConnectError {
  const msg = err instanceof Error ? err.message : String(err)
  const lower = msg.toLowerCase()

  if (
    lower.includes('invalid url') ||
    lower.includes('malformed') ||
    (err instanceof SyntaxError && lower.includes('url'))
  ) {
    return { kind: 'invalid-url' }
  }
  if (lower.includes('dns') || lower.includes('enotfound') || lower.includes('name not resolved')) {
    let host = url
    try {
      host = new URL(url).host
    } catch {
      // fall through
    }
    return { kind: 'dns', host }
  }
  if (
    lower.includes('tls') ||
    lower.includes('ssl') ||
    lower.includes('certificate') ||
    lower.includes('cert_')
  ) {
    return { kind: 'tls', message: msg }
  }
  if (lower.includes('unsupported') || lower.includes('scheme')) {
    return { kind: 'unsupported', capability: msg }
  }
  return { kind: 'network', message: msg }
}

/**
 * Map a close event's status code to a `handshake-failed` error
 * when the code identifies a handshake-time refusal. RFC 6455's
 * close codes in the 1002/1003/1015 range imply the handshake
 * failed; 1000/1001 are graceful; others map to `network`.
 */
function classifyCloseFailure(code: number, reason: string): WebsocketConnectError {
  // 1002 = protocol error; 1003 = unsupported data type;
  // 1015 = TLS handshake failure.
  if (code === 1015) return { kind: 'tls', message: reason }
  if (code === 1002 || code === 1003) return { kind: 'handshake-failed', status: code }
  return { kind: 'network', message: `close ${code}: ${reason}` }
}

// -----------------------------------------------------------------
// The WebSocket surface, thinly-typed to whatever the runtime has.
// -----------------------------------------------------------------

interface WSLike {
  readyState: number
  binaryType: 'blob' | 'arraybuffer'
  onopen: ((this: WSLike) => void) | null
  onmessage: ((this: WSLike, ev: { data: unknown }) => void) | null
  onerror: ((this: WSLike, ev: unknown) => void) | null
  onclose: ((this: WSLike, ev: { code: number; reason: string }) => void) | null
  send(data: string | ArrayBufferLike | Uint8Array): void
  close(code?: number, reason?: string): void
  readonly protocol: string
}

interface WSCtor {
  new (url: string, protocols?: string | string[]): WSLike
  readonly OPEN: number
  readonly CLOSED: number
}

function resolveWebsocket(): WSCtor | undefined {
  const g = globalThis as { WebSocket?: WSCtor }
  return g.WebSocket
}

// -----------------------------------------------------------------
// Main entry point — `browser:websocket-async::connect`
// -----------------------------------------------------------------

/**
 * Reference implementation of the WIT
 * `websocket-async::connect: func(url, subprotocols, headers)
 *   -> result<tuple<connection, stream<frame>, stream<frame>>,
 *             connect-error>`.
 *
 * Resolves once the handshake completes (WebSocket `onopen` fires) —
 * or synchronously with an `invalid-url` / `unsupported` error when
 * the ctor throws.
 *
 * ## Headers
 *
 * The standard browser `WebSocket` ctor drops custom headers.
 * Server-shaped runtimes (Node's `ws` package, workerd's
 * `WebSocketPair`) DO accept them, but the shape differs per host.
 * This reference impl passes them through when the ctor has a
 * third-arg overload; otherwise silently drops (with an INFO log
 * via `console.debug`).
 */
export function websocketConnect(
  req: WebsocketConnectRequest,
): Promise<WebsocketConnectResult> {
  return new Promise((resolve) => {
    // URL validation up-front — matches WIT `invalid-url` arm.
    try {
      // eslint-disable-next-line @typescript-eslint/no-unused-expressions
      const parsed = new URL(req.url)
      if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') {
        resolve({ ok: false, error: { kind: 'invalid-url' } })
        return
      }
    } catch {
      resolve({ ok: false, error: { kind: 'invalid-url' } })
      return
    }

    const Ctor = resolveWebsocket()
    if (!Ctor) {
      resolve({
        ok: false,
        error: { kind: 'unsupported', capability: 'WebSocket' },
      })
      return
    }

    if (req.headers.length > 0) {
      // eslint-disable-next-line no-console
      console.debug(
        '[browser-websocket-async] custom headers dropped — browser WebSocket ctor ignores them; server-shaped hosts should implement this module themselves',
      )
    }

    let ws: WSLike
    try {
      // Second arg is `protocols` — an array or single string. Match
      // WHATWG shape: pass the array as-is; server picks one.
      const protocols =
        req.subprotocols.length > 0 ? Array.from(req.subprotocols) : undefined
      ws = new Ctor(req.url, protocols)
      ws.binaryType = 'arraybuffer'
    } catch (err) {
      resolve({ ok: false, error: classifyConnectError(err, req.url) })
      return
    }

    let opened = false
    let closeInfo: WebsocketCloseInfo | undefined
    const inboundQueue: WebsocketFrame[] = []
    let inboundController: ReadableStreamDefaultController<WebsocketFrame> | undefined
    let inboundClosed = false

    const conn: WebsocketConnection = {
      close(code, reason) {
        if (ws.readyState === Ctor.OPEN) {
          ws.close(code ?? 1000, reason ?? '')
        }
      },
      get closeInfo() {
        return closeInfo
      },
    }

    // Inbound: enqueue frames as they arrive; close when the WS
    // closes (or errors before open, where we resolve with error
    // and never create the stream).
    const inbound = new ReadableStream<WebsocketFrame>({
      start(controller) {
        inboundController = controller
        // Flush anything that arrived between open + start (rare
        // but possible on synchronous ctors).
        for (const frame of inboundQueue) controller.enqueue(frame)
        inboundQueue.length = 0
        if (inboundClosed) controller.close()
      },
      cancel() {
        conn.close()
      },
    })

    // Outbound: WritableStream that funnels chunks into `ws.send`.
    // Rejects writes once the underlying socket has closed.
    const outbound = new WritableStream<WebsocketFrame>({
      write(frame) {
        if (ws.readyState !== Ctor.OPEN) {
          throw new Error('websocket: outbound write after close')
        }
        if (frame.kind === 'text') {
          ws.send(frame.text)
        } else {
          // Copy into a fresh ArrayBuffer to avoid the caller
          // mutating the buffer after we've sent it — the browser
          // WebSocket implementation is allowed to defer the send.
          const copy = new Uint8Array(frame.data.byteLength)
          copy.set(frame.data)
          ws.send(copy)
        }
      },
      close() {
        conn.close()
      },
      abort() {
        conn.close(1001, 'aborted')
      },
    })

    ws.onopen = () => {
      opened = true
      resolve({ ok: true, connection: conn, inbound, outbound })
    }

    ws.onmessage = (ev) => {
      let frame: WebsocketFrame
      if (typeof ev.data === 'string') {
        frame = { kind: 'text', text: ev.data }
      } else if (ev.data instanceof ArrayBuffer) {
        frame = { kind: 'binary', data: new Uint8Array(ev.data.slice(0)) }
      } else if (ev.data instanceof Uint8Array) {
        frame = { kind: 'binary', data: new Uint8Array(ev.data) }
      } else {
        // Some runtimes deliver Node `Buffer` — treat as binary.
        try {
          const bytes = new Uint8Array(ev.data as ArrayBufferLike)
          frame = { kind: 'binary', data: bytes }
        } catch {
          return // silently drop non-frame data
        }
      }
      if (inboundController) {
        inboundController.enqueue(frame)
      } else {
        inboundQueue.push(frame)
      }
    }

    ws.onerror = (evOrErr) => {
      if (!opened) {
        // Pre-open error — resolve the connect promise with a
        // best-effort error classification.
        resolve({ ok: false, error: classifyConnectError(evOrErr, req.url) })
      }
      // Post-open errors surface through `onclose` — nothing else
      // to do here; the ReadableStream will close when onclose fires.
    }

    ws.onclose = (ev) => {
      closeInfo = { code: ev.code, reason: ev.reason }
      if (!opened) {
        // Server closed before opening — classify as handshake
        // failure or network error.
        resolve({
          ok: false,
          error: classifyCloseFailure(ev.code, ev.reason),
        })
        return
      }
      if (inboundController) {
        inboundController.close()
      } else {
        inboundClosed = true
      }
    }
  })
}
