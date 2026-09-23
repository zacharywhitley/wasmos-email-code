import { W as WasmosHostHttpRequest } from './host-js-DX4rSbo7.js';
export { a as WasmosHostHttpResponse, m as makeContinuityKvImports } from './host-js-DX4rSbo7.js';
import { W as WebsocketCtor } from './websocket-protocol-BHmCup1h.js';
export { a as WS_CTRL_ERR_CODE, b as WS_CTRL_ERR_MSG_LEN, c as WS_CTRL_RESERVED_A, d as WS_CTRL_RESERVED_B, e as WS_CTRL_RESERVED_C, f as WS_CTRL_RES_1, g as WS_CTRL_RES_2, h as WS_CTRL_SIGNAL, i as WS_CTRL_SLOTS, j as WS_DATA_OFFSET, k as WS_DEFAULT_BUFFER_BYTES, l as WS_ERR_CLOSED, m as WS_ERR_INVALID_ARG, n as WS_ERR_NETWORK, o as WS_ERR_OK, p as WS_ERR_OTHER, q as WS_ERR_TIMEOUT, r as WS_ERR_TOO_LARGE, s as WS_ERR_UNSUPPORTED, t as WS_FRAME_BINARY, u as WS_FRAME_TEXT, v as WS_MIN_BUFFER_BYTES, w as WS_SIGNAL_PENDING, x as WS_SIGNAL_READY, y as WebsocketInstance, z as WsCloseRequestMessage, A as WsConnectionCls, B as WsConnectionInstance, C as WsFrame, D as WsOpenRequestMessage, E as WsRecvRequestMessage, F as WsRequestMessage, G as WsSendRequestMessage, H as decodeOpenResponse, I as decodeRecvResponse, J as decodeVoidResponse, K as encodeOpenSuccess, L as encodeRecvSuccess, M as encodeVoidSuccess, N as isWsRequestMessage, O as writeWsErrorInto } from './websocket-protocol-BHmCup1h.js';
export { C as CTRL_BODY_LEN, a as CTRL_ERR_CODE, b as CTRL_ERR_MSG_LEN, c as CTRL_HEADERS_LEN, d as CTRL_NUM_HEADERS, e as CTRL_RESERVED, f as CTRL_SIGNAL, g as CTRL_SLOTS, h as CTRL_STATUS, D as DATA_OFFSET, i as DEFAULT_BUFFER_BYTES, E as ERR_INVALID_ARG, j as ERR_NETWORK, k as ERR_OK, l as ERR_OTHER, m as ERR_TIMEOUT, n as ERR_TOO_LARGE, o as ERR_UNSUPPORTED, H as HttpFetchRequestMessage, M as MIN_BUFFER_BYTES, S as SIGNAL_PENDING, p as SIGNAL_READY, q as decodeResponse, r as encodeResponseSuccess, s as isHttpFetchRequestMessage, w as writeErrorInto } from './http-protocol-A-YwFB0m.js';
export { m as makeContinuityBundleForBrowser, a as makeInMemoryKvForBrowser } from './continuity-browser-D4qclsdv.js';
export { a as CapabilityRequirement, b as CompatibilityRequirement, c as ComponentDigest, d as ComponentIdentity, e as ContinuityEnvelope, f as ContinuityError, g as ContinuityEvent, h as ContinuityKvCommitted, i as ContinuityKvDeleteArgs, j as ContinuityKvError, k as ContinuityKvGetArgs, l as ContinuityKvOp, m as ContinuityKvOpKind, n as ContinuityKvOpOutcome, C as ContinuityKvProtocol, p as ContinuityKvPutArgs, q as ContinuityKvRejected, r as ContinuityKvResult, s as ContinuityKvUnitResult, t as ContinuityResult, D as DestinationAcceptedEvent, u as DestinationActivatedEvent, v as Disposition, E as EffectReconciledEvent, w as EffectState, x as EffectStatus, y as EnvelopeBody, z as FenceError, F as FenceGuard, A as FenceState, B as FreezeRequestedEvent, G as Generation, H as GenerationRegressionInfo, I as HandoffInitiatedEvent, J as Integrity, L as KvCommittedOutcome, M as KvError, O as KvOpOutcome, K as KvProtocol, P as KvRejectedOutcome, Q as KvResult, R as KvSnapshotJournalOutcome, T as KvSnapshotPayload, U as KvUnitResult, V as LogicalEncoding, X as LogicalState, Y as MigrationRejectedEvent, Z as ProfileVersion, _ as ReconciliationOutcome, $ as ReplayPolicy, a0 as ResourceReboundEvent, a1 as ResourceState, a2 as SafePointReachedEvent, a3 as SnapshotGeneratedEvent, a4 as SourceFencedEvent, S as SubstrateProtocol, a6 as UnsupportedVersionInfo, W as WorkloadId, aa as makeKvImports, ab as makeSubstrateImports } from './continuity-protocol-Bp5l414y.js';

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

