/**
 * Browser Web-Worker transport for `wasmos:host/http`.
 *
 * Implements the SAB proxy pattern described in `http-protocol.ts` on
 * browsers: the wasm side runs in a dedicated Web Worker (Worker A);
 * a second dedicated Web Worker (Worker B) does the async `fetch()`
 * and writes the response back via a SharedArrayBuffer. The two
 * workers exchange requests over a MessagePort pair (typically the
 * two ends of a `MessageChannel` handed out by the main page), so
 * per-request traffic never touches the main thread.
 *
 * ## Hard prerequisite: cross-origin isolation
 *
 * SharedArrayBuffer is only constructable on pages served with:
 *
 *   Cross-Origin-Opener-Policy:   same-origin
 *   Cross-Origin-Embedder-Policy: require-corp
 *
 * Without these headers, `new SharedArrayBuffer(...)` throws with a
 * message like "SharedArrayBuffer is not defined". This module's
 * `enableHttpForBrowserWorker` fails fast with a diagnostic that
 * points at the required headers so callers don't have to decode a
 * naked ReferenceError.
 *
 * ## Contract
 *
 * Three setup calls — one on the main page, one on each worker:
 *
 *   // Main page (cross-origin isolated), once:
 *   const wasm    = new Worker('./wasm-worker.js',  { type: 'module' })
 *   const fetcher = new Worker('./fetch-worker.js', { type: 'module' })
 *   const chan = new MessageChannel()
 *   wasm.postMessage(   { __wasmosHttp: 'init', port: chan.port1 }, [chan.port1])
 *   fetcher.postMessage({ __wasmosHttp: 'init', port: chan.port2 }, [chan.port2])
 *
 *   // Worker A (wasm worker):
 *   import { enableHttpForBrowserWorker } from '@tegmentum/wasmos-host-js/browser'
 *   self.addEventListener('message', (ev) => {
 *     if (ev.data?.__wasmosHttp === 'init') {
 *       enableHttpForBrowserWorker({ port: ev.data.port })
 *     }
 *   })
 *
 *   // Worker B (fetch worker) — can be the entire body of the script:
 *   import { runHttpBrowserFetchWorker } from '@tegmentum/wasmos-host-js/browser'
 *   self.addEventListener('message', (ev) => {
 *     if (ev.data?.__wasmosHttp === 'init') {
 *       runHttpBrowserFetchWorker({ port: ev.data.port })
 *     }
 *   })
 *
 * `runHttpBrowserFetchWorker` also accepts no arguments; in that
 * shape it listens on `self` directly (useful when Worker A owns
 * Worker B as a nested worker and posts to it via `worker.postMessage`).
 *
 * ## Timeouts
 *
 * Identical semantics to the Node transport: the caller's
 * `timeout-ns` is enforced end-to-end on the fetch worker via
 * `AbortController`, and the wasm-side `Atomics.wait` uses
 * `timeout-ns + slack` (default 5s) as a belt-and-suspenders bound
 * so the wasm worker doesn't stall on a misbehaving fetch worker.
 *
 * ## Not covered
 *
 *  - Main-thread wasm. `Atomics.wait` is spec-forbidden on the
 *    browser main thread. The wasm side MUST live in a Worker.
 *  - Streaming bodies. WIT `request`/`response` are `list<u8>` today;
 *    matches the Node transport.
 *  - Cloudflare Workers. No SharedArrayBuffer and no nested workers;
 *    stays on the "unsupported" stub in `host-js.ts`.
 */

import { setHttpFetchImpl, type WasmosHostHttpResponse } from './host-js.js'
import {
  CTRL_SIGNAL,
  CTRL_SLOTS,
  DEFAULT_BUFFER_BYTES,
  ERR_INVALID_ARG,
  ERR_NETWORK,
  ERR_OTHER,
  ERR_TIMEOUT,
  MIN_BUFFER_BYTES,
  SIGNAL_PENDING,
  SIGNAL_READY,
  decodeResponse,
  encodeResponseSuccess,
  isHttpFetchRequestMessage,
  writeErrorInto,
  type WasmosHostHttpRequest,
} from './http-protocol.js'

/**
 * Duck-typed EventTarget-with-postMessage. Matches DOM `MessagePort`,
 * `Worker`, `DedicatedWorkerGlobalScope`, and the Node `MessagePort`
 * shim (Node's global `MessageChannel`, since v15, exposes DOM-style
 * `addEventListener` — that's what the browser-transport tests use).
 */
interface HttpPostTarget {
  postMessage(message: unknown, transfer?: readonly Transferable[]): void
  addEventListener(
    type: 'message',
    listener: (ev: MessageEvent) => void,
    options?: boolean | AddEventListenerOptions,
  ): void
  removeEventListener(
    type: 'message',
    listener: (ev: MessageEvent) => void,
    options?: boolean | EventListenerOptions,
  ): void
  /** Present on MessagePort (spec requires calling before receiving). */
  start?(): void
}

