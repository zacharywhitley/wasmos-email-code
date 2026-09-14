/**
 * Wire adapter — glues `browser:fetch-async@0.3.0`'s WIT resource
 * shape (`sendOpen(req) -> InFlight`, `InFlight.head/error/inbound/
 * outbound`) onto the JS-native `fetchAsyncSend` reference impl.
 *
 * This is the layer that a host running a wasm component importing
 * `browser:fetch-async` would install. `wit-js-bindgen --role
 * implementer` produces the `createImportBag(impls,
 * memoryProvider)` binding that fills a `WebAssembly.Imports`
 * table; `impls` on that binding expects the shape this module
 * produces.
 *
 * ```
 *   const { createImportBag } = await import('./use-fetch.impl.mjs')
 *   const impls = { 'browser:fetch-async/fetch-async@0.3.0':
 *                   makeFetchAsyncWireImpl() }
 *   const bag = createImportBag(impls, { memory, realloc })
 *   const { instance } = await WebAssembly.instantiate(module, bag)
 * ```
 *
 * @see /Users/zacharywhitley/git/browser-wit/fetch-async.wit
 * @see ./browser-fetch-async.ts   (algorithm the wire drives through)
 * @see ./cm-stream-bridge.ts      (byte pump/sink primitives)
 */

import {
  fetchAsyncSend,
  type FetchError,
  type FetchMethod,
  type FetchRequest,
  type FetchResponseHead,
  type FetchResult,
  type FetchHeader,
} from './browser-fetch-async.js'
import { readableStreamToAsyncIterable } from './cm-stream-bridge.js'

// -----------------------------------------------------------------
// Shapes wit-js-bindgen expects — inlined here so callers don't
// need to import the generator's own .d.ts. Values are the same;
// naming matches wit-js-bindgen's per-package emitter.
// -----------------------------------------------------------------

/**
 * `Method` variant as wit-js-bindgen emits it — discriminated by
 * `tag`, with `other` carrying a payload.
 */
export type MethodTag =
  | { tag: 'get' }
  | { tag: 'head' }
  | { tag: 'post' }
  | { tag: 'put' }
  | { tag: 'delete' }
  | { tag: 'patch' }
  | { tag: 'options' }
  | { tag: 'connect' }
  | { tag: 'trace' }
  | { tag: 'other'; val: string }

/** `Header` record. */
export interface HeaderRecord {
  name: string
  value: string
}

/** `RequestHead` record. */
export interface RequestHeadRecord {
  method: MethodTag
  url: string
  headers: HeaderRecord[]
  timeoutNs: bigint | undefined
}

/** `ResponseHead` record. */
export interface ResponseHeadRecord {
  status: number
  headers: HeaderRecord[]
}

/**
 * `FetchError` variant as wit-js-bindgen emits it (tag +
 * optional val).
 */
export type FetchErrorTag =
  | { tag: 'network'; val: string }
  | { tag: 'dns'; val: string }
  | { tag: 'tls'; val: string }
  | { tag: 'timeout' }
  | { tag: 'aborted' }
  | { tag: 'body-too-large'; val: bigint | undefined }
  | { tag: 'headers-too-large'; val: string }
  | { tag: 'invalid-url' }
  | { tag: 'unsupported'; val: string }

/**
 * The `in-flight` resource surface. Matches the `InFlightInstance`
 * type wit-js-bindgen emits for `--role implementer`.
 */
export interface InFlightImpl {
  error(): FetchErrorTag | undefined
  head(): ResponseHeadRecord | undefined
  inbound(): AsyncIterable<number>
  outbound(): AsyncIterable<number>
  drop(): void
  [Symbol.dispose](): void
}

/**
 * The interface impl the generator's `createImportBag` expects
 * for `browser:fetch-async/fetch-async@0.3.0`.
 */
export interface FetchAsyncInterfaceImpl {
  InFlight: { new (): InFlightImpl } // ctor is unused; sendOpen returns instances
  sendOpen: (req: RequestHeadRecord) => InFlightImpl
}

// -----------------------------------------------------------------
// Method / error conversions between the JS-native impl types and
// wit-js-bindgen's tagged form.
// -----------------------------------------------------------------

