/**
 * Node worker-threads transport for `wasmos:host/http`.
 *
 * Implements the SAB proxy pattern described in `http-protocol.ts` on
 * Node: the wasm side runs in a `worker_threads.Worker` (thread A);
 * the parent process (thread B) does the async `fetch()` and writes
 * the response back via a SharedArrayBuffer.
 *
 * ## Contract
 *
 * Two setup calls, one on each thread:
 *
 *   // Parent (main thread), once per worker:
 *   import { runHttpNodeMainHandler } from '@tegmentum/wasmos-host-js/node'
 *   const worker = new Worker(scriptPath)
 *   const stop = runHttpNodeMainHandler(worker)
 *
 *   // Wasm worker, before instantiating the composed component:
 *   import { enableHttpForNodeWorker } from '@tegmentum/wasmos-host-js/node'
 *   enableHttpForNodeWorker()
 *   const imports = { ...makeHostJsImports(), ... }
 *
 * If the parent never installs the handler, requests hang until the
 * per-request wait deadline elapses (which for a caller-supplied
 * `timeout-ns == 0` is forever). This is a caller bug — the wasm
 * side has no way to detect that the parent forgot to plumb.
 *
 * ## Timeouts
 *
 * The caller's `timeout-ns` is enforced end-to-end on the parent side
 * via an `AbortController` bound to `fetch()`. The wasm-side
 * `Atomics.wait` uses `timeout-ns + slack` (default 5s) as a
 * belt-and-suspenders bound so the guest doesn't stall on a
 * misbehaving parent past its declared budget.
 *
 * ## Not covered (yet)
 *
 *  - Streaming request or response bodies. WIT `request`/`response`
 *    are `list<u8>` today; a follow-up capability sibling would
 *    split them into resource-typed streams (see ADR-0003 §Streaming).
 *  - Browsers. The same protocol works with a dedicated fetch Worker
 *    on cross-origin-isolated pages, but that transport isn't in
 *    this file. See the note near `enableHttpForBrowser` (TODO).
 *  - Cloudflare Workers. No SharedArrayBuffer and no nested workers;
 *    stays on the "unsupported" stub. A future path could proxy the
 *    fetch through an outer request handler, but that's a distinct
 *    architecture.
 */

