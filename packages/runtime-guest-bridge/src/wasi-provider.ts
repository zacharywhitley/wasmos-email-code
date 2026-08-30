/**
 * WASI byte-frame provider factory.
 *
 * Adapts `@wasmos/wasi-plugins`'s per-interface plugin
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
 * never reaches the host-provider dispatch. As of the nm3 landing
 * (wasm-cm commit `b633bc5` + wit-js-bindgen commit `e1b2a29`) the
 * runtime fires a per-instance observer after `drop_own_by` succeeds,
 * and the JS driver exposes that observer as
 * {@link RuntimeGuestDriver.onImportedResourceDrop} — the seam every
 * older revision of this file was written against.
 *
 * The bridge closes the loop in three cooperating pieces:
 *
 *   1. {@link buildWasiImpls} captures every polyfill
 *      `[resource-drop]<res>` entry into
 *      {@link BuildWasiImplsResult.dropDispatchers}, a structured
 *      `interface → resourceName → dropFn` map.
 *   2. {@link wireDropDispatchers} auto-wires that map into the
 *      driver's `onImportedResourceDrop` — one observer per (iface,
 *      resource) pair, fire-and-forget, with an unregister thunk
 *      returned for deterministic teardown. This is the recommended
 *      consumer of `dropDispatchers` on drivers that expose the nm3
 *      observer method; older builds surface a legible diagnostic.
 *   3. {@link disposeImportedResource} + {@link disposeAllImportedResources}
 *      remain for callers that want to drive drop cleanup manually
 *      (a host-side revoke, a shutdown sweep) without waiting for the
 *      guest's `canon.resource.drop`.
 *
 * The flat {@link BuildWasiImplsResult.droppedResourceOps} audit list
 * is kept for back-compat; new code should prefer `dropDispatchers`
 * (and, on nm3+ drivers, {@link wireDropDispatchers}).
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
  createCliPlugin,
  createClocksPlugin,
  createFilesystemPlugin,
  createIoPlugin,
  createRandomPlugin,
  type PluginBundle,
  type PolicyConfig,
  type Polyfill,
} from "@wasmos/wasi-plugins";
import type { RuntimeGuestDriver } from "./driver-types.js";
import { parseWitFlatName, safeIdent } from "./naming.js";
import {
  type ImportResultShapes,
  pickWrapShape,
  wrapResultReturningFn,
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
  /**
   * FU-4 Path B: the `IMPORT_RESULT_SHAPES` export of the
   * runtime-guest binding this impls object will feed. When passed,
   * the throws-on-error wrap decision keys off the emitter's declared
   * contract — a fn is wrapped iff the emitter marked its return as
   * `result<T,E>` AND its interface is throws-on-error-adapted
   * (currently just `wasi:io/streams`). When omitted, the bridge
   * falls back to structural inference (wrap every fn in an adapted
   * interface minus the hand-maintained per-fn exclusion list) — the
   * pre-Path-B behavior, preserved for bindings that were emitted
   * before the export existed.
   */
  resultShapes?: ImportResultShapes;
}