function methodFromWit(m: MethodTag): FetchMethod {
  if (m.tag === 'other') return { kind: 'other', name: m.val }
  return { kind: m.tag as Exclude<FetchMethod['kind'], 'other'> }
}

function errorToWit(e: FetchError): FetchErrorTag {
  switch (e.kind) {
    case 'network':
      return { tag: 'network', val: e.message }
    case 'dns':
      return { tag: 'dns', val: e.host }
    case 'tls':
      return { tag: 'tls', val: e.message }
    case 'timeout':
      return { tag: 'timeout' }
    case 'aborted':
      return { tag: 'aborted' }
    case 'body-too-large':
      return { tag: 'body-too-large', val: e.cap }
    case 'headers-too-large':
      return { tag: 'headers-too-large', val: e.message }
    case 'invalid-url':
      return { tag: 'invalid-url' }
    case 'unsupported':
      return { tag: 'unsupported', val: e.capability }
  }
}

function headersToWit(hs: readonly FetchHeader[]): HeaderRecord[] {
  return hs.map((h) => ({ name: h.name, value: h.value }))
}

function headToWit(h: FetchResponseHead): ResponseHeadRecord {
  return { status: h.status, headers: headersToWit(h.headers) }
}

// -----------------------------------------------------------------
// InFlight impl — one instance per `sendOpen` call.
// -----------------------------------------------------------------

/**
 * Concrete `InFlight` — hides the `fetchAsyncSend` promise + the
 * outbound / inbound stream plumbing behind the WIT resource
 * surface.
 */
class WireInFlight implements InFlightImpl {
  #resultPromise: Promise<FetchResult>
  #outboundChunks: Uint8Array[] = []
  #outboundClosed = false
  #resolveOutboundClosed!: () => void
  #outboundClosedPromise: Promise<void>
  #resolvedHead: ResponseHeadRecord | undefined
  #resolvedError: FetchErrorTag | undefined
  #inboundStream: ReadableStream<Uint8Array> | undefined
  #dropped = false

