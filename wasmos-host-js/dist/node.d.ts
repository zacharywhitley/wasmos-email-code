import { Worker } from 'node:worker_threads';
import { W as WasmosHostHttpRequest } from './host-js-DX4rSbo7.js';
export { a as WasmosHostHttpResponse, m as makeContinuityKvImports } from './host-js-DX4rSbo7.js';
import { W as WebsocketCtor } from './websocket-protocol-BHmCup1h.js';
export { a as WS_CTRL_ERR_CODE, b as WS_CTRL_ERR_MSG_LEN, c as WS_CTRL_RESERVED_A, d as WS_CTRL_RESERVED_B, e as WS_CTRL_RESERVED_C, f as WS_CTRL_RES_1, g as WS_CTRL_RES_2, h as WS_CTRL_SIGNAL, i as WS_CTRL_SLOTS, j as WS_DATA_OFFSET, k as WS_DEFAULT_BUFFER_BYTES, l as WS_ERR_CLOSED, m as WS_ERR_INVALID_ARG, n as WS_ERR_NETWORK, o as WS_ERR_OK, p as WS_ERR_OTHER, q as WS_ERR_TIMEOUT, r as WS_ERR_TOO_LARGE, s as WS_ERR_UNSUPPORTED, t as WS_FRAME_BINARY, u as WS_FRAME_TEXT, v as WS_MIN_BUFFER_BYTES, w as WS_SIGNAL_PENDING, x as WS_SIGNAL_READY, y as WebsocketInstance, z as WsCloseRequestMessage, A as WsConnectionCls, B as WsConnectionInstance, C as WsFrame, D as WsOpenRequestMessage, E as WsRecvRequestMessage, F as WsRequestMessage, G as WsSendRequestMessage, H as decodeOpenResponse, I as decodeRecvResponse, J as decodeVoidResponse, K as encodeOpenSuccess, L as encodeRecvSuccess, M as encodeVoidSuccess, N as isWsRequestMessage, O as writeWsErrorInto } from './websocket-protocol-BHmCup1h.js';
export { C as CTRL_BODY_LEN, a as CTRL_ERR_CODE, b as CTRL_ERR_MSG_LEN, c as CTRL_HEADERS_LEN, d as CTRL_NUM_HEADERS, e as CTRL_RESERVED, f as CTRL_SIGNAL, g as CTRL_SLOTS, h as CTRL_STATUS, D as DATA_OFFSET, i as DEFAULT_BUFFER_BYTES, E as ERR_INVALID_ARG, j as ERR_NETWORK, k as ERR_OK, l as ERR_OTHER, m as ERR_TIMEOUT, n as ERR_TOO_LARGE, o as ERR_UNSUPPORTED, H as HttpFetchRequestMessage, M as MIN_BUFFER_BYTES, S as SIGNAL_PENDING, p as SIGNAL_READY, q as decodeResponse, r as encodeResponseSuccess, s as isHttpFetchRequestMessage, w as writeErrorInto } from './http-protocol-A-YwFB0m.js';
import { K as KvProtocol, W as WorkloadId, G as Generation, F as FenceGuard, S as SubstrateProtocol, C as ContinuityKvProtocol } from './continuity-protocol-Bp5l414y.js';
export { a as CapabilityRequirement, b as CompatibilityRequirement, c as ComponentDigest, d as ComponentIdentity, e as ContinuityEnvelope, f as ContinuityError, g as ContinuityEvent, h as ContinuityKvCommitted, i as ContinuityKvDeleteArgs, j as ContinuityKvError, k as ContinuityKvGetArgs, l as ContinuityKvOp, m as ContinuityKvOpKind, n as ContinuityKvOpOutcome, p as ContinuityKvPutArgs, q as ContinuityKvRejected, r as ContinuityKvResult, s as ContinuityKvUnitResult, t as ContinuityResult, D as DestinationAcceptedEvent, u as DestinationActivatedEvent, v as Disposition, E as EffectReconciledEvent, w as EffectState, x as EffectStatus, y as EnvelopeBody, z as FenceError, A as FenceState, B as FreezeRequestedEvent, H as GenerationRegressionInfo, I as HandoffInitiatedEvent, J as Integrity, L as KvCommittedOutcome, M as KvError, O as KvOpOutcome, P as KvRejectedOutcome, Q as KvResult, R as KvSnapshotJournalOutcome, T as KvSnapshotPayload, U as KvUnitResult, V as LogicalEncoding, X as LogicalState, Y as MigrationRejectedEvent, Z as ProfileVersion, _ as ReconciliationOutcome, $ as ReplayPolicy, a0 as ResourceReboundEvent, a1 as ResourceState, a2 as SafePointReachedEvent, a3 as SnapshotGeneratedEvent, a4 as SourceFencedEvent, a6 as UnsupportedVersionInfo, aa as makeKvImports, ab as makeSubstrateImports } from './continuity-protocol-Bp5l414y.js';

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

