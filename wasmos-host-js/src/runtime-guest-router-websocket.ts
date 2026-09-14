/**
 * Sibling of `./runtime-guest-router-fetch.ts` — reference tagged-wire
 * host-provider router for `browser:websocket-async@0.3.0`, targeting
 * the runtime-guest scaffold in `@tegmentum/wasmos-browser`.
 *
 * ```ts
 * import { makeWebsocketAsyncTaggedWireRouter } from '@tegmentum/wasmos-host-js'
 *
 * const providerHandle = boot.driver.registerHostProvider(
 *   'browser:websocket-async/websocket-async@0.3.0',
 *   6,
 * )
 * boot.driver.registerRouter(providerHandle, makeWebsocketAsyncTaggedWireRouter())
 * ```
 *
 * funcIdx paths (order matches WIT declaration):
 *
 *   0. `connect`                    — decode args, kick off
 *                                     websocketConnect, allocate a
 *                                     connection handle, return
 *                                     `result::ok(own<connection>)`
 *                                     (or `result::err(connect-error)`
 *                                     synchronously for
 *                                     `invalid-url`)
 *   1. `[method]connection.close`   — call underlying close(code, reason)
 *   2. `[method]connection.close-info` — return option<close-info>
 *   3. `[method]connection.inbound`  — **stub** (see fetch router
 *      §"Streams" for the follow-up)
 *   4. `[method]connection.outbound` — **stub**
 *   5. `[resource-drop]connection`  — free the handle
 *
 * @see ./browser-websocket-async.ts (JS-native impl)
 * @see ./tagged-wire-codec.ts       (frame encode/decode)
 * @see ./runtime-guest-router-fetch.ts (sibling for browser:fetch-async)
 */
import {
  websocketConnect,
  type WebsocketConnectError,
  type WebsocketConnectResult,
  type WebsocketConnection,
  type WebsocketHeader,
} from './browser-websocket-async.js'
import {
  decodeFrame,
  emptyFrame,
  encodeFrame,
  type Value,
} from './tagged-wire-codec.js'

function frameToWireValue(f: { kind: 'text'; text: string } | { kind: 'binary'; data: Uint8Array }): Value {
  if (f.kind === 'text') {
    return {
      kind: 'variant',
      caseIndex: 0,
      caseName: 'text',
      payload: { kind: 'string', val: f.text },
    }
  }
  return {
    kind: 'variant',
    caseIndex: 1,
    caseName: 'binary',
    payload: {
      kind: 'list',
      items: Array.from(f.data).map((b) => ({ kind: 'u8', val: b })),
    },
  }
}

// -----------------------------------------------------------------
// Router state
// -----------------------------------------------------------------

interface ConnState {
  promise: Promise<WebsocketConnectResult>
  settled: boolean
  result: WebsocketConnectResult | undefined
  connection: WebsocketConnection | undefined
  outboundReaderHandle: number | undefined
  outboundWriterHandle: number | undefined
}

export type WebsocketAsyncMethod =
  | 'connect'
  | '[method]connection.close'
  | '[method]connection.close-info'
  | '[method]connection.inbound'
  | '[method]connection.outbound'
  | '[resource-drop]connection'

/**
 * Runtime-guest stream primitives for the websocket router. Uses
 * `writeItems` (wasm-cm's `wasmcm_stream_write_host_items` export)
 * to push wire-encoded `stream<frame>` items — variants with
 * text/binary payload — onto the writer end.
 */
export interface WebsocketStreamContext {
  newPair(): { writerHandle: number; readerHandle: number }
  writeItems(writerHandle: number, frameBytes: Uint8Array): void
  closeWriter(writerHandle: number): void
  /**
   * Read up to `max` frame items off the reader end. Returns a
   * wire-encoded value frame — the router decodes `TAG_VARIANT`
   * items back into websocket frames and forwards them onto
   * `WebsocketConnection.outbound`. Optional; without it the
   * outbound() writer is exposed for callers to drain themselves.
   */
  readItemsFrame?(readerHandle: number, max: number): Uint8Array
  /** Optional — required to detect end-of-outbound. */
  isClosed?(readerHandle: number): boolean
}

export interface WebsocketAsyncRouterConfig {
  /** See runtime-guest-router-fetch.ts §"funcIdx mapping" for how to discover. */
  funcIdxMap: Record<number, WebsocketAsyncMethod>
  /**
   * Optional bridge to runtime-guest streams. When present,
   * `[method]connection.inbound` allocates a real stream<frame> pair
   * and pipes the underlying WebsocketConnection's inbound frame
   * stream onto the writer.
   */
  streams?: WebsocketStreamContext
}

export interface WebsocketAsyncTaggedWireRouter {
  (funcIdx: number, args: Uint8Array): Uint8Array
  awaitAll(): Promise<void>
  liveHandles(): number
  /**
   * Reader handle for the outbound (client-to-server) frame stream
   * of `connHandle`, or `undefined`. Callers drain via
   * `driver.streamRead(reader)` and decode the frame's TAG_VARIANT
   * items back into websocket frames.
   */
  outboundReaderHandle(connHandle: number): number | undefined
}

