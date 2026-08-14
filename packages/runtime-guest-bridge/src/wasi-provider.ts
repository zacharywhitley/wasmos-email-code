/**
 * WASI byte-frame provider factory.
 *
 * Adapts `@tegmentum/wasi-polyfill`'s per-interface plugin
 * implementations onto the tagged byte-frame provider protocol the
 * `--role runtime-guest` emitter expects. The two protocols meet in
 * the middle:
 *
 * - The polyfill's `PluginInstance.getImports()` returns a flat
 *   `Record<string, Function>` keyed by canonical-ABI WIT names
 *   (`get-environment`, `[method]descriptor.read-via-stream`,
 *   `[resource-drop]descriptor`, …), each function accepting +
 *   returning native JS values that match the WIT signature.
 *
 * - The emitter's `registerHostProviders(driver, impls)` looks up
 *   `impls[iface][key]` from within a byte-frame router that handles
 *   all wire encoding/decoding, and dispatches by WIT function index
 *   (not by name) — the emitter statically knows the WIT function
 *   list at bindings-generation time. Two key shapes coexist:
 *   freestanding funcs sit under their `safeIdent` name
 *   (`getEnvironment`); resource-op funcs sit under their WIT flat
 *   form verbatim (`"[method]input-stream.read"`,
 *   `"[constructor]session"`, `"[static]counter.reset-all"`) — 1:1
 *   with what the polyfill returns.
 *
 * Bridging is therefore a shape shuffle: fetch imports from the
 * polyfill, rekey freestanding names from kebab-case to
 * `safeIdent`-style lowerCamelCase, pass resource-op names through
 * verbatim, and hand the result to `registerHostProviders`. The wire
 * encoding is entirely inlined into the generated `.mjs` — this
 * package deliberately does not ship its own copy of the codec.
 *
 * # Resource-drop
 *
 * `[resource-drop]<res>` entries the polyfill exposes are NOT wired
 * into the router: the runtime-guest handles `resource.drop`
 * internally via `synthesize_resource_drop_trampoline`, so the drop
 * never reaches the host-provider dispatch. Two observation surfaces
 * on the runtime side would let the bridge invoke the per-plugin drop
 * — a `HostFuncCallback` hook fired after
 * `CanonResourceRegistry::drop_own`, or a driver-level
 * `registerImportedResourceDropObserver` API on the runtime-guest JS
 * loader. Neither exists today (see
 * `wasm-cm/crates/wasmcm-runtime/src/lib.rs::synthesize_resource_drop_trampoline`
 * and the JS driver surface in
 * `wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-guest-loader.d.mts`),
 * so this bridge:
 *
 *   1. Captures every `[resource-drop]<res>` entry the polyfill
 *      exposes in {@link BuildWasiImplsResult.dropDispatchers} — a
 *      structured `interface → resourceName → dropFn` map that is the
 *      SEAM a future runtime callback will call.
 *   2. Ships two helpers, {@link disposeImportedResource} (single
 *      handle, the callback shape) and
 *      {@link disposeAllImportedResources} (shutdown-time bulk
 *      cleanup), so callers can drive drop cleanup manually today
 *      even without a per-drop hook.
 *   3. Keeps the flat {@link BuildWasiImplsResult.droppedResourceOps}
 *      audit list for back-compat; new code should prefer
 *      `dropDispatchers`.
 *
 * Until the runtime exposes an observer, long-running components that
 * accumulate imported resource handles (file descriptors, sockets,
 * WebGPU buffers) leak host-side state on every canonical
 * `resource.drop`. Best a caller can do today is invoke
 * {@link disposeAllImportedResources} at instance teardown.
 *
 * Not included in v0.1:
 *
 * - `async` polyfill implementations (the sync driver awaits a
 *   synchronous frame back from the router; JSPI-mode drivers accept
 *   Promises but the emitter is sync-shaped in v0.1).
 * - Interface-name aliasing across polyfill jco-vs-non-jco modes.
 *   This bridge always requests non-jco imports so raw u32 resource
 *   handles cross the boundary as u32s.
 */