// -----------------------------------------------------------------------------
// Client (Worker A / wasm worker) — the sync fetch that swaps in for the stub.
// -----------------------------------------------------------------------------

export interface HttpBrowserClientOptions {
  /**
   * Where to postMessage HTTP fetch requests. Typically a `MessagePort`
   * received from the main page (one half of a `MessageChannel` bound
   * to the fetch worker). A `Worker` handle also works — useful if
   * Worker A owns Worker B as a nested worker and wants to talk to
   * it directly rather than via a channel.
   */
  readonly port: MessagePort | Worker
  /**
   * SAB size in bytes. Each request allocates one. Default 4 MiB.
   * If a response payload wouldn't fit, the fetch worker signals
   * `ERR_TOO_LARGE` and the throw carries `too large` in the message
   * (adapter-wasm-cm classifies it as `error-category::other`).
   *
   * Callers with very large responses can bump this — but keep in
   * mind: one SAB is allocated per request today, so a large default
   * increases memory pressure even for small responses.
   */
  readonly bufferBytes?: number
  /**
   * Extra millis added to the caller's `timeout-ns` when computing
   * the SAB `Atomics.wait` deadline. Guards against a hung fetch
   * worker outliving the caller's declared HTTP budget. Default 5000.
   *
   * A `timeout-ns == 0` (caller wants no timeout) waits forever.
   */
  readonly waitSlackMs?: number
}

/**
 * Enable synchronous `wasmos:host/http` in a browser wasm Worker.
 * Replaces the built-in "unsupported" stub with a client that speaks
 * the SAB protocol to the fetch worker on the far side of `port`.
 * Idempotent — a second call rebuilds the client with the new options
 * and rewires the impl.
 *
 * Throws fast if SharedArrayBuffer or Atomics.wait is unavailable
 * (typically: the hosting page isn't cross-origin isolated). The
 * error message names the required COOP/COEP headers so the fix is
 * obvious.
 *
 * Should be called from a dedicated Worker — `Atomics.wait` is
 * spec-forbidden on the browser main thread. This module can't
 * detect "main thread" reliably across browsers, so the failure
 * surfaces at first-fetch as an Atomics.wait TypeError rather than
 * here at install time.
 */
export function enableHttpForBrowserWorker(options: HttpBrowserClientOptions): void {
  if (typeof SharedArrayBuffer !== 'function') {
    throw new Error(
      'wasmos:host/http: SharedArrayBuffer is unavailable — the hosting page must be ' +
        'cross-origin isolated (Cross-Origin-Opener-Policy: same-origin, ' +
        'Cross-Origin-Embedder-Policy: require-corp) for the SAB HTTP transport to work.',
    )
  }
  if (typeof Atomics === 'undefined' || typeof Atomics.wait !== 'function') {
    throw new Error(
      'wasmos:host/http: Atomics.wait is unavailable in this environment; ' +
        'the SAB HTTP transport cannot bridge sync wasm to async fetch here.',
    )
  }
  const target = options.port as HttpPostTarget | null | undefined
  if (target == null || typeof target.postMessage !== 'function') {
    throw new Error(
      'wasmos:host/http: enableHttpForBrowserWorker requires a MessagePort or Worker ' +
        `as \`port\` — got ${target === null ? 'null' : typeof target}.`,
    )
  }
  // MessagePorts need explicit start() unless the receiving side sets
  // .onmessage (which implicitly starts them). We only send from
  // this side, so calling start() is defensive and harmless if the
  // port is already started or is really a Worker (no start method).
  if (typeof target.start === 'function') {
    try {
      target.start()
    } catch {
      /* already started; fine */
    }
  }
  const bufferBytes = Math.max(
    MIN_BUFFER_BYTES,
    options.bufferBytes ?? DEFAULT_BUFFER_BYTES,
  )
  const waitSlackMs = Math.max(0, options.waitSlackMs ?? 5000)
  setHttpFetchImpl(makeHttpBrowserWorkerClient(target, bufferBytes, waitSlackMs))
}

