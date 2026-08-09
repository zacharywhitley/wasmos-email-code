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
 * never reaches the host-provider dispatch. Polyfill-side reference
 * counting therefore has to be driven by whatever mechanism the
 * polyfill's own resource-context uses; the runtime-guest bridge
 * records dropped drops in {@link BuildWasiImplsResult.droppedResourceOps}
 * as an audit trail so a callsite can see what the polyfill exposed
 * but the router did not consume.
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

import type { Polyfill } from "@tegmentum/wasi-polyfill/wasip2";
import { parseWitFlatName, safeIdent } from "./naming.js";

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
   * `[resource-drop]<res>` entries the polyfill exposed but the
   * router did not consume. The runtime-guest handles canonical
   * `resource.drop` internally via
   * `synthesize_resource_drop_trampoline`, so drops never reach the
   * host provider; the polyfill's own resource-context tracks its
   * side. `[method]…`, `[constructor]…`, and `[static]…` entries no
   * longer land here — the emitter routes them through the provider
   * router as of the resource-op dispatch landing. Each entry is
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
    const routedFns: Record<string, (...args: unknown[]) => unknown> = {};
    for (const [flatName, fn] of Object.entries(flatFns)) {
      if (typeof fn !== "function") continue;
      const shape = parseWitFlatName(flatName);
      switch (shape.kind) {
        case "free":
          // Freestanding: rekey kebab-case → lowerCamelCase to match
          // the emitter's `safe_ident`-keyed `_impl.<name>(…)` router
          // dispatch on freestanding cases.
          routedFns[safeIdent(shape.witName)] =
            fn as (...args: unknown[]) => unknown;
          break;
        case "method":
        case "static":
        case "constructor":
          // Resource ops: pass through under their WIT flat name
          // verbatim (`[method]input-stream.read`,
          // `[constructor]session`, `[static]counter.reset-all`).
          // The emitter's router looks these up under the same
          // bracket-quoted key.
          routedFns[flatName] = fn as (...args: unknown[]) => unknown;
          break;
        case "resource-drop":
          // Not routed through the provider — the runtime handles
          // `resource.drop` via `synthesize_resource_drop_trampoline`.
          // Audit trail only; the polyfill's own resource-context
          // still runs its per-plugin drop logic.
          droppedResourceOps.push(`${rawKey}::${flatName}`);
          break;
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

/**
 * The wasip2 interface set every DuckLink-shaped wasip2 component
 * needs a host provider for: three `wasi:cli/*` streams surface,
 * two `wasi:filesystem/*` surfaces, three `wasi:io/*` surfaces, and
 * the two clocks + random. Kept centralised here so the DuckLink
 * demo doesn't hand-enumerate the list at every call site — but the
 * bridge does NOT own the exhaustive list either: any component that
 * imports a wasi interface outside this set passes them through
 * {@link CreateWasiProvidersOptions.extraInterfaces}.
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
 */
export interface CreateWasiProvidersOptions {
  /**
   * Filesystem plugin configuration passed through to the polyfill.
   * `preopens` are declared preopened directories the guest sees on
   * boot (typically `[{ path: "/" }]` for an in-memory root); `mkdirs`
   * pre-creates directories inside the preopens so an idempotent
   * component boot doesn't trap on a missing dir.
   */
  filesystem?: {
    preopens?: Array<{ path: string }>;
    mkdirs?: string[];
  };
  /**
   * Environment variables to expose to the guest through
   * `wasi:cli/environment`. Empty by default; the DuckLink demo's
   * plain-query path does not exercise env vars.
   */
  environment?: Record<string, string>;
  /**
   * Additional wasi interfaces the caller wants to route beyond the
   * default DuckLink-shaped set. Fully-qualified strings
   * (`wasi:sockets/tcp@0.2.6`); the polyfill's plugin registry decides
   * whether the interface is available.
   */
  extraInterfaces?: readonly string[];
  /**
   * If provided, use this polyfill instance instead of creating a
   * fresh one. Lets callers share a policy or plugin registry across
   * multiple components. When omitted, a default polyfill is created
   * with the requested filesystem + environment config.
   */
  polyfill?: Polyfill;
}

/**
 * One-shot convenience for the common "boot a wasip2 component with
 * a stock WASI surface" case. Combines the polyfill instantiation +
 * {@link buildWasiImpls} into a single async call the demo layer
 * awaits before feeding the impls into the emitter's
 * `registerHostProviders`.
 *
 * The returned impls cover every default WASI interface plus any
 * `extraInterfaces` the caller asked for; the polyfill's own resource-
 * context tracks per-plugin resource lifetimes. Freestanding funcs
 * come through under `safeIdent` keys; resource ops (`[method]…`,
 * `[constructor]…`, `[static]…`) come through under their WIT flat
 * name verbatim.
 *
 * ```ts
 * import { createWasiProviders } from "@wasmos/runtime-guest-bridge";
 *
 * const wasiImpls = await createWasiProviders({
 *   filesystem: { preopens: [{ path: "/" }], mkdirs: ["/.duckdb"] },
 * });
 * const impls = { ...wasiImpls, ...duckdbStubImpls };
 * const handles = registerHostProviders(driver, impls);
 * ```
 */
export async function createWasiProviders(
  options: CreateWasiProvidersOptions = {},
): Promise<WasiImpls> {
  const polyfill = options.polyfill ?? (await createDefaultPolyfill(options));
  const interfaces = [
    ...DEFAULT_WASI_INTERFACES,
    ...(options.extraInterfaces ?? []),
  ];
  // Suppress `missing` and `denied` — the DuckLink boot happily
  // proceeds when a wasi interface the component does not import is
  // absent, and the callsite can inspect the returned impls before
  // feeding them into `registerHostProviders` if it wants a stricter
  // check.
  const { impls } = await buildWasiImpls(polyfill, interfaces, {
    throwOnMissing: false,
    throwOnDenied: false,
  });
  return impls;
}

async function createDefaultPolyfill(
  options: CreateWasiProvidersOptions,
): Promise<Polyfill> {
  // Dynamic import so the bridge doesn't pay the wasi-polyfill
  // module cost when the caller passes their own `polyfill` in.
  const specPolyfill = "@tegmentum/wasi-polyfill/wasip2";
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const mod = (await import(specPolyfill)) as any;
  const createPolyfill = mod.createPolyfill as (
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    config?: any,
  ) => Polyfill;
  const createPolicy = mod.createPolicy as (
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    config: any,
  ) => unknown;
  if (typeof createPolyfill !== "function") {
    throw new Error(
      "runtime-guest-bridge: @tegmentum/wasi-polyfill/wasip2 does not " +
        "export `createPolyfill` — cannot auto-create a default polyfill. " +
        "Pass one in via `createWasiProviders({ polyfill })`.",
    );
  }
  // Allow every interface (the runtime is a trusted embed). If the
  // caller wants a stricter policy they can pass their own polyfill in.
  const policy = typeof createPolicy === "function"
    ? createPolicy({ defaultDecision: "allow" })
    : undefined;
  // The wasi-polyfill's plugin config surface expects `filesystem` +
  // `environment` fields under a top-level config; pass through what
  // we have without asserting shape (the polyfill's own runtime
  // validation surfaces any mismatch legibly).
  return createPolyfill({
    policy,
    filesystem: options.filesystem,
    environment: options.environment,
  });
}
