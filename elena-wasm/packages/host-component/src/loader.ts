import { parseManifest, ManifestError } from "./manifest.js";
import { createHostAdapter, AdapterError, getWorldDescriptor, type HostAdapter } from "./adapter.js";
import {
  createJspiAdapter,
  JspiUnavailableError,
  type JspiAdapter,
} from "./jspi/index.js";
import {
  createWorkerProxy,
  WorkerAdapterError,
  type WorkerLike,
  type WorkerProxy,
} from "./worker/index.js";
import {
  BOOTSTRAP_KIND,
  isWorkerHandshake,
  type WorkerBootstrap,
  type WorkerCapabilityDescriptor,
} from "./worker/envelope.js";
import type {
  ComponentImplementation,
  WasmosExtensionManifest,
} from "./types.js";

/**
 * Minimal shape the runtime-guest boot path expects from the driver
 * `@tegmentum/wasmos-browser` returns. Mirrors the subset the
 * `@wasmos/runtime-guest-bridge` package's `RuntimeGuestDriver`
 * interface declares; kept structural here so the loader typechecks
 * without a hard dep on either package (both are dynamic-imported at
 * runtime so a caller who never opts into portable-wasm pays no
 * bundle cost).
 */
export interface PortableWasmDriver {
  parseComponent(bytes: Uint8Array | ArrayBuffer): number;
  registerHostProvider(interfaceName: string, funcCount: number): number;
  registerRouter(
    providerHandle: number,
    callback: (funcIdx: number, args: Uint8Array) => Uint8Array | Promise<Uint8Array>,
  ): void;
  /**
   * Instantiate a parsed component against the resolved host-provider
   * imports. Returns `number` in sync-driver mode and `Promise<number>`
   * in JSPI mode — under JSPI the underlying export is
   * `WebAssembly.promising`-wrapped so a host callback fired mid-
   * instantiate can suspend without wedging the driver. Callers must
   * `await` unconditionally; awaiting a plain number is a no-op, and
   * skipping the await captures the Promise object as the handle and
   * traps with `instance handle out of range` on the first
   * `callExport`.
   */
  instantiateWithImports(
    componentHandle: number,
    imports: readonly { interfaceName: string; providerHandle: number }[],
  ): number | Promise<number>;
  callExport(
    instanceHandle: number,
    exportName: string,
    argFrame: Uint8Array | ArrayBuffer,
  ): Uint8Array | Promise<Uint8Array>;
}

/**
 * The shape a runtime-guest bindings module MUST export. The pack
 * script (`scripts/pack-portable.mjs`) generates this module by
 * running `wit-js-bindgen --role runtime-guest` against the built
 * `.wasm` component; the loader dynamic-imports the module and
 * invokes both functions during boot.
 */
export interface PortableWasmBindingsModule {
  registerHostProviders(
    driver: PortableWasmDriver,
    impls: Record<string, Record<string, unknown>>,
    opts?: {
      /**
       * Late-bound `funcIdx -> name` resolver
       * (bytecodealliance/wasm-tools#2618). The emitter's router
       * callbacks resolve `_funcNames` on first dispatch, so a
       * caller that populates the resolver after `instantiate`
       * (once `driver.introspect(instanceHandle)` becomes callable)
       * flips every subsequent dispatch from positional fallback
       * to authoritative-by-name.
       */
      resolveFuncNames?: (iface: string) => string[] | undefined;
    },
  ): Record<string, number>;
  bindRuntimeGuest(
    driver: PortableWasmDriver,
    instanceHandle: number,
  ): Record<string, unknown>;
  /**
   * FU-4 Path B declared-return-shape map. Present on bindings
   * emitted from wit-js-bindgen with the Path B change; the loader
   * threads this into `@wasmos/runtime-guest-bridge`'s
   * `createWasiProvidersWithLifecycle` so throws-on-error wrapping
   * keys off the WIT contract instead of the structural fallback.
   * Optional — bindings emitted before Path B don't carry it, and
   * the bridge falls back to structural inference in that case.
   */
  IMPORT_RESULT_SHAPES?: Readonly<
    Record<string, Readonly<Record<string, "result">>>
  >;
}

/**
 * Structured failure surfaced from the portable-wasm real-instantiation
 * path (fetch / parse / registerHostProviders / instantiate /
 * bindRuntimeGuest). Distinct from `AdapterError` so a caller can
 * `switch (err instanceof PortableWasmBootError)` to distinguish a
 * boot-time wasm failure from a per-call adapter shape violation.
 */
export class PortableWasmBootError extends Error {
  public override readonly name = "PortableWasmBootError";
  public readonly world: string;
  public readonly detail: string;

  public constructor(world: string, detail: string) {
    super(`PortableWasmBootError(${world}): ${detail}`);
    this.world = world;
    this.detail = detail;
  }
}

/**
 * Structured failure kept for backwards-compatible exports. Phase-1
 * rejected both `worker` and `portable-wasm`; Phase-2 lit up
 * `worker`; Phase-3 lit up `portable-wasm`. No code path constructs
 * this error today — every isolation mode is supported — but the
 * class is retained so callers that pattern-match `err instanceof
 * UnsupportedIsolationError` continue to compile (dead-code branch
 * once every mode ships is preferable to a rename churn).
 *
 * The class carries both `mode` and `phaseLandingIn` so a caller
 * that DID intercept a legacy build can still surface a targeted
 * message ("upgrade @wasmos/host-component to the Phase-3 build")
 * without string-matching the message text.
 */
export class UnsupportedIsolationError extends Error {
  public override readonly name = "UnsupportedIsolationError";
  public readonly mode: WasmosExtensionManifest["isolation"];
  public readonly phaseLandingIn: "phase-2" | "phase-3";

  public constructor(
    mode: Exclude<WasmosExtensionManifest["isolation"], "trusted-realm">,
  ) {
    const phase = mode === "worker" ? "phase-2" : "phase-3";
    super(
      `@wasmos/host-component: isolation mode "${mode}" is not supported (D-019 ${phase} scope)`,
    );
    this.mode = mode;
    this.phaseLandingIn = phase;
  }
}

/**
 * Structured failure for the worker-mode bootstrap handshake. The
 * loader constructs the worker, then waits for the worker's
 * bootstrap wrapper to emit `{ kind: 'ready' }`. If that message
 * doesn't arrive within `bootstrapTimeoutMs`, the loader terminates
 * the worker and throws this error — a clear signal that the
 * problem is worker startup, not method dispatch.
 */
export class WorkerBootstrapTimeoutError extends Error {
  public override readonly name = "WorkerBootstrapTimeoutError";
  public readonly timeoutMs: number;

  public constructor(timeoutMs: number) {
    super(
      `@wasmos/host-component: worker did not send ready handshake within ${timeoutMs}ms`,
    );
    this.timeoutMs = timeoutMs;
  }
}

/**
 * Fetch a manifest by URL, parse + validate it, and return the
 * typed `WasmosExtensionManifest`. Exposed as a discrete helper so
 * a caller that already has the manifest (a marketplace loader
 * that fetched a bundle envelope) can skip the fetch step and call
 * `parseManifest` directly.
 */
export async function fetchManifest(
  manifestUrl: string,
): Promise<WasmosExtensionManifest> {
  const text = manifestUrl.startsWith("file:")
    ? await readFileUrl(manifestUrl)
    : await fetchTextOverHttp(manifestUrl);
  let json: unknown;
  try {
    json = JSON.parse(text);
  } catch (error) {
    throw new ManifestError(
      "$",
      `manifest is not valid JSON: ${(error as Error).message}`,
    );
  }
  return parseManifest(json);
}

async function fetchTextOverHttp(url: string): Promise<string> {
  const response = await fetch(url);
  if (!response.ok) {
    throw new ManifestError(
      "$",
      `fetch failed: ${response.status} ${response.statusText}`,
    );
  }
  return response.text();
}

async function readFileUrl(url: string): Promise<string> {
  const { readFile } = await import("node:fs/promises");
  const { fileURLToPath } = await import("node:url");
  return readFile(fileURLToPath(url), "utf8");
}

