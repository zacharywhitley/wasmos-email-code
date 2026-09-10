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

import { isAcceptedCap, type CapGrant } from './caps.js'
import { unwrapArgs, wrapResults } from './marshal.js'
import {
  KvProtocol,
  makeKvImports as _makeKvImportsFromProtocol,
} from './kv-protocol.js'
import {
  ContinuityKvProtocol,
  SubstrateProtocol,
  makeContinuityKvImports as _makeContinuityKvImportsFromProtocol,
  makeSubstrateImports as _makeSubstrateImportsFromProtocol,
} from './continuity-protocol.js'
import { FenceGuard } from './continuity-fence.js'
import type { Generation, WorkloadId } from './continuity-types.js'

// -----------------------------------------------------------------------------
// Configuration — populated by the outer loader (WasmOsBrowser.load)
// before the composed component is instantiated. Module-level state
// is fine for the single-tenant browser/Worker embedding pattern; a
// resource-context approach would be needed if we hosted multiple
// wasmos instances in one runtime.
// -----------------------------------------------------------------------------

/** A nested wasm component pre-registered for instantiation. */
export interface PreRegisteredNestedComponent {
  /** Raw component bytes. Matched by memcmp against `Component.fromBinary` input. */
  readonly bytes: Uint8Array
  /**
   * jco-transpiled sync `instantiate`. Signature:
   *   (getCoreModule, imports, instantiateCore?) => Record<string, unknown>
   * Produced by `jco transpile --instantiation sync --import-bindings hybrid`.
   */
  readonly instantiate: (
    getCoreModule: (name: string) => WebAssembly.Module,
    imports: Record<string, Record<string, unknown>>,
    instantiateCore?: (
      module: WebAssembly.Module,
      imports?: WebAssembly.Imports,
    ) => WebAssembly.Instance,
  ) => Record<string, unknown>
  /** Pre-compiled core modules keyed by the filename jco emits (e.g. `nested.core.wasm`). */
  readonly coreModules: Record<string, WebAssembly.Module>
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
  readonly wasiImports?: Record<string, Record<string, unknown>>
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
  readonly wasiInterfaces?: readonly string[]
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
  readonly browserImports?: Record<string, Record<string, unknown>>
}

/** One entry in `HostJsOptions.deniedCapPrefixes`. */
export interface DeniedCapPrefix {
  /** Prefix match against the raw cap name (e.g. `'workers:'`). */
  readonly prefix: string
  /** Rejection message included in the thrown Error. */
  readonly reason: string
}

export interface HostJsOptions {
  nestedComponents?: readonly PreRegisteredNestedComponent[]
  /**
   * Extension features this JS host advertises to the wasm side.
   * adapter-js unions these with its own hardcoded baseline
   * (component-model, wasi:preview2, ...) when answering
   * `wasmos:runtime/info` queries.
   *
   * Names follow the wasmos:runtime/info conventions —
   * `"wasi:random"`, `"browser:webgpu"`, `"workers:kv"`, etc.
   */
  features?: readonly string[]
  /**
   * Additional grant-time cap gate. A cap that passes `isAcceptedCap`
   * but whose name starts with one of these prefixes is rejected
   * with the provided reason. Used by wasmbrowsers to reject
   * `workers:*` — the shared registry has to accept the name (so
   * wasmworkers can honor it), but the browser embedding has no
   * analogue and would silently mislead callers.
   */
  deniedCapPrefixes?: readonly DeniedCapPrefix[]
}

let _nestedComponents: readonly PreRegisteredNestedComponent[] = []
let _features: readonly string[] = []
let _deniedCapPrefixes: readonly DeniedCapPrefix[] = []

/**
 * Configure the host:js runtime. Called once by the outer loader
 * before instantiating the composed component. Idempotent — subsequent
 * calls replace the previous config.
 */
export function configureHostJs(options: HostJsOptions): void {
  _nestedComponents = options.nestedComponents ?? []
  _features = options.features ?? []
  _deniedCapPrefixes = options.deniedCapPrefixes ?? []
}

// -----------------------------------------------------------------------------
// Resource classes — jco's generated glue instantiates these.
// -----------------------------------------------------------------------------

export class Engine {}

export interface StoreLimits {
  readonly maxMemoryBytes?: bigint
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
export class Store {
  limits: StoreLimits = {}
  constructor(_engine: Engine) {}
  setLimits(limits: StoreLimits): void {
    this.limits = limits
  }
}

export class Component {
  constructor(readonly bytes: Uint8Array) {}

  static fromBinary(_engine: Engine, bytes: Uint8Array): Component {
    // Copy so the guest can't mutate our record after handoff.
    return new Component(bytes.slice())
  }
}

export class ComponentLinker {
  private grants: CapGrant[] = []

  constructor(_engine: Engine) {}

  grantCap(name: string, scope: string | undefined): void {
    if (!isAcceptedCap(name)) {
      throw new Error(`unknown cap ${JSON.stringify(name)}`)
    }
    for (const { prefix, reason } of _deniedCapPrefixes) {
      if (name.startsWith(prefix)) {
        throw new Error(
          `cap ${JSON.stringify(name)} denied by host: ${reason}`,
        )
      }
    }
    this.grants.push({ name, scope })
  }