/**
 * Build the `impls` object that satisfies the emitter's
 * `registerHostProviders(driver, impls)` call for a runtime-guest
 * component's WASI imports.
 *
 * ```ts
 * import { createPolyfill, createSafePolicy } from "@wasmos/wasi-plugins";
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
  const resultShapes = options?.resultShapes;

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
    const routedFns: Record<string, (...args: unknown[]) => unknown> = {};
    for (const [flatName, fn] of Object.entries(flatFns)) {
      if (typeof fn !== "function") continue;
      const shape = parseWitFlatName(flatName);
      const rawFn = fn as (...args: unknown[]) => unknown;
      // Wrap decision — two modes, gated on whether the caller
      // threaded the runtime-guest binding's `IMPORT_RESULT_SHAPES`
      // export in via `options.resultShapes`.
      //
      // - FU-4 Path B (emitter map present): the emitter's declared
      //   return-shape contract picks the fns to wrap. Absence of
      //   an entry = not a `result<T,E>` return = no wrap. This is
      //   the preferred path — the WIT source is the truth and no
      //   per-fn or per-interface tables need updating when the
      //   contract changes.
      // - FU-4 Path A structural fallback (no emitter map): the
      //   interface's opt-in membership in `RESULT_ADAPTED_INTERFACES`
      //   minus per-fn `SHOULD_NOT_WRAP` exclusions. Kept for pre-
      //   Path-B bindings.
      //
      // Either way, fns that are already-shaped survive the wrap
      // unchanged via structural pass-through inside
      // `wrapResultReturningFn`.
      const wrapShape = pickWrapShape(rawKey, flatName, resultShapes);
      switch (shape.kind) {
        case "free": {
          // Freestanding: rekey kebab-case → lowerCamelCase to match
          // the emitter's `safe_ident`-keyed `_impl.<name>(…)` router
          // dispatch on freestanding cases.
          routedFns[safeIdent(shape.witName)] = wrapShape
            ? wrapResultReturningFn(rawFn, wrapShape)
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
          routedFns[flatName] = wrapShape
            ? wrapResultReturningFn(rawFn, wrapShape)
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
 * Options for {@link wireDropDispatchers}. Callers MUST supply
 * `resolveTypeIdx` today — the driver's introspection surface (see
 * `wasmcm_instance_introspect`'s JSON body) does not currently expose
 * a machine-readable `(interfaceName, resourceName) → typeIdx` map,
 * and the bridge deliberately does not parse the WIT-text signatures
 * to guess. The caller (who owns the component + its type layout)
 * threads the map from wherever they got the typeIdx values —
 * typically a build-time component-parsing pass, a fixture-controlled
 * shape, or a future `driver.introspect` machine-readable channel.
 */
export interface WireDropDispatchersOptions {
  /**
   * Resolve the component-level type index for the resource named by
   * `(interfaceName, resourceName)` on the instance the caller is
   * wiring. Return `undefined` to skip the pair — the disposer's
   * return records it in {@link WireDropDispatchersResult.unresolved}
   * and the sweep proceeds without aborting so a caller with a
   * partial map still wires up whatever resolves.
   *
   * The bridge never inspects the return beyond `>>> 0`-coercing
   * defined values; a resolver that returns a negative or
   * non-integer number will surface later as an
   * `onImportedResourceDrop` throw from the driver (the runtime-guest
   * catches unknown `type_idx` in its err slot).
   */
  resolveTypeIdx: (
    interfaceName: string,
    resourceName: string,
  ) => number | undefined;
  /**
   * Optional predicate: does the compiled component actually import
   * `(interfaceName, resourceName)`? Distinguishes two categories of
   * `resolveTypeIdx() === undefined`:
   *
   *   * **`isResourceImported` absent or returns `true`** — the pair is
   *     imported but the resolver couldn't produce a typeIdx (walker
   *     gap, malformed manifest). Lands in
   *     {@link WireDropDispatchersResult.unresolved} and is warn-worthy —
   *     the guest may drop this resource at runtime and no polyfill
   *     cleanup will fire.
   *   * **`isResourceImported` returns `false`** — the compiled
   *     component does not import this resource type at all. This is
   *     the componentize-js subtype case (e.g. SpiderMonkey imports
   *     `wasi:filesystem/types.descriptor` for stdio but omits
   *     `.directory-entry-stream`). The polyfill's drop dispatcher for
   *     that resource is unreachable — no observer needed. Lands in
   *     {@link WireDropDispatchersResult.notImported} and is silent by
   *     contract.
   *
   * Callers that build both from the same introspect JSON should pair
   * this with {@link buildIsResourceImportedFromIntrospect}.
   */
  isResourceImported?: (
    interfaceName: string,
    resourceName: string,
  ) => boolean;
}

/**
 * Return value of {@link wireDropDispatchers}. The `dispose` thunk
 * unregisters every observer this call installed and is idempotent;
 * `unresolved` collects `(iface, resource)` pairs the resolver could
 * not name so the caller can log or assert on partial wire-ups.
 */
