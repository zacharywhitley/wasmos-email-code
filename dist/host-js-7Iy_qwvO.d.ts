import { C as ContinuityKvProtocol, S as SubstrateProtocol, K as KvProtocol } from './continuity-protocol-Bp5l414y.js';

/**
 * Shared types for `wasmos:host/http` bindings.
 *
 * Broken out so the runtime-agnostic protocol module (`http-protocol.ts`)
 * doesn't have to pull in `host-js.ts` — which imports Node-guarded
 * transport glue and would create an unwanted dependency cycle.
 */
/**
 * The shape jco emits on the JS side for the WIT `request` record in
 * `wasmos:host/http`. All fields are required — jco fills defaults on
 * the wasm side before the call arrives here.
 */
interface WasmosHostHttpRequest {
    readonly method: string;
    readonly url: string;
    readonly headers: ReadonlyArray<readonly [string, Uint8Array]>;
    readonly body: Uint8Array;
    readonly timeoutNs: bigint;
}
/**
 * The shape jco expects back for `response`. `status` is `u16` on the
 * WIT side; keep it as a JS number in [0, 65535].
 */
interface WasmosHostHttpResponse {
    readonly status: number;
    readonly headers: ReadonlyArray<readonly [string, Uint8Array]>;
    readonly body: Uint8Array;
}

/**
 * JS implementation of the `host:js@0.1.0` WIT package.
 *
 * The adapter (adapter-js.wasm) imports these interfaces; the JS
 * host provides them. This module is the bridge from component-model
 * shapes (resources, results, options) to V8 primitives
 * (WebAssembly.instantiate) and the @tegmentum/wasi-polyfill
 * import bundles.
 *
 * ## Sync semantics
 *
 * Every method jco calls from the wasm side must return synchronously
 * — `host:js/component/component-linker.instantiate` and friends are
 * declared non-async in WIT, and we don't use JSPI. That constrains
 * the design: nested-component instantiation pre-compiles core
 * modules and pre-builds imports at *outer-load time* (async), then
 * the wasm-triggered call path is pure lookup + sync WebAssembly
 * instantiation.
 *
 * ## Nested instantiation
 *
 * `ComponentLinker.instantiate` looks up the incoming component's
 * bytes against a pre-registered list (populated via
 * `configureHostJs({ nestedComponents })` from the outer loader). On
 * a match, it calls the corresponding jco-transpiled *sync*
 * `instantiate` function. On a miss, it throws a clear error — the
 * runtime-jco fallback (Option A in the phase-2 plan) is deferred
 * until upstream jco's bundler issues are resolved.
 */

/** A nested wasm component pre-registered for instantiation. */
interface PreRegisteredNestedComponent {
    /** Raw component bytes. Matched by memcmp against `Component.fromBinary` input. */
    readonly bytes: Uint8Array;
    /**
     * jco-transpiled sync `instantiate`. Signature:
     *   (getCoreModule, imports, instantiateCore?) => Record<string, unknown>
     * Produced by `jco transpile --instantiation sync --import-bindings hybrid`.
     */
    readonly instantiate: (getCoreModule: (name: string) => WebAssembly.Module, imports: Record<string, Record<string, unknown>>, instantiateCore?: (module: WebAssembly.Module, imports?: WebAssembly.Imports) => WebAssembly.Instance) => Record<string, unknown>;
    /** Pre-compiled core modules keyed by the filename jco emits (e.g. `nested.core.wasm`). */
    readonly coreModules: Record<string, WebAssembly.Module>;
    /**
     * WASI imports for this specific nested entry — pre-built at outer
     * load time from a fresh wasi-polyfill instance, so this nested's
     * resource tables (open FDs, stream handles) are isolated from
     * both the outer host and every other nested entry.
     *
     * Handed to `entry.instantiate` when the linker sees a
     * `wasi` / `wasi-p2` / `wasi-p2-pure` grant. Nested guests with
     * no such grant get `{}` and any wasi:* import attempt fails at
     * jco's destructure step (fail-fast, clear error).
     *
     * Callers rarely set this directly — the outer loader builds it
     * from `wasiInterfaces` (below).
     */
    readonly wasiImports?: Record<string, Record<string, unknown>>;
    /**
     * The exact list of `wasi:*` interfaces this nested imports (e.g.
     * `['wasi:random/random@0.2.0']`). Computed at prep time via
     * `introspect()` in Node — we can't do it at runtime in a browser
     * because introspect internally pulls in jco.
     *
     * When set, the outer loader builds a scoped WASI bundle
     * containing only these interfaces (defense in depth). When unset,
     * the outer falls back to the full baseline.
     */
    readonly wasiInterfaces?: readonly string[];
    /**
     * Non-WASI import bundle for this nested entry — merged into the
     * jco `imports` object at instantiate time whenever the linker
     * received any non-WASI JS-side grant (currently `browser:*`).
     *
     * The shared package treats this as opaque and merges after any
     * WASI bundle, so overlapping keys (extremely unlikely between
     * `wasi:*` and `browser:*`) resolve "browser wins".
     *
     * Built by the loader — wasmbrowsers assembles this from cap grants
     * via `buildBrowserImports`; wasmworkers doesn't use it (Workers
     * has no browser API surface, and it rejects `browser:*` at grant
     * time via `deniedCapPrefixes`).
     */
    readonly browserImports?: Record<string, Record<string, unknown>>;
}
/** One entry in `HostJsOptions.deniedCapPrefixes`. */
interface DeniedCapPrefix {
    /** Prefix match against the raw cap name (e.g. `'workers:'`). */
    readonly prefix: string;
    /** Rejection message included in the thrown Error. */
    readonly reason: string;
}
interface HostJsOptions {
    nestedComponents?: readonly PreRegisteredNestedComponent[];
    /**
     * Extension features this JS host advertises to the wasm side.
     * adapter-js unions these with its own hardcoded baseline
     * (component-model, wasi:preview2, ...) when answering
     * `wasmos:runtime/info` queries.
     *
     * Names follow the wasmos:runtime/info conventions —
     * `"wasi:random"`, `"browser:webgpu"`, `"workers:kv"`, etc.
     */
    features?: readonly string[];
    /**
     * Additional grant-time cap gate. A cap that passes `isAcceptedCap`
     * but whose name starts with one of these prefixes is rejected
     * with the provided reason. Used by wasmbrowsers to reject
     * `workers:*` — the shared registry has to accept the name (so
     * wasmworkers can honor it), but the browser embedding has no
     * analogue and would silently mislead callers.
     */
    deniedCapPrefixes?: readonly DeniedCapPrefix[];
}
/**
 * Configure the host:js runtime. Called once by the outer loader
 * before instantiating the composed component. Idempotent — subsequent
 * calls replace the previous config.
 */
