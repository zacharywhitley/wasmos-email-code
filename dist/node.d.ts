import { Worker } from 'node:worker_threads';
import { W as WasmosHostHttpRequest } from './http-types-B3ypCV_8.js';
export { a as WasmosHostHttpResponse } from './http-types-B3ypCV_8.js';
export { C as CTRL_BODY_LEN, a as CTRL_ERR_CODE, b as CTRL_ERR_MSG_LEN, c as CTRL_HEADERS_LEN, d as CTRL_NUM_HEADERS, e as CTRL_RESERVED, f as CTRL_SIGNAL, g as CTRL_SLOTS, h as CTRL_STATUS, D as DATA_OFFSET, i as DEFAULT_BUFFER_BYTES, E as ERR_INVALID_ARG, j as ERR_NETWORK, k as ERR_OK, l as ERR_OTHER, m as ERR_TIMEOUT, n as ERR_TOO_LARGE, o as ERR_UNSUPPORTED, H as HttpFetchRequestMessage, M as MIN_BUFFER_BYTES, S as SIGNAL_PENDING, p as SIGNAL_READY, q as decodeResponse, r as encodeResponseSuccess, s as isHttpFetchRequestMessage, w as writeErrorInto } from './http-protocol-ByuMRH1_.js';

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
 *  - Browsers. Covered by the sibling `http-browser.ts` (reached via
 *    the `@tegmentum/wasmos-host-js/browser` subpath) — same wire
 *    format, different postMessage topology.
 *  - Cloudflare Workers. No SharedArrayBuffer and no nested workers;
 *    stays on the "unsupported" stub. A future path could proxy the
 *    fetch through an outer request handler, but that's a distinct
 *    architecture.
 */

interface HttpNodeClientOptions {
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
    readonly bufferBytes?: number;
    /**
     * Extra millis added to the caller's `timeout-ns` when computing
     * the SAB `Atomics.wait` deadline. Guards against a hung parent
     * outliving the caller's declared HTTP budget. Default 5000.
     *
     * A `timeout-ns == 0` (caller wants no timeout) waits forever.
     */
    readonly waitSlackMs?: number;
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
declare function enableHttpForNodeWorker(options?: HttpNodeClientOptions): void;
interface HttpNodeHandlerOptions {
    /**
     * Fetch implementation to use. Defaults to `globalThis.fetch`
     * (undici-backed on Node 18+). Test suites can inject a mock here;
     * production callers should leave it alone.
     */
    readonly fetch?: typeof fetch;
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
    readonly rejectRequest?: (req: WasmosHostHttpRequest) => string | null;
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
declare function runHttpNodeMainHandler(worker: Worker, options?: HttpNodeHandlerOptions): () => void;

export { type HttpNodeClientOptions, type HttpNodeHandlerOptions, WasmosHostHttpRequest, enableHttpForNodeWorker, runHttpNodeMainHandler };