export interface WireDropDispatchersResult {
  /**
   * Unregister every observer this call registered. Idempotent — a
   * second invocation is a no-op. Only touches observers this call
   * installed; observers registered by other callsites for the same
   * `(instanceHandle, typeIdx)` tuples are left alone.
   */
  dispose: () => void;
  /**
   * `(iface, resource)` pairs whose `resolveTypeIdx` returned
   * `undefined` AND which
   * {@link WireDropDispatchersOptions.isResourceImported} classified
   * as imported (or where the predicate was not supplied — every
   * undefined lands here in that legacy case). The observer was NOT
   * registered for these; a guest drop on the resource will bypass
   * the polyfill's cleanup. Warn-worthy.
   */
  unresolved: Array<{ interfaceName: string; resourceName: string }>;
  /**
   * `(iface, resource)` pairs whose
   * {@link WireDropDispatchersOptions.isResourceImported} returned
   * `false` — the compiled component doesn't import this resource
   * type, so no observer is needed. Silent by contract; surfaced here
   * for diagnostic completeness (a caller can log at debug level to
   * confirm the subtype filter fired as expected).
   *
   * When `isResourceImported` is not supplied this array is always
   * empty (the legacy behaviour before the componentize-js subtype
   * fix: every undefined lands in `unresolved`).
   */
  notImported: Array<{ interfaceName: string; resourceName: string }>;
  /**
   * Count of observers this call actually registered against the
   * driver (i.e. entries in `dispatchers` whose `resolveTypeIdx`
   * produced a defined value).
   */
  wired: number;
}

/**
 * Auto-wire a {@link DropDispatchers} map into the driver's
 * `onImportedResourceDrop` observer so per-plugin cleanup fires on
 * every canonical `resource.drop` the guest executes — closing the
 * loop the F2 bridge was scaffolded against and the nm3 landing
 * exposed on the runtime side (wit-js-bindgen `e1b2a29` / wasm-cm
 * `b633bc5`).
 *
 * For each `(interfaceName, resourceName)` pair present in
 * `dispatchers`, the helper:
 *
 *   1. Resolves the pair to a component-level type index via
 *      `options.resolveTypeIdx`. `undefined` means "no observer for
 *      this pair" — the entry lands on
 *      {@link WireDropDispatchersResult.unresolved} and the sweep
 *      continues.
 *   2. Registers a fresh observer via
 *      `driver.onImportedResourceDrop(instanceHandle, typeIdx, cb)`.
 *      The observer forwards the reclaimed handle (u32-coerced) to
 *      the polyfill's drop fn. Errors from the drop fn are swallowed
 *      at the seam — the runtime treats observers as fire-and-forget
 *      and would swallow a throw anyway; catching here keeps the
 *      diagnostic pattern uniform (a broken plugin drop should not
 *      chain into a later observer through whatever wrapping the
 *      driver applies).
 *
 * Returns a {@link WireDropDispatchersResult} whose `dispose` thunk
 * unregisters every observer this call installed by calling
 * `driver.onImportedResourceDrop(instanceHandle, typeIdx, null)` for
 * each `(iface, resource)` we wired. The unregister sweep is idempotent
 * and only touches observers this call registered — a second
 * `wireDropDispatchers` invocation for the same tuple is safe (the
 * runtime treats a fresh cb as "replace"; this helper does not
 * attempt to clear a pre-existing observer it did not install).
 *
 * ```ts
 * const { impls, dropDispatchers } = await buildWasiImpls(polyfill, [...]);
 * const handles = registerHostProviders(driver, impls);
 * const instanceHandle = driver.instantiateWithImports(componentHandle, bindings);
 *
 * // Caller-supplied resolver — typically threaded from a build-time
 * // component-parsing pass or a component-introspection channel.
 * const typeIdxMap = readTypeIdxMapFromSomewhere(componentBytes);
 * const { dispose, unresolved } = wireDropDispatchers(
 *   driver,
 *   instanceHandle,
 *   dropDispatchers,
 *   { resolveTypeIdx: (iface, res) => typeIdxMap[iface]?.[res] },
 * );
 * if (unresolved.length) {
 *   console.warn(
 *     "wireDropDispatchers: no typeIdx for", unresolved,
 *     "— guest drops on these resources will leak host state",
 *   );
 * }
 *
 * // …at instance teardown:
 * dispose();
 * ```
 *
 * Throws a bare `Error` (not `RuntimeGuestError` — this helper does
 * not depend on `@tegmentum/wasmos-browser`'s type surface) when the
 * driver does not expose `onImportedResourceDrop`, so a caller
 * upgrading their bridge before the wasmos-browser mirror updates
 * gets a targeted message instead of an opaque
 * `driver.onImportedResourceDrop is not a function`.
 */
