import { W as WasmosHostHttpRequest, a as WasmosHostHttpResponse } from './host-js-7Iy_qwvO.js';
export { m as makeContinuityKvImports } from './host-js-7Iy_qwvO.js';
export { J as JspiConnection, W as WebsocketJspiOptions, e as enableWebsocketForJspi, m as makeJspiWebsocketClose, a as makeJspiWebsocketOpen, b as makeJspiWebsocketRecv, c as makeJspiWebsocketSend } from './websocket-jspi-BPrhmtLA.js';
export { C as WsFrame } from './websocket-protocol-BHmCup1h.js';
import { K as KvProtocol, W as WorkloadId, G as Generation, F as FenceGuard, S as SubstrateProtocol, C as ContinuityKvProtocol } from './continuity-protocol-Bp5l414y.js';
export { a as CapabilityRequirement, b as CompatibilityRequirement, c as ComponentDigest, d as ComponentIdentity, e as ContinuityEnvelope, f as ContinuityError, g as ContinuityEvent, h as ContinuityKvCommitted, i as ContinuityKvDeleteArgs, j as ContinuityKvError, k as ContinuityKvGetArgs, l as ContinuityKvOp, m as ContinuityKvOpKind, n as ContinuityKvOpOutcome, p as ContinuityKvPutArgs, q as ContinuityKvRejected, r as ContinuityKvResult, s as ContinuityKvUnitResult, t as ContinuityResult, D as DestinationAcceptedEvent, u as DestinationActivatedEvent, v as Disposition, E as EffectReconciledEvent, w as EffectState, x as EffectStatus, y as EnvelopeBody, z as FenceError, A as FenceState, B as FreezeRequestedEvent, H as GenerationRegressionInfo, I as HandoffInitiatedEvent, J as Integrity, L as KvCommittedOutcome, M as KvError, O as KvOpOutcome, P as KvRejectedOutcome, Q as KvResult, R as KvSnapshotJournalOutcome, T as KvSnapshotPayload, U as KvUnitResult, V as LogicalEncoding, X as LogicalState, Y as MigrationRejectedEvent, Z as ProfileVersion, _ as ReconciliationOutcome, $ as ReplayPolicy, a0 as ResourceReboundEvent, a1 as ResourceState, a2 as SafePointReachedEvent, a3 as SnapshotGeneratedEvent, a4 as SourceFencedEvent, a6 as UnsupportedVersionInfo, aa as makeKvImports, ab as makeSubstrateImports } from './continuity-protocol-Bp5l414y.js';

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
 * JSPI-environment factory for the `wasmos:host/kv` binding.
 *
 * `wasmos:host/kv` is a purely-sync interface (no async I/O — the
 * store is an in-memory Map<>), so there is no analogue to the
 * JSPI wrapping the http / websocket transports need. The JSPI
 * entry exists solely for symmetry with `@tegmentum/wasmos-host-js/jspi`
 * so a consumer wiring the JSPI bundle for HTTP can pull KV from
 * the same subpath.
 *
 * The bundle keys and marshaling shape are identical across every
 * environment — jco / wit-js-bindgen produce sync bindings for KV
 * regardless of transpile flags, so no `WebAssembly.Suspending` wrap
 * is required. If a future async KV variant is introduced (large
 * values, streaming, remote-KV bridge) it would land as a distinct
 * capability sibling and get its own JSPI shape here.
 */

/**
 * Convenience one-shot: construct a fresh in-memory KV backend and
 * return both the `KvProtocol` handle and the import bundle. Same
 * body as the browser / node convenience factories — kept per-file
 * for symmetry with the sibling entry points.
 */
declare function makeInMemoryKvForJspi(): {
    readonly protocol: KvProtocol;
    readonly imports: Record<string, unknown>;
};

/**
 * JSPI-environment factory for the `wasmos:continuity/*` bindings.
 *
 * Both continuity interfaces (`substrate`, `kv`) are purely sync —
 * no async I/O sits behind any host method, so no
 * `WebAssembly.Suspending` wrap is required. The JSPI entry exists
 * only for symmetry with `@tegmentum/wasmos-host-js/jspi` so a
 * consumer wiring the JSPI bundle for HTTP / WebSocket can pull
 * continuity from the same subpath.
 *
 * If a future continuity variant introduces an async host method
 * (e.g. a persistence-backed audit sink) it would land as a
 * distinct capability sibling and take a JSPI shape at that seam;
 * today the two share the same body as the browser / node
 * factories.
 */

/**
 * Convenience one-shot for JSPI hosts. Same body as the browser /
 * node variants; the platform-suffixed name keeps ambiguity out of
 * caller code even though the underlying protocol is transport-
 * independent.
 */
declare function makeContinuityBundleForJspi(options: {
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

export { ContinuityKvProtocol, FenceGuard, Generation, type HttpJspiOptions, KvProtocol, SubstrateProtocol, WasmosHostHttpRequest, WasmosHostHttpResponse, WorkloadId, enableHttpForJspi, makeContinuityBundleForJspi, makeInMemoryKvForJspi, makeJspiHttpFetch };