  /**
   * Synchronous by design (see file header). Looks up the incoming
   * component in the pre-registered list; instantiates the matching
   * pre-transpiled sync entry.
   */
  instantiate(_store: Store, component: Component): ComponentInstance {
    const entry = findMatchingNested(component.bytes)
    if (!entry) {
      throw new Error(
        `no pre-registered nested component matches (bytes.length=${component.bytes.length}). ` +
          `Register it via configureHostJs({ nestedComponents: [...] }) before instantiating.`,
      )
    }

    const getCoreModule = (name: string): WebAssembly.Module => {
      const m = entry.coreModules[name]
      if (!m) {
        throw new Error(
          `nested component: no core module ${JSON.stringify(name)}. ` +
            `Known: ${Object.keys(entry.coreModules).join(', ')}.`,
        )
      }
      return m
    }

    // Grant-driven imports: any WASI cap unlocks THIS entry's
    // per-nested WASI bundle (isolated resource tables). Nested
    // guests with no WASI grant get an empty import object (fine
    // for pure guests like a lone `add(a,b)`).
    const grantsWasi = this.grants.some(
      (g) => g.name === 'wasi' || g.name === 'wasi-p2' || g.name === 'wasi-p2-pure',
    )
    const imports: Record<string, Record<string, unknown>> =
      grantsWasi && entry.wasiImports ? { ...entry.wasiImports } : {}

    // Non-WASI JS-side caps (currently only `browser:*`): if any such
    // grant landed on this linker AND the entry ships pre-built
    // browserImports, merge them in. The loader chose which specific
    // browser:* names got wired when it assembled `entry.browserImports`;
    // we don't re-filter here.
    const grantsBrowser = this.grants.some((g) => g.name.startsWith('browser:'))
    if (grantsBrowser && entry.browserImports) {
      Object.assign(imports, entry.browserImports)
    }

    const exports = entry.instantiate(
      getCoreModule,
      imports,
      // Sync jco instantiate expects a sync core instantiator.
      (module, importsObj) => new WebAssembly.Instance(module, importsObj),
    )

    return new ComponentInstance(exports)
  }
}

export class ComponentInstance {
  constructor(private readonly exports: Record<string, unknown>) {}

  getFunc(_store: Store, name: string): ComponentFunc | undefined {
    const fn = this.exports[name]
    if (typeof fn !== 'function') return undefined
    return new ComponentFunc(fn as (...args: unknown[]) => unknown)
  }
}

/** The component-val variants jco emits on the JS side. */
export type ComponentVal =
  | { tag: 'cv-bool'; val: boolean }
  | { tag: 'cv-s8' | 'cv-s16' | 'cv-s32'; val: number }
  | { tag: 'cv-u8' | 'cv-u16' | 'cv-u32'; val: number }
  | { tag: 'cv-s64' | 'cv-u64'; val: bigint }
  | { tag: 'cv-f32' | 'cv-f64'; val: number }
  | { tag: 'cv-char'; val: string }
  | { tag: 'cv-string'; val: string }
  | { tag: 'cv-list-u8'; val: Uint8Array }
  | { tag: 'cv-option'; val: number | undefined }
  // Container variants — arena-indexed, not yet implemented for nested calls.
  | { tag: string; val: unknown }

export class ComponentFunc {
  constructor(private readonly fn: (...args: unknown[]) => unknown) {}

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
  call(_store: Store, args: readonly ComponentVal[]): ComponentVal[] {
    const paramCount = this.fn.length > 0 ? this.fn.length : args.length
    const jsArgs = unwrapArgs(args, Math.min(paramCount, args.length))
    const result = this.fn(...jsArgs)
    if (result === undefined || result === null) return []
    // Single-result assumption — jco packs a single return value in
    // the first arena slot. Multi-return (WIT tuples of return
    // types) would extend this to wrap each element of a returned
    // array or a returned object with numeric keys.
    return wrapResults([result])
  }
}

function findMatchingNested(bytes: Uint8Array): PreRegisteredNestedComponent | undefined {
  for (const entry of _nestedComponents) {
    if (bytesEqual(entry.bytes, bytes)) return entry
  }
  return undefined
}

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false
  }
  return true
}

// -----------------------------------------------------------------------------
// Import bundle assembly — the shape jco expects when instantiating
// the OUTER composed component (portable_composed_js.wasm).
// -----------------------------------------------------------------------------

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
export class StubKvNamespace {
  get(_key: string): Promise<Uint8Array | undefined> {
    throw new Error(
      'workers:kv methods require host:js@0.2.0 async support — deferred',
    )
  }
  put(_key: string, _value: Uint8Array): Promise<void> {
    throw new Error(
      'workers:kv methods require host:js@0.2.0 async support — deferred',
    )
  }
  delete(_key: string): Promise<void> {
    throw new Error(
      'workers:kv methods require host:js@0.2.0 async support — deferred',
    )
  }
}