export function wireDropDispatchers(
  driver: RuntimeGuestDriver,
  instanceHandle: number,
  dispatchers: DropDispatchers,
  options: WireDropDispatchersOptions,
): WireDropDispatchersResult {
  if (typeof driver.onImportedResourceDrop !== "function") {
    throw new Error(
      "runtime-guest-bridge: driver does not expose `onImportedResourceDrop` " +
        "— rebuild `@tegmentum/wasmos-browser` at commit e1b2a29 or newer " +
        "(and the runtime-guest wasm at wasm-cm commit b633bc5 or newer) " +
        "to pick up the nm3 imported-resource-drop observer landing.",
    );
  }
  const onImportedResourceDrop = driver.onImportedResourceDrop.bind(driver);

  const registered: Array<{ typeIdx: number }> = [];
  const unresolved: Array<{ interfaceName: string; resourceName: string }> = [];
  const notImported: Array<{ interfaceName: string; resourceName: string }> = [];
  const isResourceImported = options.isResourceImported;
  let wired = 0;

  for (const [interfaceName, perIface] of Object.entries(dispatchers)) {
    for (const [resourceName, dropFn] of Object.entries(perIface)) {
      const typeIdx = options.resolveTypeIdx(interfaceName, resourceName);
      if (typeIdx === undefined) {
        if (isResourceImported && !isResourceImported(interfaceName, resourceName)) {
          notImported.push({ interfaceName, resourceName });
        } else {
          unresolved.push({ interfaceName, resourceName });
        }
        continue;
      }
      const idx = typeIdx >>> 0;
      // Swallow observer-body errors so a broken plugin drop cannot
      // interact badly with the driver's own error-handling. The
      // runtime already ignores observer return values / throws, but
      // a JS-side catch here keeps the failure visible via `throw`
      // discipline in tests without escaping through the driver's
      // callable dispatch.
      onImportedResourceDrop(instanceHandle, idx, (handle: number) => {
        try {
          dropFn(handle >>> 0);
        } catch {
          // Fire-and-forget by contract; a per-drop error surfaces
          // through the polyfill's own diagnostic path or not at all.
        }
      });
      registered.push({ typeIdx: idx });
      wired++;
    }
  }

  let disposed = false;
  const dispose = () => {
    if (disposed) return;
    disposed = true;
    for (const { typeIdx } of registered) {
      // Best-effort unregister — a stale instance handle at teardown
      // is expected (the runtime-guest may have already released the
      // instance), so a throw here is swallowed to keep the sweep
      // idempotent.
      try {
        onImportedResourceDrop(instanceHandle, typeIdx, null);
      } catch {
        // Ignore — teardown-time races are non-fatal.
      }
    }
  };

  return { dispose, unresolved, notImported, wired };
}

/**
 * Build an `isResourceImported: (iface, res) => boolean` predicate
 * from the same manifest {@link buildResolveTypeIdxFromIntrospect}
 * consumes. Returns `true` iff the manifest's imports include an
 * `instance` entry named `iface` whose `resources[]` names `res`.
 *
 * Pair with {@link WireDropDispatchersOptions.isResourceImported} to
 * filter out {@link DropDispatchers} entries the compiled component
 * simply doesn't import (typical when componentize-js emits a subtype
 * of a WASI interface — e.g. SpiderMonkey imports
 * `wasi:filesystem/types.descriptor` for stdio without pulling in
 * `directory-entry-stream`). Without the filter, every unused polyfill
 * drop dispatcher would land in
 * {@link WireDropDispatchersResult.unresolved} and produce a
 * false-positive "polyfill state may leak" warning.
 *
 * A `null` / `undefined` / non-object `introspect` argument produces a
 * predicate that returns `true` for every lookup — the caller then
 * falls back to the legacy behaviour where every undefined typeIdx
 * lands in `unresolved`. This preserves warn coverage when introspect
 * is unavailable rather than silently swallowing everything.
 */
