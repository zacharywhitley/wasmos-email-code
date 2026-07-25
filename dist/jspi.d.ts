import { W as WasmosHostHttpRequest, a as WasmosHostHttpResponse } from './http-types-B3ypCV_8.js';

/**
 * JSPI (JavaScript Promise Integration) transport for `wasmos:host/http`.
 *
 * Sibling to the SAB transports (`http-node.ts`, `http-browser.ts`).
 * Where SAB spans two threads plus a shared buffer to bridge sync
 * wasm → async fetch, JSPI does it on a single thread by letting the
 * wasm call itself suspend on an async JS return. jco's `--async-mode
 * jspi --async-imports 'wasmos:host/http@0.1.0#fetch'` handles the
 * wrapping (`WebAssembly.Suspending`) at transpile time; this module
 * only provides the ordinary async function that gets wrapped.
 *
 * See `wasmos/docs/http-on-cf-workers.md` §3 for upstream state,
 * failure modes, and the jco/workerd version pins that make this the
 * recommended path on Cloudflare Workers. On engines without JSPI,
 * fall back to the SAB transports.
 *
 * ## Contract
 *
 * Two build-time prerequisites on the *guest* side (see
 * `docs/http-on-cf-workers.md` §3.3):
 *
 *   1. Transpile the composed component with:
 *        jco transpile <composed>.wasm \
 *          --instantiation async \
 *          --import-bindings hybrid \
 *          --async-mode jspi \
 *          --async-imports 'wasmos:host/http@0.1.0#fetch' \
 *          --async-exports '<the-export-to-promise-wrap>'
 *   2. Wire the import bundle assembled here into the transpiled
 *      instantiate call.
 *
 * At runtime, all the JS side does is:
 *
 *   import { enableHttpForJspi } from '@tegmentum/wasmos-host-js/jspi'
 *   const imports = { ...outerWasi, ...enableHttpForJspi() }
 *   await composedInstantiate(getCoreModule, imports)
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
 *    WIT `request`/`response` are `list<u8>` today. See jco#1601 for
 *    the async-import-with-stream-param fix (already landed upstream).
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
 * Build the async `fetch` impl that plugs into a JSPI-transpiled
 * `wasmos:host/http` import. Exported so callers who want to wire the
 * function into their own imports bundle (bypassing
 * `enableHttpForJspi`'s bundle assembly) can do so.
 *
 * The returned function is an ordinary async function. jco's
 * `--async-mode jspi` transpile wraps it with `WebAssembly.Suspending`
 * at build time; there is nothing JSPI-specific to do at call time
 * on this side.
 */
declare function makeJspiHttpFetch(options?: HttpJspiOptions): (req: WasmosHostHttpRequest) => Promise<WasmosHostHttpResponse>;
/**
 * Return a full `makeHostJsImports`-shaped bundle configured for the
 * JSPI transport. Drop-in replacement for `makeHostJsImports()` when
 * the composed component has been transpiled with
 * `--async-mode jspi --async-imports 'wasmos:host/http@0.1.0#fetch'`.
 *
 * The returned bundle's `wasmos:host/http.fetch` is an async function
 * that jco's Suspending wrapper (installed at transpile time) invokes
 * on each wasm call. The `_httpFetchImpl` slot the SAB transports use
 * is intentionally bypassed — the Suspending wrapper doesn't route
 * through that indirection.
 *
 * Callers who want the bundle without a pre-configured impl (e.g. to
 * inject one via `setHttpFetchImpl`-like machinery elsewhere) can
 * call `makeHostJsImports({ jspi: true })` directly for the bare
 * default (wraps `globalThis.fetch`).
 */
declare function enableHttpForJspi(options?: HttpJspiOptions): Record<string, Record<string, unknown>>;

export { type HttpJspiOptions, WasmosHostHttpRequest, WasmosHostHttpResponse, enableHttpForJspi, makeJspiHttpFetch };