declare function configureHostJs(options: HostJsOptions): void;
declare class Engine {
}
interface StoreLimits {
    readonly maxMemoryBytes?: bigint;
}
/**
 * NOTE — `maxMemoryBytes` is stored but not enforced today.
 *
 * A nested guest's memory is guest-declared (Rust cdylib exports its
 * own memory), so we can't cap it at the JS import boundary. Real
 * enforcement would require rewriting the wasm memory section's
 * `max` field pre-compile — real work, deferred. Until then,
 * adapter-js's info::supports intentionally does NOT advertise
 * `resource-limits:memory` so callers can detect the absence.
 */
declare class Store {
    limits: StoreLimits;
    constructor(_engine: Engine);
    setLimits(limits: StoreLimits): void;
}
declare class Component {
    readonly bytes: Uint8Array;
    constructor(bytes: Uint8Array);
    static fromBinary(_engine: Engine, bytes: Uint8Array): Component;
}
declare class ComponentLinker {
    private grants;
    constructor(_engine: Engine);
    grantCap(name: string, scope: string | undefined): void;
    /**
     * Synchronous by design (see file header). Looks up the incoming
     * component in the pre-registered list; instantiates the matching
     * pre-transpiled sync entry.
     */
    instantiate(_store: Store, component: Component): ComponentInstance;
}
declare class ComponentInstance {
    private readonly exports;
    constructor(exports: Record<string, unknown>);
    getFunc(_store: Store, name: string): ComponentFunc | undefined;
}
/** The component-val variants jco emits on the JS side. */
type ComponentVal = {
    tag: 'cv-bool';
    val: boolean;
} | {
    tag: 'cv-s8' | 'cv-s16' | 'cv-s32';
    val: number;
} | {
    tag: 'cv-u8' | 'cv-u16' | 'cv-u32';
    val: number;
} | {
    tag: 'cv-s64' | 'cv-u64';
    val: bigint;
} | {
    tag: 'cv-f32' | 'cv-f64';
    val: number;
} | {
    tag: 'cv-char';
    val: string;
} | {
    tag: 'cv-string';
    val: string;
} | {
    tag: 'cv-list-u8';
    val: Uint8Array;
} | {
    tag: 'cv-option';
    val: number | undefined;
} | {
    tag: string;
    val: unknown;
};
declare class ComponentFunc {
    private readonly fn;
    constructor(fn: (...args: unknown[]) => unknown);
    /**
     * Sync by design. Unwraps arena-encoded component-val args into
     * JS values (recursively for container types), invokes, then wraps
     * the result back into arena format. See `marshal.ts` for the full
     * unwrap/wrap contract and the type-inference caveats on the wrap
     * side.
     *
     * Function parameter count: for MVP we assume all incoming arena
     * entries are roots (no scratch after them). Real signatures with
     * multi-arg calls where some params are containers work fine —
     * jco always packs the roots first and puts container children
     * after. We just need to know how many roots there are, which
     * equals the number of JS params jco's exported wrapper expects
     * (== this.fn.length).
     */
    call(_store: Store, args: readonly ComponentVal[]): ComponentVal[];
}
/**
 * Fallback `host:js/workers` implementation. Adapter-js imports this
 * interface at the outer world level so every JS host must provide
 * it — even hosts that have no real Workers analogue (wasmbrowsers).
 * Both methods behave as if no grant covered them: `lookupKv` returns
 * undefined; `KvNamespace` methods throw the "not yet wired" error
 * that Phase A uses everywhere.
 *
 * wasmworkers replaces this bundle with a real one — see
 * `wasmworkers/src/workers-caps.ts`. wasmbrowsers keeps this stub
 * and additionally rejects `workers:*` at grant time.
 */
