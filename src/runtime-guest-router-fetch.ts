/**
 * Reference tagged-wire host-provider router for
 * `browser:fetch-async@0.3.0`, targeting the runtime-guest scaffold
 * shipped by [`@tegmentum/wasmos-browser`](https://github.com/tegmentum/wit-js-bindgen/tree/main/examples/wasmos-browser).
 *
 * The router speaks the `wasmcm-value-codec` frame protocol on the
 * wire and drives the JS-native `fetchAsyncSend` reference impl.
 * It handles six method identities:
 *
 *   - `send-open`                     — decode request-head, kick
 *                                        off fetch, allocate an
 *                                        in-flight handle
 *   - `[method]in-flight.error`       — return `option<fetch-error>`
 *   - `[method]in-flight.head`        — return `option<response-head>`
 *   - `[method]in-flight.inbound`     — **stub** (see §"Streams")
 *   - `[method]in-flight.outbound`    — **stub**
 *   - `[resource-drop]in-flight`      — free the handle
 *
 * ## funcIdx mapping is guest-dependent
 *
 * `wasm-tools component new` tree-shakes unused interface methods
 * out of the emitted core module, so a guest that only uses
 * `send-open` + `head` will import THREE functions rather than the
 * full six. Empirically, the wasm-cm runtime-guest orders the
 * surviving imports as:
 *
 *   1. Resource methods in alphabetical order
 *   2. Free functions in declaration order
 *   3. `[resource-drop]<resource>` intrinsics
 *
 * So a guest that uses `send-open` + `head` + drop yields:
 *
 * ```ts
 * const router = makeFetchAsyncTaggedWireRouter({
 *   funcIdxMap: {
 *     0: '[method]in-flight.head',
 *     1: 'send-open',
 *     2: '[resource-drop]in-flight',
 *   },
 * })
 * ```
 *
 * The reliable way to confirm: run `wasm-tools print <component.wasm>`
 * and look at the `(import "..." "..." (func ...))` lines under the
 * `browser:fetch-async/fetch-async@0.3.0` instance — their order
 * matches funcIdx.
 *
 * ## Streams
 *
 * The runtime-guest exposes its own stream protocol on top of the
 * value-frame codec; a real inbound/outbound handler would allocate
 * a stream handle in that runtime, forward bytes from
 * `fetchAsyncSend`'s `ReadableStream<Uint8Array>`, and satisfy
 * `stream.read` intrinsics. That's a separate module that layers on
 * top of this router — outside the current scope. The stubs return
 * `TAG_STREAM(0)` so a guest that accidentally reaches for the
 * streams gets a clear failure at the next intrinsic call rather
 * than a silent hang.
 *
 * @see ./browser-fetch-async.ts   (the JS-native impl)
 * @see ./tagged-wire-codec.ts     (frame encode/decode)
 */
import {
  fetchAsyncSend,
  type FetchError,
  type FetchMethod,
  type FetchRequest,
  type FetchResult,
} from './browser-fetch-async.js'
import {
  decodeFrame,
  emptyFrame,
  encodeFrame,
  type Value,
} from './tagged-wire-codec.js'

// -----------------------------------------------------------------
// Router state — one instance per registerRouter call.
// -----------------------------------------------------------------

interface InFlightState {
  promise: Promise<FetchResult>
  settled: boolean
  result: FetchResult | undefined
  outboundReaderHandle: number | undefined
  outboundWriterHandle: number | undefined
}

/** WIT method identities on the browser:fetch-async interface. */
export type FetchAsyncMethod =
  | 'send-open'
  | '[method]in-flight.error'
  | '[method]in-flight.head'
  | '[method]in-flight.inbound'
  | '[method]in-flight.outbound'
  | '[resource-drop]in-flight'

/**
 * Runtime-guest stream primitives the router uses to service
 * `[method]in-flight.inbound` / `outbound`. Provided by
 * `@tegmentum/wasmos-browser`'s driver — the caller wraps
 * `driver.streamNewPairHost` / `streamWriteHostBytes` /
 * `streamCloseWriterHost` for the current instance handle.
 *
 * When omitted, the router falls back to the pre-existing
 * `TAG_STREAM(0)` stub for inbound/outbound — useful for guests that
 * don't actually use those methods.
 */
