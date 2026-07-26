import { W as WasmosHostHttpRequest, a as WasmosHostHttpResponse } from './http-types-B3ypCV_8.js';
export { J as JspiConnection, W as WebsocketJspiOptions, e as enableWebsocketForJspi, m as makeJspiWebsocketClose, a as makeJspiWebsocketOpen, b as makeJspiWebsocketRecv, c as makeJspiWebsocketSend } from './websocket-jspi-BPrhmtLA.js';
export { C as WsFrame } from './websocket-protocol-BHmCup1h.js';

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

export { type HttpJspiOptions, WasmosHostHttpRequest, WasmosHostHttpResponse, enableHttpForJspi, makeJspiHttpFetch };