import {
  createPolicy,
  createPolyfill,
  type Polyfill,
} from "@tegmentum/wasi-polyfill/wasip2";
import { cliPlugins } from "@tegmentum/wasi-polyfill/wasip2/plugins/cli";
import { clocksPlugins } from "@tegmentum/wasi-polyfill/wasip2/plugins/clocks";
import { filesystemPlugins } from "@tegmentum/wasi-polyfill/wasip2/plugins/filesystem";
import { ioPlugins } from "@tegmentum/wasi-polyfill/wasip2/plugins/io";
import { randomPlugins } from "@tegmentum/wasi-polyfill/wasip2/plugins/random";
import { parseWitFlatName, safeIdent } from "./naming.js";
import {
  wrapResultReturningFn,
  RESULT_SHAPE_ADAPTERS,
  type ResultErrorShape,
} from "./result-shape-adapter.js";

/**
 * The `impls` argument shape expected by the emitter's
 * `registerHostProviders(driver, impls)`. Outer key is a full WIT
 * interface name with version (`wasi:cli/environment@0.2.6`); inner
 * key is either a `safeIdent`-cased function name (`getEnvironment`)
 * for freestanding funcs, or the WIT flat form verbatim for
 * resource ops (`"[method]input-stream.read"`,
 * `"[constructor]session"`, `"[static]counter.reset-all"`).
 */
export type WasiImpls = Record<string, Record<string, (...args: unknown[]) => unknown>>;

/**
 * Structured index of the per-plugin `[resource-drop]<res>` functions
 * the polyfill exposed. Outer key is the full WIT interface string
 * (`wasi:filesystem/types@0.2.6`); inner key is the WIT resource name
 * (`descriptor`, `input-stream`, `tcp-socket`). The value is the
 * polyfill's `(handle: number) => void` cleanup fn — safe to call
 * exactly once per live handle.
 *
 * The runtime does not invoke these today; a caller wires them up
 * itself via {@link disposeImportedResource} /
 * {@link disposeAllImportedResources}. See the module docstring for
 * the wasm-cm gap this closes on the JS side.
 */
export type DropDispatchers = Record<
  string,
  Record<string, (handle: number) => void>
>;

/**
 * Result of a {@link buildWasiImpls} call.
 */
export interface BuildWasiImplsResult {
  /** The impls object to feed into the emitter's `registerHostProviders`. */
  impls: WasiImpls;
  /**
   * Interface strings that were requested but the polyfill could not
   * supply (missing plugin, or policy-denied when `throwOnDenied`/
   * `throwOnMissing` are false).
   */
  missing: string[];
  /** Interface strings denied by the polyfill's active policy. */
  denied: string[];
  /**
   * Structured `interface → resourceName → dropFn` index of every
   * `[resource-drop]<res>` function the polyfill exposed. The
   * runtime-guest's `synthesize_resource_drop_trampoline` does not
   * (yet) call back to the host on drop, so callers looking to
   * release backing state (file descriptors, sockets, GPU buffers)
   * drive this themselves — see {@link disposeImportedResource} +
   * {@link disposeAllImportedResources}.
   */
  dropDispatchers: DropDispatchers;
  /**
   * @deprecated Prefer {@link dropDispatchers}. Kept as a flat
   * `"<interface>::<flatName>"` audit list for back-compat and
   * grep-friendliness. Includes rare `[resource-new]` /
   * `[resource-rep]` entries which never appear in `dropDispatchers`.
   */
  droppedResourceOps: string[];
}

/**
 * Options for {@link buildWasiImpls}.
 */
export interface BuildWasiImplsOptions {
  /**
   * If true, throw when an interface has no registered plugin. When
   * false (default) the interface joins `missing` and is omitted
   * from `impls`. Callers should still pass every declared import
   * into `driver.instantiateWithImports` — an unrouted provider
   * handle stub can be minted with {@link makeMissingImpl}.
   */
  throwOnMissing?: boolean;
  /**
   * If true, throw when the polyfill's policy denies an interface.
   * When false (default) the interface joins `denied` and is omitted.
   */
  throwOnDenied?: boolean;
}