export interface StreamContext {
  newPair(): { writerHandle: number; readerHandle: number }
  writeBytes(writerHandle: number, bytes: Uint8Array): void
  closeWriter(writerHandle: number): void
  /**
   * Read up to `max` items off the reader end. Returns a wire-encoded
   * value frame (`[u32 total | u32 count | value*]`). An empty frame
   * (`count = 0`) means "no items right now, but writer still open" —
   * callers combine with `isClosed` to detect end-of-stream.
   *
   * Optional — omit if the caller only produces streams (fetch
   * inbound direction). Required for the fetch-outbound-body reshape
   * that feeds guest-written bytes into fetchAsyncSend's request body.
   */
  readItemsFrame?(readerHandle: number, max: number): Uint8Array
  /** Optional — required for the outbound-body reshape. */
  isClosed?(readerHandle: number): boolean
}

export interface FetchAsyncRouterConfig {
  /**
   * Map from `funcIdx` (0-based, per the componentized wasm's actual
   * import order) to the WIT method identity. See the file docstring
   * for how to discover the mapping via `wasm-tools print`.
   */
  funcIdxMap: Record<number, FetchAsyncMethod>
  /**
   * Optional bridge to the runtime-guest's host-produced-stream API.
   * When present, `[method]in-flight.inbound` allocates a real stream
   * pair and pipes `fetchAsyncSend`'s response body onto the writer
   * end. When absent, `inbound` returns `TAG_STREAM(0)`.
   */
  streams?: StreamContext
}

export interface FetchAsyncTaggedWireRouter {
  (funcIdx: number, args: Uint8Array): Uint8Array
  /** Await all outstanding in-flight fetches. Test / cleanup helper. */
  awaitAll(): Promise<void>
  /** For diagnostics — number of live in-flight handles. */
  liveHandles(): number
  /**
   * Return the runtime-guest stream reader handle for the outbound
   * (request body) end of an in-flight, or `undefined` if the guest
   * hasn't called `.outbound()` yet or `streams` isn't configured.
   * Callers drain bytes via their driver's `streamRead(reader)`.
   */
  outboundReaderHandle(inFlightHandle: number): number | undefined
}

// -----------------------------------------------------------------
// Value-frame builders for the fetch-async wire vocabulary.
// -----------------------------------------------------------------

const METHOD_INDEX: Record<string, number> = {
  get: 0,
  head: 1,
  post: 2,
  put: 3,
  delete: 4,
  patch: 5,
  options: 6,
  connect: 7,
  trace: 8,
  other: 9,
}

function decodeMethod(v: Value): FetchMethod {
  if (v.kind !== 'variant') throw new Error(`decodeMethod: expected variant, got ${v.kind}`)
  const name = v.caseName
  if (name === 'other') {
    if (!v.payload || v.payload.kind !== 'string') {
      throw new Error('decodeMethod: other-arm missing string payload')
    }
    return { kind: 'other', name: v.payload.val }
  }
  return { kind: name as Exclude<FetchMethod['kind'], 'other'> }
}

function decodeRequestHead(v: Value): FetchRequest {
  if (v.kind !== 'record') throw new Error(`decodeRequestHead: expected record, got ${v.kind}`)
  const f = v.fields
  if (!f.method) throw new Error('decodeRequestHead: missing `method` field')
  const method = decodeMethod(f.method)
  const url = f.url?.kind === 'string' ? f.url.val : ''
  const headers: { name: string; value: string }[] = []
  if (f.headers?.kind === 'list') {
    for (const h of f.headers.items) {
      if (h.kind !== 'record') continue
      const name = h.fields.name?.kind === 'string' ? h.fields.name.val : ''
      const value = h.fields.value?.kind === 'string' ? h.fields.value.val : ''
      headers.push({ name, value })
    }
  }
  const timeoutNs =
    f['timeout-ns']?.kind === 'option' && f['timeout-ns'].payload?.kind === 'u64'
      ? f['timeout-ns'].payload.val
      : undefined
  return {
    method,
    url,
    headers,
    body: new ReadableStream<Uint8Array>({
      start(c) {
        c.close()
      },
    }),
    timeoutNs,
  }
}