declare class StubKvNamespace {
    get(_key: string): Promise<Uint8Array | undefined>;
    put(_key: string, _value: Uint8Array): Promise<void>;
    delete(_key: string): Promise<void>;
}
declare function makeWorkersStubImports(): Record<string, Record<string, unknown>>;
declare function makeHostJsImports(options?: MakeHostJsImportsOptions): Record<string, Record<string, unknown>>;
declare function makeTimersImports(): Record<string, unknown>;

/**
 * Replace the `wasmos:host/http` fetch implementation. Called by
 * runtime-specific transport modules — `enableHttpForNodeWorker()` in
 * `./node`, and (future) an equivalent for cross-origin-isolated
 * browsers. Callers who bypass those helpers and swap directly are
 * fully responsible for the sync-return contract.
 *
 * Idempotent — the last call wins. Pass `undefined` to reset to the
 * "unsupported" stub.
 */
declare function setHttpFetchImpl(impl: ((req: WasmosHostHttpRequest) => WasmosHostHttpResponse) | undefined): void;
/**
 * Options for `makeHttpImports` / `makeHostJsImports`.
 *
 * `jspi` — when set, use the JavaScript Promise Integration transport
 * instead of the sync SAB-based one. The value is an async fetch
 * function that jco's transpile will wrap with `WebAssembly.Suspending`
 * at build time (via `--async-mode jspi --async-imports 'wasmos:host/http@0.1.0#fetch'`).
 * See `docs/http-on-cf-workers.md` (in wasmos) for the recipe and
 * upstream state; see `./jspi` for the higher-level configuration
 * helper.
 *
 * `true` alone plugs in a minimal default that wraps
 * `globalThis.fetch` with no options. Consumers that need custom
 * fetch / rejectRequest / timeout handling should use
 * `enableHttpForJspi(opts)` from `@tegmentum/wasmos-host-js/jspi` —
 * that helper returns the same bundle shape, pre-configured.
 *
 * Direct swap semantics: an async function returned into the imports
 * object short-circuits the `_httpFetchImpl` slot entirely (the slot
 * is for the sync SAB transports and jco's Suspending wrapper doesn't
 * go through it). SAB flow — `setHttpFetchImpl` + `enableHttpForNodeWorker`
 * / `enableHttpForBrowserWorker` — is unchanged when `jspi` is unset.
 */
interface MakeHostJsImportsOptions {
    readonly jspi?: boolean | ((req: WasmosHostHttpRequest) => Promise<WasmosHostHttpResponse>);
    /**
     * `jspiWebsocket` — analogue of `jspi` for the WebSocket surface.
     * When set, plug an async `open` function directly into
     * `wasmos:host/websocket` (the caller wraps it with
     * `WebAssembly.Suspending`). The SAB-based `_websocketConnectionCls`
     * slot is bypassed. Setting `true` alone plugs in a minimal default
     * that wraps `globalThis.WebSocket`; consumers wanting custom
     * WebSocket ctor / rejectOpen / knobs should use
     * `enableWebsocketForJspi(opts)` from `@tegmentum/wasmos-host-js/jspi`.
     */
    readonly jspiWebsocket?: boolean | ((url: string, subprotocols?: readonly string[], headers?: ReadonlyArray<readonly [string, Uint8Array]>) => Promise<unknown>);
}
declare function makeHttpImports(options?: MakeHostJsImportsOptions): Record<string, unknown>;
/**
 * Class shape the WsConnection resource takes on the sync side.
 * Duck-typed here — the transports' installed implementations satisfy
 * a superset. Kept as an `unknown`-parameter shape so this module
 * doesn't have to depend on `websocket-protocol.ts` (which the SAB
 * transports own).
 */