export function makeWorkersStubImports(): Record<string, Record<string, unknown>> {
  return {
    'host:js/workers': {
      KvNamespace: StubKvNamespace,
      lookupKv: (_name: string): StubKvNamespace | undefined => undefined,
    },
  }
}

export function makeHostJsImports(
  options: MakeHostJsImportsOptions = {},
): Record<string, Record<string, unknown>> {
  return {
    'host:js/types': {},
    'host:js/engine': { Engine },
    'host:js/store': { Store },
    'host:js/component': {
      Component,
      ComponentLinker,
      ComponentInstance,
      ComponentFunc,
    },
    'host:js/features': {
      // Returns a fresh array each call — the wasm side may call
      // multiple times during a single info::get_info(); we want
      // consistent-but-not-shared snapshots.
      listFeatures: () => [..._features],
    },
    'wasmos:host/timers': makeTimersImports(),
    'wasmos:host/http': makeHttpImports(options),
    'wasmos:host/websocket': makeWebsocketImports(options),
    'wasmos:host/kv': makeHostKvImports(),
    'wasmos:continuity/substrate': makeContinuitySubstrateImports(),
    'wasmos:continuity/kv': makeContinuityKvImports(),
    ...makeWorkersStubImports(),
  }
}

// -----------------------------------------------------------------------------
// wasmos:host/timers — synchronous sleep + monotonic clock (Layer 1).
// -----------------------------------------------------------------------------
//
// Layer-1 primitive per ADR-0004 (Portable adapter owns capability
// semantics). Every host — wasmtime, WAMR, JVM, JS — provides
// `wasmos:host/timers` uniformly, and adapter-wasm-cm's Layer-2
// `TimersGuest` calls in here. The capability logic lives in wasm;
// this file only owns the sync JS→OS edge.
//
// The wasm→JS import boundary is sync (see file header), so the
// timer primitive has to block WITHOUT yielding the event loop.
// Only `Atomics.wait` on a SharedArrayBuffer-backed Int32Array
// offers that in JS. Environments where it doesn't work:
//
//   - Browser main thread (spec-forbidden; Atomics.wait throws).
//   - Any environment without SharedArrayBuffer (Cloudflare Workers,
//     browsers without cross-origin isolation).
//
// In those cases we throw an Error whose message adapter-wasm-cm
// pattern-matches to classify as `error-category::unsupported`.
// Sentinel phrases: "SharedArrayBuffer", "Atomics.wait",
// "unsupported", "cannot block".

/**
 * Detect at first-use whether `Atomics.wait` on a SharedArrayBuffer
 * will actually block on this thread. Chrome/Safari expose SAB but
 * refuse `Atomics.wait` on the main thread (spec), so a runtime
 * probe is the only honest answer.
 *
 * Cached — the answer is stable for the lifetime of the isolate.
 */
let _atomicsWaitOk: boolean | undefined
function atomicsWaitAvailable(): boolean {
  if (_atomicsWaitOk !== undefined) return _atomicsWaitOk
  if (typeof SharedArrayBuffer !== 'function' || typeof Atomics === 'undefined') {
    _atomicsWaitOk = false
    return false
  }
  try {
    // Probe: wait 0 ms on a value that isn't `expected` — returns
    // 'not-equal' without blocking. If the environment forbids
    // Atomics.wait entirely (main thread), this throws a TypeError
    // synchronously; catching it gives a clean fallback signal.
    const probe = new Int32Array(new SharedArrayBuffer(4))
    Atomics.wait(probe, 0, 1, 0)
    _atomicsWaitOk = true
  } catch {
    _atomicsWaitOk = false
  }
  return _atomicsWaitOk
}

// Process-stable monotonic epoch. `performance.now()` is monotonic
// within a single realm; anchor it to a fixed baseline so the
// returned nanos are BigInts that grow from ~0 rather than being
// dominated by the "millis since navigationStart" offset.
const _epochMs = (() => {
  if (typeof performance !== 'undefined' && typeof performance.now === 'function') {
    return performance.now()
  }
  return Date.now()
})()

function monotonicNowNanos(): bigint {
  const now =
    typeof performance !== 'undefined' && typeof performance.now === 'function'
      ? performance.now()
      : Date.now()
  const deltaMs = now - _epochMs
  // performance.now() has sub-millisecond precision (usually 100us
  // in browsers). Preserve it by multiplying at f64 precision then
  // converting to BigInt nanos.
  return BigInt(Math.max(0, Math.round(deltaMs * 1_000_000)))
}