/**
 * Build the `impls` object that satisfies the emitter's
 * `registerHostProviders(driver, impls)` call for a runtime-guest
 * component's WASI imports.
 *
 * ```ts
 * import { createPolyfill, createSafePolicy } from "@tegmentum/wasi-polyfill/wasip2";
 * import { buildWasiImpls } from "@wasmos/runtime-guest-bridge";
 * import { registerHostProviders } from "./my-component.runtime-guest.mjs";
 *
 * const polyfill = createPolyfill({ policy: createSafePolicy() });
 * const { impls } = await buildWasiImpls(polyfill, [
 *   "wasi:cli/environment@0.2.6",
 *   "wasi:clocks/monotonic-clock@0.2.6",
 *   "wasi:random/random@0.2.6",
 * ]);
 * const handles = registerHostProviders(driver, impls);
 * const bindings = Object.entries(handles).map(([interfaceName, providerHandle]) => ({
 *   interfaceName, providerHandle
 * }));
 * const instance = driver.instantiateWithImports(componentHandle, bindings);
 * ```
 */
export async function buildWasiImpls(
  polyfill: Polyfill,
  interfaces: readonly string[],
  options?: BuildWasiImplsOptions,
): Promise<BuildWasiImplsResult> {
  const throwOnMissing = options?.throwOnMissing ?? false;
  const throwOnDenied = options?.throwOnDenied ?? false;

  // Non-jco mode so raw u32 resource handles cross the boundary as
  // u32s. The runtime-guest wire tags Own/Borrow as u32 handles; the
  // jco resource-class bridge would wrap them into JS class instances
  // the emitter's `_asOwn`/`_asBorrow` decoders would reject.
  const result = await polyfill.getImports(
    interfaces.map(parseIfaceString),
    { jcoCompat: false, throwOnMissing, throwOnDenied },
  );

  // Build a `<polyfill-key> -> <caller-requested-string>` translation
  // table so downstream `impls` are keyed by whatever the caller
  // passed in `interfaces` — matching what the emitter-generated
  // `registerHostProviders` looks up. The polyfill's
  // `formatInterfaceString` shortens `wasi:random/random@0.2.9` to
  // `wasi:random@0.2.9` (interface name == package base name), but the
  // emitter always keys by the full `pkg/name@ver` form the wit-parser
  // produces. Without this translation `impls["wasi:random/random@..."]`
  // is `undefined`, the router's typeof-function check falls through,
  // and the guest traps at the first `getRandomBytes` call with a
  // message that surfaces up the CM-dispatch chain as an opaque
  // `[object Object]` (the missing-impl Error's `.message` gets
  // stringified away somewhere between the JSPI-Suspending frame and
  // the host-error write). Bug-symmetric to the emitter's own long-
  // form key expectation.
  const requestedByPolyfillKey = new Map<string, string>();
  for (const requested of interfaces) {
    const parsed = parseIfaceString(requested);
    // Polyfill's short-form ("wasi:random@0.2.9") or long-form
    // ("wasi:random/insecure@0.2.9") key — depends on iface.name ==
    // package base name.
    const polyfillKey = formatInterfaceString(parsed);
    requestedByPolyfillKey.set(polyfillKey, requested);
    // Also register the long form as a self-alias so a caller who
    // requested the short form still gets a lookup hit.
    const longForm = `${parsed.package}/${parsed.name}@${parsed.version}`;
    if (!requestedByPolyfillKey.has(longForm)) {
      requestedByPolyfillKey.set(longForm, requested);
    }
  }

  const impls: WasiImpls = {};
  const droppedResourceOps: string[] = [];
  const dropDispatchers: DropDispatchers = {};

  for (const [polyfillKey, flatFns] of Object.entries(result.imports)) {
    const rawKey = requestedByPolyfillKey.get(polyfillKey) ?? polyfillKey;
    // Look up the per-interface `result<T,E>` wrap map — indexed by the
    // canonical `pkg:ns/name` prefix so a 0.2.6 caller and a 0.2.9
    // caller share the same table. Undefined for interfaces whose
    // polyfill impls already return the emitter-expected
    // `{tag,val}` shape directly (wasi:filesystem/types, etc.).
    const wrapMap = pickResultShapeAdapter(rawKey);
    const routedFns: Record<string, (...args: unknown[]) => unknown> = {};
    for (const [flatName, fn] of Object.entries(flatFns)) {
      if (typeof fn !== "function") continue;
      const shape = parseWitFlatName(flatName);
      const rawFn = fn as (...args: unknown[]) => unknown;
      switch (shape.kind) {
        case "free": {
          // Freestanding: rekey kebab-case → lowerCamelCase to match
          // the emitter's `safe_ident`-keyed `_impl.<name>(…)` router
          // dispatch on freestanding cases.
          const errShape = wrapMap?.[flatName];
          routedFns[safeIdent(shape.witName)] = errShape
            ? wrapResultReturningFn(rawFn, errShape)
            : rawFn;
          break;
        }
        case "method":
        case "static":
        case "constructor": {
          // Resource ops: pass through under their WIT flat name
          // verbatim (`[method]input-stream.read`,
          // `[constructor]session`, `[static]counter.reset-all`).
          // The emitter's router looks these up under the same
          // bracket-quoted key.
          const errShape = wrapMap?.[flatName];
          routedFns[flatName] = errShape
            ? wrapResultReturningFn(rawFn, errShape)
            : rawFn;
          break;
        }
        case "resource-drop": {
          // Captured for host-driven cleanup — the runtime handles
          // `resource.drop` via `synthesize_resource_drop_trampoline`
          // internally and does not (yet) notify the host. See the
          // module docstring for the wasm-cm gap.
          const perIface = dropDispatchers[rawKey] ?? {};
          perIface[shape.resource] = fn as (handle: number) => void;
          dropDispatchers[rawKey] = perIface;
          droppedResourceOps.push(`${rawKey}::${flatName}`);
          break;
        }
        case "resource-new":
        case "resource-rep":
          // Extremely rare on the import side; not part of any
          // known DuckLink / wasi:io / wasi:filesystem surface today.
          // Record for audit; if a plugin exposes them the caller
          // sees the entry and can decide.
          droppedResourceOps.push(`${rawKey}::${flatName}`);
          break;
      }
    }
    impls[rawKey] = routedFns;
  }

  return {
    impls,
    missing: result.missing.map(formatInterfaceString),
    denied: result.denied.map(formatInterfaceString),
    dropDispatchers,
    droppedResourceOps,
  };
}