interface HostWebsocketConnectionCls {
    open(url: string, subprotocols?: readonly string[], headers?: ReadonlyArray<readonly [string, Uint8Array]>): unknown;
}
/**
 * Replace the `wasmos:host/websocket` Connection class. Called by
 * runtime-specific transport modules — `enableWebsocketForNodeWorker()`
 * in `./node`, `enableWebsocketForBrowserWorker()` in `./browser`.
 * Callers who bypass those helpers and swap directly are fully
 * responsible for the sync-return contract.
 *
 * Idempotent — the last call wins. Pass `undefined` to reset to the
 * "unsupported" stub.
 */
declare function setWebsocketConnectionCls(cls: HostWebsocketConnectionCls | undefined): void;
declare function makeWebsocketImports(options?: MakeHostJsImportsOptions): Record<string, unknown>;
/**
 * Replace the `wasmos:host/kv` protocol implementation. Idempotent
 * — the last call wins. Pass `undefined` to reset to a fresh
 * in-memory reference implementation.
 *
 * The bundle returned by `makeHostKvImports()` reads this slot
 * fresh on each guest call, matching the `setHttpFetchImpl` pattern.
 */
declare function setHostKvProtocol(protocol: KvProtocol | undefined): void;
/** Access the currently-installed `wasmos:host/kv` protocol. Constructs
 * a fresh in-memory instance on first use if no swap has occurred. */
declare function getHostKvProtocol(): KvProtocol;
/**
 * Build the `wasmos:host/kv` import bundle. Reads the module-level
 * slot fresh on each call so a post-bundle `setHostKvProtocol` swap
 * is picked up without rebuilding the outer imports.
 */
declare function makeHostKvImports(): Record<string, unknown>;

/**
 * Replace the `wasmos:continuity/substrate` protocol implementation.
 * Idempotent — the last call wins. Pass `undefined` to reset to the
 * "not configured" default (whose verify-active always errors).
 */
declare function setContinuitySubstrateProtocol(protocol: SubstrateProtocol | undefined): void;
/**
 * Access the currently-installed continuity substrate protocol.
 * Constructs a "not configured" placeholder on first use if no
 * caller-supplied protocol has been installed — every method on
 * the placeholder surfaces `continuity-error::internal` naming the
 * missing setup step, so a misconfigured guest fails loudly rather
 * than silently seeing wrong generations.
 */
declare function getContinuitySubstrateProtocol(): SubstrateProtocol;
/**
 * Build the `wasmos:continuity/substrate` import bundle. Reads the
 * module-level slot fresh on each call so a post-bundle
 * `setContinuitySubstrateProtocol` swap is picked up without
 * rebuilding the outer imports.
 */
declare function makeContinuitySubstrateImports(): Record<string, unknown>;

/**
 * Replace the `wasmos:continuity/kv` profile protocol. Idempotent
 * — pass `undefined` to reset to the default (bound to the
 * currently-installed host-KV primitive).
 */
declare function setContinuityKvProtocol(protocol: ContinuityKvProtocol | undefined): void;
/**
 * Access the currently-installed continuity KV profile protocol.
 * Constructs a default on first use bound to the shared
 * `wasmos:host/kv` primitive — swap either the profile or the
 * primitive via the corresponding setter to reconfigure.
 */
declare function getContinuityKvProtocol(): ContinuityKvProtocol;
/**
 * Build the `wasmos:continuity/kv` import bundle. Reads the
 * module-level slot fresh on each call so a post-bundle
 * `setContinuityKvProtocol` swap is picked up without rebuilding
 * the outer imports.
 */
declare function makeContinuityKvImports(): Record<string, unknown>;

export { type ComponentVal as C, type DeniedCapPrefix as D, Engine as E, type HostJsOptions as H, type MakeHostJsImportsOptions as M, type PreRegisteredNestedComponent as P, Store as S, type WasmosHostHttpRequest as W, type WasmosHostHttpResponse as a, Component as b, ComponentFunc as c, ComponentInstance as d, ComponentLinker as e, type HostWebsocketConnectionCls as f, type StoreLimits as g, StubKvNamespace as h, configureHostJs as i, getContinuityKvProtocol as j, getContinuitySubstrateProtocol as k, getHostKvProtocol as l, makeContinuityKvImports as m, makeContinuitySubstrateImports as n, makeHostJsImports as o, makeHostKvImports as p, makeHttpImports as q, makeTimersImports as r, makeWebsocketImports as s, makeWorkersStubImports as t, setContinuityKvProtocol as u, setContinuitySubstrateProtocol as v, setHostKvProtocol as w, setHttpFetchImpl as x, setWebsocketConnectionCls as y };
