/**
 * JSPI (JavaScript Promise Integration) transport for `wasmos:host/http`.
 *
 * Sibling to the SAB transports (`http-node.ts`, `http-browser.ts`).
 * Where SAB spans two threads plus a shared buffer to bridge sync
 * wasm → async fetch, JSPI does it on a single thread by letting the
 * wasm call itself suspend on an async JS return. The bindings the
 * wasm side is instantiated through come from our own
 * [wit-js-bindgen](https://github.com/tegmentum/wit-js-bindgen)
 * (NOT jco), and per wit-js-bindgen's design the JSPI scheduler is
 * caller-supplied — this module exposes the ordinary async function
 * the caller wraps in `new WebAssembly.Suspending(...)` before
 * plugging into the imports bag.
 *
 * See `wasmos/docs/http-on-cf-workers.md` §3 for upstream JSPI state,
 * failure modes, and the workerd version pins that make this the
 * recommended path on Cloudflare Workers. On engines without JSPI,
 * fall back to the SAB transports.
 *
 * ## Contract
 *
 * Two prerequisites on the *guest* side (see `README.md` §
 * "wasmos:host/http — transport options" for the full recipe):
 *
 *   1. Generate consumer bindings for the guest world with:
 *        wit-js-bindgen <wit-path> --world <name> --role consumer --out <dir>
 *   2. Wire the import bundle assembled here into the generated
 *      `instantiate(module, imports)` call, remapping the unversioned
 *      keys this module emits to the versioned keys wit-js-bindgen
 *      expects (`wasmos:host/http@0.1.0` etc.) and wrapping the
 *      `fetch` async function in `new WebAssembly.Suspending(...)`.
 *
 * `enableHttpForJspi({ fetch, rejectRequest, bufferBytes })` accepts
 * the same options shape as the SAB transports so callers can swap
 * between JSPI and SAB with minimal diff. `bufferBytes` is accepted
 * for symmetry but has no effect here — JSPI has no shared buffer;
 * response size is bounded only by the runtime's own memory limits.
 *
 * ## Not covered
 *
 *  - Streaming request or response bodies. Matches the SAB transports:
 *    WIT `request`/`response` are `list<u8>` today. Streaming lives on
 *    the `wasmos:host/http-streaming` sibling interface, which
 *    wit-js-bindgen emits with an async dispatcher.
 */

import {
  makeHostJsImports,
  type MakeHostJsImportsOptions,
} from './host-js.js'
import type {
  WasmosHostHttpRequest,
  WasmosHostHttpResponse,
} from './http-types.js'

/**
 * Options for `enableHttpForJspi`. Shape mirrors
 * `HttpNodeHandlerOptions` / `HttpBrowserFetchWorkerOptions` so
 * callers can swap between transports with minimal diff.
 */
export interface HttpJspiOptions {
  /**
   * Fetch implementation to use. Defaults to `globalThis.fetch`.
   * Test suites can inject a mock here; production callers should
   * leave it alone.
   */
  readonly fetch?: typeof fetch
  /**
   * Additional per-request URL/scheme guard. Return `null` to allow
   * the request; return a string reason to reject it as
   * `error-category::invalid-argument`. Called synchronously before
   * `fetch()`.
   *
   * Not enforced by default — the primitive layer per ADR-0004 stays
   * policy-free; capability logic lives in wasm. This escape hatch is
   * for embedders that want a JS-side allowlist as defense in depth.
   */
  readonly rejectRequest?: (req: WasmosHostHttpRequest) => string | null
  /**
   * Accepted for API symmetry with the SAB transports; has no effect
   * here. JSPI has no shared buffer to size — response body memory is
   * bounded only by the runtime's own limits.
   *
   * Callers that want a hard response-size cap should wrap `fetch`
   * themselves and throw once `arrayBuffer()` grows past the ceiling.
   */
  readonly bufferBytes?: number
}

/**
 * Build the async `fetch` impl that plugs into a JSPI-driven
 * `wasmos:host/http` import. Exported so callers who want to wire the
 * function into their own imports bundle (bypassing
 * `enableHttpForJspi`'s bundle assembly) can do so.
 *
 * The returned function is an ordinary async function. Callers wrap
 * it in `new WebAssembly.Suspending(...)` before feeding it into the
 * imports bag wit-js-bindgen's `instantiate()` consumes; V8 then
 * suspends the wasm stack on each call and resumes when the Promise
 * settles. Nothing JSPI-specific happens on this side.
 */