/**
 * Invoke the polyfill's `[resource-drop]<resourceName>` cleanup for a
 * single handle on the named interface. The exact seam a future
 * runtime-side "guest dropped an imported resource" callback would
 * call once wasm-cm exposes it — see the module docstring.
 *
 * No-ops when `dispatchers` has no entry for the tuple (an imported
 * resource whose polyfill did not expose a drop hook, or an interface
 * that was requested but never loaded). Errors from the drop fn
 * bubble to the caller — a plugin's drop that throws is a bug worth
 * surfacing rather than swallowing at the seam.
 *
 * Returns `true` iff a dispatcher was found and invoked (regardless
 * of whether the drop itself returned or threw).
 *
 * ```ts
 * const { impls, dropDispatchers } = await buildWasiImpls(polyfill, [...]);
 * // …later, on a manual drop from the host side:
 * disposeImportedResource(
 *   dropDispatchers,
 *   "wasi:filesystem/types@0.2.6",
 *   "descriptor",
 *   handle,
 * );
 * ```
 */
export function disposeImportedResource(
  dispatchers: DropDispatchers,
  interfaceName: string,
  resourceName: string,
  handle: number,
): boolean {
  const perIface = dispatchers[interfaceName];
  if (!perIface) return false;
  const fn = perIface[resourceName];
  if (!fn) return false;
  fn(handle >>> 0);
  return true;
}

/**
 * Live-handle inventory keyed the same shape as {@link DropDispatchers}:
 * `interfaceName → resourceName → iterable of live u32 handles`.
 * Callers that track their own per-resource handle tables (typically
 * via {@link createHandleTable}) hand the table's live handles here
 * at instance teardown.
 */
export type LiveImportedHandles = Record<
  string,
  Record<string, Iterable<number>>
>;

/**
 * Result of a {@link disposeAllImportedResources} call — a summary
 * the caller can log or assert on.
 */
