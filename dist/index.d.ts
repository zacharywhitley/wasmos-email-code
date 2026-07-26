import { W as WasmosHostHttpRequest, a as WasmosHostHttpResponse } from './http-types-B3ypCV_8.js';
import { Polyfill } from '@tegmentum/wasi-polyfill/wasip2';
export { Polyfill } from '@tegmentum/wasi-polyfill/wasip2';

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

export { ACCEPTED_CAPS, type CapGrant, type CapName, Component, ComponentFunc, ComponentInstance, ComponentLinker, type ComponentVal, DEFAULT_WASI_INTERFACES, type DeniedCapPrefix, Engine, type HostJsOptions, type HostWebsocketConnectionCls, type MakeHostJsImportsOptions, type PreRegisteredNestedComponent, Store, type StoreLimits, StubKvNamespace, WasmosHostHttpRequest, WasmosHostHttpResponse, buildDefaultPolyfill, buildFreshWasi, buildImportsFromCaps, camelCaseMembers, configureHostJs, isAcceptedCap, makeHostJsImports, makeHttpImports, makeTimersImports, makeWebsocketImports, makeWorkersStubImports, setHttpFetchImpl, setWebsocketConnectionCls, unwrapArgs, wrapResults };