export function buildIsResourceImportedFromIntrospect(
  introspect: IntrospectManifestForResolver | null | undefined,
): (interfaceName: string, resourceName: string) => boolean {
  const table = new Map<string, Set<string>>();
  const introspectPresent =
    !!introspect &&
    typeof introspect === "object" &&
    Array.isArray(introspect.imports);
  if (introspectPresent) {
    for (const imp of introspect!.imports) {
      if (!imp || typeof imp !== "object") continue;
      if (imp.kind !== undefined && imp.kind !== "instance") continue;
      const ifaceName = imp.name;
      if (typeof ifaceName !== "string" || ifaceName.length === 0) continue;
      const resources = imp.resources;
      if (!Array.isArray(resources) || resources.length === 0) continue;
      let perIface = table.get(ifaceName);
      for (const res of resources) {
        if (!res || typeof res !== "object") continue;
        const resName = (res as { name?: unknown }).name;
        if (typeof resName !== "string" || resName.length === 0) continue;
        if (!perIface) {
          perIface = new Set<string>();
          table.set(ifaceName, perIface);
        }
        perIface.add(resName);
      }
    }
  }
  return (interfaceName: string, resourceName: string): boolean => {
    if (!introspectPresent) return true;
    return table.get(interfaceName)?.has(resourceName) === true;
  };
}

/**
 * Shape the `driver.introspect(instanceHandle)` FFI returns after
 * FU-1 (wit-js-bindgen commit `2801bf2` / wasm-cm commit `38737d6`).
 * Only the two fields {@link buildResolveTypeIdxFromIntrospect}
 * actually reads are declared here — the full manifest carries
 * `world` / `package` / an `exports` array we don't need for
 * observer wiring. `ComponentIntrospection` from
 * `@tegmentum/wasmos-browser` is a strict superset of this shape;
 * this local mirror keeps the bridge free of a hard type
 * dependency on the driver package (elena-wasm's bridge is
 * currently `@tegmentum/wasmos-browser`-independent at compile
 * time — see `driver-types.ts`).
 */
export interface IntrospectManifestForResolver {
  imports: ReadonlyArray<{
    readonly name: string;
    readonly kind?: string;
    readonly resources?: ReadonlyArray<{
      readonly name: string;
      readonly typeIdx: number;
    }>;
    /**
     * Function-export names in the runtime's wire order — the same
     * order `resolve_interface_func_slot` uses to derive `funcIdx`.
     * Emitted by wasm-cm as of the name-keyed router fix
     * (bytecodealliance/wasm-tools#2618 companion landing).
     * Absent on older runtimes; callers must tolerate `undefined`.
     */
    readonly functions?: ReadonlyArray<string>;
  }>;
}

/**
 * Build a `resolveTypeIdx: (iface, res) => number | undefined`
 * function from a manifest returned by `driver.introspect(instanceHandle)`.
 *
 * FU-1 landing 3/3 (2026-08-15). Closes the loop the no1
 * `wireDropDispatchers` scaffold was written against: the driver
 * introspect JSON now carries a `resources: [{name, typeIdx}]`
 * array on every `kind: "instance"` import (wasm-cm `38737d6`),
 * and the driver surfaces it as a typed `ComponentIntrospection`
 * (wit-js-bindgen `2801bf2`). This helper turns that snapshot
 * into an O(1)-lookup function callers hand straight to
 * {@link WireDropDispatchersOptions.resolveTypeIdx}.
 *
 * Behaviour:
 *
 *   * Ignores imports whose `kind` is not `"instance"` or whose
 *     `resources` array is missing / empty — the field is only
 *     emitted for resource-carrying instance imports.
 *   * Ignores individual resource entries that are missing `name`
 *     or `typeIdx` (defensive against malformed input; the wasm-cm
 *     emitter never produces this shape but a caller who hand-rolls
 *     the manifest for a test should not crash the lookup).
 *   * First-write-wins on duplicate `(iface, res)` pairs. The
 *     wasm-cm emitter deduplicates aliases before serialising, so
 *     this only matters for hand-authored fixtures.
 *   * Returns `undefined` for unknown `(iface, res)` tuples — feeds
 *     the existing "unresolved" bucket in
 *     {@link WireDropDispatchersResult.unresolved} so a caller with
 *     partial coverage still wires everything the manifest names.
 *   * A `null` / `undefined` / non-object `introspect` argument
 *     produces a resolver that returns `undefined` for every lookup
 *     — matches the pre-FU-1 stub shape so a caller downgrading a
 *     driver that predates the introspect FFI keeps compiling.
 *
 * The construction is one linear pass over the imports array and
 * one per-resource push into a nested `Map<string, Map<string, number>>`;
 * lookup on the returned function is `Map.get(iface)?.get(res)`,
 * which is O(1) on both dimensions.
 *
 * @example
 * ```ts
 * const { driver, instanceHandle } = boot;
 * const manifest = driver.introspect(instanceHandle);
 * const resolveTypeIdx = buildResolveTypeIdxFromIntrospect(manifest);
 * const { dispose, unresolved } = wireDropDispatchers(
 *   driver,
 *   instanceHandle,
 *   dropDispatchers,
 *   { resolveTypeIdx },
 * );
 * // unresolved is empty when the manifest and dispatchers agree.
 * ```
 */