export interface DisposeAllResult {
  /** Number of individual drop invocations that returned successfully. */
  dropped: number;
  /**
   * Non-fatal drop failures, oldest first. Failures do NOT abort the
   * sweep — a leaky plugin drop should not block the rest of the
   * shutdown. Each entry captures enough context to identify the
   * offending drop.
   */
  errors: Array<{
    interfaceName: string;
    resourceName: string;
    handle: number;
    error: unknown;
  }>;
  /**
   * `<interface>::<resource>::<handle>` tuples for which no
   * dispatcher was registered — the polyfill did not expose a
   * `[resource-drop]<res>` for that resource. Rare in practice; recorded
   * so a leak can be traced to a specific plugin.
   */
  unhandled: string[];
}

/**
 * Bulk drop-cleanup helper for instance teardown. Walks `live`,
 * looks each `(interface, resource, handle)` up in `dispatchers`, and
 * invokes the drop fn once per handle. Drop failures are captured on
 * the return value but never abort the sweep — the goal at teardown
 * is a best-effort release of every backing resource, not fail-fast.
 *
 * Intended pairing with the host's own {@link createHandleTable}s:
 * a caller that keeps a `Map<resourceName, HandleTable<T>>` per
 * interface can enumerate `table.entries()` to feed `live` at
 * shutdown.
 *
 * ```ts
 * disposeAllImportedResources(dropDispatchers, {
 *   "wasi:filesystem/types@0.2.6": {
 *     descriptor: Array.from(descriptors.entries(), ([h]) => h),
 *   },
 *   "wasi:io/streams@0.2.6": {
 *     "input-stream": inputHandles,
 *     "output-stream": outputHandles,
 *   },
 * });
 * ```
 */
export function disposeAllImportedResources(
  dispatchers: DropDispatchers,
  live: LiveImportedHandles,
): DisposeAllResult {
  let dropped = 0;
  const errors: DisposeAllResult["errors"] = [];
  const unhandled: string[] = [];
  for (const [interfaceName, perIface] of Object.entries(live)) {
    for (const [resourceName, handles] of Object.entries(perIface)) {
      const dispatcher = dispatchers[interfaceName]?.[resourceName];
      for (const raw of handles) {
        const handle = raw >>> 0;
        if (!dispatcher) {
          unhandled.push(`${interfaceName}::${resourceName}::${handle}`);
          continue;
        }
        try {
          dispatcher(handle);
          dropped++;
        } catch (error) {
          errors.push({ interfaceName, resourceName, handle, error });
        }
      }
    }
  }
  return { dropped, errors, unhandled };
}

/**
 * Parse a WIT interface string like `wasi:cli/environment@0.2.6` into
 * the shape the wasi-polyfill `getImports` expects. Duplicates the
 * polyfill's own parser to keep this package's type surface narrow
 * (the polyfill's `parseInterfaceString` isn't re-exported at the
 * runtime entry point on every version).
 */
function parseIfaceString(str: string): {
  package: string;
  name: string;
  version: string;
} {
  const match = str.match(/^([^/@:]+:[^/@]+)(?:\/([^@]+))?@(.+)$/);
  if (!match) {
    throw new Error(
      `runtime-guest-bridge: invalid WIT interface string '${str}' (expected 'pkg:ns/iface@ver')`,
    );
  }
  const [, pkg, name, version] = match;
  return {
    package: pkg!,
    name: name ?? pkg!.split(":")[1]!,
    version: version!,
  };
}

function formatInterfaceString(iface: {
  package: string;
  name: string;
  version: string;
}): string {
  const baseName = iface.package.split(":")[1];
  if (iface.name === baseName) return `${iface.package}@${iface.version}`;
  return `${iface.package}/${iface.name}@${iface.version}`;
}

/**
 * Look up the per-interface `result<T,E>` wrap map for a caller-facing
 * interface key like `wasi:io/streams@0.2.9`. The map is keyed by the
 * version-less `pkg:ns/name` prefix so a 0.2.6 caller and a 0.2.9 caller
 * share the same table — the wire shape does not shift between wasi
 * 0.2.x patch releases in ways the wrap cares about.
 *
 * Returns `undefined` when no entry exists — the vast majority of WASI
 * interfaces are already emitter-shape-compatible (bare values through
 * the impl seam, no throwing) and require no wrap.
 */
