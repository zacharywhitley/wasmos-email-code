/**
 * JS-side reference implementation of `browser:fetch-async@0.3.0`
 * (browser-wit/fetch-async.wit).
 *
 * Streaming-native sibling of `wasmos:host/http` (whose current
 * transports live in `http-browser.ts`, `http-jspi.ts`, `http-node.ts`
 * — all SAB-based, all buffered-body). This module provides the
 * *shape-defining* JS implementation of the WIT contract, so
 * downstream tooling (wit-js-bindgen host-side glue, wasm-cm
 * host-shim wiring) has a canonical algorithm to reference.
 *
 * ## Runtime target
 *
 * `globalThis.fetch()` + `ReadableStream` + `WritableStream` — the
 * three primitives every modern JS runtime with fetch support
 * provides:
 *
 *   - Browser (2019+): all present.
 *   - Chrome 105+ / Workerd: duplex `fetch()` request bodies via
 *     `duplex: 'half'` on `RequestInit`. Falls back to buffering
 *     the request body on other runtimes.
 *   - Node 18+: fetch + streams (built-ins on Node 20+).
 *   - Deno / Bun: fetch + streams both native.
 *
 * The implementation deliberately avoids SharedArrayBuffer + Worker
 * ceremony — CM `stream<u8>` values on the wasm side already
 * abstract the flow-control semantics; a JS-side ReadableStream
 * suffices.
 *
 * ## WIT surface + wire glue
 *
 * The current WIT (browser-wit `dca5f07`) uses a `send-open(req:
 * request-head) -> in-flight` shape where `in-flight` is a resource
 * exposing `outbound: func() -> stream<u8>`, `inbound: func() ->
 * stream<u8>`, `head: func() -> option<response-head>`, and
 * `error: func() -> option<fetch-error>`. `wit-js-bindgen` emits
 * bindings for `--world fetch-async-host` since the reshape.
 *
 * A wire adapter turning the resource surface into calls to
 * `fetchAsyncSend` here is the missing piece. Sketch:
 *
 *   host-side `in-flight` impl:
 *     - construct with `{ req, resultPromise }` state
 *     - `outbound()` returns a fresh writable stream; on write we
 *       push into `req.body`
 *     - `inbound()` returns the ReadableStream from the resolved
 *       fetch result
 *     - `head()` returns the head once resultPromise resolves
 *     - `error()` returns the error arm when it's ok=false
 *
 * The `cm-stream-bridge` module (StreamPump / StreamSink) provides
 * the JS-side building blocks that adapter would compose.
 *
 * @see /Users/zacharywhitley/git/browser-wit/fetch-async.wit
 * @see ./cm-stream-bridge.ts
 * @see docs/wasip3-plan.md §6 (browser-wit streaming variants)
 */

// -----------------------------------------------------------------
// Types — mirror the WIT shape in `browser-wit/fetch-async.wit`.
// -----------------------------------------------------------------

/** HTTP method — mirrors the WIT `variant method`. */
export type FetchMethod =
  | { kind: 'get' }
  | { kind: 'head' }
  | { kind: 'post' }
  | { kind: 'put' }
  | { kind: 'delete' }
  | { kind: 'patch' }
  | { kind: 'options' }
  | { kind: 'connect' }
  | { kind: 'trace' }
  | { kind: 'other'; name: string }

export interface FetchHeader {
  readonly name: string
  readonly value: string
}

export interface FetchResponseHead {
  readonly status: number
  readonly headers: readonly FetchHeader[]
}

/**
 * A request. `body` is a ReadableStream<Uint8Array> on the JS side,
 * mirroring the WIT `stream<u8>`.
 */
export interface FetchRequest {
  readonly method: FetchMethod
  readonly url: string
  readonly headers: readonly FetchHeader[]
  readonly body: ReadableStream<Uint8Array>
  /**
   * Timeout in nanoseconds, or `undefined` for the host default
   * (30 s). Matches the WIT `option<u64>`.
   */
  readonly timeoutNs?: bigint
}

/** Categorized fetch failure — mirrors the WIT `variant fetch-error`. */
export type FetchError =
  | { kind: 'network'; message: string }
  | { kind: 'dns'; host: string }
  | { kind: 'tls'; message: string }
  | { kind: 'timeout' }
  | { kind: 'aborted' }
  | { kind: 'body-too-large'; cap?: bigint }
  | { kind: 'headers-too-large'; message: string }
  | { kind: 'invalid-url' }
  | { kind: 'unsupported'; capability: string }

export type FetchResult =
  | { ok: true; head: FetchResponseHead; body: ReadableStream<Uint8Array> }
  | { ok: false; error: FetchError }

// -----------------------------------------------------------------
// Runtime feature detection
// -----------------------------------------------------------------

/**
 * Does this runtime support duplex `fetch()` request bodies via
 * `duplex: 'half'`? Chrome 105+ and Workerd do; other browsers +
 * Node 20 do not.
 */