function waitForNanos(nanos: bigint): void {
  if (nanos <= 0n) return
  if (!atomicsWaitAvailable()) {
    throw new Error(
      'wasmos:host/timers: sleep unsupported here — Atomics.wait on a SharedArrayBuffer ' +
        'is not available (needs Node, or a Worker with cross-origin isolation)',
    )
  }
  // Atomics.wait takes millis. Preserve sub-ms input by rounding up
  // — asleep less than 1ms is indistinguishable from "not really
  // asleep" and rounding down to 0 would return instantly.
  const millisBig = (nanos + 999_999n) / 1_000_000n
  // Cap at a large but safe value; MAX_SAFE_INTEGER is ~285K years
  // in millis so any realistic duration fits.
  const millis = Number(
    millisBig > BigInt(Number.MAX_SAFE_INTEGER)
      ? BigInt(Number.MAX_SAFE_INTEGER)
      : millisBig,
  )
  const buf = new Int32Array(new SharedArrayBuffer(4))
  // `wait(buf, 0, 0, millis)` blocks up to `millis`. Since no other
  // thread writes to `buf`, it always returns via the 'timed-out'
  // path — this is a bounded sleep, not a real synchronization.
  Atomics.wait(buf, 0, 0, millis)
}

function waitUntilNanos(deadline: bigint): void {
  const now = monotonicNowNanos()
  if (deadline > now) waitForNanos(deadline - now)
}

export function makeTimersImports(): Record<string, unknown> {
  return {
    waitForNanos,
    waitUntilNanos,
    monotonicNowNanos,
  }
}

// -----------------------------------------------------------------------------
// wasmos:host/http — synchronous HTTP request/response (Layer 1).
// -----------------------------------------------------------------------------
//
// Layer-1 primitive per ADR-0004. adapter-wasm-cm's Layer-2
// `HttpGuest` calls in here so the capability's marshaling +
// error-classification code lives in wasm; this file only owns the
// sync JS→network edge.
//
// The wasm→JS import boundary is sync (see file header). `fetch()`
// is async everywhere it exists. Bridging the two synchronously in
// JS requires the same `Atomics.wait` on SharedArrayBuffer trick
// that timers uses, but with a worker+main-thread proxy pipeline:
//
//   1. Wasm runs in a Worker.
//   2. Worker writes the serialized request into a SAB and
//      `Atomics.wait`s on a signal slot.
//   3. Main thread performs `fetch()`, writes the serialized
//      response back into the SAB, `Atomics.notify`s.
//   4. Worker resumes and returns the response synchronously.
//
// Under ADR-0004 that architecture only has to be built ONCE (it
// lives here at Layer 1) rather than per-adapter. It's still out
// of scope for this landing — MVP ships an "unsupported" stub whose
// thrown message adapter-wasm-cm pattern-matches into
// `error-category::unsupported`. Same shape as timers on non-SAB
// environments; callers can detect the capability's absence via
// `info.supports("http")` and fall back or fail cleanly.
//
// Sentinel phrases the adapter classifies as unsupported:
// `SharedArrayBuffer`, `unsupported`, `fetch`, `http`, `cannot block`.
//
// Environments today:
//
//   - Node.js:                  unsupported (undici-in-worker path
//                               is a plausible future).
//   - Browser main thread:      unsupported (no sync fetch at all).
//   - Browser worker + COOP/COEP: unsupported (needs the SAB proxy).
//   - Cloudflare Workers:       unsupported (no SAB, `fetch()`
//                               async-only; needs an outer proxy).

// Re-export the shared HTTP types so existing consumers keep importing
// them from `host-js.ts` unchanged. The canonical definitions live in
// `http-types.ts` so the runtime-agnostic protocol module can consume
// them without pulling in this file's transport wiring.
export type { WasmosHostHttpRequest, WasmosHostHttpResponse } from './http-types.js'
import type { WasmosHostHttpRequest, WasmosHostHttpResponse } from './http-types.js'

/**
 * Default `fetch` — reports the capability as unsupported. Kept as
 * the module's initial impl so callers who never opt into a real
 * transport (browsers today; Cloudflare Workers indefinitely) get a
 * clear diagnostic classified as `error-category::unsupported` on the
 * adapter side.
 *
 * Sentinel phrases the adapter classifies as unsupported:
 * `SharedArrayBuffer`, `unsupported`, `fetch`, `http`, `cannot block`.
 */
function httpFetchUnsupported(_req: WasmosHostHttpRequest): WasmosHostHttpResponse {
  throw new Error(
    'wasmos:host/http: sync fetch unsupported here — the wasm→JS boundary is sync ' +
      'but `fetch()` is async, so bridging requires a SharedArrayBuffer + ' +
      'worker-proxy pipeline. On Node, opt into the real impl from a worker ' +
      "via `enableHttpForNodeWorker()` in `@tegmentum/wasmos-host-js/node` " +
      '(and install `runHttpNodeMainHandler(worker)` on the parent). ' +
      'In cross-origin-isolated browsers, opt in via `enableHttpForBrowserWorker()` / ' +
      "`runHttpBrowserFetchWorker()` in `@tegmentum/wasmos-host-js/browser`. " +
      'Cloudflare Workers stay on this stub (no SharedArrayBuffer).',
  )
}

// Indirection so external transport modules (http-node.ts today) can
// swap the impl in after the WIT bindings have been assembled. The
// closure captured by `makeHttpImports` reads _httpFetchImpl fresh on
// each call rather than snapshotting the reference.
let _httpFetchImpl: (req: WasmosHostHttpRequest) => WasmosHostHttpResponse =
  httpFetchUnsupported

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
export function setHttpFetchImpl(
  impl: ((req: WasmosHostHttpRequest) => WasmosHostHttpResponse) | undefined,
): void {
  _httpFetchImpl = impl ?? httpFetchUnsupported
}