function pickResultShapeAdapter(
  interfaceKey: string,
): Readonly<Record<string, ResultErrorShape>> | undefined {
  // Strip the `@0.2.x` suffix (if any) so we match by canonical prefix.
  const at = interfaceKey.lastIndexOf("@");
  const prefix = at >= 0 ? interfaceKey.slice(0, at) : interfaceKey;
  return RESULT_SHAPE_ADAPTERS[prefix];
}

/**
 * Register a stub provider that raises a targeted error for every
 * call reaching an interface that has no host implementation. Useful
 * when a component imports WASI interfaces the host has deliberately
 * chosen not to satisfy — feeds a `providerHandle` into
 * `instantiateWithImports` so the guest still parses, but surfaces a
 * legible error on the actual call rather than a link-time failure.
 */
export function registerMissingImpl(
  driver: {
    registerHostProvider(name: string, funcCount: number): number;
    registerRouter(
      handle: number,
      cb: (funcIdx: number, args: Uint8Array) => Uint8Array,
    ): void;
  },
  interfaceName: string,
  funcCount: number,
): number {
  const handle = driver.registerHostProvider(interfaceName, funcCount);
  driver.registerRouter(handle, (funcIdx) => {
    throw new Error(
      `runtime-guest-bridge: interface '${interfaceName}' has no host implementation ` +
        `(funcIdx=${funcIdx}). Register a provider before invoking the export that ` +
        `reaches it, or configure the polyfill to supply it.`,
    );
  });
  return handle;
}

/**
 * @deprecated Kept for narrative parity with the codebase's naming
 * conventions. Prefer {@link registerMissingImpl}; this alias will be
 * removed before v1.0.
 */
export const makeMissingImpl = registerMissingImpl;

/**
 * The wasip2 interface set every DuckLink-shaped wasip2 component
 * imports today, tagged at the wasi 0.2.6 revision the current
 * ducklink WIT source declares. Kept centralised here so callers
 * without a specific version constraint have one obvious default —
 * but the bridge does NOT own the exhaustive list either: a caller
 * driving a component built against a different wasi tag (e.g. an
 * older `ducklink_core.wasm` that still imports `@0.2.9`) passes
 * the full interface set via
 * {@link CreateWasiProvidersOptions.interfaces}.
 */
const DEFAULT_WASI_INTERFACES: readonly string[] = [
  "wasi:cli/environment@0.2.6",
  "wasi:cli/stdout@0.2.6",
  "wasi:cli/stderr@0.2.6",
  "wasi:cli/stdin@0.2.6",
  "wasi:cli/exit@0.2.6",
  "wasi:filesystem/preopens@0.2.6",
  "wasi:filesystem/types@0.2.6",
  "wasi:io/streams@0.2.6",
  "wasi:io/poll@0.2.6",
  "wasi:io/error@0.2.6",
  "wasi:clocks/wall-clock@0.2.6",
  "wasi:clocks/monotonic-clock@0.2.6",
  "wasi:random/random@0.2.6",
];

/**
 * Options for {@link createWasiProviders}.
 *
 * The design here is "caller owns the polyfill" (option 2c from the
 * F1 boot-unblock notes): callers that need control over which
 * plugins are registered, which policy governs allow/deny, or which
 * plugin implementations back each interface, construct a
 * {@link Polyfill} themselves and pass it in via `polyfill`. The
 * bridge does not silently mint a new polyfill in that path — an
 * empty polyfill (no plugins registered) yields empty impls, and a
 * component boot fails legibly with `missing` interfaces.
 *
 * For the common "one-shot bootstrap" case where a caller doesn't
 * care to hand-configure a polyfill, {@link createStandardPolyfill}
 * builds one with the standard plugin bundle
 * (cli/filesystem/io/clocks/random) registered against a
 * memory-backed filesystem + a caller-supplied preopens/environment
 * config. Pair with `createWasiProviders({ polyfill })` for the
 * two-line boot.
 */