/**
 * A loaded host component. `manifest` is the validated manifest,
 * `adapter` is the WIT-shape-validated wrapper around the
 * dynamic-imported module, `implementation` is the polymorphic
 * `ComponentImplementation` variant a `HostComponentRegistry` can
 * register against a WIT interface identifier.
 *
 * `wasmArtifact` is populated when the manifest declares
 * `isolation: "portable-wasm"` with a `portable.artifact` field —
 * a URL a downstream loader on a non-browser host can fetch to get
 * the `componentize-js`-produced `.wasm` component. In the browser
 * realm the `implementation` still speaks the `host` variant (the
 * JS runs directly via the trusted-realm or worker adapter);
 * `wasmArtifact` is the sidecar reference for cross-host deployment.
 */
export interface HostComponent {
  readonly manifest: WasmosExtensionManifest;
  readonly adapter: HostAdapter | JspiAdapter;
  readonly implementation: ComponentImplementation;
  readonly wasmArtifact?: URL;
  /**
   * D-019 Phase-4 JSPI indicator (shipped 2026-08-08). `true` when
   * the loader wrapped the underlying adapter with
   * `createJspiAdapter` — i.e. the caller passed `jspi: true` AND
   * `jspiAvailable()` returned true at load time. `false` when the
   * caller either did not opt in or the browser lacks JSPI (in
   * which case the loader falls back silently to the plain adapter
   * with a `LoadHostComponentOptions.logMessage` warning). Callers
   * that want strict behaviour check `jspiAvailable()` themselves
   * and refuse to proceed when it returns `false`; the loader's
   * silent-with-warning contract is deliberate — it lets a bundle
   * ship one code path that works across browsers with and without
   * JSPI.
   */
  readonly jspi: boolean;
}

/**
 * Resolve `entrypoint` (relative path from the manifest) against
 * `entrypointBase` (the URL / filesystem prefix a caller supplies
 * — the directory the manifest lives in, in the common case).
 *
 * Node and the browser both accept `URL` as a `import()` argument,
 * so the loader constructs a `URL` and passes it through when the
 * base has a scheme; otherwise it defers to plain string
 * concatenation with a `./` prefix so a bare relative path stays
 * relative to the CWD.
 */
function resolveEntrypoint(entrypoint: string, entrypointBase: string): string {
  // If the base already looks like a URL (`file://`, `http(s)://`,
  // `data:`), URL parsing handles the relative-resolution correctly.
  if (
    entrypointBase.startsWith("file://") ||
    entrypointBase.startsWith("http://") ||
    entrypointBase.startsWith("https://")
  ) {
    return new URL(entrypoint, entrypointBase).href;
  }
  // Filesystem-path base — join with `/` and let the caller's
  // module loader interpret the result (Node accepts an absolute
  // path or a `file://` URL). The base is normalised to end with a
  // `/` so `URL` join semantics apply if the caller upgrades later.
  const base = entrypointBase.endsWith("/")
    ? entrypointBase
    : `${entrypointBase}/`;
  return base + entrypoint;
}

/**
 * Options `loadHostComponent` accepts. All fields are optional; the
 * defaults produce Phase-1 behaviour for `trusted-realm` manifests
 * plus a browser-native `new Worker(url, { type: 'module' })` for
 * `worker` manifests.
 */
export interface LoadHostComponentOptions {
  /**
   * Factory the loader calls to construct a worker for `isolation:
   * "worker"` manifests. `bootstrapUrl` resolves to the harness's
   * own `worker/bootstrap.js` module; the factory constructs a
   * Worker that loads that URL as an ES module. Defaults to
   * `globalThis.Worker`. Node consumers pass a factory that wraps
   * `node:worker_threads`'s `Worker` in a `WorkerLike` adapter.
   */
  readonly workerFactory?: (bootstrapUrl: URL) => WorkerLike;
  /**
   * URL of the worker-side bootstrap module. Defaults to a URL
   * resolved against this module's `import.meta.url`. Test rigs
   * override to inject a mock bootstrap that runs a
   * MessageChannel-backed dispatcher in-process.
   */
  readonly bootstrapUrl?: URL;
  /**
   * How long to wait for the `ready` handshake from the worker's
   * bootstrap wrapper before giving up. Defaults to 5000 ms — long
   * enough for a cold browser Worker cold-start under load, short
   * enough that a misconfigured bootstrap (wrong URL, module load
   * error) surfaces as a bounded failure rather than a hang.
   */
  readonly bootstrapTimeoutMs?: number;
  /**
   * D-019 cross-worker capability grants (shipped 2026-08-07). Map
   * of `interface-id → HostAdapter` — the parent-side
   * implementations of the capabilities the worker-hosted
   * extension will call back through. At bootstrap time the loader
   * forwards each interface + its method-name list as a
   * `WorkerCapabilityDescriptor` to the worker; the worker's
   * dispatcher exposes a proxy per interface; every reverse-invoke
   * routes to `grants.get(descriptor.interface).invoke(method,
   * args)` on the parent side.
   *
   * The worker path uses this option; the trusted-realm and
   * portable-wasm (browser-fallback) paths ignore it — capabilities
   * in trusted-realm are ambient (the extension shares the parent's
   * realm and reaches the same objects the parent could), so a
   * distinct grant channel is unnecessary. A caller that wants a
   * consistent grant surface across isolation modes provides the
   * same adapters via BOTH `grants` here AND its own module-level
   * seam for the trusted-realm case.
   */
  readonly grants?: ReadonlyMap<string, HostAdapter>;
  /**
   * D-019 Phase-4 JSPI opt-in (shipped 2026-08-08). When `true` and
   * the isolation is `trusted-realm` or `worker`, the loader wraps
   * the resulting `HostAdapter` with `createJspiAdapter` before
   * returning — every method becomes a `WebAssembly.Suspending`-
   * shaped bridge a synchronous-shaped Wasm caller can invoke
   * without explicit future/pollable plumbing (per D-019 property
   * 4: JSPI is an optimization; the WIT contract does NOT change).
   *
   * Fallback is silent-with-warning: if `jspiAvailable()` returns
   * `false` at load time, the loader logs via
   * {@link LoadHostComponentOptions.logMessage} (defaults to
   * `console.warn`) and returns the plain `HostAdapter`. Callers
   * that want stricter behaviour check `jspiAvailable()` themselves
   * and refuse to proceed when it returns `false`.
   *
   * Portable-wasm mode is NOT JSPI-wrapped in Phase-4 —
   * componentize-js's output has its own async model via its
   * embedded JS engine's promising boundary; JSPI applies to the
   * trusted-realm + worker paths only. The loader treats
   * `jspi: true` under `isolation: "portable-wasm"` as a no-op with
   * a warning.
   */
  readonly jspi?: boolean;
  /**
   * Sink for the loader's warning / info messages (JSPI silent-
   * fallback notice, worker-bootstrap diagnostics a future landing
   * may emit). Defaults to `console.warn` in browsers + Node.
   * A caller with a structured logger wires it through here so the
   * loader's diagnostics land in the same channel as the rest of
   * the application's log stream.
   */
  readonly logMessage?: (message: string) => void;
  /**
   * W2 (2026-08-10) portable-wasm real-instantiation options. Only
   * consulted when the manifest declares `isolation: "portable-wasm"`
   * AND both `portable.artifact` + `portable.bindings` are populated
   * (typically the output of `scripts/pack-portable.mjs`). Fields are
   * optional; the loader supplies bridge-default values via
   * `@wasmos/runtime-guest-bridge`'s `createStandardPolyfill` +
   * `createWasiProviders` when omitted.
   *
   * See `docs/vela-wasmos-browser-runtime.md` (row W2) for the
   * broader landing plan and the reference W1c implementation in
   * `packages/dataset-ducklink/src/ducklink-store.ts`.
   */
  readonly portable?: PortableWasmLoadOptions;
}

/**
 * Options that only apply when the manifest triggers the runtime-
 * guest portable-wasm boot path.
 */
