import { C as ComponentVal } from './host-js-7Iy_qwvO.js';
export { b as Component, c as ComponentFunc, d as ComponentInstance, e as ComponentLinker, D as DeniedCapPrefix, E as Engine, H as HostJsOptions, f as HostWebsocketConnectionCls, M as MakeHostJsImportsOptions, P as PreRegisteredNestedComponent, S as Store, g as StoreLimits, h as StubKvNamespace, W as WasmosHostHttpRequest, a as WasmosHostHttpResponse, i as configureHostJs, j as getContinuityKvProtocol, k as getContinuitySubstrateProtocol, l as getHostKvProtocol, m as makeContinuityKvImports, n as makeContinuitySubstrateImports, o as makeHostJsImports, p as makeHostKvImports, q as makeHttpImports, r as makeTimersImports, s as makeWebsocketImports, t as makeWorkersStubImports, u as setContinuityKvProtocol, v as setContinuitySubstrateProtocol, w as setHostKvProtocol, x as setHttpFetchImpl, y as setWebsocketConnectionCls } from './host-js-7Iy_qwvO.js';
import { Polyfill } from '@tegmentum/wasi-polyfill/wasip2';
export { Polyfill } from '@tegmentum/wasi-polyfill/wasip2';
export { C as ContinuityKvProtocol, z as FenceError, F as FenceGuard, A as FenceState, K as KvProtocol, S as SubstrateProtocol, a9 as makeContinuityKvImportsBound, aa as makeKvImports, ab as makeSubstrateImports } from './continuity-protocol-Bp5l414y.js';

/**
 * Cap-name → import-bundle mapping.
 *
 * The adapter-js guest calls `grant-cap(name, scope)` to attach
 * imports to a component-linker. This module translates each name
 * from wasmos's canonical cap vocabulary into the JS import bundle
 * a nested component actually consumes at `WebAssembly.instantiate`
 * time.
 *
 * Keep in sync with:
 *  - wasmos/src/lib.rs :: apply_named_cap
 *  - wasmos/wit/deps/host-js/component.wit :: grant-cap docstring
 *
 * The MVP browser/Worker backends only accept the WASI aliases —
 * every other name in the wasmos registry refers to a wasmtime-
 * internal sub-surface with no JS analogue.
 */
type CapName = 'wasi' | 'wasi-p2' | 'wasi-p2-pure' | 'workers:kv' | 'browser:console' | 'browser:fetch' | 'browser:storage';
interface CapGrant {
    readonly name: CapName;
    readonly scope?: string;
}
/**
 * Known-good caps for the shared JS host. Names outside this set are
 * rejected at `grantCap` time.
 *
 * The union covers every JS-side cap either backend recognizes.
 * Cross-backend caps stay in the shared list so a single portable
 * control plane's manifest passes name validation on both:
 *
 *  - `workers:kv` — Workers-only. wasmworkers dispatches to a CF KV
 *    binding; wasmbrowsers rejects it via
 *    `HostJsOptions.deniedCapPrefixes = ['workers:']`.
 *  - `browser:{console,fetch,storage}` — browser-only. wasmbrowsers
 *    wires wasi-polyfill's browser import bundles; wasmworkers
 *    rejects via `HostJsOptions.deniedCapPrefixes = ['browser:']`.
 *
 * See `ComponentLinker.grantCap` in host-js.ts for the two-stage
 * check.
 */
declare const ACCEPTED_CAPS: readonly CapName[];
declare function isAcceptedCap(name: string): name is CapName;
/**
 * Build the import object a nested component needs, given the list
 * of grants attached to its linker.
 *
 * `wasi-p2` and `wasi` both resolve to the full WASI 0.2 baseline.
 * `wasi-p2-pure` narrows to the deterministic subset (random,
 * clocks, io) — no filesystem, sockets, http, or CLI.
 *
 * Multiple grants merge; later grants override earlier ones on key
 * collision. Unknown grants throw — the adapter rejects them
 * upstream so this is a safety net for direct JS callers.
 */
declare function buildImportsFromCaps(grants: readonly CapGrant[], interfaces: readonly string[]): Promise<Record<string, Record<string, unknown>>>;