import { parentPort, isMainThread, type MessagePort, type Worker } from 'node:worker_threads'
import { setHttpFetchImpl, type WasmosHostHttpResponse } from './host-js.js'
import {
  CTRL_SIGNAL,
  CTRL_SLOTS,
  DATA_OFFSET,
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

// -----------------------------------------------------------------------------
// Client (wasm-worker side) — the sync fetch that swaps in for the stub.
// -----------------------------------------------------------------------------

export interface HttpNodeClientOptions {
  /**
   * SAB size in bytes. Each request allocates one. Default 4 MiB.
   * If a response payload wouldn't fit, the parent-side writer
   * signals `ERR_TOO_LARGE` and the throw carries `too large` in the
   * message (adapter-wasm-cm classifies it as `error-category::other`).
   *
   * Callers with very large responses can bump this — but keep in
   * mind: one SAB is allocated per request today, so a large default
   * increases memory pressure even for small responses.
   */
  readonly bufferBytes?: number
  /**
   * Extra millis added to the caller's `timeout-ns` when computing
   * the SAB `Atomics.wait` deadline. Guards against a hung parent
   * outliving the caller's declared HTTP budget. Default 5000.
   *
   * A `timeout-ns == 0` (caller wants no timeout) waits forever.
   */
  readonly waitSlackMs?: number
}

/**
 * Enable synchronous `wasmos:host/http` on this Node worker. Replaces
 * the built-in "unsupported" stub with a client that speaks the SAB
 * protocol to the parent. Idempotent — a second call rebuilds the
 * client with the new options and rewires the impl.
 *
 * Throws if invoked on the Node main thread (there's no parent port
 * to talk to). Callers on non-Node runtimes should not import this
 * module at all — see the `./node` package export.
 */
export function enableHttpForNodeWorker(options: HttpNodeClientOptions = {}): void {
  if (isMainThread || parentPort == null) {
    throw new Error(
      'wasmos:host/http: enableHttpForNodeWorker must be called from a Node worker thread; ' +
        'the main thread has no parentPort to proxy fetch through.',
    )
  }
  const port = parentPort
  const bufferBytes = Math.max(
    MIN_BUFFER_BYTES,
    options.bufferBytes ?? DEFAULT_BUFFER_BYTES,
  )
  const waitSlackMs = Math.max(0, options.waitSlackMs ?? 5000)

  const client = makeHttpNodeWorkerClient(port, bufferBytes, waitSlackMs)
  setHttpFetchImpl(client)
}

function makeHttpNodeWorkerClient(
  port: MessagePort,
  bufferBytes: number,
  waitSlackMs: number,
): (req: WasmosHostHttpRequest) => WasmosHostHttpResponse {
  return (req) => {
    // Fresh SAB per request. Allocating up-front lets us keep the
    // per-request state entirely on the stack — no shared mutable
    // buffers, so re-entrancy (which shouldn't happen given the sync
    // Atomics.wait, but defensively) is a non-issue.
    const sab = new SharedArrayBuffer(bufferBytes)
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
    // ctrl[CTRL_SIGNAL] is already 0 (SharedArrayBuffer is
    // zero-initialised) — no explicit store needed. Making it
    // explicit anyway costs nothing and reads more clearly.
    Atomics.store(ctrl, CTRL_SIGNAL, SIGNAL_PENDING)

    port.postMessage({
      __wasmosHttp: 'fetch',
      sab,
      req,
    })

    const waitMs = computeWaitMs(req.timeoutNs, waitSlackMs)
    // Atomics.wait blocks the whole worker thread. If ctrl[0] already
    // reads SIGNAL_READY (which can happen if the parent completed
    // between our postMessage and the wait call — legal fast-path),
    // wait returns 'not-equal' without blocking.
    const outcome =
      waitMs === Infinity
        ? Atomics.wait(ctrl, CTRL_SIGNAL, SIGNAL_PENDING)
        : Atomics.wait(ctrl, CTRL_SIGNAL, SIGNAL_PENDING, waitMs)

    if (outcome === 'timed-out') {
      // Parent didn't respond in time — treat as a client-side
      // timeout. The parent may still eventually write into this
      // SAB, but we're going to throw and drop the reference so
      // the write is a harmless no-op.
      throw new Error(
        `wasmos:host/http: timed out waiting ${waitMs}ms for parent-side fetch to respond ` +
          `(url=${req.url}). Confirm runHttpNodeMainHandler(worker) was installed on the parent.`,
      )
    }
    // 'ok' or 'not-equal' → the parent has flipped the signal.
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
// Handler (main-thread side) — services HTTP requests posted by the worker.
// -----------------------------------------------------------------------------

export interface HttpNodeHandlerOptions {
  /**
   * Fetch implementation to use. Defaults to `globalThis.fetch`
   * (undici-backed on Node 18+). Test suites can inject a mock here;
   * production callers should leave it alone.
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
}

/**
 * Install a `'message'` listener on `worker` that services HTTP
 * requests posted by the wasm side. Non-HTTP messages are ignored
 * (so this can share the port with test harness / control-plane
 * traffic). Returns an unsubscribe function.
 *
 * The listener is async — it invokes `fetch()` and awaits before
 * writing back. Multiple in-flight requests interleave freely: each
 * request has its own SAB, so per-request state is naturally isolated.
 * The wasm worker itself is single-threaded, so it can only have one
 * outstanding request at a time; concurrency across workers is where
 * interleaving matters.
 */
export function runHttpNodeMainHandler(
  worker: Worker,
  options: HttpNodeHandlerOptions = {},
): () => void {
  const doFetch = options.fetch ?? globalThis.fetch
  if (typeof doFetch !== 'function') {
    throw new Error(
      'wasmos:host/http: runHttpNodeMainHandler needs a fetch() impl. ' +
        'Node 18+ ships one on globalThis, or pass options.fetch explicitly.',
    )
  }
  const reject = options.rejectRequest

  const handler = (msg: unknown): void => {
    if (!isHttpFetchRequestMessage(msg)) return
    // Fire-and-forget the async work; we're returning to the event
    // loop, not blocking main. If it throws unexpectedly, the SAB
    // stays PENDING and the worker's wait-with-slack eventually
    // times out with a clear diagnostic.
    void serviceOneRequest(msg.sab, msg.req, doFetch, reject)
  }
  worker.on('message', handler)
  return (): void => {
    worker.off('message', handler)
  }
}

async function serviceOneRequest(
  sab: SharedArrayBuffer,
  req: WasmosHostHttpRequest,
  doFetch: typeof fetch,
  reject: HttpNodeHandlerOptions['rejectRequest'],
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
    // callers who want raw binary headers today are stuck with the
    // stringly-typed contract — a future ADR could add a binary-headers
    // sibling if needed.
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
        // Uint8Array is a valid BodyInit in Node's undici and every
        // browser, but the DOM lib types don't include it in the
        // union — cast rather than convert to Blob so we don't mint
        // a spurious `content-type: application/octet-stream`.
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
 * Very lightweight URL-validity classifier. Node's undici throws a
 * TypeError with "Failed to parse URL" (or similar) for bogus URLs;
 * treat those as invalid-argument rather than network. Everything
 * else stays network.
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
  // Suppress lint on unused constant DATA_OFFSET import — kept in
  // scope for future readers navigating the protocol layout.
  void DATA_OFFSET
}