export interface PortableWasmLoadOptions {
  /**
   * Override for the runtime-guest interpreter wasm URL. Defaults to
   * the URL exported by `@tegmentum/wasmos-browser/runtime-guest.wasm`
   * (which the browser bundler surfaces as a static asset). Node
   * callers or bundlers with a non-standard asset pipeline pass a
   * `file://` / `http(s)://` URL explicitly.
   */
  readonly runtimeGuestUrl?: URL | string;
  /**
   * Full WASI interface list the wasm's component-level imports
   * declare. Defaults to `DEFAULT_PORTABLE_WASI_INTERFACES` — the
   * minimal componentize-js baseline (10-ish `wasi:cli/*` +
   * `wasi:clocks/*` + `wasi:io/*` + `wasi:random/*` +
   * `wasi:filesystem/*` at `@0.2.9`). Callers whose extensions
   * import a different set (e.g. a version-shifted componentize-js
   * output) override here — the bridge's version-agnostic resolver
   * satisfies the imports from registered plugins.
   */
  readonly wasiInterfaces?: readonly string[];
  /**
   * Additional host provider implementations (interface-string keyed)
   * merged in on top of the WASI provider set. A componentize-js
   * output that imports beyond the WASI baseline (a custom capability
   * interface a caller wants to grant) drops its impl object in here.
   * The keys use the wit-js-bindgen runtime-guest convention: outer
   * key is the full interface identifier (`pkg:ns/iface@ver`), inner
   * key is a `safeIdent`-cased function name.
   */
  readonly hostImpls?: Record<string, Record<string, unknown>>;
  /**
   * Additional interface identifiers to satisfy with throwing-router
   * empty-provider shims. The loader always creates shims for every
   * interface in `wasiInterfaces` that `registerHostProviders`
   * skipped (typedef-only interfaces the wasm still declares as
   * imports); this option extends the shim list with caller-supplied
   * names — a componentize-js output that declares a typedef-only
   * `wasi:sockets/*` import the WASI baseline doesn't cover, for
   * instance. If the wasm actually calls a function on a shimmed
   * interface, the router throws with a diagnostic pointing at the
   * interface + function index.
   */
  readonly emptyProviderShims?: readonly string[];
  /**
   * Filesystem preopens + mkdirs threaded to the standard polyfill.
   * Rarely needed — componentize-js output usually doesn't touch the
   * filesystem — but retained for the general case (a caller who
   * componentizes a script that reads config from a virtual FS).
   */
  readonly filesystem?: {
    readonly preopens?: readonly { path: string }[];
    readonly mkdirs?: readonly string[];
  };
  /**
   * Optional environment variables threaded to the standard polyfill.
   */
  readonly environment?: Readonly<Record<string, string>>;
  /**
   * Best-effort upper bound on the runtime-guest boot + instantiate
   * step. Default 60 000 ms — long enough for a cold-start on a slow
   * client, short enough that a misconfiguration surfaces as a
   * bounded failure rather than a hang.
   */
  readonly instantiationTimeoutMs?: number;
  /**
   * Test hook: pre-loaded runtime-guest bindings module. When
   * provided, the loader uses it verbatim instead of dynamic-
   * importing `portable.bindings` from the manifest. Lets a unit
   * test inject a stub-driven bindings module without touching the
   * real filesystem / fetch pipeline.
   */
  readonly bindingsModule?: PortableWasmBindingsModule;
  /**
   * Test hook: pre-booted driver. When provided, the loader skips
   * the `@tegmentum/wasmos-browser` boot chain entirely and drives
   * the supplied driver directly through parseComponent →
   * registerHostProviders → instantiateWithImports → callExport.
   * Compose with `bindingsModule` for a fully in-process boot.
   */
  readonly driver?: PortableWasmDriver;
  /**
   * Test hook: pre-fetched component bytes. When provided, the
   * loader uses these instead of issuing a `fetch(portable.artifact)`.
   * Lets a unit test avoid staging a real wasm file.
   */
  readonly componentBytes?: Uint8Array;
}

/**
 * Default WASI interface set the componentize-js 0.22.x output
 * imports. Tagged `@0.2.10` to match — the runtime-guest's import-
 * name matching is exact, unlike wasi-polyfill's version-agnostic
 * plugin resolver, so the interface tag on the impl side must match
 * the wasm's declared import tag verbatim. If componentize-js bumps
 * its baseline (unlikely without prior notice), override via
 * `options.portable.wasiInterfaces` and regenerate the bindings.
 *
 * `wasi:http/*@0.2.10` is included because componentize-js's built-
 * in `fetch` implementation compiles into the wasm regardless of
 * whether the extension uses it — the interface has to be satisfied
 * even if the JS never calls out. Consumers pass no-op impls for
 * these (see `options.portable.hostImpls`) when they want an
 * outbound-fetch-denied stance.
 */
/**
 * Interfaces the componentize-js output currently imports but that
 * the `wit-js-bindgen --role runtime-guest` `registerHostProviders`
 * skips (typedef-only — no functions, just resource types the wasm
 * hands out). The loader still has to satisfy them at instantiate
 * time, so it registers throwing-router shims per name. Callers with
 * a componentize-js baseline that shifts extend the list via
 * `options.portable.emptyProviderShims`.
 *
 * Keep this list narrow: the runtime rejects providers for
 * interfaces the wasm does NOT import ("caller supplied an
 * ImportedInstance under name '<iface>' but the component declares
 * no matching import"), so speculative shims for interfaces the
 * baseline doesn't use will BREAK a boot rather than help.
 */
export const DEFAULT_PORTABLE_TYPEDEF_ONLY_INTERFACES: readonly string[] =
  Object.freeze([
    "wasi:io/error@0.2.10",
    "wasi:cli/terminal-input@0.2.10",
    "wasi:cli/terminal-output@0.2.10",
  ]);

export const DEFAULT_PORTABLE_WASI_INTERFACES: readonly string[] =
  Object.freeze([
    "wasi:cli/environment@0.2.10",
    "wasi:cli/exit@0.2.10",
    "wasi:cli/stdin@0.2.10",
    "wasi:cli/stdout@0.2.10",
    "wasi:cli/stderr@0.2.10",
    "wasi:cli/terminal-input@0.2.10",
    "wasi:cli/terminal-output@0.2.10",
    "wasi:cli/terminal-stdin@0.2.10",
    "wasi:cli/terminal-stdout@0.2.10",
    "wasi:cli/terminal-stderr@0.2.10",
    "wasi:clocks/monotonic-clock@0.2.10",
    "wasi:clocks/wall-clock@0.2.10",
    "wasi:filesystem/preopens@0.2.10",
    "wasi:filesystem/types@0.2.10",
    "wasi:io/error@0.2.10",
    "wasi:io/poll@0.2.10",
    "wasi:io/streams@0.2.10",
    "wasi:random/random@0.2.10",
    "wasi:random/insecure-seed@0.2.10",
    "wasi:http/outgoing-handler@0.2.10",
    "wasi:http/types@0.2.10",
  ]);

/**
 * D-019 loader — fetches the manifest, dispatches on
 * `manifest.isolation`, and returns a `HostComponent` handle ready
 * to register against a `HostComponentRegistry`.
 *
 * Isolation dispatch:
 * - `trusted-realm` (Phase-1) — dynamic-imports the entrypoint in
 *   the parent realm, validates the module against the manifest's
 *   world via `createHostAdapter`, wraps it directly.
 * - `worker` (Phase-2) — constructs a `Worker` from the harness's
 *   bootstrap module URL, waits for the `ready` handshake, sends
 *   the `bootstrap` frame carrying the extension entrypoint + world,
 *   returns a `WorkerProxy`-backed adapter. The extension lives
 *   inside the worker; the parent never sees the module object.
 * - `portable-wasm` (Phase-3) — the manifest declares a `.wasm`
 *   artefact `componentize-js` produced at package time; that
 *   artefact is what NON-browser hosts (Wasmtime / WAMR / Nanos /
 *   a native WasmOS instance) load. In the browser realm this
 *   loader falls back to `manifest.portable.browserFallback`
 *   (defaults to `trusted-realm`) for the actual in-realm
 *   execution — the JS runs directly, no embedded engine cost.
 *   The `wasmArtifact` field on the returned `HostComponent` gives
 *   downstream tooling the artefact URL for cross-host deployment.
 *
 * `browser-js` target only. `wasm` throws because the loader would
 * need to route through `WebAssembly.instantiate` / component-model
 * plumbing — that lives in `wasmos-ui-runtime`, not here.
 * Portable-wasm manifests targeting non-browser hosts continue to
 * declare `target: "browser-js"` because the JS source is what
 * runs on the browser side; the `.wasm` sidecar is what
 * non-browser hosts consume.
 */