/**
 * Component-val ↔ JS value marshaling for nested-component invocation.
 *
 * host:js/component defines the `component-val` variant with an
 * arena-based encoding for container types (record / variant / list /
 * option / result / tuple / enum / flags). Container cases store `u32`
 * indices into a separately-passed flat array of nodes; only the first
 * N entries in the arena are "roots" (function params / results).
 *
 * ## Symmetry note
 *
 * `unwrapArgs` (arena → JS) is well-defined: the WIT signature tells
 * jco's transpiled export exactly which JS shape to expect for each
 * kind of container. Records become plain objects with the field
 * names as keys; variants become `{ tag, val? }`; results become
 * `{ tag: 'ok' | 'err', val? }`; etc.
 *
 * `wrapResults` (JS → arena) is best-effort. We don't have the WIT
 * signature at hand, so we infer from the JS type:
 *   - primitives → their obvious cv-* tag
 *   - Uint8Array → cv-list-u8
 *   - other typed arrays → cv-list-s32 / u32 / s64 / u64
 *   - string[] → cv-list-string
 *   - Array<other> → cv-list (arena-referenced)
 *   - object → cv-record (own enumerable keys as field names)
 *   - undefined/null → cv-option none
 *   - `{ tag: 'ok' | 'err', ... }` and `{ tag: string, val?: ... }`
 *     → variant / result (heuristic — see comments)
 *
 * The tradeoff: a JS function returning `{tag: 'ok', val: 42}` is
 * ambiguous — could be a `result<s32, X>` or a plain record. We
 * prefer the variant/result interpretation because it's what jco's
 * exported wrappers actually produce for those WIT types.
 */

/**
 * Reify the first `paramCount` entries in an arena as JS values.
 * Container cases follow arena-index references recursively.
 */
declare function unwrapArgs(entries: readonly ComponentVal[], paramCount: number): unknown[];
/**
 * Encode a list of JS return values as an arena. The first
 * `results.length` slots are the roots; container-typed roots push
 * their child nodes onto the arena and reference them by index.
 */
declare function wrapResults(results: readonly unknown[]): ComponentVal[];

/**
 * Shared WASI plumbing for both loader flavors (browser + workerd).
 *
 * Prior art: both loaders duplicated the same wasi-polyfill wiring —
 * the same 10-entry baseline interface list, the same 13-plugin
 * default polyfill, the same `forInterfaces` → strip-version → bare
 * import-bundle helper. This module consolidates all of that so the
 * loaders only have to differ where they actually need to
 * (browser fetches core modules; worker imports them via wrangler).
 *
 * ## camelCase note
 *
 * We call `camelCaseMembers` unconditionally on every returned
 * interface. wasmbrowsers did this; wasmworkers did not — the
 * asymmetry was latent since our demo only hits WASI transitively
 * through Rust's std, which never destructures these members. jco
 * always emits camelCase destructures, so applying the rewrite
 * everywhere is the correct default; passing kebab-case through
 * would break the moment a guest actually called a `get-environment`
 * or `write-via-stream`.
 */

/**
 * The baseline set of `wasi:*` interfaces the outer composed
 * component (adapter-js + a wasmos control plane) needs at
 * instantiation time.
 *
 * Rust std pulls in cli/environment + io + clocks + filesystem
 * transitively even when the guest never calls them; the polyfill
 * has to provide bindings for all of them or `WebAssembly.instantiate`
 * fails on missing imports.
 *
 * wasi:random/random is included so nested guests that receive a
 * `wasi` cap can find `getRandomU64`.
 */
declare const DEFAULT_WASI_INTERFACES: readonly string[];
/**
 * Build a wasi-polyfill Polyfill wired with the plugins the composed
 * component needs. `'dev'` enables everything (fine for MVP demos
 * where the guest doesn't actually exercise WASI); `'safe'` denies
 * by default and the caller registers what it needs.
 */
declare function buildDefaultPolyfill(mode: 'dev' | 'safe'): Polyfill;
/**
 * Build a fresh WASI import bundle for one wasm consumer (outer or
 * one nested). Each call yields a NEW wasi-polyfill instance — that's
 * the isolation boundary: resource tables (open FDs, stream handles)
 * are per-polyfill, so nested consumers don't see outer state and
 * don't collide with each other.
 *
 * `interfaces` — the exact list to request. For the outer, pass
 * `DEFAULT_WASI_INTERFACES`; for a nested, pass only what that
 * nested actually imports (defense in depth).
 *
 * `polyfillOrMode` — either a pre-built Polyfill (full control), or
 * `'dev'`/`'safe'` to build a default one on the fly. Defaults to
 * `'dev'`.
 */
declare function buildFreshWasi(interfaces: readonly string[], polyfillOrMode?: Polyfill | 'dev' | 'safe'): Promise<Record<string, Record<string, unknown>>>;
/**
 * Convert an interface's members from kebab-case (`get-environment`)
 * to camelCase (`getEnvironment`), preserving PascalCase entries
 * (resource class exports like `Descriptor`) unchanged.
 *
 * jco's transpiled code destructures with camelCase names; wasi-
 * polyfill emits kebab-case per the WIT source-of-truth. Applied
 * unconditionally in this shared helper — see the file header for
 * why the workers path was previously (incorrectly) skipping it.
 */
declare function camelCaseMembers(iface: Record<string, unknown>): Record<string, unknown>;

