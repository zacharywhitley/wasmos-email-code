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
 *   `impls[iface][safeIdent(fnName)]` from within a byte-frame router
 *   that already handles all wire encoding/decoding. It only ever
 *   forwards native JS values through, and it dispatches by WIT
 *   function index (not by name) — the emitter statically knows the
 *   WIT function list at bindings-generation time.
 *
 * Bridging is therefore a shape shuffle: fetch imports from the
 * polyfill, rekey the function names from kebab-case to
 * `safeIdent`-style lowerCamelCase, and hand the result to
 * `registerHostProviders`. The wire encoding is entirely inlined into
 * the generated `.mjs` — this package deliberately does not ship its
 * own copy of the codec.
 *
 * Not included in v0.1:
 *
 * - Resource-scoped functions on imported interfaces
 *   (`[method]…`, `[resource-drop]…`). The runtime-guest emitter's
 *   `emit_provider_block` filters these out (`!is_resource_op(f)`),
 *   so they are dropped from the output {@link WasiImpls} regardless
 *   of whether the polyfill exposes them. This surfaces as a
 *   {@link BuildWasiImplsResult.droppedResourceOps} audit trail.
 * - `async` polyfill implementations (the sync driver awaits a
 *   synchronous frame back from the router; JSPI-mode drivers accept
 *   Promises but the emitter is sync-shaped in v0.1).
 * - Interface-name aliasing across polyfill jco-vs-non-jco modes.
 *   This bridge always requests non-jco imports so raw u32 resource
 *   handles cross the boundary as u32s.
 */

import type { Polyfill } from "@tegmentum/wasi-polyfill/wasip2";
import { parseWitFlatName, safeIdent } from "./naming.js";

/**
 * The `impls` argument shape expected by the emitter's
 * `registerHostProviders(driver, impls)`. Outer key is a full WIT
 * interface name with version (`wasi:cli/environment@0.2.6`); inner
 * key is a `safeIdent`-cased function name (`getEnvironment`).
 */
export type WasiImpls = Record<string, Record<string, (...args: unknown[]) => unknown>>;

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
   * WIT-flat function names that were skipped because they are
   * resource-shaped (`[method]…`, `[resource-drop]…`,
   * `[resource-new]…`, `[static]…`, `[constructor]…`). The v0.1
   * runtime-guest emitter's `registerHostProviders` does not route
   * these, so wiring them into `impls` would only make the caller
   * think they are covered when they are not. Each entry is
   * `"<interface>::<flatName>"` for grep-friendliness.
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

  const impls: WasiImpls = {};
  const droppedResourceOps: string[] = [];

  for (const [rawKey, flatFns] of Object.entries(result.imports)) {
    const camelFns: Record<string, (...args: unknown[]) => unknown> = {};
    for (const [flatName, fn] of Object.entries(flatFns)) {
      if (typeof fn !== "function") continue;
      const shape = parseWitFlatName(flatName);
      if (shape.kind !== "free") {
        droppedResourceOps.push(`${rawKey}::${flatName}`);
        continue;
      }
      camelFns[safeIdent(shape.witName)] = fn as (...args: unknown[]) => unknown;
    }
    impls[rawKey] = camelFns;
  }

  return {
    impls,
    missing: result.missing.map(formatInterfaceString),
    denied: result.denied.map(formatInterfaceString),
    droppedResourceOps,
  };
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