export function hasDuplexFetch(): boolean {
  try {
    return typeof Request !== 'undefined' && 'duplex' in (Request.prototype as unknown as object)
  } catch {
    return false
  }
}

// -----------------------------------------------------------------
// Method wire form
// -----------------------------------------------------------------

const METHOD_WIRE: Record<Exclude<FetchMethod['kind'], 'other'>, string> = {
  get: 'GET',
  head: 'HEAD',
  post: 'POST',
  put: 'PUT',
  delete: 'DELETE',
  patch: 'PATCH',
  options: 'OPTIONS',
  connect: 'CONNECT',
  trace: 'TRACE',
}

function methodToWire(m: FetchMethod): string {
  if (m.kind === 'other') return m.name.toUpperCase()
  return METHOD_WIRE[m.kind]
}

// -----------------------------------------------------------------
// Error categorisation
// -----------------------------------------------------------------

/**
 * Classify a caught error into the WIT `fetch-error` taxonomy.
 * Runtimes surface network errors as `TypeError` with varying
 * messages — this uses string-matching heuristics that match
 * observed Chrome / Firefox / Node behavior.
 */
function classifyError(err: unknown, url: string): FetchError {
  const msg = err instanceof Error ? err.message : String(err)
  const lower = msg.toLowerCase()

  if (err instanceof DOMException && (err.name === 'AbortError' || err.name === 'TimeoutError')) {
    if (err.name === 'TimeoutError' || lower.includes('timeout')) {
      return { kind: 'timeout' }
    }
    return { kind: 'aborted' }
  }
  if (lower.includes('timeout') || lower.includes('timed out')) {
    return { kind: 'timeout' }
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
  if (lower.includes('invalid url') || (err instanceof TypeError && lower.includes('url'))) {
    return { kind: 'invalid-url' }
  }
  return { kind: 'network', message: msg }
}

// -----------------------------------------------------------------
// Main entry point — `browser:fetch-async::send`
// -----------------------------------------------------------------

/**
 * Streaming HTTP send. Reference implementation of the WIT
 * `fetch-async::send: func(req: request) -> result<tuple<
 * response-head, stream<u8>>, fetch-error>`.
 */
export async function fetchAsyncSend(req: FetchRequest): Promise<FetchResult> {
  // URL validation up-front — matches WIT `invalid-url` arm.
  try {
    // eslint-disable-next-line @typescript-eslint/no-unused-expressions
    new URL(req.url)
  } catch {
    return { ok: false, error: { kind: 'invalid-url' } }
  }

  // Timeout is enforced via AbortController.
  const timeoutMs =
    req.timeoutNs !== undefined ? Number(req.timeoutNs / 1_000_000n) : 30_000
  const controller = new AbortController()
  const timer = setTimeout(
    () => controller.abort(new DOMException('timeout', 'TimeoutError')),
    timeoutMs
  )

  const headers = new Headers()
  for (const h of req.headers) {
    headers.append(h.name, h.value)
  }

  const method = methodToWire(req.method)
  const wantsBody = method !== 'GET' && method !== 'HEAD'

  const init: RequestInit & { duplex?: 'half' } = {
    method,
    headers,
    signal: controller.signal,
  }

  if (wantsBody) {
    if (hasDuplexFetch()) {
      // Chrome / Workerd path: hand the body stream straight through.
      init.body = req.body
      init.duplex = 'half'
    } else {
      // Buffered fallback — pull the entire body first.
      const chunks: Uint8Array[] = []
      const reader = req.body.getReader()
      try {
        for (;;) {
          const { done, value } = await reader.read()
          if (done) break
          if (value) chunks.push(value)
        }
      } catch (err) {
        clearTimeout(timer)
        return { ok: false, error: classifyError(err, req.url) }
      }
      let total = 0
      for (const c of chunks) total += c.byteLength
      const buf = new Uint8Array(total)
      let offset = 0
      for (const c of chunks) {
        buf.set(c, offset)
        offset += c.byteLength
      }
      init.body = buf
    }
  } else {
    // GET/HEAD MUST NOT carry a body — drain the caller-supplied
    // stream to release resources.
    try {
      const reader = req.body.getReader()
      // eslint-disable-next-line no-constant-condition
      while (true) {
        const { done } = await reader.read()
        if (done) break
      }
    } catch {
      // Ignore drain errors — they don't affect the outbound request.
    }
  }

  let response: Response
  try {
    response = await globalThis.fetch(req.url, init)
  } catch (err) {
    clearTimeout(timer)
    return { ok: false, error: classifyError(err, req.url) }
  }

  clearTimeout(timer)

  const respHeaders: FetchHeader[] = []
  response.headers.forEach((value, name) => {
    respHeaders.push({ name, value })
  })

  const head: FetchResponseHead = {
    status: response.status,
    headers: respHeaders,
  }

  const body = response.body ?? emptyStream()

  return { ok: true, head, body }
}

function emptyStream(): ReadableStream<Uint8Array> {
  return new ReadableStream<Uint8Array>({
    start(controller) {
      controller.close()
    },
  })
}