interface HttpBrowserClientOptions {
    /**
     * Where to postMessage HTTP fetch requests. Typically a `MessagePort`
     * received from the main page (one half of a `MessageChannel` bound
     * to the fetch worker). A `Worker` handle also works — useful if
     * Worker A owns Worker B as a nested worker and wants to talk to
     * it directly rather than via a channel.
     */
    readonly port: MessagePort | Worker;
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
    readonly bufferBytes?: number;
    /**
     * Extra millis added to the caller's `timeout-ns` when computing
     * the SAB `Atomics.wait` deadline. Guards against a hung fetch
     * worker outliving the caller's declared HTTP budget. Default 5000.
     *
     * A `timeout-ns == 0` (caller wants no timeout) waits forever.
     */
    readonly waitSlackMs?: number;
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
declare function enableHttpForBrowserWorker(options: HttpBrowserClientOptions): void;
interface HttpBrowserFetchWorkerOptions {
    /**
     * Where to listen for fetch requests. Typically a `MessagePort`
     * received from the main page. When omitted, listens on
     * `globalThis` (the `DedicatedWorkerGlobalScope`) — useful when
     * Worker A owns Worker B as a nested worker and posts to it
     * directly via `worker.postMessage`.
     */
    readonly port?: MessagePort;
    /**
     * Fetch implementation to use. Defaults to `globalThis.fetch`.
     * Test suites can inject a mock here; production callers should
     * leave it alone.
     */
    readonly fetch?: typeof fetch;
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
    readonly rejectRequest?: (req: WasmosHostHttpRequest) => string | null;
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
declare function runHttpBrowserFetchWorker(options?: HttpBrowserFetchWorkerOptions): () => void;

/**
 * Browser Web-Worker transport for `wasmos:host/websocket`.
 *
 * Sibling to `http-browser.ts`. Implements the SAB proxy pattern
 * described in `websocket-protocol.ts` on browsers: the wasm side
 * runs in a dedicated Web Worker (Worker A); a second dedicated Web
 * Worker (Worker B) owns real `WebSocket` instances and shuttles
 * frames back to A via one SAB per wasm-side call.
 *
 * ## Hard prerequisite: cross-origin isolation
 *
 * SharedArrayBuffer is only constructable on pages served with
 * COOP: same-origin + COEP: require-corp. See the http-browser
 * module docs for the full failure-mode discussion; the WebSocket
 * transport shares the same prerequisites.
 *
 * ## Contract
 *
 * Three setup calls — one on the main page, one on each worker.
 * Structurally identical to the HTTP transport; only the discriminator
 * changes:
 *
 *   // Main page (cross-origin isolated), once:
 *   const wasm = new Worker('./wasm-worker.js',  { type: 'module' })
 *   const wsW  = new Worker('./ws-worker.js',    { type: 'module' })
 *   const chan = new MessageChannel()
 *   wasm.postMessage({ __wasmosWs: 'init', port: chan.port1 }, [chan.port1])
 *   wsW.postMessage( { __wasmosWs: 'init', port: chan.port2 }, [chan.port2])
 *
 *   // Worker A (wasm worker):
 *   import { enableWebsocketForBrowserWorker } from '@tegmentum/wasmos-host-js/browser'
 *   self.addEventListener('message', (ev) => {
 *     if (ev.data?.__wasmosWs === 'init') {
 *       enableWebsocketForBrowserWorker({ port: ev.data.port })
 *     }
 *   })
 *
 *   // Worker B (websocket worker):
 *   import { runWebsocketBrowserWorker } from '@tegmentum/wasmos-host-js/browser'
 *   self.addEventListener('message', (ev) => {
 *     if (ev.data?.__wasmosWs === 'init') {
 *       runWebsocketBrowserWorker({ port: ev.data.port })
 *     }
 *   })
 *
 * `runWebsocketBrowserWorker` also accepts no arguments; in that
 * shape it listens on `self` directly (useful when Worker A owns
 * Worker B as a nested worker).
 *
 * ## The bidirectional-buffer challenge
 *
 * Identical shape to the Node backend — see `websocket-node.ts` for
 * the full discussion. Per-connection frame queue + pending-recv
 * slot; wasm-side is single-threaded so at most one pending recv
 * per connection.
 *
 * ## Not covered
 *
 *  - Main-thread wasm. `Atomics.wait` is spec-forbidden on the
 *    browser main thread. Wasm MUST live in a Worker.
 *  - Streaming frames. WIT `frame` is a whole payload today
 *    (ADR-0007 §Consequences).
 *  - Cloudflare Workers. Use the JSPI transport (`./jspi`).
 */

interface WebsocketBrowserClientOptions {
    /** Where to postMessage WebSocket ops. See http-browser for shape. */
    readonly port: MessagePort | Worker;
    /** SAB size in bytes. Default 4 MiB. */
    readonly bufferBytes?: number;
    /** Open handshake wait cap in millis. Default 30_000. */
    readonly openTimeoutMs?: number;
}
declare function enableWebsocketForBrowserWorker(options: WebsocketBrowserClientOptions): void;
interface WebsocketBrowserWorkerOptions {
    readonly port?: MessagePort;
    /**
     * WebSocket constructor. Defaults to `globalThis.WebSocket` — in
     * browsers that's the DOM WebSocket. Tests inject an alternative.
     */
    readonly WebSocket?: WebsocketCtor;
    /** Same shape as the Node transport's rejectOpen. */
    readonly rejectOpen?: (url: string) => string | null;
}
declare function runWebsocketBrowserWorker(options?: WebsocketBrowserWorkerOptions): () => void;

export { type HttpBrowserClientOptions, type HttpBrowserFetchWorkerOptions, WasmosHostHttpRequest, type WebsocketBrowserClientOptions, type WebsocketBrowserWorkerOptions, WebsocketCtor, enableHttpForBrowserWorker, enableWebsocketForBrowserWorker, runHttpBrowserFetchWorker, runWebsocketBrowserWorker };