export function buildResolveTypeIdxFromIntrospect(
  introspect: IntrospectManifestForResolver | null | undefined,
): (interfaceName: string, resourceName: string) => number | undefined {
  const table = new Map<string, Map<string, number>>();
  if (introspect && typeof introspect === "object" && Array.isArray(introspect.imports)) {
    for (const imp of introspect.imports) {
      if (!imp || typeof imp !== "object") continue;
      // The `resources` field is emitted only on `kind: "instance"`
      // imports whose interface contributes imported-resource
      // types; a missing / non-instance entry has no resources.
      if (imp.kind !== undefined && imp.kind !== "instance") continue;
      const ifaceName = imp.name;
      if (typeof ifaceName !== "string" || ifaceName.length === 0) continue;
      const resources = imp.resources;
      if (!Array.isArray(resources) || resources.length === 0) continue;
      let perIface = table.get(ifaceName);
      for (const res of resources) {
        if (!res || typeof res !== "object") continue;
        const resName = (res as { name?: unknown }).name;
        const typeIdx = (res as { typeIdx?: unknown }).typeIdx;
        if (typeof resName !== "string" || resName.length === 0) continue;
        if (typeof typeIdx !== "number" || !Number.isFinite(typeIdx)) continue;
        if (!perIface) {
          perIface = new Map<string, number>();
          table.set(ifaceName, perIface);
        }
        // First-write-wins so duplicate aliases in a hand-authored
        // fixture produce a stable resolver.
        if (!perIface.has(resName)) {
          perIface.set(resName, typeIdx >>> 0);
        }
      }
    }
  }
  return (interfaceName: string, resourceName: string): number | undefined => {
    return table.get(interfaceName)?.get(resourceName);
  };
}

/**
 * Build a `resolveFuncNames: (iface) => string[] | undefined` function
 * from a manifest returned by `driver.introspect(instanceHandle)`.
 *
 * bytecodealliance/wasm-tools#2618 companion landing. The emitter-
 * generated `registerHostProviders(driver, impls, { resolveFuncNames })`
 * calls this at boot to map each interface's `funcIdx` to a wit-parser
 * function name, so router dispatch keys off names instead of positions.
 * The reason this is not the emitter's positional walk of
 * `iface.functions` — which the router already carries as a fallback —
 * is that `wasm-tools component wit` can lose the interleave between
 * resources and freestanding functions inside an interface: re-parsed
 * WIT then reports a different position for each function than the
 * compiled component's canonical section holds. The runtime derives
 * `funcIdx` from that canonical section, and the introspect JSON
 * mirrors it verbatim under `imports[i].functions[]`.
 *
 * Behaviour:
 *
 *   * Ignores imports whose `kind` is not `"instance"` — the field is
 *     only emitted for instance-kind imports.
 *   * Ignores imports whose `functions` array is missing / empty
 *     (types-only interfaces, or older runtimes that don't publish
 *     the field). The caller's router falls back to the emitter's
 *     positional array in that case.
 *   * First-write-wins on duplicate `iface` entries. Shouldn't happen
 *     in wasm-cm output but keeps hand-authored fixtures stable.
 *   * Returns `undefined` for unknown ifaces — the emitter's router
 *     falls back to positional order for those.
 *   * A `null` / `undefined` / non-object `introspect` argument
 *     produces a resolver that returns `undefined` for every lookup
 *     — matches pre-fix behaviour so a bridge running against an
 *     older runtime keeps compiling.
 */