export function makeJspiHttpFetch(
  options: HttpJspiOptions = {},
): (req: WasmosHostHttpRequest) => Promise<WasmosHostHttpResponse> {
  const doFetch =
    options.fetch ??
    (globalThis as unknown as { fetch?: typeof fetch }).fetch
  if (typeof doFetch !== 'function') {
    throw new Error(
      'wasmos:host/http: makeJspiHttpFetch needs a fetch() impl. ' +
        'Modern browsers, Node 18+, workerd, Deno, and Bun all ship one on globalThis; ' +
        'pass options.fetch to inject a mock.',
    )
  }
  const reject = options.rejectRequest

  return async (req) => {
    if (reject) {
      const why = reject(req)
      if (why !== null && why !== undefined) {
        throw new Error(`wasmos:host/http: invalid-argument: ${why}`)
      }
    }

    // Build a Headers object from the WIT `list<tuple<string, list<u8>>>`.
    // Decode value bytes as UTF-8 for the Headers API (which is stringy);
    // callers wanting raw binary headers today are stuck with the
    // stringly-typed contract — matches the SAB transports.
    const headers = new Headers()
    for (const [name, value] of req.headers) {
      try {
        headers.append(name, new TextDecoder().decode(value))
      } catch (e) {
        throw new Error(
          `wasmos:host/http: invalid-argument: header ${JSON.stringify(name)} rejected: ${errText(e)}`,
        )
      }
    }

    const controller = new AbortController()
    let timeoutHandle: ReturnType<typeof setTimeout> | undefined
    if (req.timeoutNs > 0n) {
      const ms = Number((req.timeoutNs + 999_999n) / 1_000_000n)
      timeoutHandle = setTimeout(
        () => controller.abort(new TimeoutSentinel()),
        ms,
      )
    }

    let res: Response
    try {
      // GET/HEAD forbid a body per the Fetch spec — skip attaching
      // one so we get a clear "invalid-argument" rather than a
      // hostile "Failed to construct 'Request'".
      const methodUpper = req.method.toUpperCase()
      const hasBody =
        req.body.length > 0 && methodUpper !== 'GET' && methodUpper !== 'HEAD'
      res = await doFetch(req.url, {
        method: req.method,
        headers,
        // Uint8Array is a valid BodyInit in every browser/Node/workerd
        // fetch, but the DOM lib types don't include it in the union —
        // cast rather than convert to Blob so we don't mint a spurious
        // `content-type: application/octet-stream`.
        body: hasBody ? (req.body as unknown as BodyInit) : undefined,
        signal: controller.signal,
      })
    } catch (e) {
      if (isTimeoutAbort(e)) {
        const ms = Number((req.timeoutNs + 999_999n) / 1_000_000n)
        throw new Error(
          `wasmos:host/http: request timed out after ${ms}ms (url=${req.url})`,
        )
      }
      if (isInvalidUrlOrArg(e)) {
        throw new Error(
          `wasmos:host/http: invalid-argument: ${errText(e)}`,
        )
      }
      throw new Error(`wasmos:host/http: network error: ${errText(e)}`)
    } finally {
      if (timeoutHandle !== undefined) clearTimeout(timeoutHandle)
    }

    // Collect the response synchronously into buffered bodies (WIT
    // uses `list<u8>` for now — streaming is deferred, same as the
    // SAB transports).
    let bodyBuf: ArrayBuffer
    try {
      bodyBuf = await res.arrayBuffer()
    } catch (e) {
      throw new Error(
        `wasmos:host/http: network error reading body: ${errText(e)}`,
      )
    }

    const respHeaders: [string, Uint8Array][] = []
    res.headers.forEach((value, name) => {
      respHeaders.push([name, new TextEncoder().encode(value)])
    })

    return {
      status: res.status,
      headers: respHeaders,
      body: new Uint8Array(bodyBuf),
    }
  }
}

/**
 * Return a full `makeHostJsImports`-shaped bundle configured for the
 * JSPI transport. Drop-in replacement for `makeHostJsImports()` when
 * the composed component is being driven by wit-js-bindgen consumer
 * bindings and the caller supplies a `WebAssembly.Suspending`-wrapped
 * scheduler (see README §"JSPI" for the wrapping pattern).
 *
 * The returned bundle's `wasmos:host/http.fetch` is an async function
 * the caller wraps in `new WebAssembly.Suspending(...)` before
 * plugging it into the imports bag. The `_httpFetchImpl` slot the SAB
 * transports use is intentionally bypassed — the Suspending wrapper
 * doesn't route through that indirection.
 *
 * Bundle keys use the jco-legacy unversioned convention
 * (`wasmos:host/http`); wit-js-bindgen expects the *versioned*
 * (`wasmos:host/http@0.1.0`) form — rename at the seam. The
 * integration test in `test/http-jspi-integration.test.ts` shows the
 * one-line bridge.
 *
 * Callers who want the bundle without a pre-configured impl (e.g. to
 * inject one via `setHttpFetchImpl`-like machinery elsewhere) can
 * call `makeHostJsImports({ jspi: true })` directly for the bare
 * default (wraps `globalThis.fetch`).
 */
export function enableHttpForJspi(
  options: HttpJspiOptions = {},
): Record<string, Record<string, unknown>> {
  const impl = makeJspiHttpFetch(options)
  const bundleOptions: MakeHostJsImportsOptions = { jspi: impl }
  return makeHostJsImports(bundleOptions)
}

/**
 * Sentinel abort reason so we can distinguish caller-supplied aborts
 * (which we don't have today, but might in the future) from timeouts
 * we ourselves triggered.
 */
class TimeoutSentinel extends Error {
  constructor() {
    super('wasmos:host/http: internal timeout sentinel')
    this.name = 'TimeoutSentinel'
  }
}

function isTimeoutAbort(e: unknown): boolean {
  if (e instanceof TimeoutSentinel) return true
  if (typeof e === 'object' && e !== null) {
    const cause = (e as { cause?: unknown }).cause
    if (cause instanceof TimeoutSentinel) return true
    const name = (e as { name?: unknown }).name
    if (name === 'AbortError' || name === 'TimeoutError') return true
  }
  return false
}

/**
 * Very lightweight URL-validity classifier. Node's undici throws a
 * TypeError with "Failed to parse URL" (or similar) for bogus URLs;
 * browsers throw "Failed to construct 'URL'" / "Invalid URL"; treat
 * those as invalid-argument rather than network. Matches the SAB
 * transports.
 */
function isInvalidUrlOrArg(e: unknown): boolean {
  if (e instanceof TypeError) {
    const msg = (e.message ?? '').toLowerCase()
    if (
      msg.includes('url') ||
      msg.includes('parse') ||
      msg.includes('invalid')
    ) {
      return true
    }
  }
  return false
}

function errText(e: unknown): string {
  if (e instanceof Error) return e.message
  return String(e)
}
