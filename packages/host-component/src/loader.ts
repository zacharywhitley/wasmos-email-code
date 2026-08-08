import { parseManifest, ManifestError } from "./manifest.js";
import { createHostAdapter, AdapterError, type HostAdapter } from "./adapter.js";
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
}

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
 * Portable-wasm dispatch. The `.wasm` component the pack script
 * produces via `componentize-js` is bundled alongside the JS
 * source; on non-browser hosts a sibling loader consumes it. In
 * the browser realm — which is what this loader runs in — the JS
 * source runs directly, so we fall back to trusted-realm (or
 * worker if the manifest opts in). The `wasmArtifact` field on the
 * returned `HostComponent` surfaces the artefact URL so downstream
 * deployment tooling can locate it without re-parsing the manifest.
 */
async function loadPortableHostComponent(
  manifest: WasmosExtensionManifest,
  entrypointBase: string,
  options: LoadHostComponentOptions,
): Promise<HostComponent> {
  const wasmArtifact = resolvePortableArtifact(manifest, entrypointBase);
  // Per D-019 Phase-4 constraint: portable-wasm mode does NOT get
  // JSPI wrapping. componentize-js's output has its own async model
  // via its embedded JS engine's promising boundary; the browser-
  // fallback path here is either trusted-realm (JS runs directly)
  // or worker — both of which WOULD normally accept `jspi: true`,
  // but under a portable-wasm manifest the caller's intent is a
  // portable path, and the JSPI wrap silently violates that. Drop
  // the option before dispatching to the fallback path.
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