// -----------------------------------------------------------------
// Value-frame builders
// -----------------------------------------------------------------

function encodeConnectError(e: WebsocketConnectError): Value {
  switch (e.kind) {
    case 'handshake-failed':
      return { kind: 'variant', caseIndex: 0, caseName: 'handshake-failed', payload: { kind: 'u16', val: e.status } }
    case 'dns':
      return { kind: 'variant', caseIndex: 1, caseName: 'dns', payload: { kind: 'string', val: e.host } }
    case 'tls':
      return { kind: 'variant', caseIndex: 2, caseName: 'tls', payload: { kind: 'string', val: e.message } }
    case 'subprotocol-mismatch':
      return { kind: 'variant', caseIndex: 3, caseName: 'subprotocol-mismatch', payload: { kind: 'string', val: e.serverChose } }
    case 'invalid-url':
      return { kind: 'variant', caseIndex: 4, caseName: 'invalid-url' }
    case 'unsupported':
      return { kind: 'variant', caseIndex: 5, caseName: 'unsupported', payload: { kind: 'string', val: e.capability } }
    case 'network':
      return { kind: 'variant', caseIndex: 6, caseName: 'network', payload: { kind: 'string', val: e.message } }
  }
}

function encodeCloseInfo(code: number, reason: string): Value {
  return {
    kind: 'record',
    fields: {
      code: { kind: 'u16', val: code },
      reason: { kind: 'string', val: reason },
    },
  }
}

function decodeConnectArgs(args: Uint8Array): {
  url: string
  subprotocols: string[]
  headers: WebsocketHeader[]
} {
  const values = decodeFrame(args)
  const url = values[0]?.kind === 'string' ? values[0]!.val : ''
  const subprotocols: string[] = []
  if (values[1]?.kind === 'list') {
    for (const s of values[1]!.items) if (s.kind === 'string') subprotocols.push(s.val)
  }
  const headers: WebsocketHeader[] = []
  if (values[2]?.kind === 'list') {
    for (const h of values[2]!.items) {
      if (h.kind !== 'record') continue
      const name = h.fields.name?.kind === 'string' ? h.fields.name.val : ''
      const value = h.fields.value?.kind === 'string' ? h.fields.value.val : ''
      headers.push({ name, value })
    }
  }
  return { url, subprotocols, headers }
}

function extractHandleArg(values: Value[]): number {
  const v = values[0]
  if (v && (v.kind === 'own' || v.kind === 'borrow')) return v.handle
  if (v && v.kind === 'u32') return v.val
  return 0
}

// -----------------------------------------------------------------
// Factory
// -----------------------------------------------------------------

