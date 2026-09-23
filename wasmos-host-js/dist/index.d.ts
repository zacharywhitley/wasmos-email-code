import { C as ComponentVal } from './host-js-DX4rSbo7.js';
export { b as Component, c as ComponentFunc, d as ComponentInstance, e as ComponentLinker, D as DeniedCapPrefix, E as Engine, H as HostJsOptions, f as HostWebsocketConnectionCls, M as MakeHostJsImportsOptions, P as PreRegisteredNestedComponent, S as Store, g as StoreLimits, h as StubKvNamespace, W as WasmosHostHttpRequest, a as WasmosHostHttpResponse, i as configureHostJs, j as getContinuityKvProtocol, k as getContinuitySubstrateProtocol, l as getHostKvProtocol, m as makeContinuityKvImports, n as makeContinuitySubstrateImports, o as makeHostJsImports, p as makeHostKvImports, q as makeHttpImports, r as makeTimersImports, s as makeWebsocketImports, t as makeWorkersStubImports, u as setContinuityKvProtocol, v as setContinuitySubstrateProtocol, w as setHostKvProtocol, x as setHttpFetchImpl, y as setWebsocketConnectionCls } from './host-js-DX4rSbo7.js';
import { Polyfill } from '@wasmos/wasi-plugins';
export { Polyfill } from '@wasmos/wasi-plugins';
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
 *    wires the WASI baseline through `@wasmos/wasi-plugins`;
 *    wasmworkers rejects via
 *    `HostJsOptions.deniedCapPrefixes = ['browser:']`.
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
 * Prior art: both loaders duplicated the same wiring — the same
 * 10-entry baseline interface list, the same plugin registration,
 * the same `forInterfaces` → strip-version → bare import-bundle
 * helper. This module consolidates all of that so the loaders only
 * have to differ where they actually need to (browser fetches core
 * modules; worker imports them via wrangler).
 *
 * ## WASI source
 *
 * Backed by `@wasmos/wasi-plugins` — the in-repo WASI Preview 2
 * implementation ported verbatim from `@tegmentum/wasi-polyfill`
 * (MIT). Retiring the external dep collapses the runtime footprint
 * (no jco resource-class bridge, no dynamic jco import shims in
 * downstream builds) and gives us the same plumbing under a
 * wasmos-owned surface. See `packages/wasi-plugins/ATTRIBUTION.md`.
 *
 * ## camelCase note
 *
 * We call `camelCaseMembers` unconditionally on every returned
 * interface. wit-js-bindgen (and formerly jco) emit camelCase
 * destructures (`getEnvironment`); wasi-plugins emits kebab-case
 * per the WIT source-of-truth. Applying the rewrite everywhere is
 * the correct default; passing kebab-case through would break the
 * moment a guest actually called a `get-environment` or
 * `write-via-stream`.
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
 * Build a Polyfill wired with the plugins the composed component
 * needs. `'dev'` uses an allow-all policy (fine for MVP demos where
 * the guest doesn't actually exercise WASI); `'safe'` denies by
 * default and the caller registers what it needs.
 */
declare function buildDefaultPolyfill(mode: 'dev' | 'safe'): Polyfill;
/**
 * Build a fresh WASI import bundle for one wasm consumer (outer or
 * one nested). Each call yields a NEW polyfill instance — that's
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
 * wit-js-bindgen (and, formerly, jco) destructure with camelCase
 * names; wasi-plugins emits kebab-case per the WIT source-of-truth.
 * Applied unconditionally in this shared helper.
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
 * ## WIT surface + wire glue
 *
 * The current WIT (browser-wit `dca5f07`) uses a `send-open(req:
 * request-head) -> in-flight` shape where `in-flight` is a resource
 * exposing `outbound: func() -> stream<u8>`, `inbound: func() ->
 * stream<u8>`, `head: func() -> option<response-head>`, and
 * `error: func() -> option<fetch-error>`. `wit-js-bindgen` emits
 * bindings for `--world fetch-async-host` since the reshape.
 *
 * A wire adapter turning the resource surface into calls to
 * `fetchAsyncSend` here is the missing piece. Sketch:
 *
 *   host-side `in-flight` impl:
 *     - construct with `{ req, resultPromise }` state
 *     - `outbound()` returns a fresh writable stream; on write we
 *       push into `req.body`
 *     - `inbound()` returns the ReadableStream from the resolved
 *       fetch result
 *     - `head()` returns the head once resultPromise resolves
 *     - `error()` returns the error arm when it's ok=false
 *
 * The `cm-stream-bridge` module (StreamPump / StreamSink) provides
 * the JS-side building blocks that adapter would compose.
 *
 * @see /Users/zacharywhitley/git/browser-wit/fetch-async.wit
 * @see ./cm-stream-bridge.ts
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

/**
 * JS-side reference implementation of `browser:websocket-async@0.3.0`
 * (browser-wit/websocket-async.wit).
 *
 * Streaming WebSocket API via `stream<frame>` on the wasm side and
 * `ReadableStream<Frame>` / `WritableStream<Frame>` on the JS side.
 * Standalone module — no SAB, no worker ceremony; wraps the standard
 * `WebSocket` global (browsers, Deno, Bun, Node 22+, workerd).
 *
 * ## Runtime target
 *
 * `globalThis.WebSocket` — every runtime with browser-parity APIs
 * provides it. Message discrimination (text vs binary) via
 * `ev.data instanceof ArrayBuffer` on incoming frames + explicit
 * `.send(string | Uint8Array)` on outbound.
 *
 * ## WIT surface + wire glue
 *
 * The current WIT (browser-wit `dca5f07`) uses `connect(url,
 * subprotocols, headers) -> result<connection, connect-error>`
 * where `connection` is a resource whose methods return the frame
 * streams: `outbound: func() -> stream<frame>` +
 * `inbound: func() -> stream<frame>`. `wit-js-bindgen` emits
 * bindings for `--world websocket-async-host` since the reshape.
 *
 * A wire adapter mapping the resource shape onto `websocketConnect`
 * here is the missing piece. Sibling of the fetch-async adapter
 * sketch in `./browser-fetch-async.ts`.
 *
 * @see /Users/zacharywhitley/git/browser-wit/websocket-async.wit
 * @see /Users/zacharywhitley/git/browser-wit/web-stream.wit
 * @see ./cm-stream-bridge.ts
 * @see docs/wasip3-plan.md §6 (browser-wit streaming variants)
 */
/**
 * A discrete WebSocket-shaped frame. Mirrors
 * `browser:web-stream/types::frame` — the same discriminated union
 * WebSocket text/binary distinction uses on the wire.
 */
type WebsocketFrame = {
    kind: 'text';
    text: string;
} | {
    kind: 'binary';
    data: Uint8Array;
};
/** One key/value header pair for the WebSocket handshake. */
interface WebsocketHeader {
    readonly name: string;
    readonly value: string;
}
/**
 * RFC 6455 close code + reason. Delivered by both sides when the
 * server sends a close frame or the client calls `.close()`.
 */
interface WebsocketCloseInfo {
    readonly code: number;
    readonly reason: string;
}
/**
 * WebSocket connection failure — mirrors the WIT `variant
 * connect-error`. Bucketed to match the browser's observable error
 * surface.
 */
type WebsocketConnectError = {
    kind: 'handshake-failed';
    status: number;
} | {
    kind: 'dns';
    host: string;
} | {
    kind: 'tls';
    message: string;
} | {
    kind: 'subprotocol-mismatch';
    serverChose: string;
} | {
    kind: 'invalid-url';
} | {
    kind: 'unsupported';
    capability: string;
} | {
    kind: 'network';
    message: string;
};
/**
 * Connect options. Subprotocols in caller preference order; headers
 * work only on server-shaped hosts (Node ws, workerd) — browsers
 * silently drop them via the standard `WebSocket` ctor.
 */
interface WebsocketConnectRequest {
    readonly url: string;
    readonly subprotocols: readonly string[];
    readonly headers: readonly WebsocketHeader[];
}
/**
 * Live connection handle. Mirrors the WIT `resource connection` —
 * `.close()` triggers a graceful close; `.closeInfo` yields the
 * server's close code + reason after the inbound stream drains.
 */
interface WebsocketConnection {
    /**
     * Close the connection with an optional code + reason. Defaults
     * (1000 / "") when omitted — same as dropping the resource but
     * lets the caller signal a specific reason to the server.
     */
    close(code?: number, reason?: string): void;
    /**
     * Available after the inbound stream drains. `undefined` before
     * that — the server hasn't sent a close frame yet.
     */
    readonly closeInfo: WebsocketCloseInfo | undefined;
}
/**
 * Successful connection result — the three-tuple the WIT
 * `connect` returns: connection resource + inbound stream +
 * outbound stream. Wired together so a JS caller can drive both
 * halves independently.
 */
interface WebsocketConnectOk {
    readonly ok: true;
    readonly connection: WebsocketConnection;
    readonly inbound: ReadableStream<WebsocketFrame>;
    readonly outbound: WritableStream<WebsocketFrame>;
}
type WebsocketConnectResult = WebsocketConnectOk | {
    readonly ok: false;
    readonly error: WebsocketConnectError;
};
/**
 * Does this runtime have a browser-parity `WebSocket` global? Feature
 * detection matches how the WHATWG WebSocket ctor is exposed across
 * environments — browsers + Deno + Bun + workerd + Node 22+.
 */
declare function hasBrowserWebsocket(): boolean;
/**
 * Reference implementation of the WIT
 * `websocket-async::connect: func(url, subprotocols, headers)
 *   -> result<tuple<connection, stream<frame>, stream<frame>>,
 *             connect-error>`.
 *
 * Resolves once the handshake completes (WebSocket `onopen` fires) —
 * or synchronously with an `invalid-url` / `unsupported` error when
 * the ctor throws.
 *
 * ## Headers
 *
 * The standard browser `WebSocket` ctor drops custom headers.
 * Server-shaped runtimes (Node's `ws` package, workerd's
 * `WebSocketPair`) DO accept them, but the shape differs per host.
 * This reference impl passes them through when the ctor has a
 * third-arg overload; otherwise silently drops (with an INFO log
 * via `console.debug`).
 */
declare function websocketConnect(req: WebsocketConnectRequest): Promise<WebsocketConnectResult>;

/**
 * Bridge between JS `ReadableStream<Uint8Array>` /
 * `WritableStream<Uint8Array>` and the component-model canonical-ABI
 * `stream<u8>` handle protocol.
 *
 * wit-js-bindgen emits per-module Scheduler classes with
 * `streamNew` / `streamRead` / `streamWrite` intrinsics (see the
 * `tests/expected/46-composed-async-record-pod-runtime/root.mjs`
 * fixture for the emitted shape). Those work on handle IDs pointing
 * at wasm linear memory. The host-side glue (per-WIT-interface hand-
 * written binding OR future wit-js-bindgen generator target for
 * host-facing worlds) needs a *converter* between JS-native
 * streaming primitives (ReadableStream, WritableStream,
 * AsyncIterable) and those scheduler-managed handles.
 *
 * This module provides those converters, generator-independent:
 *
 *   - `bufferedStreamReader(rs)`   — read a ReadableStream to a
 *     Uint8Array pump.
 *   - `bufferedStreamWriter(ws)`   — push chunks into a WritableStream.
 *   - `StreamPump`                 — the pull-based intermediary a
 *     Scheduler-style adapter drives (call `.read(bufferSize)` to
 *     pull the next chunk).
 *
 * ## What this ISN'T
 *
 * Not a re-implementation of wit-js-bindgen's Scheduler.streamNew /
 * streamRead / streamWrite. Those live in the generated module and
 * own wasm-memory rendezvous. This bridge sits BESIDE that
 * scheduler and gives host code a place to read from a JS
 * ReadableStream between rendezvous calls.
 *
 * @see /Users/zacharywhitley/git/wit-js-bindgen/tests/expected/46-composed-async-record-pod-runtime/root.mjs
 * @see /Users/zacharywhitley/git/browser-wit/fetch-async.wit
 */
/**
 * A pull-based reader that yields Uint8Array chunks up to a caller-
 * supplied max size. Wrapped around a `ReadableStream<Uint8Array>`
 * so Scheduler-style handle-based adapters can request bytes at
 * their own cadence (rendezvous-by-rendezvous) rather than being
 * driven by push.
 *
 * Semantics:
 *
 *   - `read(max)` returns up to `max` bytes. When the underlying
 *     stream's next chunk is larger than `max`, the extra bytes are
 *     stashed and returned on the next `read()` call.
 *   - When the underlying stream closes, subsequent `read()` calls
 *     return `{ done: true, value: new Uint8Array(0) }`.
 *   - Errors on the underlying stream propagate as thrown rejections
 *     out of the in-flight `read()`.
 *
 * Deliberate divergence from standard `ReadableStreamDefaultReader`:
 * this one guarantees a byte-length cap on the returned chunk, which
 * canonical-ABI rendezvous need but plain ReadableStream reads don't
 * provide. Under the hood it's a lightweight buffer + fresh reads
 * loop.
 */
declare class StreamPump {
    #private;
    constructor(source: ReadableStream<Uint8Array>);
    /**
     * Pull up to `max` bytes. Returns `{ done: false, value }` while
     * there is data left, `{ done: true, value: new Uint8Array(0) }`
     * once the underlying stream closes.
     */
    read(max: number): Promise<{
        done: boolean;
        value: Uint8Array;
    }>;
    /**
     * Cancel the underlying reader. Idempotent; subsequent `read()`
     * calls return `{ done: true }`.
     */
    cancel(reason?: unknown): Promise<void>;
}
/**
 * A push-based writer that funnels Uint8Array chunks into a
 * WritableStream. Wraps a `WritableStreamDefaultWriter` with the
 * error-handling shape rendezvous-style host glue needs.
 *
 * Semantics:
 *
 *   - `write(chunk)` returns a Promise that resolves once the
 *     underlying stream accepts the chunk (backpressure honoured).
 *   - `close()` finalises the stream — subsequent writes reject.
 *   - `abort(reason)` aborts with the given reason and propagates
 *     to any consumer downstream.
 */
declare class StreamSink {
    #private;
    constructor(dest: WritableStream<Uint8Array>);
    write(chunk: Uint8Array): Promise<void>;
    close(): Promise<void>;
    abort(reason?: unknown): Promise<void>;
}
/**
 * Convert an `AsyncIterable<Uint8Array>` into a
 * `ReadableStream<Uint8Array>`. Useful for host-side impls that
 * receive an AsyncIterable (e.g. Node stream, wit-js-bindgen
 * consumer helper) and need to hand a WHATWG ReadableStream to
 * something like `fetchAsyncSend`.
 */
declare function asyncIterableToReadableStream(iterable: AsyncIterable<Uint8Array>): ReadableStream<Uint8Array>;
/**
 * Convert a `ReadableStream<Uint8Array>` into an
 * `AsyncIterable<Uint8Array>`. The returned iterable is
 * single-use — iterating twice throws.
 *
 * (WHATWG has `for await (const chunk of stream)` in newer runtimes
 * but not everywhere; this helper lets callers write for-await on a
 * stream regardless.)
 */
declare function readableStreamToAsyncIterable(stream: ReadableStream<Uint8Array>): AsyncIterable<Uint8Array>;

/**
 * Wire adapter — glues `browser:fetch-async@0.3.0`'s WIT resource
 * shape (`sendOpen(req) -> InFlight`, `InFlight.head/error/inbound/
 * outbound`) onto the JS-native `fetchAsyncSend` reference impl.
 *
 * This is the layer that a host running a wasm component importing
 * `browser:fetch-async` would install. `wit-js-bindgen --role
 * implementer` produces the `createImportBag(impls,
 * memoryProvider)` binding that fills a `WebAssembly.Imports`
 * table; `impls` on that binding expects the shape this module
 * produces.
 *
 * ```
 *   const { createImportBag } = await import('./use-fetch.impl.mjs')
 *   const impls = { 'browser:fetch-async/fetch-async@0.3.0':
 *                   makeFetchAsyncWireImpl() }
 *   const bag = createImportBag(impls, { memory, realloc })
 *   const { instance } = await WebAssembly.instantiate(module, bag)
 * ```
 *
 * @see /Users/zacharywhitley/git/browser-wit/fetch-async.wit
 * @see ./browser-fetch-async.ts   (algorithm the wire drives through)
 * @see ./cm-stream-bridge.ts      (byte pump/sink primitives)
 */

/**
 * `Method` variant as wit-js-bindgen emits it — discriminated by
 * `tag`, with `other` carrying a payload.
 */
type MethodTag = {
    tag: 'get';
} | {
    tag: 'head';
} | {
    tag: 'post';
} | {
    tag: 'put';
} | {
    tag: 'delete';
} | {
    tag: 'patch';
} | {
    tag: 'options';
} | {
    tag: 'connect';
} | {
    tag: 'trace';
} | {
    tag: 'other';
    val: string;
};
/** `Header` record. */
interface HeaderRecord {
    name: string;
    value: string;
}
/** `RequestHead` record. */
interface RequestHeadRecord {
    method: MethodTag;
    url: string;
    headers: HeaderRecord[];
    timeoutNs: bigint | undefined;
}
/** `ResponseHead` record. */
interface ResponseHeadRecord {
    status: number;
    headers: HeaderRecord[];
}
/**
 * `FetchError` variant as wit-js-bindgen emits it (tag +
 * optional val).
 */
type FetchErrorTag = {
    tag: 'network';
    val: string;
} | {
    tag: 'dns';
    val: string;
} | {
    tag: 'tls';
    val: string;
} | {
    tag: 'timeout';
} | {
    tag: 'aborted';
} | {
    tag: 'body-too-large';
    val: bigint | undefined;
} | {
    tag: 'headers-too-large';
    val: string;
} | {
    tag: 'invalid-url';
} | {
    tag: 'unsupported';
    val: string;
};
/**
 * The `in-flight` resource surface. Matches the `InFlightInstance`
 * type wit-js-bindgen emits for `--role implementer`.
 */
interface InFlightImpl {
    error(): FetchErrorTag | undefined;
    head(): ResponseHeadRecord | undefined;
    inbound(): AsyncIterable<number>;
    outbound(): AsyncIterable<number>;
    drop(): void;
    [Symbol.dispose](): void;
}
/**
 * The interface impl the generator's `createImportBag` expects
 * for `browser:fetch-async/fetch-async@0.3.0`.
 */
interface FetchAsyncInterfaceImpl {
    InFlight: {
        new (): InFlightImpl;
    };
    sendOpen: (req: RequestHeadRecord) => InFlightImpl;
}
/**
 * Concrete `InFlight` — hides the `fetchAsyncSend` promise + the
 * outbound / inbound stream plumbing behind the WIT resource
 * surface.
 */
declare class WireInFlight implements InFlightImpl {
    #private;
    constructor(req: RequestHeadRecord);
    head(): ResponseHeadRecord | undefined;
    error(): FetchErrorTag | undefined;
    inbound(): AsyncIterable<number>;
    /**
     * Return an AsyncIterable that, when iterated, pushes any yielded
     * bytes as chunks into the outbound WritableStream and then
     * closes it. This is the direction wit-js-bindgen calls when the
     * component writes to its outbound body — the generator drives
     * the iterator and we sink the bytes.
     */
    outbound(): AsyncIterable<number>;
    /** Called by wire glue to sink an outbound byte from the guest. */
    pushOutboundByte(byte: number): Promise<void>;
    /** Called by wire glue to close the outbound stream. */
    closeOutbound(): Promise<void>;
    drop(): void;
    [Symbol.dispose](): void;
    /**
     * Await the underlying fetch. Not on the WIT surface — exposed so
     * tests + host glue can synchronise on completion without polling
     * `head()` / `error()`. Real callers observe completion by driving
     * `inbound()` to EOF and then reading `head()` or `error()`.
     */
    awaitCompletion(): Promise<FetchResult>;
}
/**
 * Build the interface-impl bag wit-js-bindgen's `createImportBag`
 * expects.
 */
declare function makeFetchAsyncWireImpl(): FetchAsyncInterfaceImpl;

/**
 * Wire adapter mapping the resource shape wit-js-bindgen emits for
 * `browser:websocket-async@0.3.0` onto the JS-native `websocketConnect`
 * reference impl in `./browser-websocket-async.ts`.
 *
 * Sibling of `./fetch-async-wire.ts` — same pattern, adapted for the
 * `connection` resource with its two `stream<frame>` methods.
 *
 * ## Shape the generator expects
 *
 * `wit-js-bindgen --world websocket-async-host --role implementer`
 * emits an `Impls` bag with:
 *
 *   "browser:websocket-async/websocket-async@0.3.0": {
 *     Connection: ConnectionConstructor,
 *     connect(url, subprotocols, headers):
 *       { tag: "ok",  val: ConnectionInstance }
 *     | { tag: "err", val: ConnectError }
 *   }
 *
 * where `ConnectionInstance` has:
 *   - inbound():  AsyncIterable<Frame>
 *   - outbound(): AsyncIterable<Frame>
 *   - close(code?, reason?): void
 *   - closeInfo(): CloseInfo | undefined
 *
 * ## The sync-shape compromise
 *
 * `connect` is called synchronously by the generated adapter — but
 * the JS `websocketConnect` returns a Promise. The wire adapter
 * therefore does synchronous URL-shape validation up-front (so
 * `invalid-url` still surfaces via the sync return), then returns
 * `{ tag: "ok", val: WireConnection }` eagerly and defers all
 * handshake-time errors to `awaitCompletion()` / an empty `inbound()`
 * drain. Host-side JSPI would let a real host suspend inside
 * `connect` instead — that's outside this reference's scope.
 *
 * @see ./browser-websocket-async.ts (JS-native reference impl)
 * @see ./fetch-async-wire.ts       (sibling for browser:fetch-async)
 */

/** WIT `frame` variant — text or binary (bytes as number[] on the wire). */
type FrameWire = {
    tag: 'text';
    val: string;
} | {
    tag: 'binary';
    val: number[];
};
/** WIT `close-info` record. */
interface CloseInfoRecord {
    code: number;
    reason: string;
}
/** WIT `connect-error` variant. */
type ConnectErrorTag = {
    tag: 'handshake-failed';
    val: number;
} | {
    tag: 'dns';
    val: string;
} | {
    tag: 'tls';
    val: string;
} | {
    tag: 'subprotocol-mismatch';
    val: string;
} | {
    tag: 'invalid-url';
} | {
    tag: 'unsupported';
    val: string;
} | {
    tag: 'network';
    val: string;
};
/** WIT `record header`. */
interface WsHeaderRecord {
    name: string;
    value: string;
}
/** Shape the generator expects on the resource instance. */
interface ConnectionImpl {
    inbound(): AsyncIterable<FrameWire>;
    outbound(): AsyncIterable<FrameWire>;
    close(code: number | undefined, reason: string | undefined): void;
    closeInfo(): CloseInfoRecord | undefined;
    [Symbol.dispose]?(): void;
    drop?(): void;
}
type ConnectResult = {
    tag: 'ok';
    val: ConnectionImpl;
} | {
    tag: 'err';
    val: ConnectErrorTag;
};
interface WebsocketAsyncInterfaceImpl {
    Connection: {
        new (): ConnectionImpl;
    };
    connect(url: string, subprotocols: string[], headers: WsHeaderRecord[]): ConnectResult;
}
declare class WireConnection implements ConnectionImpl {
    #private;
    constructor(req: WebsocketConnectRequest);
    inbound(): AsyncIterable<FrameWire>;
    outbound(): AsyncIterable<FrameWire>;
    /** Called by wire glue to write one outbound frame from the guest. */
    pushOutboundFrame(frame: FrameWire): Promise<void>;
    /** Called by wire glue to close the outbound stream (graceful shutdown). */
    closeOutbound(): Promise<void>;
    close(code: number | undefined, reason: string | undefined): void;
    closeInfo(): CloseInfoRecord | undefined;
    drop(): void;
    [Symbol.dispose](): void;
    /** Non-WIT helper — resolve when the connection handshake settles. */
    awaitCompletion(): Promise<WebsocketConnectResult>;
    /** Non-WIT helper — returns the error tag once the handshake fails. */
    error(): ConnectErrorTag | undefined;
}
/**
 * Build the interface-impl bag wit-js-bindgen's `createImportBag`
 * expects for the `websocket-async-host` world.
 */
declare function makeWebsocketAsyncWireImpl(): WebsocketAsyncInterfaceImpl;

/**
 * Value-frame codec for the wasm-cm runtime-guest's tagged wire —
 * see `wasm-cm/crates/wasmcm-value-codec/src/codec.rs`.
 *
 * The runtime-guest scaffold in `@tegmentum/wasmos-browser` speaks
 * this codec to and from host-provider routers registered via
 * `driver.registerHostProvider` + `driver.registerRouter`. This
 * module gives host-side JS consumers the encode/decode helpers so
 * they don't have to hand-roll the byte layout each time.
 *
 * Frame shape: `[u32 total_bytes | u32 count | value*]`
 *   - each value: `[u32 tag | payload...]`
 *
 * Only the tags host-provider routers commonly need are implemented
 * — the full universe of wasm-cm value tags is larger.
 *
 * @see wasm-cm/crates/wasmcm-value-codec/src/codec.rs
 */
declare const TAG_BOOL = 0;
declare const TAG_S8 = 1;
declare const TAG_U8 = 2;
declare const TAG_S16 = 3;
declare const TAG_U16 = 4;
declare const TAG_S32 = 5;
declare const TAG_U32 = 6;
declare const TAG_S64 = 7;
declare const TAG_U64 = 8;
declare const TAG_STRING = 12;
declare const TAG_LIST = 13;
declare const TAG_RECORD = 14;
declare const TAG_TUPLE = 15;
declare const TAG_VARIANT = 16;
declare const TAG_OPTION = 17;
declare const TAG_RESULT = 18;
declare const TAG_ENUM = 20;
declare const TAG_OWN = 21;
declare const TAG_BORROW = 22;
declare const TAG_STREAM = 23;
type Value = {
    kind: 'bool';
    val: boolean;
} | {
    kind: 'u8';
    val: number;
} | {
    kind: 'u16';
    val: number;
} | {
    kind: 'u32';
    val: number;
} | {
    kind: 'u64';
    val: bigint;
} | {
    kind: 'string';
    val: string;
} | {
    kind: 'list';
    items: Value[];
} | {
    kind: 'record';
    fields: Record<string, Value>;
} | {
    kind: 'variant';
    caseIndex: number;
    caseName: string;
    payload?: Value;
} | {
    kind: 'option';
    payload?: Value;
} | {
    kind: 'result';
    ok: boolean;
    payload?: Value;
} | {
    kind: 'enum';
    caseIndex: number;
    caseName: string;
} | {
    kind: 'own';
    handle: number;
} | {
    kind: 'borrow';
    handle: number;
} | {
    kind: 'stream';
    handle: number;
};
interface Cursor {
    view: DataView;
    bytes: Uint8Array;
    pos: number;
}
declare function readValue(c: Cursor): Value;
/** Decode a full frame — `[total | count | value*]` — into an array of values. */
declare function decodeFrame(frame: Uint8Array): Value[];
declare class Writer {
    private chunks;
    u8(v: number): void;
    u16(v: number): void;
    u32(v: number): void;
    u64(v: bigint): void;
    bytes(b: Uint8Array): void;
    string(s: string): void;
    toArray(): Uint8Array;
}
declare function encodeValue(w: Writer, v: Value): void;
/** Encode a frame — `[total | count | value*]`. */
declare function encodeFrame(values: Value[]): Uint8Array;
/** Convenience: the empty single-frame `[total=8 | count=0]`. */
declare function emptyFrame(): Uint8Array;

/** WIT method identities on the browser:fetch-async interface. */
type FetchAsyncMethod = 'send-open' | '[method]in-flight.error' | '[method]in-flight.head' | '[method]in-flight.inbound' | '[method]in-flight.outbound' | '[resource-drop]in-flight';
/**
 * Runtime-guest stream primitives the router uses to service
 * `[method]in-flight.inbound` / `outbound`. Provided by
 * `@tegmentum/wasmos-browser`'s driver — the caller wraps
 * `driver.streamNewPairHost` / `streamWriteHostBytes` /
 * `streamCloseWriterHost` for the current instance handle.
 *
 * When omitted, the router falls back to the pre-existing
 * `TAG_STREAM(0)` stub for inbound/outbound — useful for guests that
 * don't actually use those methods.
 */
interface StreamContext {
    newPair(): {
        writerHandle: number;
        readerHandle: number;
    };
    writeBytes(writerHandle: number, bytes: Uint8Array): void;
    closeWriter(writerHandle: number): void;
    /**
     * Read up to `max` items off the reader end. Returns a wire-encoded
     * value frame (`[u32 total | u32 count | value*]`). An empty frame
     * (`count = 0`) means "no items right now, but writer still open" —
     * callers combine with `isClosed` to detect end-of-stream.
     *
     * Optional — omit if the caller only produces streams (fetch
     * inbound direction). Required for the fetch-outbound-body reshape
     * that feeds guest-written bytes into fetchAsyncSend's request body.
     */
    readItemsFrame?(readerHandle: number, max: number): Uint8Array;
    /** Optional — required for the outbound-body reshape. */
    isClosed?(readerHandle: number): boolean;
}
interface FetchAsyncRouterConfig {
    /**
     * Map from `funcIdx` (0-based, per the componentized wasm's actual
     * import order) to the WIT method identity. See the file docstring
     * for how to discover the mapping via `wasm-tools print`.
     */
    funcIdxMap: Record<number, FetchAsyncMethod>;
    /**
     * Optional bridge to the runtime-guest's host-produced-stream API.
     * When present, `[method]in-flight.inbound` allocates a real stream
     * pair and pipes `fetchAsyncSend`'s response body onto the writer
     * end. When absent, `inbound` returns `TAG_STREAM(0)`.
     */
    streams?: StreamContext;
}
interface FetchAsyncTaggedWireRouter {
    (funcIdx: number, args: Uint8Array): Uint8Array;
    /** Await all outstanding in-flight fetches. Test / cleanup helper. */
    awaitAll(): Promise<void>;
    /** For diagnostics — number of live in-flight handles. */
    liveHandles(): number;
    /**
     * Return the runtime-guest stream reader handle for the outbound
     * (request body) end of an in-flight, or `undefined` if the guest
     * hasn't called `.outbound()` yet or `streams` isn't configured.
     * Callers drain bytes via their driver's `streamRead(reader)`.
     */
    outboundReaderHandle(inFlightHandle: number): number | undefined;
}
/**
 * Build a fetch-async tagged-wire router. Register it with
 * `boot.driver.registerRouter(providerHandle, router)`. See the file
 * docstring for how to construct `funcIdxMap`.
 */
declare function makeFetchAsyncTaggedWireRouter(config: FetchAsyncRouterConfig): FetchAsyncTaggedWireRouter;

type WebsocketAsyncMethod = 'connect' | '[method]connection.close' | '[method]connection.close-info' | '[method]connection.inbound' | '[method]connection.outbound' | '[resource-drop]connection';
/**
 * Runtime-guest stream primitives for the websocket router. Uses
 * `writeItems` (wasm-cm's `wasmcm_stream_write_host_items` export)
 * to push wire-encoded `stream<frame>` items — variants with
 * text/binary payload — onto the writer end.
 */
interface WebsocketStreamContext {
    newPair(): {
        writerHandle: number;
        readerHandle: number;
    };
    writeItems(writerHandle: number, frameBytes: Uint8Array): void;
    closeWriter(writerHandle: number): void;
    /**
     * Read up to `max` frame items off the reader end. Returns a
     * wire-encoded value frame — the router decodes `TAG_VARIANT`
     * items back into websocket frames and forwards them onto
     * `WebsocketConnection.outbound`. Optional; without it the
     * outbound() writer is exposed for callers to drain themselves.
     */
    readItemsFrame?(readerHandle: number, max: number): Uint8Array;
    /** Optional — required to detect end-of-outbound. */
    isClosed?(readerHandle: number): boolean;
}
interface WebsocketAsyncRouterConfig {
    /** See runtime-guest-router-fetch.ts §"funcIdx mapping" for how to discover. */
    funcIdxMap: Record<number, WebsocketAsyncMethod>;
    /**
     * Optional bridge to runtime-guest streams. When present,
     * `[method]connection.inbound` allocates a real stream<frame> pair
     * and pipes the underlying WebsocketConnection's inbound frame
     * stream onto the writer.
     */
    streams?: WebsocketStreamContext;
}
interface WebsocketAsyncTaggedWireRouter {
    (funcIdx: number, args: Uint8Array): Uint8Array;
    awaitAll(): Promise<void>;
    liveHandles(): number;
    /**
     * Reader handle for the outbound (client-to-server) frame stream
     * of `connHandle`, or `undefined`. Callers drain via
     * `driver.streamRead(reader)` and decode the frame's TAG_VARIANT
     * items back into websocket frames.
     */
    outboundReaderHandle(connHandle: number): number | undefined;
}
declare function makeWebsocketAsyncTaggedWireRouter(config: WebsocketAsyncRouterConfig): WebsocketAsyncTaggedWireRouter;

export { ACCEPTED_CAPS, type CapGrant, type CapName, type CloseInfoRecord, ComponentVal, type ConnectErrorTag, type ConnectResult, type ConnectionImpl, DEFAULT_WASI_INTERFACES, type FetchAsyncInterfaceImpl, type FetchAsyncMethod, type FetchAsyncRouterConfig, type FetchAsyncTaggedWireRouter, type FetchError, type FetchErrorTag, type FetchHeader, type FetchMethod, type FetchRequest, type FetchResponseHead, type FetchResult, type FrameWire, type HeaderRecord, type InFlightImpl, type MethodTag, type RequestHeadRecord, type ResponseHeadRecord, type StreamContext, StreamPump, StreamSink, TAG_BOOL, TAG_BORROW, TAG_ENUM, TAG_LIST, TAG_OPTION, TAG_OWN, TAG_RECORD, TAG_RESULT, TAG_S16, TAG_S32, TAG_S64, TAG_S8, TAG_STREAM, TAG_STRING, TAG_TUPLE, TAG_U16, TAG_U32, TAG_U64, TAG_U8, TAG_VARIANT, type Value, type WebsocketAsyncInterfaceImpl, type WebsocketAsyncMethod, type WebsocketAsyncRouterConfig, type WebsocketAsyncTaggedWireRouter, type WebsocketCloseInfo, type WebsocketConnectError, type WebsocketConnectOk, type WebsocketConnectRequest, type WebsocketConnectResult, type WebsocketConnection, type WebsocketFrame, type WebsocketHeader, type WebsocketStreamContext, WireConnection, WireInFlight, type WsHeaderRecord, asyncIterableToReadableStream, buildDefaultPolyfill, buildFreshWasi, buildImportsFromCaps, camelCaseMembers, decodeFrame, emptyFrame, encodeFrame, encodeValue, fetchAsyncSend, hasBrowserWebsocket, hasDuplexFetch, isAcceptedCap, makeFetchAsyncTaggedWireRouter, makeFetchAsyncWireImpl, makeWebsocketAsyncTaggedWireRouter, makeWebsocketAsyncWireImpl, readValue, readableStreamToAsyncIterable, unwrapArgs, websocketConnect, wrapResults };