export async function loadHostComponent(
  manifestUrl: string,
  entrypointBase: string,
  options: LoadHostComponentOptions = {},
): Promise<HostComponent> {
  const manifest = await fetchManifest(manifestUrl);

  if (manifest.target !== "browser-js") {
    throw new AdapterError(
      manifest.world,
      `loader: target "${manifest.target}" is not supported (browser-js only)`,
    );
  }

  if (manifest.isolation === "portable-wasm") {
    return loadPortableHostComponent(manifest, entrypointBase, options);
  }

  if (manifest.isolation === "worker") {
    return loadWorkerHostComponent(manifest, entrypointBase, options);
  }

  // trusted-realm — Phase-1 path.
  return loadTrustedRealmHostComponent(manifest, entrypointBase, undefined, options);
}

/**
 * Silent-fallback wrapper for the loader's JSPI opt-in path. When
 * `options.jspi === true`, tries `createJspiAdapter`; on
 * `JspiUnavailableError` logs via `options.logMessage` (defaults to
 * `console.warn`) and returns the plain adapter. Every other error
 * class re-throws — a JSPI availability probe should not swallow
 * an unrelated `TypeError`.
 *
 * Returns a tuple: the adapter (possibly wrapped) plus a boolean
 * indicating whether the wrap actually happened. Callers thread
 * the boolean onto the `HostComponent.jspi` field so consumers can
 * inspect whether the JSPI path is active without probing the
 * adapter's methods for a discriminant.
 */
function maybeWrapWithJspi(
  adapter: HostAdapter,
  options: LoadHostComponentOptions,
): { adapter: HostAdapter | JspiAdapter; jspi: boolean } {
  if (options.jspi !== true) return { adapter, jspi: false };
  try {
    const wrapped = createJspiAdapter(adapter);
    return { adapter: wrapped, jspi: true };
  } catch (err) {
    if (err instanceof JspiUnavailableError) {
      const log = options.logMessage ?? defaultLogMessage;
      log(
        `@wasmos/host-component: JSPI requested but unavailable (${err.reason}); ` +
          `falling back to plain HostAdapter — the WIT contract's future/pollable ` +
          `surface stays the source of truth.`,
      );
      return { adapter, jspi: false };
    }
    throw err;
  }
}

function defaultLogMessage(message: string): void {
  const g = globalThis as { console?: { warn?: (msg: string) => void } };
  if (typeof g.console?.warn === "function") g.console.warn(message);
}

async function loadTrustedRealmHostComponent(
  manifest: WasmosExtensionManifest,
  entrypointBase: string,
  wasmArtifact?: URL,
  options: LoadHostComponentOptions = {},
): Promise<HostComponent> {
  const specifier = resolveEntrypoint(manifest.entrypoint, entrypointBase);
  const module = (await import(specifier)) as object;
  const base = createHostAdapter(module, manifest.world);
  const { adapter, jspi } = maybeWrapWithJspi(base, options);

  const implementation: ComponentImplementation = {
    kind: "host",
    execution: "trusted-realm",
    module,
    world: manifest.world,
  };

  return Object.freeze({
    manifest,
    adapter,
    implementation,
    jspi,
    ...(wasmArtifact !== undefined ? { wasmArtifact } : {}),
  });
}

/**
 * Portable-wasm dispatch — W2 rewire, 2026-08-10. Two lanes:
 *
 * 1. **Real runtime-guest instantiation.** When the manifest carries
 *    both `portable.artifact` (the componentize-js-produced
 *    `.wasm`) AND `portable.bindings` (the `wit-js-bindgen --role
 *    runtime-guest` output), OR when the caller supplies the same
 *    pair via `options.portable`, the loader takes the runtime-guest
 *    path:
 *
 *      - fetch component bytes (or use `options.portable.componentBytes`)
 *      - boot the wasm-cm runtime-guest interpreter via
 *        `@tegmentum/wasmos-browser`'s `bootRuntimeGuestFromUrl`
 *        (or use `options.portable.driver`)
 *      - build the WASI providers via
 *        `@wasmos/runtime-guest-bridge`'s `createStandardPolyfill`
 *        + `createWasiProviders`
 *      - dynamic-import (or use `options.portable.bindingsModule`)
 *        the bindings module and call `registerHostProviders`
 *      - `parseComponent` → `instantiateWithImports` →
 *        `bindRuntimeGuest`
 *      - wrap the exported interface as a `HostAdapter`
 *
 *    This is the "componentize-js output actually runs in the
 *    browser as wasm" story — the JS goes through the JS→wasm
 *    build pipeline, and the wasm runs through the shared
 *    runtime-guest driver. No jco. No wasi-polyfill on the boot
 *    surface (the bridge wraps it internally).
 *
 * 2. **Legacy browser-fallback.** When either `portable.artifact`
 *    or `portable.bindings` is missing (a manifest that hasn't been
 *    packed yet), the loader falls back to
 *    `manifest.portable.browserFallback` (defaults to
 *    `trusted-realm`) — dynamic-imports the JS entrypoint, wraps
 *    it. Backwards-compatible with the pre-W2 behaviour so a
 *    manifest still loads while the pack script catches up.
 *
 * Per D-019 Phase-4 constraint: `jspi: true` is IGNORED under
 * `isolation: "portable-wasm"` for either lane. componentize-js's
 * output has its own async model via its embedded JS engine's
 * promising boundary; JSPI applies to the trusted-realm + worker
 * paths only.
 */
async function loadPortableHostComponent(
  manifest: WasmosExtensionManifest,
  entrypointBase: string,
  options: LoadHostComponentOptions,
): Promise<HostComponent> {
  const wasmArtifact = resolvePortableArtifact(manifest, entrypointBase);
  // Drop `jspi:true` before dispatching either lane — the wrap
  // would silently violate the portable-wasm contract in both.
  const portableOptions: LoadHostComponentOptions =
    options.jspi === true
      ? (() => {
          const log = options.logMessage ?? defaultLogMessage;
          log(
            "@wasmos/host-component: jspi:true ignored under isolation:portable-wasm — " +
              "componentize-js has its own async model; JSPI applies to trusted-realm + worker only.",
          );
          const { jspi: _jspi, ...rest } = options;
          void _jspi;
          return rest;
        })()
      : options;

  // Runtime-guest real-instantiation lane — trigger when the
  // manifest is packed (artifact + bindings) OR when the caller
  // supplied explicit test hooks that stand in for both.
  const canRealInstantiate =
    (manifest.portable?.artifact !== undefined &&
      manifest.portable?.bindings !== undefined) ||
    portableOptions.portable?.bindingsModule !== undefined ||
    portableOptions.portable?.driver !== undefined;
  if (canRealInstantiate) {
    return loadPortableRuntimeGuestHostComponent(
      manifest,
      entrypointBase,
      wasmArtifact,
      portableOptions,
    );
  }

  // Legacy browser-fallback lane — reach for the JS entrypoint via
  // trusted-realm or worker. Retained for manifests that haven't
  // been through `pack-portable.mjs` yet.
  const fallback = manifest.portable?.browserFallback ?? "trusted-realm";
  if (fallback === "worker") {
    const inner = await loadWorkerHostComponent(
      manifest,
      entrypointBase,
      portableOptions,
    );
    if (wasmArtifact === undefined) return inner;
    return Object.freeze({
      manifest: inner.manifest,
      adapter: inner.adapter,
      implementation: inner.implementation,
      jspi: inner.jspi,
      wasmArtifact,
    });
  }
  return loadTrustedRealmHostComponent(
    manifest,
    entrypointBase,
    wasmArtifact,
    portableOptions,
  );
}

/**
 * Real portable-wasm instantiation via the runtime-guest stack. See
 * `loadPortableHostComponent`'s docstring for the lane split and
 * `docs/vela-wasmos-browser-runtime.md` for the wider W2 landing
 * plan. Mirrors the reference implementation shipped in
 * `packages/dataset-ducklink/src/ducklink-store.ts` (W1c).
 */