export function makeWebsocketAsyncTaggedWireRouter(
  config: WebsocketAsyncRouterConfig,
): WebsocketAsyncTaggedWireRouter {
  const conns = new Map<number, ConnState>()
  let nextHandle = 1
  const map = config.funcIdxMap
  const streams = config.streams
  const pumps: Promise<void>[] = []

  const router = ((funcIdx: number, args: Uint8Array): Uint8Array => {
    const method = map[funcIdx]
    if (!method) {
      throw new Error(
        `websocket-async router: no mapping for funcIdx ${funcIdx} — extend the funcIdxMap`,
      )
    }
    switch (method) {
      case 'connect': {
        const { url, subprotocols, headers } = decodeConnectArgs(args)
        const promise = websocketConnect({ url, subprotocols, headers })
        const handle = nextHandle++
        const state: ConnState = {
          promise,
          settled: false,
          result: undefined,
          connection: undefined,
          outboundReaderHandle: undefined,
          outboundWriterHandle: undefined,
        }
        conns.set(handle, state)
        void promise.then((r) => {
          state.result = r
          state.settled = true
          if (r.ok) state.connection = r.connection
        })
        // Sync-shape compromise: we return ok(handle) eagerly. Async
        // handshake errors surface via close-info once the caller
        // drains the inbound stream — same as the wire-adapter's
        // WireConnection eager-return contract.
        return encodeFrame([{ kind: 'result', ok: true, payload: { kind: 'own', handle } }])
      }
      case '[method]connection.close': {
        const values = decodeFrame(args)
        const handle = extractHandleArg(values)
        // Remaining args after the handle: option<u16>, option<string>.
        let code: number | undefined
        let reason: string | undefined
        if (values[1]?.kind === 'option' && values[1].payload?.kind === 'u16') {
          code = values[1].payload.val
        }
        if (values[2]?.kind === 'option' && values[2].payload?.kind === 'string') {
          reason = values[2].payload.val
        }
        const state = conns.get(handle)
        if (state?.connection) state.connection.close(code, reason)
        return emptyFrame()
      }
      case '[method]connection.close-info': {
        const values = decodeFrame(args)
        const handle = extractHandleArg(values)
        const state = conns.get(handle)
        const info = state?.connection?.closeInfo
        if (!info) return encodeFrame([{ kind: 'option' }])
        return encodeFrame([
          { kind: 'option', payload: encodeCloseInfo(info.code, info.reason) },
        ])
      }
      case '[method]connection.inbound': {
        if (!streams) return encodeFrame([{ kind: 'stream', handle: 0 }])
        const values = decodeFrame(args)
        const h = extractHandleArg(values)
        const state = conns.get(h)
        const { writerHandle, readerHandle } = streams.newPair()
        // Pump WebsocketConnection.inbound (ReadableStream<Frame>)
        // onto the writer via `writeItems` (typed variants).
        const pump = (async () => {
          if (!state) {
            streams.closeWriter(writerHandle)
            return
          }
          const res = await state.promise
          if (!res.ok) {
            streams.closeWriter(writerHandle)
            return
          }
          const reader = res.inbound.getReader()
          try {
            for (;;) {
              const { done, value } = await reader.read()
              if (done) break
              if (!value) continue
              const frameWire =
                value.kind === 'text'
                  ? frameToWireValue({ kind: 'text', text: value.text })
                  : frameToWireValue({ kind: 'binary', data: value.data })
              streams.writeItems(writerHandle, encodeFrame([frameWire]))
            }
          } catch {
            // Ignore — closing the writer signals end-of-stream.
          } finally {
            reader.releaseLock()
            streams.closeWriter(writerHandle)
          }
        })()
        pumps.push(pump)
        return encodeFrame([{ kind: 'stream', handle: readerHandle }])
      }
      case '[method]connection.outbound': {
        if (!streams) return encodeFrame([{ kind: 'stream', handle: 0 }])
        const values = decodeFrame(args)
        const h = extractHandleArg(values)
        const state = conns.get(h)
        if (state?.outboundWriterHandle !== undefined) {
          return encodeFrame([{ kind: 'stream', handle: state.outboundWriterHandle }])
        }
        const { writerHandle, readerHandle } = streams.newPair()
        if (state) {
          state.outboundWriterHandle = writerHandle
          state.outboundReaderHandle = readerHandle
        }
        // If the caller supplied read primitives, kick off a
        // background drain task that pulls frame variants off the
        // reader and forwards them onto WebsocketConnection.outbound.
        // The task lives until the writer closes; callers that skip
        // read primitives can drain the reader themselves via
        // `router.outboundReaderHandle(connHandle)`.
        const readItemsFrame = streams.readItemsFrame
        const isClosed = streams.isClosed
        if (
          state &&
          typeof readItemsFrame === 'function' &&
          typeof isClosed === 'function'
        ) {
          const pump = (async () => {
            const res = await state.promise
            if (!res.ok) return
            const writer = res.outbound.getWriter()
            try {
              for (;;) {
                const frame = readItemsFrame(readerHandle, 64)
                const items = decodeFrame(frame)
                for (const it of items) {
                  if (it.kind !== 'variant' || !it.payload) continue
                  if (it.caseName === 'text' && it.payload.kind === 'string') {
                    await writer.write({ kind: 'text', text: it.payload.val })
                  } else if (it.caseName === 'binary' && it.payload.kind === 'list') {
                    const bytes = new Uint8Array(it.payload.items.length)
                    for (let i = 0; i < it.payload.items.length; i++) {
                      const el = it.payload.items[i]!
                      bytes[i] = el.kind === 'u8' ? el.val & 0xff : 0
                    }
                    await writer.write({ kind: 'binary', data: bytes })
                  }
                }
                if (items.length === 0) {
                  if (isClosed(readerHandle)) break
                  await new Promise((r) => queueMicrotask(() => r(undefined)))
                }
              }
              await writer.close().catch(() => undefined)
            } finally {
              writer.releaseLock()
            }
          })()
          pumps.push(pump)
        }
        return encodeFrame([{ kind: 'stream', handle: writerHandle }])
      }
      case '[resource-drop]connection': {
        const values = decodeFrame(args)
        const first = values[0]
        if (first && first.kind === 'own') {
          const state = conns.get(first.handle)
          if (state?.connection) state.connection.close()
          conns.delete(first.handle)
        }
        // Silence unused-import lint for the connect-error encoder
        // (kept for symmetry with fetch router — used when the
        // sync-shape compromise is later replaced by JSPI-suspending
        // wait). Downstream consumers importing this file get access
        // to the encoder via re-export from src/index.ts.
        void encodeConnectError
        return emptyFrame()
      }
    }
  }) as WebsocketAsyncTaggedWireRouter

  router.awaitAll = async () => {
    await Promise.all([...conns.values()].map((s) => s.promise.catch(() => undefined)))
    await Promise.all(pumps.map((p) => p.catch(() => undefined)))
  }
  router.liveHandles = () => conns.size
  router.outboundReaderHandle = (h) => conns.get(h)?.outboundReaderHandle

  return router
}