function httpFetch(req: WasmosHostHttpRequest): WasmosHostHttpResponse {
  return _httpFetchImpl(req)
}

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
export interface MakeHostJsImportsOptions {
  readonly jspi?:
    | boolean
    | ((req: WasmosHostHttpRequest) => Promise<WasmosHostHttpResponse>)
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
  readonly jspiWebsocket?:
    | boolean
    | ((
        url: string,
        subprotocols?: readonly string[],
        headers?: ReadonlyArray<readonly [string, Uint8Array]>,
      ) => Promise<unknown>)
}

export function makeHttpImports(
  options: MakeHostJsImportsOptions = {},
): Record<string, unknown> {
  const jspi = options.jspi
  if (jspi) {
    const impl = typeof jspi === 'function' ? jspi : defaultJspiFetch
    return { fetch: impl }
  }
  return { fetch: httpFetch }
}

/**
 * Minimal default JSPI fetch — wraps `globalThis.fetch` with buffered
 * body handling and the same timeout / abort semantics as the SAB
 * transports. Callers wanting rejectRequest / a custom fetch / bigger
 * knobs should use `enableHttpForJspi()` from `./jspi`.
 */
async function defaultJspiFetch(
  req: WasmosHostHttpRequest,
): Promise<WasmosHostHttpResponse> {
  const doFetch = (globalThis as unknown as { fetch?: typeof fetch }).fetch
  if (typeof doFetch !== 'function') {
    throw new Error(
      'wasmos:host/http: JSPI default fetch requires globalThis.fetch; ' +
        "pass options.fetch to `enableHttpForJspi()` if the runtime lacks one.",
    )
  }
  const headers = new Headers()
  for (const [name, value] of req.headers) {
    headers.append(name, new TextDecoder().decode(value))
  }
  const controller = new AbortController()
  let timeoutHandle: ReturnType<typeof setTimeout> | undefined
  if (req.timeoutNs > 0n) {
    const ms = Number((req.timeoutNs + 999_999n) / 1_000_000n)
    timeoutHandle = setTimeout(() => controller.abort(), ms)
  }
  try {
    const methodUpper = req.method.toUpperCase()
    const hasBody =
      req.body.length > 0 && methodUpper !== 'GET' && methodUpper !== 'HEAD'
    const res = await doFetch(req.url, {
      method: req.method,
      headers,
      body: hasBody ? (req.body as unknown as BodyInit) : undefined,
      signal: controller.signal,
    })
    const bodyBuf = await res.arrayBuffer()
    const respHeaders: [string, Uint8Array][] = []
    res.headers.forEach((value, name) => {
      respHeaders.push([name, new TextEncoder().encode(value)])
    })
    return {
      status: res.status,
      headers: respHeaders,
      body: new Uint8Array(bodyBuf),
    }
  } finally {
    if (timeoutHandle !== undefined) clearTimeout(timeoutHandle)
  }
}

// -----------------------------------------------------------------------------
// wasmos:host/websocket — synchronous WebSocket client (Layer 1).
// -----------------------------------------------------------------------------
//
// Layer-1 primitive per ADR-0007. adapter-wasm-cm's Layer-2
// `WebsocketGuest` calls in here so the capability's frame framing +
// close-handshake logic lives in wasm; this file only owns the sync
// JS→WebSocket edge.
//
// Same sync-crossing problem as HTTP: `WebSocket` is push-driven and
// async everywhere it exists on JS. Bridging synchronously in JS needs
// the same `Atomics.wait` on SharedArrayBuffer trick HTTP uses —
// implemented in the SAB transports (`./node`, `./browser`) as one
// SAB per call, with per-connection frame queues in the async-side
// driver. JSPI transport (`./jspi`) offers an alternative on runtimes
// with `WebAssembly.Suspending` (workerd, Node 22+, Chrome 128+).
//
// Sentinel phrases the adapter classifies as unsupported:
// `SharedArrayBuffer`, `unsupported`, `websocket`, `cannot block`.

/**
 * Class shape the WsConnection resource takes on the sync side.
 * Duck-typed here — the transports' installed implementations satisfy
 * a superset. Kept as an `unknown`-parameter shape so this module
 * doesn't have to depend on `websocket-protocol.ts` (which the SAB
 * transports own).
 */
export interface HostWebsocketConnectionCls {
  open(
    url: string,
    subprotocols?: readonly string[],
    headers?: ReadonlyArray<readonly [string, Uint8Array]>,
  ): unknown
}