async function loadPortableRuntimeGuestHostComponent(
  manifest: WasmosExtensionManifest,
  entrypointBase: string,
  wasmArtifact: URL | undefined,
  options: LoadHostComponentOptions,
): Promise<HostComponent> {
  const portableOptions = options.portable ?? {};
  const timeoutMs = portableOptions.instantiationTimeoutMs ?? 60_000;

  // ---------- 1. Obtain component bytes ----------
  let componentBytes: Uint8Array;
  if (portableOptions.componentBytes !== undefined) {
    componentBytes = portableOptions.componentBytes;
  } else {
    if (wasmArtifact === undefined) {
      throw new PortableWasmBootError(
        manifest.world,
        "portable-wasm manifest requires portable.artifact (with a URL-shaped entrypointBase) " +
          "or options.portable.componentBytes to locate the wasm binary",
      );
    }
    componentBytes = await fetchComponentBytes(manifest.world, wasmArtifact);
  }

  // ---------- 2. Obtain the runtime-guest driver ----------
  let driver: PortableWasmDriver;
  if (portableOptions.driver !== undefined) {
    driver = portableOptions.driver;
  } else {
    driver = await bootDefaultRuntimeGuestDriver(
      manifest.world,
      portableOptions.runtimeGuestUrl,
      timeoutMs,
    );
  }

  // ---------- 3. Load the runtime-guest bindings module ----------
  // Loaded before impls-build so the FU-4 Path B `IMPORT_RESULT_SHAPES`
  // export (when present) can feed the throws-on-error wrap decision.
  const bindingsModule =
    portableOptions.bindingsModule ??
    (await loadPortableBindingsModule(manifest, entrypointBase));

  // ---------- 4. Build the host-provider impls ----------
  const wasiInterfaces =
    portableOptions.wasiInterfaces ?? DEFAULT_PORTABLE_WASI_INTERFACES;
  const wasiBundle = await buildDefaultWasiImpls(
    manifest.world,
    wasiInterfaces,
    portableOptions.filesystem,
    portableOptions.environment,
    portableOptions.driver !== undefined,
    bindingsModule.IMPORT_RESULT_SHAPES,
  );
  const wasiImpls = wasiBundle.impls;
  const dropDispatchers = wasiBundle.dropDispatchers;
  const impls: Record<string, Record<string, unknown>> = {
    ...wasiImpls,
    ...(portableOptions.hostImpls ?? {}),
  };

  // ---------- 5. parseComponent → registerHostProviders → instantiate ----------
  let instanceHandle: number;
  // Late-bound name-keyed router resolver (bytecodealliance/wasm-tools#2618).
  // Introspect wants the post-instantiate `instanceHandle`, but the
  // router callbacks close over `_resolveFuncNames` at
  // `registerHostProviders` time. Threading a lazy closure lets the
  // resolver be populated *after* instantiate — the emitter resolves
  // `_funcNames` on first dispatch, by which time this local has
  // been set. Left `undefined` when the driver has no introspect FFI
  // or the manifest is empty; the emitter's positional array is the
  // correct fallback for those cases.
  let boundResolveFuncNames:
    | ((iface: string) => string[] | undefined)
    | undefined;
  const lazyResolveFuncNames = (iface: string): string[] | undefined =>
    boundResolveFuncNames?.(iface);
  try {
    const componentHandle = driver.parseComponent(componentBytes);
    const providerHandles = bindingsModule.registerHostProviders(driver, impls, {
      resolveFuncNames: lazyResolveFuncNames,
    });
    // The bindings' `registerHostProviders` skips typedef-only
    // interfaces (interfaces with no functions — `wasi:io/error`,
    // `wasi:cli/terminal-input`, etc. carry only resource typedefs).
    // The runtime-guest still needs those provider slots filled at
    // instantiate time or it aborts with `component-level import
    // '<iface>' was not satisfied by the caller`. Register throwing-
    // router shims for the CALLER-DECLARED typedef-only interfaces
    // (`options.portable.emptyProviderShims`) plus the known
    // componentize-js baseline
    // (`DEFAULT_PORTABLE_TYPEDEF_ONLY_INTERFACES`). Do NOT default
    // to the full WASI list — the runtime rejects providers for
    // interfaces the wasm did NOT declare as imports, so a shim for
    // an unimported interface breaks the boot.
    const shimList = new Set([
      ...DEFAULT_PORTABLE_TYPEDEF_ONLY_INTERFACES,
      ...(portableOptions.emptyProviderShims ?? []),
    ]);
    for (const iface of shimList) {
      if (iface in providerHandles) continue;
      const handle = driver.registerHostProvider(iface, 64);
      driver.registerRouter(handle, (funcIdx: number) => {
        throw new Error(
          `@wasmos/host-component: typedef-only iface shim reached for ${iface} funcIdx=${funcIdx} — the wasm called a function on an interface the loader assumed was typedef-only`,
        );
      });
      providerHandles[iface] = handle;
    }
    const importList = Object.entries(providerHandles).map(
      ([interfaceName, providerHandle]) => ({ interfaceName, providerHandle }),
    );
    // In JSPI mode `driver.instantiateWithImports` returns a
    // `Promise<number>` (its underlying export is `WebAssembly.promising`-
    // wrapped so a host callback fired during instantiation can suspend);
    // in sync mode it returns the handle directly. Await unconditionally
    // — awaiting a plain number is a no-op — so the handle stored in
    // `instanceHandle` is always the concrete u32. Without this await
    // the Promise object itself gets captured by the bindings closure
    // and later passed verbatim into `driver.callExport(handle, …)`,
    // which coerces the object to a bogus u64 and traps with
    // `wasmcm_call_export_v2: guest err tag=8 msg=instance handle out
    // of range` on the first export invocation.
    instanceHandle = await driver.instantiateWithImports(componentHandle, importList);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    throw new PortableWasmBootError(
      manifest.world,
      `runtime-guest instantiate failed: ${msg}`,
    );
  }

  // Serialize concurrent `driver.callExport` invocations against the
  // runtime-guest instance. Under JSPI mode the underlying export is
  // `WebAssembly.promising`-wrapped, so a call that suspends on a
  // host callback (WASI I/O, allocator hop, …) yields the JS event
  // loop; a second caller entering `callExport` while the first is
  // still parked trips wasm-cm's cross-instance-nesting guard
  // (`ReentrancyGuard::try_enter` in `crates/wasmcm-runtime/src/
  // reentrancy.rs`) and rejects with
  // `reentry into instance #N rejected (cross-instance-nesting)`.
  //
  // The @wasmos/sdk `LiveInstance.callChain` closes the same race for
  // its consumers (packages/sdk/src/instantiate.ts §"Serialize
  // concurrent callExport invocations"), and the dataset-ducklink
  // reference implementation applies the same per-instance queue at
  // the driver-proxy layer. The portable-wasm host-component adapter
  // drives the raw runtime-guest driver directly (no LiveInstance)
  // and its `HostAdapter.invoke` surface can be driven concurrently
  // by arbitrary framework code, so we reproduce the same per-instance
  // proxy here — factored into
  // `@wasmos/runtime-guest-bridge`'s `serializeDriverCallExport` after
  // the pattern shipped in both this loader and dataset-ducklink.
  //
  // Install the proxy AFTER the linear boot sequence (parseComponent
  // → registerHostProviders → typedef-only shim registration →
  // instantiateWithImports) so the single-caller boot path stays on
  // the raw driver method and never observes a Promise-wrapped return
  // shape it did not sign up for. The nk2 landing (008c774) originally
  // installed the proxy right after driver acquisition, but that put
  // every intermediate boot-time callback dispatch under a
  // `callChain.then(run)` microtask hop the boot sequence did not
  // depend on and could not benefit from — the concurrent-driven
  // surface only opens once `bindRuntimeGuest`'s emitted closures
  // return to the caller as a `HostAdapter.invoke` target. The
  // emitted bindings look up `driver.callExport` dynamically at each
  // call (see the reference componentize-js output in
  // `examples/js-host-log/dist/log-implementer.runtime-guest.mjs`
  // §`bindRuntimeGuest` — `driver.callExport(instanceHandle, ...)`
  // is a member expression, not a captured local), so post-boot
  // installation still catches every `HostAdapter.invoke`, every
  // resource-method dispatch, and every emitted-binding
  // `[resource-drop]` fire-and-forget.
  //
  // In-place mutation on the driver object matches ducklink's shape.
  // `portableOptions.driver` callers (tests) hand us a fresh driver
  // per manifest, so the wrap is scoped to this instance.
  //
  // Dynamic-import the bridge helper to match the rest of this
  // loader's laziness — a caller who never opts into portable-wasm
  // pays no bundle cost. The bridge is already a hard dep of this
  // package (see package.json § dependencies), so this import cannot
  // fail in a well-installed workspace.
  const {
    serializeDriverCallExport,
    wireDropDispatchers,
    buildResolveTypeIdxFromIntrospect,
    buildResolveFuncNamesFromIntrospect,
    buildIsResourceImportedFromIntrospect,
  } = await import("@wasmos/runtime-guest-bridge");
  serializeDriverCallExport(driver);

  // ---------- 6. bindRuntimeGuest → HostAdapter facade ----------
  const api = bindingsModule.bindRuntimeGuest(driver, instanceHandle);
  const adapter = buildPortableAdapter(manifest.world, api);

  // Wire the bridge's `dropDispatchers` map into the driver's nm3-era
  // `onImportedResourceDrop` seam so imported-resource polyfill state
  // (wasi:io/streams, wasi:filesystem/types, …) gets cleaned up at
  // runtime `canon.resource.drop`. FU-1 (2026-08-15): the resolver
  // now consumes `driver.introspect()`'s machine-readable
  // `resources: [{name, typeIdx}]` array so every known pair
  // registers a real observer. Drivers that predate the introspect
  // wrapper fall back to the pre-FU-1 stub resolver — no regression
  // vs the no1 baseline, and the seam is still installed.
  try {
    let resolveTypeIdx: (iface: string, resource: string) => number | undefined;
    let isResourceImported: ((iface: string, resource: string) => boolean) | undefined;
    if (typeof (driver as { introspect?: unknown }).introspect === "function") {
      try {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const manifest2 = (driver as any).introspect(instanceHandle);
        resolveTypeIdx = buildResolveTypeIdxFromIntrospect(manifest2);
        isResourceImported = buildIsResourceImportedFromIntrospect(manifest2);
        // Populate the late-bound `resolveFuncNames` seam registered
        // pre-instantiate (bytecodealliance/wasm-tools#2618). The
        // emitter's router callback resolves `_funcNames` on first
        // dispatch, so setting this before the first host callback
        // fires is sufficient. `boundResolveFuncNames` was declared
        // in the pre-instantiate block above; assigning it here
        // means every subsequent router dispatch keys off names.
        boundResolveFuncNames = buildResolveFuncNamesFromIntrospect(manifest2);
      } catch (err) {
        // eslint-disable-next-line no-console
        console.warn(
          `[host-component/${manifest.world}] driver.introspect failed; falling back to stub resolver: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
        resolveTypeIdx = () => undefined;
      }
    } else {
      resolveTypeIdx = () => undefined;
    }
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const wireResult = (wireDropDispatchers as any)(
      driver,
      instanceHandle,
      dropDispatchers,
      { resolveTypeIdx, isResourceImported },
    );
    if (wireResult.unresolved.length > 0) {
      // eslint-disable-next-line no-console
      console.warn(
        `[host-component/${manifest.world}] wireDropDispatchers: ${wireResult.unresolved.length} pair(s) unresolved, ${wireResult.wired} wired. ` +
          `Imported-resource polyfill state may leak at drop for these pairs (introspect() surfaced no typeIdx). ` +
          `Unresolved: ${wireResult.unresolved
            .map((p: { interfaceName: string; resourceName: string }) => `${p.interfaceName}.${p.resourceName}`)
            .join(", ")}`,
      );
    }
  } catch (err) {
    // The bridge helper throws a targeted diagnostic when the driver
    // predates nm3 (`e1b2a29` / `b633bc5`). Swallow with a warning
    // so a stale wasmos-browser build doesn't fail the whole boot.
    // eslint-disable-next-line no-console
    console.warn(
      `[host-component/${manifest.world}] wireDropDispatchers unavailable: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
  }

  const implementation: ComponentImplementation = {
    kind: "host",
    execution: "portable-wasm",
    world: manifest.world,
  };

  return Object.freeze({
    manifest,
    adapter,
    implementation,
    jspi: false,
    ...(wasmArtifact !== undefined ? { wasmArtifact } : {}),
  });
}

/**
 * Fetch the wasm bytes at `wasmArtifact`. Accepts both `http(s)://`
 * and `file://` URLs — the latter lets a Node-side smoke test drive
 * the same code path without a running HTTP server.
 */
async function fetchComponentBytes(
  world: string,
  wasmArtifact: URL,
): Promise<Uint8Array> {
  if (wasmArtifact.protocol === "file:") {
    try {
      const { readFile } = await import("node:fs/promises");
      const { fileURLToPath } = await import("node:url");
      const buf = await readFile(fileURLToPath(wasmArtifact));
      return new Uint8Array(buf);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      throw new PortableWasmBootError(
        world,
        `failed to read wasm artifact from ${wasmArtifact.href}: ${msg}`,
      );
    }
  }
  const resp = await fetch(wasmArtifact.href);
  if (!resp.ok) {
    throw new PortableWasmBootError(
      world,
      `failed to fetch wasm artifact ${wasmArtifact.href} (status ${resp.status} ${resp.statusText})`,
    );
  }
  return new Uint8Array(await resp.arrayBuffer());
}

/**
 * Dynamic-import `@tegmentum/wasmos-browser` + boot the runtime-
 * guest interpreter. Kept as a variable-held-specifier dynamic import
 * so a bundler treats it as "unknown dynamic" and skips static
 * resolution — the trusted-realm + worker consumers of this package
 * pay no cost.
 *
 * The runtime-guest wasm URL is resolved via three lanes, in order:
 *
 *   1. Caller-supplied `runtimeGuestUrl` — an explicit URL / string
 *      the caller knows how to fetch. Node consumers prefer a
 *      `file://` URL; browser consumers usually go through a
 *      bundler-shaped path.
 *   2. `import.meta.resolve("@tegmentum/wasmos-browser/runtime-guest.wasm")`
 *      — works in Node 20+ AND in bundlers that pass through
 *      `import.meta.resolve`. The package.json subpath export at
 *      `./runtime-guest.wasm` maps to the bundled wasm file. This is
 *      the portable default and the reason this landing does not
 *      depend on Vite's `?url` import syntax.
 *   3. `import("@tegmentum/wasmos-browser/runtime-guest.wasm?url")`
 *      — Vite / esbuild-shaped asset-URL fallback. Only reached when
 *      `import.meta.resolve` is unavailable and the caller did not
 *      supply a URL.
 *
 * After resolution the bytes are read once and passed to
 * `bootRuntimeGuest(bytes)`. Using the byte-shaped entrypoint (rather
 * than `bootRuntimeGuestFromUrl`) keeps the code portable across Node
 * (`file://` URLs are read via `fs`) and browser (`http(s)://` URLs
 * via `fetch`) without the wasmos-browser side having to know which
 * environment it's in.
 */
async function bootDefaultRuntimeGuestDriver(
  world: string,
  runtimeGuestUrl: URL | string | undefined,
  timeoutMs: number,
): Promise<PortableWasmDriver> {
  const specWasmosBrowser: string = "@tegmentum/wasmos-browser";
  let wasmosBrowserMod: unknown;
  try {
    wasmosBrowserMod = await import(specWasmosBrowser);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    throw new PortableWasmBootError(
      world,
      `failed to load @tegmentum/wasmos-browser: ${msg}`,
    );
  }
  const resolvedUrl = await resolveRuntimeGuestUrl(world, runtimeGuestUrl);
  const bytes = await readRuntimeGuestBytes(world, resolvedUrl);
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const bootRuntimeGuest = (wasmosBrowserMod as any).bootRuntimeGuest as
    | ((bytes: Uint8Array, opts?: { jspi?: boolean | "auto" }) => Promise<{ driver: PortableWasmDriver }>)
    | undefined;
  if (typeof bootRuntimeGuest !== "function") {
    throw new PortableWasmBootError(
      world,
      "@tegmentum/wasmos-browser does not export bootRuntimeGuest — upgrade required",
    );
  }
  try {
    // Let the driver pick JSPI when the host supports it (Node 22+,
    // browsers with the flag) and fall back to sync otherwise. The
    // earlier `jspi: false` pin cited the wit-js-bindgen v0.1 emitter
    // sync assumption in `bindRuntimeGuest`; that assumption has since
    // been retired by the emitter's Promise-unwrap on the host-call
    // router path, so guests whose provider impls need async (notably
    // wasi-polyfill's `[method]output-stream.blocking-write-and-flush`)
    // can now flow through without wedging the sync driver. Callers
    // with a bespoke driver can still override by supplying
    // `options.portable.driver` directly.
    const boot = await withTimeout(
      bootRuntimeGuest(bytes, { jspi: "auto" }),
      timeoutMs,
      `runtime-guest boot exceeded ${timeoutMs} ms`,
    );
    let driver = boot.driver;
    // Some wasmos-browser builds expose `registerRouter` as a module-
    // level export rather than a driver instance method. Splice it on
    // if the driver doesn't already carry one.
    if (typeof (driver as { registerRouter?: unknown }).registerRouter !== "function") {
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const moduleRegisterRouter = (wasmosBrowserMod as any).registerRouter;
      if (typeof moduleRegisterRouter === "function") {
        driver = Object.assign(driver, { registerRouter: moduleRegisterRouter });
      } else {
        throw new PortableWasmBootError(
          world,
          "@tegmentum/wasmos-browser boot did not return a driver with registerRouter — " +
            "upgrade wasmos-browser to a build that exposes registerRouter " +
            "(see wit-js-bindgen@f3-driver-registerrouter).",
        );
      }
    }
    return driver;
  } catch (err) {
    if (err instanceof PortableWasmBootError) throw err;
    const msg = err instanceof Error ? err.message : String(err);
    throw new PortableWasmBootError(world, `runtime-guest boot failed: ${msg}`);
  }
}

/**
 * Resolve the runtime-guest wasm URL. See `bootDefaultRuntimeGuestDriver`
 * for the three-lane resolution order.
 */
async function resolveRuntimeGuestUrl(
  world: string,
  runtimeGuestUrl: URL | string | undefined,
): Promise<URL> {
  if (runtimeGuestUrl !== undefined) {
    if (runtimeGuestUrl instanceof URL) return runtimeGuestUrl;
    try {
      return new URL(runtimeGuestUrl);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      throw new PortableWasmBootError(
        world,
        `runtimeGuestUrl is not a valid URL: ${msg}`,
      );
    }
  }
  // Try import.meta.resolve — the portable path across Node + bundlers.
  // `import.meta.resolve` returns a URL string synchronously in Node 20+.
  const meta = import.meta as { resolve?: (specifier: string) => string };
  if (typeof meta.resolve === "function") {
    try {
      const resolved = meta.resolve(
        "@tegmentum/wasmos-browser/runtime-guest.wasm",
      );
      return new URL(resolved);
    } catch (err) {
      // Fall through to the ?url asset-import fallback.
      void err;
    }
  }
  // Vite / esbuild fallback — `?url` asset import returns the string
  // URL as the default export.
  const specUrl: string = "@tegmentum/wasmos-browser/runtime-guest.wasm?url";
  try {
    const mod = (await import(specUrl)) as { default: string };
    return new URL(mod.default);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    throw new PortableWasmBootError(
      world,
      `could not resolve @tegmentum/wasmos-browser/runtime-guest.wasm — ` +
        `pass options.portable.runtimeGuestUrl explicitly. Underlying: ${msg}`,
    );
  }
}

/**
 * Fetch the runtime-guest wasm bytes from the resolved URL. Handles
 * both `http(s)://` (via `fetch`) and `file://` (via `fs`) — Node's
 * built-in `fetch` refuses `file://`, so the file path is handled
 * explicitly here.
 */
async function readRuntimeGuestBytes(world: string, url: URL): Promise<Uint8Array> {
  if (url.protocol === "file:") {
    try {
      const { readFile } = await import("node:fs/promises");
      const { fileURLToPath } = await import("node:url");
      const buf = await readFile(fileURLToPath(url));
      return new Uint8Array(buf);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      throw new PortableWasmBootError(
        world,
        `failed to read runtime-guest wasm from ${url.href}: ${msg}`,
      );
    }
  }
  const resp = await fetch(url.href);
  if (!resp.ok) {
    throw new PortableWasmBootError(
      world,
      `failed to fetch runtime-guest wasm ${url.href} (status ${resp.status} ${resp.statusText})`,
    );
  }
  return new Uint8Array(await resp.arrayBuffer());
}

/**
 * Build the standard WASI impls set the componentize-js output
 * typically imports. Consumes `@wasmos/runtime-guest-bridge`'s
 * `createStandardPolyfill` + `createWasiProviders` — the same pair
 * `@wasmos/dataset-ducklink` uses in W1c. Kept as a runtime-only
 * shape so a test that stubs out the driver can also stub out the
 * bridge (via the `driver` test hook — the WASI plumbing is
 * unreachable when the caller drives a fully stubbed instance).
 *
 * When the caller supplied a `driver` test hook we DEFAULT to
 * empty impls (the stub doesn't need real WASI) — a caller who
 * genuinely wants WASI wired into a stub driver can still pass
 * `hostImpls` explicitly.
 */
async function buildDefaultWasiImpls(
  world: string,
  wasiInterfaces: readonly string[],
  filesystem:
    | { readonly preopens?: readonly { path: string }[]; readonly mkdirs?: readonly string[] }
    | undefined,
  environment: Readonly<Record<string, string>> | undefined,
  driverIsStub: boolean,
  resultShapes:
    | Readonly<Record<string, Readonly<Record<string, "result">>>>
    | undefined,
): Promise<{
  impls: Record<string, Record<string, unknown>>;
  dropDispatchers: unknown;
  missing: string[];
  denied: string[];
}> {
  if (driverIsStub) {
    return { impls: {}, dropDispatchers: {}, missing: [], denied: [] };
  }
  const specBridge: string = "@wasmos/runtime-guest-bridge";
  let bridgeMod: unknown;
  try {
    bridgeMod = await import(specBridge);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    throw new PortableWasmBootError(
      world,
      `failed to load @wasmos/runtime-guest-bridge: ${msg}`,
    );
  }
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const createStandardPolyfill = (bridgeMod as any).createStandardPolyfill as
    | ((opts: {
        filesystem?: { preopens?: Array<{ path: string }>; mkdirs?: string[] };
        environment?: Record<string, string>;
      }) => Promise<unknown>)
    | undefined;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const createWasiProvidersWithLifecycle = (bridgeMod as any)
    .createWasiProvidersWithLifecycle as
    | ((opts: {
        polyfill?: unknown;
        interfaces?: readonly string[];
        resultShapes?: Readonly<
          Record<string, Readonly<Record<string, "result">>>
        >;
      }) => Promise<{
        impls: Record<string, Record<string, unknown>>;
        dropDispatchers: unknown;
        missing: string[];
        denied: string[];
      }>)
    | undefined;
  if (
    typeof createStandardPolyfill !== "function" ||
    typeof createWasiProvidersWithLifecycle !== "function"
  ) {
    throw new PortableWasmBootError(
      world,
      "@wasmos/runtime-guest-bridge does not export createStandardPolyfill / createWasiProvidersWithLifecycle",
    );
  }
  const polyfill = await createStandardPolyfill({
    filesystem: filesystem
      ? {
          preopens: filesystem.preopens ? [...filesystem.preopens] : undefined,
          mkdirs: filesystem.mkdirs ? [...filesystem.mkdirs] : undefined,
        }
      : undefined,
    environment: environment ? { ...environment } : undefined,
  });
  return await createWasiProvidersWithLifecycle({
    polyfill,
    interfaces: wasiInterfaces,
    resultShapes,
  });
}

/**
 * Dynamic-import the runtime-guest bindings module referenced by
 * `manifest.portable.bindings`. Resolved against `entrypointBase`
 * the same way `manifest.entrypoint` is (see `resolveEntrypoint`).
 * Variable-held-specifier dynamic import so bundlers treat it as
 * "unknown dynamic" (matches the W1c ducklink pattern).
 */
async function loadPortableBindingsModule(
  manifest: WasmosExtensionManifest,
  entrypointBase: string,
): Promise<PortableWasmBindingsModule> {
  const rel = manifest.portable?.bindings;
  if (rel === undefined) {
    throw new PortableWasmBootError(
      manifest.world,
      "runtime-guest instantiation requires portable.bindings — pass options.portable.bindingsModule as an override",
    );
  }
  const specifier: string = resolveEntrypoint(rel, entrypointBase);
  let mod: unknown;
  try {
    mod = await import(specifier);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    throw new PortableWasmBootError(
      manifest.world,
      `failed to load runtime-guest bindings ${specifier}: ${msg}`,
    );
  }
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const registerHostProviders = (mod as any).registerHostProviders as
    | PortableWasmBindingsModule["registerHostProviders"]
    | undefined;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const bindRuntimeGuest = (mod as any).bindRuntimeGuest as
    | PortableWasmBindingsModule["bindRuntimeGuest"]
    | undefined;
  if (
    typeof registerHostProviders !== "function" ||
    typeof bindRuntimeGuest !== "function"
  ) {
    throw new PortableWasmBootError(
      manifest.world,
      `${specifier} is missing registerHostProviders / bindRuntimeGuest exports — re-run wit-js-bindgen --role runtime-guest`,
    );
  }
  return { registerHostProviders, bindRuntimeGuest };
}

/**
 * Wrap the `bindRuntimeGuest` return value as a `HostAdapter`. The
 * emitter organises its return under `api[<interface-id>]` keys —
 * we look up the world's exported interface id (via the world
 * descriptor if registered, otherwise via the first key on the api
 * object) and expose the interface's methods 1:1 on the adapter.
 * Method names come straight from the emitter; the caller invokes
 * them through the same `HostAdapter.invoke(name, args)` / direct
 * `methods[name](...)` shape as trusted-realm / worker execution.
 */
function buildPortableAdapter(
  world: string,
  api: Record<string, unknown>,
): HostAdapter {
  const descriptor = getWorldDescriptor(world);
  const apiKeys = Object.keys(api);
  const interfaceId = descriptor?.interfaceId ?? apiKeys[0];
  if (interfaceId === undefined) {
    throw new PortableWasmBootError(
      world,
      "bindRuntimeGuest returned an empty api — no interface exports found",
    );
  }
  const iface = api[interfaceId];
  if (typeof iface !== "object" || iface === null) {
    throw new PortableWasmBootError(
      world,
      `bindRuntimeGuest api is missing the "${interfaceId}" interface — got keys: ${apiKeys.join(", ")}`,
    );
  }
  const methods: Record<string, (...args: unknown[]) => unknown> = {};
  for (const [name, value] of Object.entries(iface as Record<string, unknown>)) {
    if (typeof value !== "function") continue;
    methods[name] = value.bind(iface) as (...args: unknown[]) => unknown;
  }
  const frozenMethods = Object.freeze(methods);
  return Object.freeze({
    world,
    interfaceId,
    methods: frozenMethods,
    invoke(name: string, args: readonly unknown[]): unknown {
      const method = frozenMethods[name];
      if (method === undefined) {
        throw new AdapterError(
          world,
          `invoke: no such method: ${name} on "${interfaceId}"`,
        );
      }
      return method(...args);
    },
  });
}

/**
 * Timeout helper — mirrors the W1c ducklink implementation. Bounds
 * a Promise; on timeout, rejects with an Error containing `msg`.
 */
function withTimeout<T>(p: Promise<T>, ms: number, msg: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(msg)), ms);
    p.then(
      (v) => {
        clearTimeout(timer);
        resolve(v);
      },
      (e) => {
        clearTimeout(timer);
        reject(e);
      },
    );
  });
}

