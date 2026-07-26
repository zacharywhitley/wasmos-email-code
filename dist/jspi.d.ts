import { W as WasmosHostHttpRequest, a as WasmosHostHttpResponse } from './http-types-B3ypCV_8.js';
import { C as WsFrame } from './websocket-protocol-BHmCup1h.js';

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

/**
 * Options for `enableHttpForJspi`. Shape mirrors
 * `HttpNodeHandlerOptions` / `HttpBrowserFetchWorkerOptions` so
 * callers can swap between transports with minimal diff.
 */
interface HttpJspiOptions {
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
     * policy-free; capability logic lives in wasm. This escape hatch is
     * for embedders that want a JS-side allowlist as defense in depth.
     */
    readonly rejectRequest?: (req: WasmosHostHttpRequest) => string | null;
    /**
     * Accepted for API symmetry with the SAB transports; has no effect
     * here. JSPI has no shared buffer to size — response body memory is
     * bounded only by the runtime's own limits.
     *
     * Callers that want a hard response-size cap should wrap `fetch`
     * themselves and throw once `arrayBuffer()` grows past the ceiling.
     */
    readonly bufferBytes?: number;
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
declare function makeJspiHttpFetch(options?: HttpJspiOptions): (req: WasmosHostHttpRequest) => Promise<WasmosHostHttpResponse>;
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
declare function enableHttpForJspi(options?: HttpJspiOptions): Record<string, Record<string, unknown>>;

/**
 * JSPI (JavaScript Promise Integration) transport for
 * `wasmos:host/websocket`.
 *
 * Sibling to the SAB transports (`websocket-node.ts`,
 * `websocket-browser.ts`) and to `http-jspi.ts`. Where SAB spans two
 * threads plus a shared buffer to bridge sync-wasm → async-WebSocket,
 * JSPI does it on a single thread by letting the wasm call itself
 * suspend on an async JS return. The bindings the wasm side is
 * instantiated through come from our own
 * [wit-js-bindgen](https://github.com/tegmentum/wit-js-bindgen)
 * (NOT jco), and per its design the JSPI scheduler is caller-supplied
 * — this module exposes the ordinary async functions the caller wraps
 * in `new WebAssembly.Suspending(...)` before plugging into the
 * imports bag.
 *
 * ## Subtlety: bidirectional streams under Suspending
 *
 * HTTP fetch is one-shot: request → Suspending → await → response.
 * WebSocket is long-lived and bidirectional; the `recv` call blocks
 * indefinitely waiting for the peer's next frame. Under Suspending
 * that translates to a Promise that stays unresolved for potentially
 * seconds or hours. That works fine — the wasm stack stays suspended
 * on the JS heap until the Promise settles — but callers need to be
 * aware that:
 *
 *   1. **Every `recv` call parks a wasm stack.** In workerd each
 *      parked stack costs a fixed amount of CPU-time metering
 *      accounting; long-lived idle websockets are cheaper on
 *      hibernation-aware transports than pure JSPI.
 *   2. **No cancellation channel exists.** Wasm can't cancel a
 *      pending `recv` — it can only call `close` (which the peer will
 *      eventually observe, but might not before another frame lands).
 *      Callers wanting cancellation must layer a select/race in wasm
 *      themselves (a spec `wasi:io/poll`-shaped pattern) or reach for
 *      the streaming variant slated for v2.
 *   3. **Suspending is not re-entrant on the same wasm stack.** A
 *      guest whose `recv` handler synchronously calls back into wasm
 *      that itself calls a Suspending import will fail — V8's JSPI
 *      spec forbids nesting. The Layer-2 impl in adapter-wasm-cm
 *      keeps `recv` at the leaf of the call graph, so this is a
 *      constraint on future refactors rather than a bug today.
 *
 * ## Contract
 *
 * Same shape as http-jspi's `enableHttpForJspi` /
 * `makeJspiHttpFetch`: `enableWebsocketForJspi(opts)` returns a
 * `makeHostJsImports`-shaped bundle whose `wasmos:host/websocket`
 * entry holds an async-shaped Connection resource; the individual
 * `makeJspiWebsocketOpen/Send/Recv/Close` helpers return bare async
 * functions callers can `Suspending`-wrap directly.
 */

/**
 * Options for `enableWebsocketForJspi`. Shape mirrors
 * `WebsocketNodeHandlerOptions` / `WebsocketBrowserWorkerOptions`
 * so callers can swap between transports with minimal diff.
 */
interface WebsocketJspiOptions {
    /**
     * WebSocket constructor. Defaults to `globalThis.WebSocket` —
     * workerd, browsers, Node 22+, Deno, Bun all ship one. Tests inject
     * a mock. Older Node MUST pass a constructor here (typically
     * `import WebSocket from 'ws'`).
     */
    readonly WebSocket?: WebsocketCtor;
    /**
     * Additional per-open URL/scheme guard. Return `null` to allow;
     * return a string reason to reject as
     * `error-category::invalid-argument`.
     */
    readonly rejectOpen?: (url: string) => string | null;
    /**
     * Accepted for API symmetry with the SAB transports; has no effect
     * here. JSPI has no shared buffer to size.
     */
    readonly bufferBytes?: number;
}
/**
 * Local duck-typed WebSocket ctor / instance types. The
 * websocket-protocol.ts variants live there because both SAB
 * transports need them, but this module is JSPI-only and lives on
 * runtimes that ship the DOM WebSocket globally — re-declaring the
 * shape here avoids a runtime import of the protocol module (which
 * only exists for the SAB path).
 */
interface WebsocketCtor {
    new (url: string, protocols?: string | readonly string[]): WebsocketInstance;
}
interface WebsocketInstance {
    binaryType: string;
    readyState: number;
    send(data: string | Uint8Array | ArrayBuffer): void;
    close(code?: number, reason?: string): void;
    addEventListener(type: 'open' | 'message' | 'close' | 'error', listener: (ev: unknown) => void): void;
    removeEventListener(type: 'open' | 'message' | 'close' | 'error', listener: (ev: unknown) => void): void;
}
interface JspiConnection {
    send(frame: WsFrame): Promise<void>;
    recv(): Promise<WsFrame>;
    close(code?: number, reason?: string): Promise<void>;
}
/**
 * Build an async `open` that returns a JspiConnection. Exported so
 * callers who want to plug the pieces into their own imports bundle
 * (bypassing `enableWebsocketForJspi`) can do so.
 *
 * The returned function is an ordinary async function. Callers wrap
 * it in `new WebAssembly.Suspending(...)` before feeding it into the
 * imports bag wit-js-bindgen's `instantiate()` consumes; V8 then
 * suspends the wasm stack on each call and resumes when the Promise
 * settles.
 */
declare function makeJspiWebsocketOpen(options?: WebsocketJspiOptions): (url: string, subprotocols?: readonly string[], headers?: ReadonlyArray<readonly [string, Uint8Array]>) => Promise<JspiConnection>;
/**
 * Return a full `makeHostJsImports`-shaped bundle configured for the
 * JSPI WebSocket transport. Drop-in replacement for
 * `enableHttpForJspi` when the composed component's WebSocket path is
 * being driven by wit-js-bindgen consumer bindings.
 *
 * The returned bundle's `wasmos:host/websocket.Connection.open` is
 * an async function the caller wraps in `new WebAssembly.Suspending`
 * before plugging into the imports bag. The `_websocketConnectionCls`
 * slot the SAB transports use is intentionally bypassed — Suspending
 * doesn't route through that indirection.
 *
 * Callers who want the bundle without a pre-configured impl (e.g. to
 * inject one via `setWebsocketConnectionCls`-like machinery elsewhere)
 * can call `makeHostJsImports({ jspiWebsocket: true })` directly for
 * the bare default (wraps `globalThis.WebSocket`).
 */
declare function enableWebsocketForJspi(options?: WebsocketJspiOptions): Record<string, Record<string, unknown>>;
/**
 * Convenience bare-function accessors — return async functions the
 * caller can Suspending-wrap directly, bypassing the JspiConnection
 * class wrap. Useful when the caller's wit-js-bindgen output expects
 * flat method imports rather than a resource-shaped one.
 *
 * `makeJspiWebsocketSend/Recv/Close` take a `JspiConnection` (as
 * returned by `makeJspiWebsocketOpen`) and hand back a bound async
 * method. Each is an ordinary async function; the caller Suspending-
 * wraps whichever ones the wit-js-bindgen shape requires.
 */
declare function makeJspiWebsocketSend(conn: JspiConnection): (frame: WsFrame) => Promise<void>;
declare function makeJspiWebsocketRecv(conn: JspiConnection): () => Promise<WsFrame>;
declare function makeJspiWebsocketClose(conn: JspiConnection): (code?: number, reason?: string) => Promise<void>;

export { type HttpJspiOptions, type JspiConnection, WasmosHostHttpRequest, WasmosHostHttpResponse, type WebsocketJspiOptions, WsFrame, enableHttpForJspi, enableWebsocketForJspi, makeJspiHttpFetch, makeJspiWebsocketClose, makeJspiWebsocketOpen, makeJspiWebsocketRecv, makeJspiWebsocketSend };