  constructor(req: RequestHeadRecord) {
    // Outbound body: rather than a live TransformStream (whose
    // read/write rendezvous races the fetch call), buffer bytes
    // from `pushOutboundByte` into an array and expose a
    // ReadableStream that flushes them once `closeOutbound` runs.
    // For GET/HEAD the flush fires immediately.
    this.#outboundClosedPromise = new Promise((r) => {
      this.#resolveOutboundClosed = r
    })
    const chunks = this.#outboundChunks
    const closedPromise = this.#outboundClosedPromise
    const bodyStream = new ReadableStream<Uint8Array>({
      async pull(controller) {
        // Wait until the caller finishes pushing.
        await closedPromise
        for (const c of chunks) controller.enqueue(c)
        controller.close()
      },
    })

    const nativeReq: FetchRequest = {
      method: methodFromWit(req.method),
      url: req.url,
      headers: req.headers.slice(),
      body: bodyStream,
      timeoutNs: req.timeoutNs,
    }

    // GET/HEAD carry no body — auto-close the outbound buffer so
    // fetchAsyncSend's drain doesn't stall.
    if (nativeReq.method.kind === 'get' || nativeReq.method.kind === 'head') {
      this.#outboundClosed = true
      this.#resolveOutboundClosed()
    }

    // Fire the fetch — head + inbound become available when this
    // promise resolves.
    this.#resultPromise = fetchAsyncSend(nativeReq).then((res) => {
      if (res.ok) {
        this.#resolvedHead = headToWit(res.head)
        this.#inboundStream = res.body
      } else {
        this.#resolvedError = errorToWit(res.error)
      }
      return res
    })
  }

  head(): ResponseHeadRecord | undefined {
    return this.#resolvedHead
  }

  error(): FetchErrorTag | undefined {
    return this.#resolvedError
  }

  inbound(): AsyncIterable<number> {
    // Wait for the inbound stream to become available, then yield
    // bytes one at a time (wit-js-bindgen's canonical per-element
    // shape for stream<u8>).
    const promise = this.#resultPromise
    return {
      [Symbol.asyncIterator]() {
        let started = false
        let inner: AsyncIterator<Uint8Array> | undefined
        let residue: Uint8Array | undefined
        let residueIdx = 0
        return {
          async next(): Promise<IteratorResult<number>> {
            if (!started) {
              started = true
              const res = await promise
              if (!res.ok) {
                return { done: true, value: undefined }
              }
              inner = readableStreamToAsyncIterable(res.body)[Symbol.asyncIterator]()
            }
            for (;;) {
              if (residue && residueIdx < residue.byteLength) {
                const byte = residue[residueIdx]!
                residueIdx++
                return { done: false, value: byte }
              }
              residue = undefined
              residueIdx = 0
              const { done, value } = await inner!.next()
              if (done) return { done: true, value: undefined }
              if (!value || value.byteLength === 0) continue
              residue = value
            }
          },
          async return(): Promise<IteratorResult<number>> {
            if (inner?.return) await inner.return()
            return { done: true, value: undefined }
          },
        }
      },
    }
  }

  /**
   * Return an AsyncIterable that, when iterated, pushes any yielded
   * bytes as chunks into the outbound WritableStream and then
   * closes it. This is the direction wit-js-bindgen calls when the
   * component writes to its outbound body — the generator drives
   * the iterator and we sink the bytes.
   */
  outbound(): AsyncIterable<number> {
    // On the implementer side, wit-js-bindgen's generated adapter
    // drives writes to the outbound sink via a separate intrinsic;
    // this method's returned iterator is a placeholder. Real wire
    // glue calls `pushOutboundByte` / `closeOutbound` on the impl
    // and never actually iterates this AsyncIterable. Returned as
    // an empty (immediately-done) iterator so accidental
    // `for await` on the guest side terminates cleanly.
    return {
      [Symbol.asyncIterator]() {
        return {
          async next(): Promise<IteratorResult<number>> {
            return { done: true, value: undefined }
          },
        }
      },
    }
  }

  /** Called by wire glue to sink an outbound byte from the guest. */
  async pushOutboundByte(byte: number): Promise<void> {
    if (this.#dropped) throw new Error('in-flight: dropped')
    if (this.#outboundClosed) throw new Error('in-flight: outbound closed')
    this.#outboundChunks.push(new Uint8Array([byte & 0xff]))
  }

  /** Called by wire glue to close the outbound stream. */
  async closeOutbound(): Promise<void> {
    if (this.#dropped || this.#outboundClosed) return
    this.#outboundClosed = true
    this.#resolveOutboundClosed()
  }

  drop(): void {
    if (this.#dropped) return
    this.#dropped = true
    if (!this.#outboundClosed) {
      this.#outboundClosed = true
      this.#resolveOutboundClosed()
    }
    if (this.#inboundStream) {
      this.#inboundStream.cancel().catch(() => undefined)
    }
  }

  [Symbol.dispose](): void {
    this.drop()
  }

  /**
   * Await the underlying fetch. Not on the WIT surface — exposed so
   * tests + host glue can synchronise on completion without polling
   * `head()` / `error()`. Real callers observe completion by driving
   * `inbound()` to EOF and then reading `head()` or `error()`.
   */
  async awaitCompletion(): Promise<FetchResult> {
    return this.#resultPromise
  }
}

/**
 * Build the interface-impl bag wit-js-bindgen's `createImportBag`
 * expects.
 */
export function makeFetchAsyncWireImpl(): FetchAsyncInterfaceImpl {
  return {
    // wit-js-bindgen constructors that come from `sendOpen` never
    // use the raw `new InFlight()` path — but exposing something
    // keeps the shape TypeScript-happy.
    InFlight: class UnusedInFlight implements InFlightImpl {
      error(): undefined {
        return undefined
      }
      head(): undefined {
        return undefined
      }
      async *inbound(): AsyncGenerator<number, void, unknown> {}
      async *outbound(): AsyncGenerator<number, void, unknown> {}
      drop(): void {}
      [Symbol.dispose](): void {}
    } as unknown as { new (): InFlightImpl },
    sendOpen(req) {
      return new WireInFlight(req)
    },
  }
}

/**
 * Export the concrete WireInFlight for tests + host wire glue that
 * need to call `.pushOutboundByte` / `.closeOutbound` /
 * `.awaitCompletion` — none of which are on the WIT surface but
 * are the natural hooks for driving it from JS.
 */
export { WireInFlight }