class UnsupportedWebsocketConnection {
  static open(_url: string): never {
    throw new Error(
      'wasmos:host/websocket: sync WebSocket unsupported here — the wasm→JS boundary is sync ' +
        'but `WebSocket` is async, so bridging requires a SharedArrayBuffer + ' +
        'worker-proxy pipeline. On Node, opt into the real impl from a worker ' +
        "via `enableWebsocketForNodeWorker()` in `@tegmentum/wasmos-host-js/node` " +
        '(and install `runWebsocketNodeMainHandler(worker)` on the parent). ' +
        'In cross-origin-isolated browsers, opt in via ' +
        "`enableWebsocketForBrowserWorker()` / `runWebsocketBrowserWorker()` " +
        'in `@tegmentum/wasmos-host-js/browser`. On Cloudflare Workers or any ' +
        'JSPI-capable runtime, use `enableWebsocketForJspi()` in ' +
        '`@tegmentum/wasmos-host-js/jspi`.',
    )
  }
}

let _websocketConnectionCls: HostWebsocketConnectionCls =
  UnsupportedWebsocketConnection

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
export function setWebsocketConnectionCls(
  cls: HostWebsocketConnectionCls | undefined,
): void {
  _websocketConnectionCls = cls ?? UnsupportedWebsocketConnection
}

export function makeWebsocketImports(
  options: MakeHostJsImportsOptions = {},
): Record<string, unknown> {
  const jspiWs = options.jspiWebsocket
  if (jspiWs) {
    const open = typeof jspiWs === 'function' ? jspiWs : defaultJspiWebsocketOpen
    // JSPI shape: adapter-wasm-cm's Layer-2 impl (or the future
    // wit-js-bindgen consumer bag) expects an async `open` at the
    // top of the interface bag. Send/recv/close live on the returned
    // JspiConnection value and are consumed via the resource-return
    // convention wit-js-bindgen emits — no separate bag entry needed.
    return { open, 'connection.open': open }
  }
  // SAB shape: expose the Connection class jco resolves the
  // `resource connection` reference against. Wrapped in a getter so
  // `_websocketConnectionCls` is read fresh on each call rather than
  // snapshotted at bundle-build time (matches _httpFetchImpl).
  return {
    get Connection(): HostWebsocketConnectionCls {
      return _websocketConnectionCls
    },
    // Also expose an `open` alias — some wit-bindgen shapes emit the
    // static as a top-level function rather than a class member.
    open: (
      url: string,
      subprotocols?: readonly string[],
      headers?: ReadonlyArray<readonly [string, Uint8Array]>,
    ) => _websocketConnectionCls.open(url, subprotocols, headers),
  }
}

/**
 * Minimal default JSPI `open` — wraps `globalThis.WebSocket` and
 * returns a Promise<JspiConnection>. Callers wanting rejectOpen / a
 * custom ctor should use `enableWebsocketForJspi()` from `./jspi`.
 */
async function defaultJspiWebsocketOpen(
  url: string,
  subprotocols?: readonly string[],
): Promise<unknown> {
  const Ctor = (globalThis as unknown as { WebSocket?: unknown }).WebSocket as
    | (new (
        url: string,
        protocols?: string | readonly string[],
      ) => unknown)
    | undefined
  if (typeof Ctor !== 'function') {
    throw new Error(
      'wasmos:host/websocket: JSPI default open requires globalThis.WebSocket; ' +
        "pass options.WebSocket to `enableWebsocketForJspi()` if the runtime lacks one.",
    )
  }
  const ws = new Ctor(
    url,
    subprotocols && subprotocols.length > 0 ? [...subprotocols] : undefined,
  ) as {
    binaryType?: string
    addEventListener: (t: string, f: (ev: unknown) => void) => void
    removeEventListener: (t: string, f: (ev: unknown) => void) => void
    send: (d: unknown) => void
    close: (code?: number, reason?: string) => void
  }
  try {
    ws.binaryType = 'arraybuffer'
  } catch {
    /* ignore */
  }
  await new Promise<void>((res, rej) => {
    const onOpen = (): void => {
      ws.removeEventListener('open', onOpen)
      ws.removeEventListener('error', onError)
      res()
    }
    const onError = (ev: unknown): void => {
      ws.removeEventListener('open', onOpen)
      ws.removeEventListener('error', onError)
      rej(
        new Error(
          `wasmos:host/websocket: network error: ${
            ev instanceof Error ? ev.message : String(ev)
          }`,
        ),
      )
    }
    ws.addEventListener('open', onOpen)
    ws.addEventListener('error', onError)
  })
  // Return a minimal JspiConnection surface — the same shape as
  // websocket-jspi.ts produces, but without the per-connection state
  // machine (the default is intentionally bare; users wanting queue
  // semantics reach for `enableWebsocketForJspi()`).
  return {
    send: async (frame: { tag: 'text' | 'binary'; val: string | Uint8Array }) => {
      ws.send(frame.val as string | Uint8Array)
    },
    recv: () =>
      new Promise((res, rej) => {
        const onMsg = (ev: unknown): void => {
          const data =
            typeof ev === 'object' && ev !== null && 'data' in (ev as object)
              ? (ev as { data: unknown }).data
              : ev
          ws.removeEventListener('message', onMsg)
          ws.removeEventListener('close', onClose)
          ws.removeEventListener('error', onErr)
          if (typeof data === 'string') res({ tag: 'text', val: data })
          else if (data instanceof Uint8Array) res({ tag: 'binary', val: data })
          else if (data instanceof ArrayBuffer)
            res({ tag: 'binary', val: new Uint8Array(data) })
          else rej(new Error('wasmos:host/websocket: unsupported message shape'))
        }
        const onClose = (): void => {
          ws.removeEventListener('message', onMsg)
          ws.removeEventListener('close', onClose)
          ws.removeEventListener('error', onErr)
          rej(new Error('wasmos:host/websocket: connection closed'))
        }
        const onErr = (ev: unknown): void => {
          ws.removeEventListener('message', onMsg)
          ws.removeEventListener('close', onClose)
          ws.removeEventListener('error', onErr)
          rej(
            new Error(
              `wasmos:host/websocket: network error: ${
                ev instanceof Error ? ev.message : String(ev)
              }`,
            ),
          )
        }
        ws.addEventListener('message', onMsg)
        ws.addEventListener('close', onClose)
        ws.addEventListener('error', onErr)
      }),
    close: async (code?: number, reason?: string) => {
      ws.close(code, reason)
    },
  }
}