/**
 * Node worker-threads transport for `wasmos:host/websocket`.
 *
 * Sibling to `http-node.ts`. Implements the SAB proxy pattern
 * described in `websocket-protocol.ts` on Node: the wasm side runs
 * in a `worker_threads.Worker` (thread A); the parent process
 * (thread B) owns the real `WebSocket` instance and shuttles frames
 * back to A via one SAB per wasm-side call.
 *
 * ## Contract
 *
 * Two setup calls, one on each thread:
 *
 *   // Parent (main thread), once per worker:
 *   import { runWebsocketNodeMainHandler } from '@tegmentum/wasmos-host-js/node'
 *   const worker = new Worker(scriptPath)
 *   const stop = runWebsocketNodeMainHandler(worker)
 *
 *   // Wasm worker, before instantiating the composed component:
 *   import { enableWebsocketForNodeWorker } from '@tegmentum/wasmos-host-js/node'
 *   enableWebsocketForNodeWorker()
 *   const imports = { ...makeHostJsImports(), ... }
 *
 * The client-side connection class exposed to jco is `WsConnection`
 * (see `host-js.ts`). Its static `open` performs a synchronous
 * open handshake by allocating a SAB, posting an `open` envelope to
 * the parent, and `Atomics.wait`-ing for the parent's reply carrying
 * the assigned connection id. Subsequent `send` / `recv` / `close`
 * calls on the returned instance use the same SAB pattern keyed by
 * that connection id.
 *
 * ## The bidirectional-buffer challenge
 *
 * `WebSocket` is push-driven on the network side but the wasm side
 * pulls one frame at a time via `recv`. The parent maintains a
 * per-connection frame queue and a per-connection pending-recv slot:
 *   - On 'message' from the WebSocket: if a recv SAB is waiting,
 *     satisfy it directly; otherwise enqueue the frame.
 *   - On the next `recv` envelope: if the queue is non-empty, dequeue
 *     and satisfy; otherwise register the SAB as the pending recv.
 *   - On 'close' / 'error': satisfy any pending recv with the
 *     terminal error, drain future recvs from a cached error state.
 *
 * Because the wasm worker is single-threaded and its per-op
 * `Atomics.wait` is blocking, there's at most one pending recv per
 * connection at any given time.
 *
 * ## Not covered (yet)
 *
 *  - Streaming frames. WIT `frame` is a whole text/binary payload
 *    today; matches ADR-0007 §Consequences ("frame-buffered MVP").
 *  - Server-side (accepting upgrades). This client-only capability
 *    matches the ADR.
 *  - Cloudflare Workers. No SharedArrayBuffer and no nested workers;
 *    stays on the JSPI transport (see `./jspi`).
 */

interface WebsocketNodeClientOptions {
    /**
     * SAB size in bytes. Each wasm-side call allocates one. Default
     * 4 MiB — matches the HTTP transport. Recv frames larger than this
     * trip WS_ERR_TOO_LARGE.
     */
    readonly bufferBytes?: number;
    /**
     * Extra millis added to the caller's timeout when computing the
     * SAB `Atomics.wait` deadline. Guards against a hung parent.
     * Default 5000. Applied to open (bounded by handshake budget); for
     * send / recv / close there's no caller-supplied timeout in the
     * v1 WIT, so we wait forever (Infinity) with the intent that a
     * misbehaving parent throws the whole worker away.
     */
    readonly waitSlackMs?: number;
    /**
     * Open-handshake budget in millis. WebSocket has no
     * caller-supplied timeout in the Layer-1 WIT (open blocks); this
     * knob caps how long `Atomics.wait` will block for the assign-id
     * reply so a broken parent doesn't strand the worker forever.
     * Default 30_000. Set to Infinity to disable.
     */
    readonly openTimeoutMs?: number;
}
/**
 * Enable synchronous `wasmos:host/websocket` on this Node worker.
 * Replaces the built-in "unsupported" stub Connection class with one
 * that speaks the SAB protocol to the parent. Idempotent — a second
 * call rebuilds the class with the new options and rewires it.
 */
