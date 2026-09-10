/**
 * Reference tagged-wire host-provider router for
 * `browser:fetch-async@0.3.0`, targeting the runtime-guest scaffold
 * shipped by [`@tegmentum/wasmos-browser`](https://github.com/tegmentum/wit-js-bindgen/tree/main/examples/wasmos-browser).
 *
 * Consumers wire it in via:
 *
 * ```ts
 * import { bootRuntimeGuestFromUrl } from '@tegmentum/wasmos-browser'
 * import { makeFetchAsyncTaggedWireRouter } from '@tegmentum/wasmos-host-js'
 *
 * const boot = await bootRuntimeGuestFromUrl(runtimeGuestUrl)
 * const providerHandle = boot.driver.registerHostProvider(
 *   'browser:fetch-async/fetch-async@0.3.0',
 *   6,
 * )
 * boot.driver.registerRouter(providerHandle, makeFetchAsyncTaggedWireRouter())
 * // ...parseComponent + instantiateWithImports + callExport as usual.
 * ```
 *
 * The router speaks the `wasmcm-value-codec` frame protocol on the
 * wire and drives the JS-native `fetchAsyncSend` reference impl. It
 * services these `funcIdx` paths:
 *
 *   0. `send-open`             — decode request-head, kick off fetch,
 *                                allocate a real in-flight handle
 *   1. `[method]in-flight.error` — return `option<fetch-error>`
 *   2. `[method]in-flight.head`  — return `option<response-head>`
 *   3. `[method]in-flight.inbound`  — **stub** (returns an
 *      option<stream>::none — see the "Streams" note below)
 *   4. `[method]in-flight.outbound` — **stub** (same)
 *   5. `[resource-drop]in-flight` — free the handle
 *
 * ## Streams
 *
 * The runtime-guest exposes its own stream protocol on top of the
 * value-frame codec; a real inbound/outbound handler would allocate
 * a stream handle in that runtime, forward bytes from
 * `fetchAsyncSend`'s `ReadableStream<Uint8Array>`, and satisfy
 * `stream.read` intrinsics. That's a separate module that layers on
 * top of this router — outside the current scope. The stubs here
 * return `TAG_STREAM(0)` (an invalid handle) so a guest that
 * accidentally reaches for the streams gets a clear failure at the
 * next intrinsic call rather than a silent hang.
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
}

export interface FetchAsyncTaggedWireRouter {
  (funcIdx: number, args: Uint8Array): Uint8Array
  /** Await all outstanding in-flight fetches. Test / cleanup helper. */
  awaitAll(): Promise<void>
  /** For diagnostics — number of live in-flight handles. */
  liveHandles(): number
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
 * `boot.driver.registerRouter(providerHandle, router)`.
 */
export function makeFetchAsyncTaggedWireRouter(): FetchAsyncTaggedWireRouter {
  const inFlight = new Map<number, InFlightState>()
  let nextHandle = 1

  const router = ((funcIdx: number, args: Uint8Array): Uint8Array => {
    switch (funcIdx) {
      case 0: {
        // send-open: [request-head] -> own<in-flight>
        const values = decodeFrame(args)
        if (values.length !== 1) throw new Error(`send-open: expected 1 arg, got ${values.length}`)
        const req = decodeRequestHead(values[0]!)
        const promise = fetchAsyncSend(req)
        const handle = nextHandle++
        const state: InFlightState = { promise, settled: false, result: undefined }
        inFlight.set(handle, state)
        void promise.then((r) => {
          state.result = r
          state.settled = true
        })
        return encodeFrame([{ kind: 'own', handle }])
      }
      case 1: {
        // [method]in-flight.error: -> option<fetch-error>
        // Args: [borrow<in-flight>]
        const values = decodeFrame(args)
        const handle = extractHandleArg(values, 'error')
        const state = inFlight.get(handle)
        if (!state || !state.settled || !state.result || state.result.ok) {
          return encodeFrame([{ kind: 'option' }])
        }
        return encodeFrame([{ kind: 'option', payload: encodeErrorValue(state.result.error) }])
      }
      case 2: {
        // [method]in-flight.head: -> option<response-head>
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
      case 3:
      case 4: {
        // inbound / outbound — STUB. See file docstring §"Streams".
        // Return TAG_STREAM(0) — an invalid handle that surfaces at
        // the next stream intrinsic rather than silently hanging.
        return encodeFrame([{ kind: 'stream', handle: 0 }])
      }
      case 5: {
        // [resource-drop]in-flight: -> ()
        const values = decodeFrame(args)
        // The drop wire may deliver own<handle> or an empty payload
        // depending on the runtime-guest's optimization pass; both
        // are handled by trying the first value if present.
        const first = values[0]
        if (first && first.kind === 'own') {
          inFlight.delete(first.handle)
        }
        return emptyFrame()
      }
      default:
        throw new Error(`fetch-async router: unexpected funcIdx ${funcIdx}`)
    }
  }) as FetchAsyncTaggedWireRouter

  router.awaitAll = async () => {
    await Promise.all([...inFlight.values()].map((s) => s.promise.catch(() => undefined)))
  }
  router.liveHandles = () => inFlight.size

  return router
}

function extractHandleArg(values: Value[], _method: string): number {
  const v = values[0]
  if (v && (v.kind === 'own' || v.kind === 'borrow')) return v.handle
  // Some tagged-wire configurations pass the handle as a bare u32.
  if (v && v.kind === 'u32') return v.val
  return 0
}
