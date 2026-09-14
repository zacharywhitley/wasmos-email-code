/**
 * Wire adapter mapping the resource shape wit-js-bindgen emits for
 * `browser:websocket-async@0.3.0` onto the JS-native `websocketConnect`
 * reference impl in `./browser-websocket-async.ts`.
 *
 * Sibling of `./fetch-async-wire.ts` — same pattern, adapted for the
 * `connection` resource with its two `stream<frame>` methods.
 *
 * ## Shape the generator expects
 *
 * `wit-js-bindgen --world websocket-async-host --role implementer`
 * emits an `Impls` bag with:
 *
 *   "browser:websocket-async/websocket-async@0.3.0": {
 *     Connection: ConnectionConstructor,
 *     connect(url, subprotocols, headers):
 *       { tag: "ok",  val: ConnectionInstance }
 *     | { tag: "err", val: ConnectError }
 *   }
 *
 * where `ConnectionInstance` has:
 *   - inbound():  AsyncIterable<Frame>
 *   - outbound(): AsyncIterable<Frame>
 *   - close(code?, reason?): void
 *   - closeInfo(): CloseInfo | undefined
 *
 * ## The sync-shape compromise
 *
 * `connect` is called synchronously by the generated adapter — but
 * the JS `websocketConnect` returns a Promise. The wire adapter
 * therefore does synchronous URL-shape validation up-front (so
 * `invalid-url` still surfaces via the sync return), then returns
 * `{ tag: "ok", val: WireConnection }` eagerly and defers all
 * handshake-time errors to `awaitCompletion()` / an empty `inbound()`
 * drain. Host-side JSPI would let a real host suspend inside
 * `connect` instead — that's outside this reference's scope.
 *
 * @see ./browser-websocket-async.ts (JS-native reference impl)
 * @see ./fetch-async-wire.ts       (sibling for browser:fetch-async)
 */

import {
  websocketConnect,
  type WebsocketConnectError,
  type WebsocketConnectRequest,
  type WebsocketConnectResult,
  type WebsocketConnection,
  type WebsocketFrame,
  type WebsocketHeader,
} from './browser-websocket-async.js'

// -----------------------------------------------------------------
// WIT-shape types — mirror the wit-js-bindgen `--role implementer`
// output for the websocket-async-host world.
// -----------------------------------------------------------------

/** WIT `frame` variant — text or binary (bytes as number[] on the wire). */
export type FrameWire =
  | { tag: 'text'; val: string }
  | { tag: 'binary'; val: number[] }

/** WIT `close-info` record. */
export interface CloseInfoRecord {
  code: number
  reason: string
}

/** WIT `connect-error` variant. */
export type ConnectErrorTag =
  | { tag: 'handshake-failed'; val: number }
  | { tag: 'dns'; val: string }
  | { tag: 'tls'; val: string }
  | { tag: 'subprotocol-mismatch'; val: string }
  | { tag: 'invalid-url' }
  | { tag: 'unsupported'; val: string }
  | { tag: 'network'; val: string }

/** WIT `record header`. */
export interface WsHeaderRecord {
  name: string
  value: string
}

/** Shape the generator expects on the resource instance. */
export interface ConnectionImpl {
  inbound(): AsyncIterable<FrameWire>
  outbound(): AsyncIterable<FrameWire>
  close(code: number | undefined, reason: string | undefined): void
  closeInfo(): CloseInfoRecord | undefined
  [Symbol.dispose]?(): void
  drop?(): void
}

export type ConnectResult =
  | { tag: 'ok'; val: ConnectionImpl }
  | { tag: 'err'; val: ConnectErrorTag }

export interface WebsocketAsyncInterfaceImpl {
  Connection: { new (): ConnectionImpl }
  connect(url: string, subprotocols: string[], headers: WsHeaderRecord[]): ConnectResult
}

// -----------------------------------------------------------------
// Frame codec — JS-native <-> WIT wire shape.
// -----------------------------------------------------------------

function frameToWit(f: WebsocketFrame): FrameWire {
  if (f.kind === 'text') return { tag: 'text', val: f.text }
  return { tag: 'binary', val: Array.from(f.data) }
}

function frameFromWit(f: FrameWire): WebsocketFrame {
  if (f.tag === 'text') return { kind: 'text', text: f.val }
  return { kind: 'binary', data: Uint8Array.from(f.val) }
}

function errorToWit(e: WebsocketConnectError): ConnectErrorTag {
  switch (e.kind) {
    case 'handshake-failed':
      return { tag: 'handshake-failed', val: e.status }
    case 'dns':
      return { tag: 'dns', val: e.host }
    case 'tls':
      return { tag: 'tls', val: e.message }
    case 'subprotocol-mismatch':
      return { tag: 'subprotocol-mismatch', val: e.serverChose }
    case 'invalid-url':
      return { tag: 'invalid-url' }
    case 'unsupported':
      return { tag: 'unsupported', val: e.capability }
    case 'network':
      return { tag: 'network', val: e.message }
  }
}

// -----------------------------------------------------------------
// WireConnection — resource instance backing the wire adapter.
// -----------------------------------------------------------------