// -----------------------------------------------------------------------------
// wasmos:host/kv — Layer-1 KV primitive (in-memory reference impl).
// -----------------------------------------------------------------------------
//
// Layer-1 primitive per ADR-0004. Every JS host provides this
// interface uniformly; adapter-wasm-cm's Layer-2 continuity-KV
// profile calls in here as its underlying store. Unlike http /
// websocket the interface is purely sync (in-memory Map<> — no
// I/O), so there is no SAB / JSPI transport split; the same
// implementation works verbatim on every runtime.
//
// A module-level slot holds the active `KvProtocol` — mirrors the
// `_httpFetchImpl` pattern so callers can swap in an alternate
// backend (durable, remote, hybrid) via `setHostKvProtocol` without
// rebuilding the outer imports bundle. Default is a fresh in-memory
// instance eagerly constructed at first-use.

let _hostKvProtocol: KvProtocol | undefined

/**
 * Replace the `wasmos:host/kv` protocol implementation. Idempotent
 * — the last call wins. Pass `undefined` to reset to a fresh
 * in-memory reference implementation.
 *
 * The bundle returned by `makeHostKvImports()` reads this slot
 * fresh on each guest call, matching the `setHttpFetchImpl` pattern.
 */
export function setHostKvProtocol(protocol: KvProtocol | undefined): void {
  _hostKvProtocol = protocol
}

/** Access the currently-installed `wasmos:host/kv` protocol. Constructs
 * a fresh in-memory instance on first use if no swap has occurred. */
export function getHostKvProtocol(): KvProtocol {
  if (_hostKvProtocol === undefined) {
    _hostKvProtocol = new KvProtocol()
  }
  return _hostKvProtocol
}

/**
 * Build the `wasmos:host/kv` import bundle. Reads the module-level
 * slot fresh on each call so a post-bundle `setHostKvProtocol` swap
 * is picked up without rebuilding the outer imports.
 */
export function makeHostKvImports(): Record<string, unknown> {
  // Getters over the raw bundle so each guest call re-reads the
  // slot — matches how `_websocketConnectionCls` is exposed above.
  return {
    'create-namespace': (namespace: string) =>
      getHostKvProtocol().createNamespace(namespace),
    get: (
      namespace: string,
      key: string,
      operationId: string,
      idempotencyKey?: string,
    ) => getHostKvProtocol().get(namespace, key, operationId, idempotencyKey),
    put: (
      namespace: string,
      key: string,
      value: Uint8Array,
      operationId: string,
      idempotencyKey?: string,
    ) => getHostKvProtocol().put(namespace, key, value, operationId, idempotencyKey),
    delete: (
      namespace: string,
      key: string,
      operationId: string,
      idempotencyKey?: string,
    ) =>
      getHostKvProtocol().delete(namespace, key, operationId, idempotencyKey),
    'lookup-op': (operationId: string) =>
      getHostKvProtocol().lookupOp(operationId),
    'snapshot-namespace': (namespace: string) =>
      getHostKvProtocol().snapshotNamespace(namespace),
    'restore-namespace': (namespace: string, snapshot: Uint8Array) =>
      getHostKvProtocol().restoreNamespace(namespace, snapshot),
  }
}

// Re-export the maker used by the setter-agnostic path so callers who
// want to eagerly bind a specific KvProtocol into their own imports
// bundle (bypassing the module-level slot) can do so.
export { _makeKvImportsFromProtocol as makeKvImports }
export { KvProtocol } from './kv-protocol.js'

// -----------------------------------------------------------------------------
// wasmos:continuity/substrate — verify-active + emit-audit-event.
// -----------------------------------------------------------------------------
//
// Substrate-facing continuity interface. Backed by a `FenceGuard`
// (for `verify-active`) and an in-memory audit array (for
// `emit-audit-event`). Both are held on a `SubstrateProtocol`
// instance the caller injects via `setContinuitySubstrateProtocol`.
//
// The default protocol constructs a FenceGuard at the caller-
// unspecified zero workload-id / zero generation. Consumers wiring
// a real workload MUST replace it via `setContinuitySubstrateProtocol`
// before any guest call — otherwise verify-active reports the wrong
// generation and any handoff-time reconciliation would fail. Rather
// than instantiate a default that silently returns wrong data, the
// default protocol reports every verify-active as an internal error
// naming the missing setup step.