function resolvePortableArtifact(
  manifest: WasmosExtensionManifest,
  entrypointBase: string,
): URL | undefined {
  const rel = manifest.portable?.artifact;
  if (rel === undefined) return undefined;
  const specifier = resolveEntrypoint(rel, entrypointBase);
  // Only surface a URL when the base was a scheme-qualified URL;
  // a bare filesystem-path base would produce a non-URL string
  // and we'd rather return undefined than a half-typed value the
  // caller has to sniff.
  try {
    return new URL(specifier);
  } catch {
    return undefined;
  }
}

async function loadWorkerHostComponent(
  manifest: WasmosExtensionManifest,
  entrypointBase: string,
  options: LoadHostComponentOptions,
): Promise<HostComponent> {
  const bootstrapUrl = options.bootstrapUrl ?? defaultBootstrapUrl();
  const workerFactory =
    options.workerFactory ?? defaultWorkerFactory();
  const timeoutMs = options.bootstrapTimeoutMs ?? 5000;

  const worker = workerFactory(bootstrapUrl);

  // Wait for `ready` before sending `bootstrap`. This is the
  // "worker is alive, tell me what to run" transition — a missed
  // handshake means the worker never loaded, and we should give up
  // rather than post a bootstrap frame into the void.
  await waitForHandshake(worker, timeoutMs);

  const entrypointSpecifier = resolveEntrypoint(
    manifest.entrypoint,
    entrypointBase,
  );
  // Build the capability descriptor list from the grants. Each
  // adapter's `methods` object gives the worker-side proxy the
  // method-name surface it needs to construct forwarders; the
  // parent keeps the actual implementations (the adapters
  // themselves) for reverse-invoke dispatch.
  const capabilityDescriptors: WorkerCapabilityDescriptor[] = [];
  if (options.grants !== undefined) {
    for (const [interfaceId, adapter] of options.grants) {
      capabilityDescriptors.push({
        interface: interfaceId,
        methods: Object.freeze([...Object.keys(adapter.methods)]),
      });
    }
  }
  const bootstrapMessage: WorkerBootstrap = {
    kind: BOOTSTRAP_KIND,
    entrypoint: entrypointSpecifier,
    world: manifest.world,
    ...(capabilityDescriptors.length > 0
      ? { capabilities: Object.freeze(capabilityDescriptors) }
      : {}),
  };

  const proxy: WorkerProxy = createWorkerProxy({
    worker,
    world: manifest.world,
    ...(options.grants !== undefined ? { capabilities: options.grants } : {}),
  });

  try {
    worker.postMessage(bootstrapMessage);
  } catch (err) {
    proxy.dispose();
    const detail =
      err instanceof Error ? err.message : `postMessage threw ${String(err)}`;
    throw new WorkerAdapterError(manifest.world, detail);
  }

  const implementation: ComponentImplementation = {
    kind: "host",
    execution: "worker",
    world: manifest.world,
  };

  const { adapter, jspi } = maybeWrapWithJspi(proxy, options);
  return Object.freeze({ manifest, adapter, implementation, jspi });
}