export interface CreateWasiProvidersOptions {
  /**
   * The polyfill instance to source per-interface impls from. When
   * omitted, {@link createStandardPolyfill} builds a default one with
   * the standard plugin bundle — use `filesystem` + `environment`
   * below to configure it. Pass a caller-constructed polyfill when
   * you need control over which plugins, policy, or implementations
   * back the boot.
   */
  polyfill?: Polyfill;
  /**
   * Fully-qualified WIT interface strings the caller wants impls for
   * (`wasi:cli/environment@0.2.6`, `wasi:sockets/tcp@0.2.9`, …). The
   * polyfill's plugin registry decides whether each interface is
   * available — the version-agnostic matcher resolves any 0.2.x tag
   * against a plugin registered at 0.2.0, so a caller can query
   * `@0.2.9` names for a wasm built against the older wasi
   * revision without changing plugin registrations. Defaults to the
   * current DuckLink-shaped set at {@link DEFAULT_WASI_INTERFACES}
   * when omitted.
   */
  interfaces?: readonly string[];
  /**
   * Filesystem policy configuration — read only when `polyfill` is
   * NOT supplied, since the bridge builds the default polyfill for
   * you. `preopens` are declared preopened directories the guest
   * sees on boot (typically `[{ path: "/" }]` for an in-memory
   * root); `mkdirs` pre-creates directories inside the preopens so
   * an idempotent component boot doesn't trap on a missing dir.
   */
  filesystem?: {
    preopens?: Array<{ path: string }>;
    mkdirs?: string[];
  };
  /**
   * Environment variables to expose to the guest through
   * `wasi:cli/environment`. Only used when `polyfill` is NOT
   * supplied. Empty by default; the DuckLink demo's plain-query
   * path does not exercise env vars.
   */
  environment?: Record<string, string>;
}

/**
 * Options for {@link createStandardPolyfill}. Mirrors the
 * `filesystem` / `environment` shape from
 * {@link CreateWasiProvidersOptions} — the two are meant to compose
 * cleanly at the callsite.
 */
export interface CreateStandardPolyfillOptions {
  filesystem?: {
    preopens?: Array<{ path: string }>;
    mkdirs?: string[];
  };
  environment?: Record<string, string>;
}

/**
 * Build a wasi-polyfill instance with the standard plugin bundle
 * registered — the smallest set that satisfies a generic wasip2
 * component's wasi:cli / wasi:filesystem / wasi:io / wasi:clocks /
 * wasi:random imports through in-memory / virtual backends.
 *
 * Prefer this factory over hand-constructing a polyfill unless you
 * need a non-standard bundle (extra plugins, a custom policy, or a
 * plugin implementation swap) — in that case build the polyfill
 * yourself and pass it via `createWasiProviders({ polyfill })`.
 *
 * Uses STATIC top-level imports for the wasi-polyfill entry point and
 * each plugin sub-path (`@tegmentum/wasi-polyfill/wasip2/plugins/*`).
 * Variable-held dynamic-import specifiers cannot be statically
 * analyzed by Vite (or any bundler), so a previous
 * `import(`…/${plugin}`)` shape only resolved under pnpm-workspace
 * flattening and broke under Vite + npm `file:` links. Static imports
 * make the specifier a first-class module reference every bundler can
 * rewrite into a browser-resolvable URL, at the cost of eagerly
 * loading the full standard bundle for every consumer — that matches
 * the "standard" in the name; consumers wanting a leaner surface
 * assemble their own polyfill and skip this factory.
 *
 * ```ts
 * import { createStandardPolyfill, createWasiProviders } from "@wasmos/runtime-guest-bridge";
 *
 * const polyfill = await createStandardPolyfill({
 *   filesystem: { preopens: [{ path: "/" }], mkdirs: ["/.duckdb"] },
 * });
 * const impls = await createWasiProviders({ polyfill, interfaces: [...] });
 * ```
 */