function encodeErrorValue(e: FetchError): Value {
  switch (e.kind) {
    case 'network':
      return { kind: 'variant', caseIndex: 0, caseName: 'network', payload: { kind: 'string', val: e.message } }
    case 'dns':
      return { kind: 'variant', caseIndex: 1, caseName: 'dns', payload: { kind: 'string', val: e.host } }
    case 'tls':
      return { kind: 'variant', caseIndex: 2, caseName: 'tls', payload: { kind: 'string', val: e.message } }
    case 'timeout':
      return { kind: 'variant', caseIndex: 3, caseName: 'timeout' }
    case 'aborted':
      return { kind: 'variant', caseIndex: 4, caseName: 'aborted' }
    case 'body-too-large':
      return {
        kind: 'variant',
        caseIndex: 5,
        caseName: 'body-too-large',
        payload:
          e.cap !== undefined
            ? { kind: 'option', payload: { kind: 'u64', val: e.cap } }
            : { kind: 'option' },
      }
    case 'headers-too-large':
      return { kind: 'variant', caseIndex: 6, caseName: 'headers-too-large', payload: { kind: 'string', val: e.message } }
    case 'invalid-url':
      return { kind: 'variant', caseIndex: 7, caseName: 'invalid-url' }
    case 'unsupported':
      return { kind: 'variant', caseIndex: 8, caseName: 'unsupported', payload: { kind: 'string', val: e.capability } }
  }
}

function encodeHeadValue(status: number, headers: readonly { name: string; value: string }[]): Value {
  return {
    kind: 'record',
    fields: {
      status: { kind: 'u16', val: status },
      headers: {
        kind: 'list',
        items: headers.map((h) => ({
          kind: 'record',
          fields: {
            name: { kind: 'string', val: h.name },
            value: { kind: 'string', val: h.value },
          },
        })),
      },
    },
  }
}

// Ignore the unused import lint on METHOD_INDEX — it's part of the
// documented public surface (consumers building requests can look
// it up), but nothing in this file references it directly.
void METHOD_INDEX

// -----------------------------------------------------------------
// Factory
// -----------------------------------------------------------------

/**
 * Build a fetch-async tagged-wire router. Register it with
 * `boot.driver.registerRouter(providerHandle, router)`. See the file
 * docstring for how to construct `funcIdxMap`.
 */