declare function enableWebsocketForNodeWorker(options?: WebsocketNodeClientOptions): void;
interface WebsocketNodeHandlerOptions {
    /**
     * WebSocket constructor. Defaults to `globalThis.WebSocket` — Node
     * 22+ ships one on globalThis (undici-backed). Tests inject the
     * `ws` package directly. Callers on older Node MUST pass a
     * constructor here (typically `import WebSocket from 'ws'`).
     */
    readonly WebSocket?: WebsocketCtor;
    /**
     * Additional per-open URL/scheme guard. Return `null` to allow;
     * return a string reason to reject as `error-category::invalid-argument`.
     * Same shape as HTTP's `rejectRequest`.
     */
    readonly rejectOpen?: (url: string) => string | null;
}
/**
 * Install a `'message'` listener on `worker` that services WebSocket
 * envelopes posted by the wasm side. Non-WebSocket messages are
 * ignored (so this can share the port with HTTP / test-orchestration
 * traffic). Returns an unsubscribe function that also closes any
 * connections still open at teardown time.
 */
declare function runWebsocketNodeMainHandler(worker: Worker, options?: WebsocketNodeHandlerOptions): () => void;

/**
 * Node-environment factory for the `wasmos:host/kv` binding.
 *
 * As with `kv-browser.ts`, the in-memory reference implementation
 * has no platform surface to reach for on any specific runtime, so
 * this module is a thin pass-through that exposes the shared
 * `KvProtocol` under a Node-labelled entrypoint. Kept separate from
 * the browser / jspi modules for file-layout parity with the http-*
 * / websocket-* families.
 *
 * ## When to reach for a Node-specific KV backend
 *
 * A durable-KV backend (RocksDB, LMDB) would slot in here as an
 * alternate factory. For the phase-4 handoff demo the in-memory
 * default suffices — snapshots move state across the boundary, no
 * persistent local store required.
 */

/**
 * Convenience one-shot: construct a fresh in-memory KV backend and
 * return both the `KvProtocol` handle and the import bundle. Mirrors
 * `makeInMemoryKvForBrowser` — different name so IDE completion
 * makes the intended platform obvious even though the body is
 * identical.
 */
declare function makeInMemoryKvForNode(): {
    readonly protocol: KvProtocol;
    readonly imports: Record<string, unknown>;
};

/**
 * Node-environment factory for the `wasmos:continuity/*` bindings.
 *
 * Body-identical to `continuity-browser.ts` — the in-memory
 * continuity implementation has no platform-specific surface to
 * reach for on either runtime, so this file is a thin factory
 * wrapping the runtime-agnostic classes for file-layout parity
 * with the http-* / websocket-* / kv-* families. Function names
 * carry the `-ForNode` suffix so IDE completion makes the intended
 * platform obvious even though the implementation is shared.
 */

/**
 * Convenience one-shot for Node hosts. Same body as the browser /
 * jspi variants; the platform-suffixed name keeps ambiguity out of
 * caller code.
 */
declare function makeContinuityBundleForNode(options: {
    readonly workloadId: WorkloadId;
    readonly generation: Generation;
    readonly kv: KvProtocol;
}): {
    readonly fence: FenceGuard;
    readonly substrate: SubstrateProtocol;
    readonly kvProtocol: ContinuityKvProtocol;
    readonly substrateImports: Record<string, unknown>;
    readonly kvImports: Record<string, unknown>;
};

export { ContinuityKvProtocol, FenceGuard, Generation, type HttpNodeClientOptions, type HttpNodeHandlerOptions, KvProtocol, SubstrateProtocol, WasmosHostHttpRequest, WebsocketCtor, type WebsocketNodeClientOptions, type WebsocketNodeHandlerOptions, WorkloadId, enableHttpForNodeWorker, enableWebsocketForNodeWorker, makeContinuityBundleForNode, makeInMemoryKvForNode, runHttpNodeMainHandler, runWebsocketNodeMainHandler };