function makeHttpBrowserWorkerClient(
  target: HttpPostTarget,
  bufferBytes: number,
  waitSlackMs: number,
): (req: WasmosHostHttpRequest) => WasmosHostHttpResponse {
  return (req) => {
    // Fresh SAB per request — same rationale as the Node transport
    // (per-request state on the stack, no cross-request sharing).
    const sab = new SharedArrayBuffer(bufferBytes)
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
    Atomics.store(ctrl, CTRL_SIGNAL, SIGNAL_PENDING)

    target.postMessage({
      __wasmosHttp: 'fetch',
      sab,
      req,
    })

    const waitMs = computeWaitMs(req.timeoutNs, waitSlackMs)
    // Atomics.wait blocks the whole worker. If the fetch worker
    // already flipped the signal between our postMessage and the
    // wait call (a legal fast-path), wait returns 'not-equal'
    // without blocking.
    const outcome =
      waitMs === Infinity
        ? Atomics.wait(ctrl, CTRL_SIGNAL, SIGNAL_PENDING)
        : Atomics.wait(ctrl, CTRL_SIGNAL, SIGNAL_PENDING, waitMs)

    if (outcome === 'timed-out') {
      // Fetch worker didn't respond in time — client-side timeout.
      // The fetch worker may still eventually write into this SAB,
      // but we're about to throw and drop the reference so the
      // write is a harmless no-op.
      throw new Error(
        `wasmos:host/http: timed out waiting ${waitMs}ms for fetch worker to respond ` +
          `(url=${req.url}). Confirm runHttpBrowserFetchWorker was installed on the other end of the port.`,
      )
    }
    // 'ok' or 'not-equal' → the fetch worker flipped the signal.
    return decodeResponse(sab)
  }
}

function computeWaitMs(timeoutNs: bigint, slackMs: number): number {
  if (timeoutNs <= 0n) return Infinity
  const ms = Number((timeoutNs + 999_999n) / 1_000_000n)
  // Cap defensively — Number.MAX_SAFE_INTEGER ms is ~285K years so
  // any realistic value fits, but a caller passing 2^63-1 nanos would
  // otherwise produce Infinity via the BigInt→Number step.
  return Math.min(ms + slackMs, Number.MAX_SAFE_INTEGER)
}

// -----------------------------------------------------------------------------
// Handler (Worker B / fetch worker) — services HTTP requests posted by Worker A.
// -----------------------------------------------------------------------------

export interface HttpBrowserFetchWorkerOptions {
  /**
   * Where to listen for fetch requests. Typically a `MessagePort`
   * received from the main page. When omitted, listens on
   * `globalThis` (the `DedicatedWorkerGlobalScope`) — useful when
   * Worker A owns Worker B as a nested worker and posts to it
   * directly via `worker.postMessage`.
   */
  readonly port?: MessagePort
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
   * policy-free; capability logic lives in wasm. This escape hatch
   * is for embedders that want a JS-side allowlist as defense in
   * depth.
   */
  readonly rejectRequest?: (req: WasmosHostHttpRequest) => string | null
}

/**
 * Bootstrap the fetch-worker side. Install this as (or from) the
 * body of a dedicated Web Worker script; it listens on `port` (or on
 * `self` if `port` is omitted) for `__wasmosHttp: 'fetch'` envelopes
 * posted by the wasm worker, performs the async `fetch()`, writes the
 * response into the caller-supplied SAB, and notifies the waiter.
 *
 * Non-HTTP messages are ignored so this can share the source with
 * other traffic (init handshakes, control-plane pings). Returns an
 * unsubscribe function.
 */
export function runHttpBrowserFetchWorker(
  options: HttpBrowserFetchWorkerOptions = {},
): () => void {
  const doFetch =
    options.fetch ?? (globalThis as unknown as { fetch?: typeof fetch }).fetch
  if (typeof doFetch !== 'function') {
    throw new Error(
      'wasmos:host/http: runHttpBrowserFetchWorker needs a fetch() impl. ' +
        'Browsers ship one on globalThis; pass options.fetch to inject a mock.',
    )
  }
  const source: HttpPostTarget =
    (options.port as HttpPostTarget | undefined) ??
    (globalThis as unknown as HttpPostTarget)
  if (typeof source.addEventListener !== 'function') {
    throw new Error(
      'wasmos:host/http: runHttpBrowserFetchWorker: source has no addEventListener — ' +
        'must run inside a Worker (so `self` is a DedicatedWorkerGlobalScope) or be ' +
        'given a MessagePort via options.port.',
    )
  }
  if (typeof source.start === 'function') {
    try {
      source.start()
    } catch {
      /* already started or not applicable */
    }
  }
  const reject = options.rejectRequest

  const handler = (ev: MessageEvent): void => {
    const msg = ev.data
    if (!isHttpFetchRequestMessage(msg)) return
    // Fire-and-forget the async work; the wasm worker's Atomics.wait
    // (with slack) eventually times out if something goes sideways
    // and we never wake it, so no request can strand forever.
    void serviceOneRequest(msg.sab, msg.req, doFetch, reject)
  }
  source.addEventListener('message', handler)
  return (): void => {
    source.removeEventListener('message', handler)
  }
}

