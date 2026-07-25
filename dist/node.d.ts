import { Worker } from 'node:worker_threads';
import { W as WasmosHostHttpRequest, a as WasmosHostHttpResponse } from './http-types-B3ypCV_8.js';

/**
 * Wire format for the SharedArrayBuffer-based sync HTTP bridge.
 *
 * The wasm→JS boundary is synchronous (jco emits sync bindings), but
 * every real HTTP stack on JS is async. We bridge the two by running
 * wasm in a worker (thread A) and doing the async `fetch()` on a
 * separate thread (thread B — Node main, or a dedicated fetch worker
 * in browsers). Thread A serializes the request, hands it to B via
 * `postMessage`, then `Atomics.wait`s on a signal slot in a SAB. B
 * performs the fetch, writes the response into the SAB, and
 * `Atomics.notify`s A back to life.
 *
 * This module is the runtime-agnostic half — it defines the SAB
 * layout and the encode/decode routines. The Node-specific transport
 * (which thread is A / B, how to postMessage, how to detect worker
 * context) lives in `http-node.ts`. A future browser transport would
 * import the same encode/decode from here.
 *
 * ## SAB layout
 *
 * The control section is a fixed 8-slot Int32Array at the start:
 *
 *   slot 0: signal            — 0 = pending, 1 = ready. Atomics.wait target.
 *   slot 1: status            — HTTP status code (0..65535) on success.
 *   slot 2: error code        — 0 = ok, otherwise one of ERR_* (see below).
 *   slot 3: num headers       — number of response headers on success.
 *   slot 4: headers section   — bytes of the headers section on success.
 *   slot 5: body length       — bytes of the response body on success.
 *   slot 6: error msg length  — bytes of the UTF-8 error message on failure.
 *   slot 7: reserved          — for future growth.
 *
 * Data section starts at `DATA_OFFSET` (32 bytes = 8 × i32) and holds
 * either the headers-then-body payload (on success) or the UTF-8
 * error message (on failure).
 *
 * Header encoding — repeated `num-headers` times:
 *
 *   u32 LE name-len
 *   name-len bytes UTF-8 header name
 *   u32 LE value-len
 *   value-len bytes raw header value (WIT is `list<u8>`)
 *
 * Body: `body-length` raw bytes.
 *
 * ## Error codes
 *
 * The response-writer chooses a numeric category so the adapter
 * doesn't have to pattern-match the error message on the happy path.
 * Every category also produces a message with a matching sentinel
 * phrase so adapter-wasm-cm's Layer-2 error mapper (which classifies
 * by string) still lands on the right `error-category` variant.
 */

/** i32 offsets into the control section. */
declare const CTRL_SIGNAL = 0;
declare const CTRL_STATUS = 1;
declare const CTRL_ERR_CODE = 2;
declare const CTRL_NUM_HEADERS = 3;
declare const CTRL_HEADERS_LEN = 4;
declare const CTRL_BODY_LEN = 5;
declare const CTRL_ERR_MSG_LEN = 6;
declare const CTRL_RESERVED = 7;
/** Number of i32 slots in the control section. */
declare const CTRL_SLOTS = 8;
/** Byte offset where the data section starts. */
declare const DATA_OFFSET: number;
/** Signal values written to CTRL_SIGNAL. */
declare const SIGNAL_PENDING = 0;
declare const SIGNAL_READY = 1;
/**
 * Error codes written to CTRL_ERR_CODE. Numeric taxonomy mirrors the
 * WIT `error-category` variants in `wasmos:runtime/types`. Kept
 * inline here rather than pulled from a shared enum because this
 * module is intentionally standalone.
 */
declare const ERR_OK = 0;
declare const ERR_TIMEOUT = 1;
declare const ERR_NETWORK = 2;
declare const ERR_INVALID_ARG = 3;
declare const ERR_TOO_LARGE = 4;
declare const ERR_UNSUPPORTED = 5;
declare const ERR_OTHER = 99;
/** Default SAB size — 4 MiB. Enough for typical API responses; the
 *  writer signals `ERR_TOO_LARGE` if a response wouldn't fit. */
declare const DEFAULT_BUFFER_BYTES: number;
/** Minimum SAB size — control section + a token bit of data. */
declare const MIN_BUFFER_BYTES: number;
/**
 * The message envelope thread A sends to thread B. Structured-clone-
 * safe: primitives, arrays, Uint8Array, and SharedArrayBuffer all
 * round-trip cleanly across a MessagePort.
 *
 * The discriminator field is namespaced so the parent's shared
 * `'message'` handler can distinguish these from other traffic
 * (e.g. test-orchestration messages).
 */
interface HttpFetchRequestMessage {
    readonly __wasmosHttp: 'fetch';
    readonly sab: SharedArrayBuffer;
    readonly req: WasmosHostHttpRequest;
}
declare function isHttpFetchRequestMessage(msg: unknown): msg is HttpFetchRequestMessage;
/**
 * Encode a successful response into the SAB. Returns `true` if the
 * payload fits; `false` (with the SAB left in an ERR_TOO_LARGE state)
 * otherwise.
 *
 * Layout: control section is written first (status, err=0, header
 * count, section lengths), then the data section. The signal slot is
 * flipped by the caller AFTER this returns so a racing waiter never
 * sees a half-written buffer.
 */
declare function encodeResponseSuccess(sab: SharedArrayBuffer, status: number, headers: ReadonlyArray<readonly [string, Uint8Array]>, body: Uint8Array): boolean;
/** Write an error into the SAB. Does NOT flip the signal slot. */
declare function writeErrorInto(sab: SharedArrayBuffer, errCode: number, message: string): void;
/**
 * Decode whatever the SAB currently holds. On success returns the
 * response record; on error throws with a sentinel-carrying message
 * so adapter-wasm-cm's Layer-2 mapper classifies the throw correctly.
 *
 * The signal slot is NOT read here — the caller has already
 * observed it (via Atomics.wait) before calling.
 */
declare function decodeResponse(sab: SharedArrayBuffer): WasmosHostHttpResponse;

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

export { CTRL_BODY_LEN, CTRL_ERR_CODE, CTRL_ERR_MSG_LEN, CTRL_HEADERS_LEN, CTRL_NUM_HEADERS, CTRL_RESERVED, CTRL_SIGNAL, CTRL_SLOTS, CTRL_STATUS, DATA_OFFSET, DEFAULT_BUFFER_BYTES, ERR_INVALID_ARG, ERR_NETWORK, ERR_OK, ERR_OTHER, ERR_TIMEOUT, ERR_TOO_LARGE, ERR_UNSUPPORTED, type HttpFetchRequestMessage, type HttpNodeClientOptions, type HttpNodeHandlerOptions, MIN_BUFFER_BYTES, SIGNAL_PENDING, SIGNAL_READY, WasmosHostHttpRequest, WasmosHostHttpResponse, decodeResponse, enableHttpForNodeWorker, encodeResponseSuccess, isHttpFetchRequestMessage, runHttpNodeMainHandler, writeErrorInto };