let _continuitySubstrateProtocol: SubstrateProtocol | undefined

/**
 * Replace the `wasmos:continuity/substrate` protocol implementation.
 * Idempotent — the last call wins. Pass `undefined` to reset to the
 * "not configured" default (whose verify-active always errors).
 */
export function setContinuitySubstrateProtocol(
  protocol: SubstrateProtocol | undefined,
): void {
  _continuitySubstrateProtocol = protocol
}

/**
 * Access the currently-installed continuity substrate protocol.
 * Constructs a "not configured" placeholder on first use if no
 * caller-supplied protocol has been installed — every method on
 * the placeholder surfaces `continuity-error::internal` naming the
 * missing setup step, so a misconfigured guest fails loudly rather
 * than silently seeing wrong generations.
 */
export function getContinuitySubstrateProtocol(): SubstrateProtocol {
  if (_continuitySubstrateProtocol === undefined) {
    _continuitySubstrateProtocol = new SubstrateProtocol({
      fence: new FenceGuard(
        _placeholderWorkloadId(),
        _placeholderGeneration(),
      ),
    })
  }
  return _continuitySubstrateProtocol
}

function _placeholderWorkloadId(): WorkloadId {
  // All-zero id — visibly a placeholder in an audit log; also lets
  // a caller assert-eq against it in tests when they DIDN'T intend
  // to configure a real workload.
  return { high: 0n, low: 0n }
}

function _placeholderGeneration(): Generation {
  return { value: 0n }
}

/**
 * Build the `wasmos:continuity/substrate` import bundle. Reads the
 * module-level slot fresh on each call so a post-bundle
 * `setContinuitySubstrateProtocol` swap is picked up without
 * rebuilding the outer imports.
 */
export function makeContinuitySubstrateImports(): Record<string, unknown> {
  return {
    'emit-audit-event': (event: unknown) =>
      // Cast: the guest hands us the WIT variant shape which matches
      // ContinuityEvent by construction; adapter-wasm-cm's Layer-2 is
      // responsible for the wire-side shape.
      getContinuitySubstrateProtocol().emitAuditEvent(
        event as Parameters<SubstrateProtocol['emitAuditEvent']>[0],
      ),
    'verify-active': () => getContinuitySubstrateProtocol().verifyActive(),
  }
}

// Re-export the maker used by the setter-agnostic path.
export { _makeSubstrateImportsFromProtocol as makeSubstrateImports }
export { SubstrateProtocol } from './continuity-protocol.js'
export { FenceError, FenceGuard, type FenceState } from './continuity-fence.js'

// -----------------------------------------------------------------------------
// wasmos:continuity/kv — Layer-2 continuity-KV profile.
// -----------------------------------------------------------------------------
//
// Guest-facing profile that translates the primitive's outcomes
// into `EffectStatus::Indeterminate` at the higher layer. Backed
// by a `ContinuityKvProtocol` which itself delegates to a
// `KvProtocol` — the default binds the profile to the module-level
// `wasmos:host/kv` primitive so a caller who registers a single
// primitive automatically gets a coherent profile view of the same
// store.

let _continuityKvProtocol: ContinuityKvProtocol | undefined

/**
 * Replace the `wasmos:continuity/kv` profile protocol. Idempotent
 * — pass `undefined` to reset to the default (bound to the
 * currently-installed host-KV primitive).
 */
export function setContinuityKvProtocol(
  protocol: ContinuityKvProtocol | undefined,
): void {
  _continuityKvProtocol = protocol
}

/**
 * Access the currently-installed continuity KV profile protocol.
 * Constructs a default on first use bound to the shared
 * `wasmos:host/kv` primitive — swap either the profile or the
 * primitive via the corresponding setter to reconfigure.
 */
export function getContinuityKvProtocol(): ContinuityKvProtocol {
  if (_continuityKvProtocol === undefined) {
    _continuityKvProtocol = new ContinuityKvProtocol({
      kv: getHostKvProtocol(),
    })
  }
  return _continuityKvProtocol
}

/**
 * Build the `wasmos:continuity/kv` import bundle. Reads the
 * module-level slot fresh on each call so a post-bundle
 * `setContinuityKvProtocol` swap is picked up without rebuilding
 * the outer imports.
 */
export function makeContinuityKvImports(): Record<string, unknown> {
  return {
    'create-namespace': (namespace: string) =>
      getContinuityKvProtocol().createNamespace(namespace),
    apply: (op: unknown) =>
      getContinuityKvProtocol().apply(
        op as Parameters<ContinuityKvProtocol['apply']>[0],
      ),
    'lookup-op': (opId: string) => getContinuityKvProtocol().lookupOp(opId),
  }
}

// Re-export the maker used by the setter-agnostic path.
export { _makeContinuityKvImportsFromProtocol as makeContinuityKvImportsBound }
export { ContinuityKvProtocol } from './continuity-protocol.js'