async function serviceOneRequest(
  sab: SharedArrayBuffer,
  req: WasmosHostHttpRequest,
  doFetch: typeof fetch,
  reject: HttpBrowserFetchWorkerOptions['rejectRequest'],
): Promise<void> {
  try {
    if (reject) {
      const why = reject(req)
      if (why !== null && why !== undefined) {
        writeErrorInto(sab, ERR_INVALID_ARG, `wasmos:host/http: invalid-argument: ${why}`)
        wake(sab)
        return
      }
    }

    // Build a Headers object from the WIT `list<tuple<string, list<u8>>>`.
    // Decode value bytes as UTF-8 for the Headers API (which is stringy);
    // callers wanting raw binary headers today are stuck with the
    // stringly-typed contract — matches the Node transport.
    const headers = new Headers()
    for (const [name, value] of req.headers) {
      try {
        headers.append(name, new TextDecoder().decode(value))
      } catch (e) {
        writeErrorInto(
          sab,
          ERR_INVALID_ARG,
          `wasmos:host/http: invalid-argument: header ${JSON.stringify(name)} rejected: ${errText(e)}`,
        )
        wake(sab)
        return
      }
    }

    const controller = new AbortController()
    let timeoutHandle: ReturnType<typeof setTimeout> | undefined
    if (req.timeoutNs > 0n) {
      const ms = Number((req.timeoutNs + 999_999n) / 1_000_000n)
      timeoutHandle = setTimeout(() => controller.abort(new TimeoutSentinel()), ms)
    }

    let res: Response
    try {
      // GET/HEAD forbid a body per the Fetch spec — skip attaching
      // one so we get a clear "invalid-argument" rather than a
      // hostile "Failed to construct 'Request'".
      const methodUpper = req.method.toUpperCase()
      const hasBody = req.body.length > 0 && methodUpper !== 'GET' && methodUpper !== 'HEAD'
      res = await doFetch(req.url, {
        method: req.method,
        headers,
        // Uint8Array is a valid BodyInit in every browser fetch, but
        // the DOM lib types don't include it in the union — cast
        // rather than convert to Blob so we don't mint a spurious
        // `content-type: application/octet-stream`.
        body: hasBody ? (req.body as unknown as BodyInit) : undefined,
        signal: controller.signal,
      })
    } catch (e) {
      if (isTimeoutAbort(e)) {
        const ms = Number((req.timeoutNs + 999_999n) / 1_000_000n)
        writeErrorInto(
          sab,
          ERR_TIMEOUT,
          `wasmos:host/http: request timed out after ${ms}ms (url=${req.url})`,
        )
      } else if (isInvalidUrlOrArg(e)) {
        writeErrorInto(
          sab,
          ERR_INVALID_ARG,
          `wasmos:host/http: invalid-argument: ${errText(e)}`,
        )
      } else {
        writeErrorInto(
          sab,
          ERR_NETWORK,
          `wasmos:host/http: network error: ${errText(e)}`,
        )
      }
      wake(sab)
      return
    } finally {
      if (timeoutHandle !== undefined) clearTimeout(timeoutHandle)
    }

    // Collect the response synchronously into buffered bodies (WIT
    // uses `list<u8>` for now — streaming is deferred).
    let bodyBuf: ArrayBuffer
    try {
      bodyBuf = await res.arrayBuffer()
    } catch (e) {
      writeErrorInto(
        sab,
        ERR_NETWORK,
        `wasmos:host/http: network error reading body: ${errText(e)}`,
      )
      wake(sab)
      return
    }

    const respHeaders: [string, Uint8Array][] = []
    res.headers.forEach((value, name) => {
      respHeaders.push([name, new TextEncoder().encode(value)])
    })

    const ok = encodeResponseSuccess(sab, res.status, respHeaders, new Uint8Array(bodyBuf))
    // On overflow encodeResponseSuccess has already written ERR_TOO_LARGE.
    // Either way we wake the waiter.
    void ok
    wake(sab)
  } catch (e) {
    // Belt-and-suspenders — any uncaught path lands here so the
    // waiter doesn't stall forever.
    writeErrorInto(sab, ERR_OTHER, `wasmos:host/http: ${errText(e)}`)
    wake(sab)
  }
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
 * Very lightweight URL-validity classifier. Browser `fetch()` throws
 * a TypeError with "Failed to construct 'URL'" / "Invalid URL" for
 * bogus URLs; treat those as invalid-argument rather than network.
 * Everything else stays network.
 */
function isInvalidUrlOrArg(e: unknown): boolean {
  if (e instanceof TypeError) {
    const msg = (e.message ?? '').toLowerCase()
    if (msg.includes('url') || msg.includes('parse') || msg.includes('invalid')) return true
  }
  return false
}

function errText(e: unknown): string {
  if (e instanceof Error) return e.message
  return String(e)
}

function wake(sab: SharedArrayBuffer): void {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
  Atomics.store(ctrl, CTRL_SIGNAL, SIGNAL_READY)
  Atomics.notify(ctrl, CTRL_SIGNAL, 1)
}