export function makeFetchAsyncTaggedWireRouter(
  config: FetchAsyncRouterConfig,
): FetchAsyncTaggedWireRouter {
  const inFlight = new Map<number, InFlightState>()
  let nextHandle = 1
  const map = config.funcIdxMap
  const streams = config.streams
  // Track pumps in-flight so `awaitAll` waits for them too.
  const pumps: Promise<void>[] = []

  const router = ((funcIdx: number, args: Uint8Array): Uint8Array => {
    const method = map[funcIdx]
    if (!method) {
      throw new Error(
        `fetch-async router: no mapping for funcIdx ${funcIdx} — extend the funcIdxMap`,
      )
    }
    switch (method) {
      case 'send-open': {
        const values = decodeFrame(args)
        if (values.length !== 1) throw new Error(`send-open: expected 1 arg, got ${values.length}`)
        const reqBase = decodeRequestHead(values[0]!)
        const handle = nextHandle++
        const state: InFlightState = {
          promise: undefined as unknown as Promise<FetchResult>,
          settled: false,
          result: undefined,
          outboundReaderHandle: undefined,
          outboundWriterHandle: undefined,
        }

        // For methods that carry a body AND when the caller supplied a
        // stream context with read primitives, pre-allocate the
        // outbound pair now and back the request body with a
        // ReadableStream reading from it. The guest's later
        // outbound() call returns the same writer handle.
        let req = reqBase
        const wantsBody =
          reqBase.method.kind !== 'get' && reqBase.method.kind !== 'head'
        if (
          wantsBody &&
          streams &&
          typeof streams.readItemsFrame === 'function' &&
          typeof streams.isClosed === 'function'
        ) {
          const pair = streams.newPair()
          state.outboundWriterHandle = pair.writerHandle
          state.outboundReaderHandle = pair.readerHandle
          const reader = pair.readerHandle
          const readItemsFrame = streams.readItemsFrame
          const isClosed = streams.isClosed
          const body = new ReadableStream<Uint8Array>({
            async pull(controller) {
              for (;;) {
                const frame = readItemsFrame(reader, 4096)
                const items = decodeFrame(frame)
                if (items.length > 0) {
                  // Items are per-byte TAG_U8. Pack into a single Uint8Array.
                  const buf = new Uint8Array(items.length)
                  for (let i = 0; i < items.length; i++) {
                    const it = items[i]!
                    buf[i] = it.kind === 'u8' ? it.val & 0xff : 0
                  }
                  controller.enqueue(buf)
                  return
                }
                if (isClosed(reader)) {
                  controller.close()
                  return
                }
                // Empty + writer alive → yield, then poll again.
                await new Promise((r) => queueMicrotask(() => r(undefined)))
              }
            },
          })
          req = { ...reqBase, body }
        }

        const promise = fetchAsyncSend(req)
        state.promise = promise
        inFlight.set(handle, state)
        void promise.then((r) => {
          state.result = r
          state.settled = true
        })
        return encodeFrame([{ kind: 'own', handle }])
      }
      case '[method]in-flight.error': {
        const values = decodeFrame(args)
        const handle = extractHandleArg(values, 'error')
        const state = inFlight.get(handle)
        if (!state || !state.settled || !state.result || state.result.ok) {
          return encodeFrame([{ kind: 'option' }])
        }
        return encodeFrame([{ kind: 'option', payload: encodeErrorValue(state.result.error) }])
      }
      case '[method]in-flight.head': {
        const values = decodeFrame(args)
        const handle = extractHandleArg(values, 'head')
        const state = inFlight.get(handle)
        if (!state || !state.settled || !state.result || !state.result.ok) {
          return encodeFrame([{ kind: 'option' }])
        }
        const head = state.result.head
        return encodeFrame([
          { kind: 'option', payload: encodeHeadValue(head.status, head.headers) },
        ])
      }
      case '[method]in-flight.inbound': {
        if (!streams) return encodeFrame([{ kind: 'stream', handle: 0 }])
        // Wire the response body from fetchAsyncSend onto a fresh
        // host-produced stream. Return the reader handle to the
        // guest immediately; pump bytes in the background.
        const values = decodeFrame(args)
        const handle = extractHandleArg(values, 'inbound')
        const state = inFlight.get(handle)
        const { writerHandle, readerHandle } = streams.newPair()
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
          const reader = res.body.getReader()
          try {
            for (;;) {
              const { done, value } = await reader.read()
              if (done) break
              if (value && value.byteLength > 0) {
                streams.writeBytes(writerHandle, value)
              }
            }
          } catch {
            // Ignore body-read errors — closing the writer signals
            // end-of-stream to the guest, which is the best we can do.
          } finally {
            reader.releaseLock()
            streams.closeWriter(writerHandle)
          }
        })()
        pumps.push(pump)
        return encodeFrame([{ kind: 'stream', handle: readerHandle }])
      }
      case '[method]in-flight.outbound': {
        if (!streams) return encodeFrame([{ kind: 'stream', handle: 0 }])
        const values = decodeFrame(args)
        const handle = extractHandleArg(values, 'outbound')
        const state = inFlight.get(handle)
        // If the guest already called outbound() once, return the
        // same writer handle — WIT resource methods are idempotent.
        if (state?.outboundWriterHandle !== undefined) {
          return encodeFrame([{ kind: 'stream', handle: state.outboundWriterHandle }])
        }
        const { writerHandle, readerHandle } = streams.newPair()
        if (state) {
          state.outboundWriterHandle = writerHandle
          state.outboundReaderHandle = readerHandle
        }
        // Guest writes to `writerHandle`; the host retrieves the
        // reader via `router.outboundReaderHandle(inFlightHandle)`
        // and drains bytes with its driver's `streamRead(reader)`.
        // Feeding those bytes into fetchAsyncSend's body stream at
        // send-open time is a fundamental reshape (would need to
        // pre-allocate the pair before firing the fetch) and is
        // tracked as a follow-up.
        return encodeFrame([{ kind: 'stream', handle: writerHandle }])
      }
      case '[resource-drop]in-flight': {
        const values = decodeFrame(args)
        const first = values[0]
        if (first && first.kind === 'own') {
          inFlight.delete(first.handle)
        }
        return emptyFrame()
      }
    }
  }) as FetchAsyncTaggedWireRouter

  router.awaitAll = async () => {
    await Promise.all([...inFlight.values()].map((s) => s.promise.catch(() => undefined)))
    await Promise.all(pumps.map((p) => p.catch(() => undefined)))
  }
  router.liveHandles = () => inFlight.size
  router.outboundReaderHandle = (h) => inFlight.get(h)?.outboundReaderHandle

  return router
}

function extractHandleArg(values: Value[], _method: string): number {
  const v = values[0]
  if (v && (v.kind === 'own' || v.kind === 'borrow')) return v.handle
  // Some tagged-wire configurations pass the handle as a bare u32.
  if (v && v.kind === 'u32') return v.val
  return 0
}