export async function createStandardPolyfill(
  options: CreateStandardPolyfillOptions = {},
): Promise<Polyfill> {
  // Allow all interfaces + fold caller filesystem/env config into the
  // policy so the plugin instances pick them up on first
  // `getImports`. The bridge does not attempt to validate — a wrong
  // shape surfaces legibly on first boot.
  const policy = createPolicy({
    defaultAllow: true,
    preopens: options.filesystem?.preopens,
    mkdirs: options.filesystem?.mkdirs,
    env: options.environment,
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
  } as any);
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const polyfill = createPolyfill({ policy } as any);

  // Register the standard plugin bundle. Each plugin advertises a
  // package/name/version; the polyfill's version-agnostic resolver
  // handles callers who query at a different 0.2.x tag.
  for (const plugin of [
    ...cliPlugins,
    ...filesystemPlugins,
    ...ioPlugins,
    ...clocksPlugins,
    ...randomPlugins,
  ]) {
    polyfill.registerPlugin(plugin);
  }

  // Kept async so the public signature is stable for callers that
  // already `await createStandardPolyfill(...)`. The body is now
  // synchronous work — no I/O happens on this path.
  return polyfill;
}

/**
 * One-shot convenience for the common "boot a wasip2 component with
 * a stock WASI surface" case. Combines the polyfill instantiation +
 * {@link buildWasiImpls} into a single async call the demo layer
 * awaits before feeding the impls into the emitter's
 * `registerHostProviders`.
 *
 * When `polyfill` is supplied the bridge uses it verbatim; otherwise
 * it delegates to {@link createStandardPolyfill} with the
 * `filesystem` + `environment` options passed through.
 *
 * The returned impls cover every requested WASI interface; the
 * polyfill's own resource-context tracks per-plugin resource
 * lifetimes. Freestanding funcs come through under `safeIdent` keys;
 * resource ops (`[method]…`, `[constructor]…`, `[static]…`) come
 * through under their WIT flat name verbatim.
 *
 * ```ts
 * import { createStandardPolyfill, createWasiProviders } from "@wasmos/runtime-guest-bridge";
 *
 * const polyfill = await createStandardPolyfill({
 *   filesystem: { preopens: [{ path: "/" }], mkdirs: ["/.duckdb"] },
 * });
 * const wasiImpls = await createWasiProviders({
 *   polyfill,
 *   interfaces: [
 *     "wasi:cli/environment@0.2.9",
 *     "wasi:io/streams@0.2.9",
 *     // …
 *   ],
 * });
 * const impls = { ...wasiImpls, ...duckdbStubImpls };
 * const handles = registerHostProviders(driver, impls);
 * ```
 */
export async function createWasiProviders(
  options: CreateWasiProvidersOptions = {},
): Promise<WasiImpls> {
  const { impls } = await createWasiProvidersWithLifecycle(options);
  return impls;
}

/**
 * Bundle returned by {@link createWasiProvidersWithLifecycle} — the
 * shape a caller wanting host-side imported-resource cleanup asks for.
 * Superset of what {@link createWasiProviders} returns: adds the
 * `dropDispatchers` seam so a caller can drive
 * {@link disposeImportedResource} /
 * {@link disposeAllImportedResources} at shutdown, and re-exposes the
 * `missing` / `denied` lists so an audit callsite sees them without a
 * second `buildWasiImpls` pass.
 */
export interface CreateWasiProvidersLifecycle {
  impls: WasiImpls;
  dropDispatchers: DropDispatchers;
  missing: string[];
  denied: string[];
}

/**
 * Same one-shot boot as {@link createWasiProviders}, but returns the
 * full lifecycle bundle instead of a raw impls object. Prefer this
 * over {@link createWasiProviders} when the caller intends to release
 * imported resources at instance teardown — the impls spread into an
 * emitter's `registerHostProviders` is unchanged, but the extra keys
 * give a shutdown path.
 */
export async function createWasiProvidersWithLifecycle(
  options: CreateWasiProvidersOptions = {},
): Promise<CreateWasiProvidersLifecycle> {
  const polyfill =
    options.polyfill ??
    (await createStandardPolyfill({
      filesystem: options.filesystem,
      environment: options.environment,
    }));
  const interfaces = options.interfaces ?? DEFAULT_WASI_INTERFACES;
  // Suppress `missing` and `denied` — a component boot happily
  // proceeds when a wasi interface it does not import is absent
  // from the impls map, and the callsite can inspect the returned
  // impls before feeding them into `registerHostProviders` if it
  // wants a stricter check.
  const { impls, dropDispatchers, missing, denied } = await buildWasiImpls(
    polyfill,
    interfaces,
    { throwOnMissing: false, throwOnDenied: false },
  );
  return { impls, dropDispatchers, missing, denied };
}