function waitForHandshake(
  worker: WorkerLike,
  timeoutMs: number,
): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => {
      cleanup();
      if (typeof worker.terminate === "function") {
        try {
          worker.terminate();
        } catch {
          // best-effort cleanup — the caller is already in a
          // failure path.
        }
      }
      reject(new WorkerBootstrapTimeoutError(timeoutMs));
    }, timeoutMs);

    const listener = (event: MessageEvent): void => {
      if (!isWorkerHandshake(event.data)) return;
      cleanup();
      resolve();
    };

    const cleanup = (): void => {
      clearTimeout(timer);
      worker.removeEventListener("message", listener);
    };

    worker.addEventListener("message", listener);
  });
}

function defaultBootstrapUrl(): URL {
  // Resolves to the compiled `worker/bootstrap.js` sibling of this
  // module in the built output. Browsers with an
  // `import.meta.url`-aware bundler pick this up; Node consumers
  // typically override via `options.bootstrapUrl` when they need to
  // stage the module through a specific transport.
  return new URL("./worker/bootstrap.js", import.meta.url);
}

function defaultWorkerFactory(): (bootstrapUrl: URL) => WorkerLike {
  return (bootstrapUrl: URL): WorkerLike => {
    const g = globalThis as unknown as {
      Worker?: new (url: URL | string, opts?: { type?: string }) => WorkerLike;
    };
    if (typeof g.Worker !== "function") {
      throw new WorkerAdapterError(
        "unknown",
        "no globalThis.Worker — pass options.workerFactory to loadHostComponent",
      );
    }
    return new g.Worker(bootstrapUrl, { type: "module" });
  };
}