export function buildResolveFuncNamesFromIntrospect(
  introspect: IntrospectManifestForResolver | null | undefined,
): (interfaceName: string) => string[] | undefined {
  const table = new Map<string, string[]>();
  if (introspect && typeof introspect === "object" && Array.isArray(introspect.imports)) {
    for (const imp of introspect.imports) {
      if (!imp || typeof imp !== "object") continue;
      if (imp.kind !== undefined && imp.kind !== "instance") continue;
      const ifaceName = imp.name;
      if (typeof ifaceName !== "string" || ifaceName.length === 0) continue;
      const functions = imp.functions;
      if (!Array.isArray(functions) || functions.length === 0) continue;
      if (table.has(ifaceName)) continue;
      const names: string[] = [];
      for (const fn of functions) {
        if (typeof fn !== "string" || fn.length === 0) continue;
        names.push(fn);
      }
      if (names.length > 0) {
        table.set(ifaceName, names);
      }
    }
  }
  return (interfaceName: string): string[] | undefined => {
    return table.get(interfaceName);
  };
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
  /**
   * FU-4 Path B pass-through — forwarded verbatim to
   * {@link buildWasiImpls}. Pass the runtime-guest binding's
   * `IMPORT_RESULT_SHAPES` export so the throws-on-error wrap keys
   * off the WIT-declared contract instead of the structural
   * fallback. See {@link BuildWasiImplsOptions.resultShapes}.
   */
  resultShapes?: ImportResultShapes;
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
 * Build a `Polyfill` instance with the standard plugin bundle
 * registered — the smallest set that satisfies a generic wasip2
 * component's wasi:cli / wasi:filesystem / wasi:io / wasi:clocks /
 * wasi:random imports through in-memory backends.
 *
 * Prefer this factory over hand-constructing a polyfill unless you
 * need a non-standard bundle (extra plugins, a custom policy, or a
 * plugin implementation swap) — in that case build the polyfill
 * yourself and pass it via `createWasiProviders({ polyfill })`.
 *
 * Assembly composes the five per-family `PluginBundle`s exposed by
 * `@wasmos/wasi-plugins` — `createCliPlugin` / `createClocksPlugin` /
 * `createIoPlugin` / `createFilesystemPlugin` / `createRandomPlugin` —
 * by shallow-merging every bundle's `policyConfig` fragment into a
 * single `ConfigurablePolicy` config, concatenating every bundle's
 * `plugins` list, and registering the result on a fresh polyfill.
 *
 * The bundle imports are STATIC top-level references so a bundler
 * (Vite, esbuild, webpack) can resolve them at build time and tree-
 * shake unused sub-modules — the previous shape's
 * `import(`…/plugins/${name}`)` variable-held specifier only resolved
 * under pnpm-workspace flattening and broke under Vite + npm `file:`
 * links.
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
  const bundles: PluginBundle[] = [
    createCliPlugin(
      options.environment !== undefined
        ? { environment: options.environment }
        : undefined,
    ),
    createClocksPlugin(),
    createIoPlugin(),
    createFilesystemPlugin(options.filesystem),
    createRandomPlugin(),
  ];

  // Compose the bundles: shallow-merge every `policyConfig` fragment
  // and concatenate every `plugins` list. `env` merges shallowly so a
  // caller that later assembles bundles from multiple sources gets
  // union-of-keys semantics; `preopens`, `mkdirs`, and `overrides`
  // are taken last-writer-wins / concatenated, matching what the
  // upstream `ConfigurablePolicy` understands.
  const mergedConfig: PolicyConfig = { defaultAllow: true };
  const allPlugins = [];
  const overrides = [];
  for (const bundle of bundles) {
    allPlugins.push(...bundle.plugins);
    const pc = bundle.policyConfig;
    if (!pc) continue;
    if (pc.env && typeof pc.env === "object") {
      const existing =
        mergedConfig.env && typeof mergedConfig.env === "object"
          ? mergedConfig.env
          : {};
      mergedConfig.env = { ...existing, ...pc.env };
    }
    if (pc.preopens !== undefined) mergedConfig.preopens = pc.preopens;
    if (pc.mkdirs !== undefined) mergedConfig.mkdirs = pc.mkdirs;
    if (pc.overrides) overrides.push(...pc.overrides);
  }
  if (overrides.length) mergedConfig.overrides = overrides;

  const policy = createPolicy(mergedConfig);
  const polyfill = createPolyfill({ policy });

  // Register the merged plugin list. Each plugin advertises a
  // package/name/version; the polyfill's version-agnostic resolver
  // handles callers who query at a different 0.2.x tag.
  for (const plugin of allPlugins) {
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
    {
      throwOnMissing: false,
      throwOnDenied: false,
      resultShapes: options.resultShapes,
    },
  );
  return { impls, dropDispatchers, missing, denied };
}