/**
 * JS-side reference implementation of `browser:fetch-async@0.3.0`
 * (browser-wit/fetch-async.wit).
 *
 * Streaming-native sibling of `wasmos:host/http` (whose current
 * transports live in `http-browser.ts`, `http-jspi.ts`, `http-node.ts`
 * — all SAB-based, all buffered-body). This module provides the
 * *shape-defining* JS implementation of the WIT contract, so
 * downstream tooling (wit-js-bindgen host-side glue, wasm-cm
 * host-shim wiring) has a canonical algorithm to reference.
 *
 * ## Runtime target
 *
 * `globalThis.fetch()` + `ReadableStream` + `WritableStream` — the
 * three primitives every modern JS runtime with fetch support
 * provides:
 *
 *   - Browser (2019+): all present.
 *   - Chrome 105+ / Workerd: duplex `fetch()` request bodies via
 *     `duplex: 'half'` on `RequestInit`. Falls back to buffering
 *     the request body on other runtimes.
 *   - Node 18+: fetch + streams (built-ins on Node 20+).
 *   - Deno / Bun: fetch + streams both native.
 *
 * The implementation deliberately avoids SharedArrayBuffer + Worker
 * ceremony — CM `stream<u8>` values on the wasm side already
 * abstract the flow-control semantics; a JS-side ReadableStream
 * suffices.
 *
 * ## Not wired to a wasm boundary yet
 *
 * Actually plumbing this into a running wasm component requires
 * either (a) wit-js-bindgen support for `browser:fetch-async` (a
 * distinct WIT world from what wit-js-bindgen emits today) or (b) a
 * hand-written glue module bridging the `stream<u8>` canonical-ABI
 * intrinsics to the JS ReadableStream / WritableStream here.
 * Neither is in-scope for this file — this is the algorithm.
 *
 * @see /Users/zacharywhitley/git/browser-wit/fetch-async.wit
 * @see docs/wasip3-plan.md §6 (browser-wit streaming variants)
 */
/** HTTP method — mirrors the WIT `variant method`. */
type FetchMethod = {
    kind: 'get';
} | {
    kind: 'head';
} | {
    kind: 'post';
} | {
    kind: 'put';
} | {
    kind: 'delete';
} | {
    kind: 'patch';
} | {
    kind: 'options';
} | {
    kind: 'connect';
} | {
    kind: 'trace';
} | {
    kind: 'other';
    name: string;
};
interface FetchHeader {
    readonly name: string;
    readonly value: string;
}
interface FetchResponseHead {
    readonly status: number;
    readonly headers: readonly FetchHeader[];
}
/**
 * A request. `body` is a ReadableStream<Uint8Array> on the JS side,
 * mirroring the WIT `stream<u8>`.
 */
interface FetchRequest {
    readonly method: FetchMethod;
    readonly url: string;
    readonly headers: readonly FetchHeader[];
    readonly body: ReadableStream<Uint8Array>;
    /**
     * Timeout in nanoseconds, or `undefined` for the host default
     * (30 s). Matches the WIT `option<u64>`.
     */
    readonly timeoutNs?: bigint;
}
/** Categorized fetch failure — mirrors the WIT `variant fetch-error`. */
type FetchError = {
    kind: 'network';
    message: string;
} | {
    kind: 'dns';
    host: string;
} | {
    kind: 'tls';
    message: string;
} | {
    kind: 'timeout';
} | {
    kind: 'aborted';
} | {
    kind: 'body-too-large';
    cap?: bigint;
} | {
    kind: 'headers-too-large';
    message: string;
} | {
    kind: 'invalid-url';
} | {
    kind: 'unsupported';
    capability: string;
};
type FetchResult = {
    ok: true;
    head: FetchResponseHead;
    body: ReadableStream<Uint8Array>;
} | {
    ok: false;
    error: FetchError;
};
/**
 * Does this runtime support duplex `fetch()` request bodies via
 * `duplex: 'half'`? Chrome 105+ and Workerd do; other browsers +
 * Node 20 do not.
 */
declare function hasDuplexFetch(): boolean;
/**
 * Streaming HTTP send. Reference implementation of the WIT
 * `fetch-async::send: func(req: request) -> result<tuple<
 * response-head, stream<u8>>, fetch-error>`.
 */
declare function fetchAsyncSend(req: FetchRequest): Promise<FetchResult>;

export { ACCEPTED_CAPS, type CapGrant, type CapName, ComponentVal, DEFAULT_WASI_INTERFACES, type FetchError, type FetchHeader, type FetchMethod, type FetchRequest, type FetchResponseHead, type FetchResult, buildDefaultPolyfill, buildFreshWasi, buildImportsFromCaps, camelCaseMembers, fetchAsyncSend, hasDuplexFetch, isAcceptedCap, unwrapArgs, wrapResults };