export class WireConnection implements ConnectionImpl {
  #resultPromise: Promise<WebsocketConnectResult>
  #resolvedConnection: WebsocketConnection | undefined
  #inboundStream: ReadableStream<WebsocketFrame> | undefined
  #outboundStream: WritableStream<WebsocketFrame> | undefined
  #resolvedError: ConnectErrorTag | undefined
  #closeInfoCached: CloseInfoRecord | undefined
  #dropped = false

  constructor(req: WebsocketConnectRequest) {
    this.#resultPromise = websocketConnect(req).then((res) => {
      if (res.ok) {
        this.#resolvedConnection = res.connection
        this.#inboundStream = res.inbound
        this.#outboundStream = res.outbound
      } else {
        this.#resolvedError = errorToWit(res.error)
      }
      return res
    })
  }

  async *inbound(): AsyncIterable<FrameWire> {
    const res = await this.#resultPromise
    if (!res.ok) return
    const reader = res.inbound.getReader()
    try {
      for (;;) {
        const { done, value } = await reader.read()
        if (done) break
        yield frameToWit(value)
      }
    } finally {
      reader.releaseLock()
      const info = this.#resolvedConnection?.closeInfo
      if (info) this.#closeInfoCached = { code: info.code, reason: info.reason }
    }
  }

  outbound(): AsyncIterable<FrameWire> {
    // Placeholder — wire glue drives outbound writes via
    // `pushOutboundFrame` / `closeOutbound`, not by iterating this.
    return {
      [Symbol.asyncIterator]() {
        return {
          async next(): Promise<IteratorResult<FrameWire>> {
            return { done: true, value: undefined }
          },
        }
      },
    }
  }

  /** Called by wire glue to write one outbound frame from the guest. */
  async pushOutboundFrame(frame: FrameWire): Promise<void> {
    if (this.#dropped) throw new Error('connection: dropped')
    const res = await this.#resultPromise
    if (!res.ok) throw new Error('connection: handshake failed')
    const writer = res.outbound.getWriter()
    try {
      await writer.write(frameFromWit(frame))
    } finally {
      writer.releaseLock()
    }
  }

  /** Called by wire glue to close the outbound stream (graceful shutdown). */
  async closeOutbound(): Promise<void> {
    if (this.#dropped) return
    const res = await this.#resultPromise
    if (!res.ok) return
    const writer = res.outbound.getWriter()
    try {
      await writer.close()
    } catch {
      // Ignore — writer may already be closed.
    } finally {
      writer.releaseLock()
    }
  }

  close(code: number | undefined, reason: string | undefined): void {
    if (this.#dropped) return
    void this.#resultPromise.then((res) => {
      if (res.ok) res.connection.close(code, reason)
    })
  }

  closeInfo(): CloseInfoRecord | undefined {
    if (this.#closeInfoCached) return this.#closeInfoCached
    const info = this.#resolvedConnection?.closeInfo
    if (!info) return undefined
    this.#closeInfoCached = { code: info.code, reason: info.reason }
    return this.#closeInfoCached
  }

  drop(): void {
    if (this.#dropped) return
    this.#dropped = true
    if (this.#inboundStream) {
      this.#inboundStream.cancel().catch(() => undefined)
    }
    if (this.#outboundStream) {
      this.#outboundStream.abort().catch(() => undefined)
    }
    if (this.#resolvedConnection) {
      this.#resolvedConnection.close()
    }
  }

  [Symbol.dispose](): void {
    this.drop()
  }

  /** Non-WIT helper — resolve when the connection handshake settles. */
  awaitCompletion(): Promise<WebsocketConnectResult> {
    return this.#resultPromise
  }

  /** Non-WIT helper — returns the error tag once the handshake fails. */
  error(): ConnectErrorTag | undefined {
    return this.#resolvedError
  }
}

// -----------------------------------------------------------------
// Wire-impl factory
// -----------------------------------------------------------------

function isValidWsUrl(url: string): boolean {
  try {
    const u = new URL(url)
    return u.protocol === 'ws:' || u.protocol === 'wss:'
  } catch {
    return false
  }
}

/**
 * Build the interface-impl bag wit-js-bindgen's `createImportBag`
 * expects for the `websocket-async-host` world.
 */
export function makeWebsocketAsyncWireImpl(): WebsocketAsyncInterfaceImpl {
  return {
    // Never constructed directly by the generated adapter (WireConnection
    // is returned from `connect` instead); exposed for shape only.
    Connection: class UnusedConnection implements ConnectionImpl {
      // eslint-disable-next-line require-yield
      async *inbound(): AsyncGenerator<FrameWire, void, unknown> {}
      // eslint-disable-next-line require-yield
      async *outbound(): AsyncGenerator<FrameWire, void, unknown> {}
      close(): void {}
      closeInfo(): undefined {
        return undefined
      }
      drop(): void {}
      [Symbol.dispose](): void {}
    } as unknown as { new (): ConnectionImpl },
    connect(
      url: string,
      subprotocols: string[],
      headers: WsHeaderRecord[],
    ): ConnectResult {
      // URL validation up-front — the sync-shape compromise means we
      // can only surface handshake-time errors later.
      if (!isValidWsUrl(url)) return { tag: 'err', val: { tag: 'invalid-url' } }

      const req: WebsocketConnectRequest = {
        url,
        subprotocols,
        headers: headers.map((h): WebsocketHeader => ({ name: h.name, value: h.value })),
      }
      return { tag: 'ok', val: new WireConnection(req) }
    },
  }
}
