import { parseManifest, ManifestError } from "./manifest.js";
import { createHostAdapter, AdapterError, type HostAdapter } from "./adapter.js";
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
} from "./worker/envelope.js";
import type {
  ComponentImplementation,
  WasmosExtensionManifest,
} from "./types.js";

/**
 * Structured failure for isolation modes the loader does not
 * support in the current phase. Phase-1 rejected both `worker`
 * and `portable-wasm`; Phase-2 lit up `worker` and now this error
 * only fires for `portable-wasm` (which lands in Phase-3 —
 * `componentize-js` fallback).
 *
 * The class carries both `mode` and `phaseLandingIn` so a caller
 * can surface a targeted message ("wait for @wasmos/host-component
 * 0.3.0 for portable-wasm") without string-matching the message
 * text.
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
 */
export interface HostComponent {
  readonly manifest: WasmosExtensionManifest;
  readonly adapter: HostAdapter;
  readonly implementation: ComponentImplementation;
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
 * - `portable-wasm` (Phase-3) — still throws
 *   `UnsupportedIsolationError`.
 *
 * `browser-js` target only in Phase-1/2. `wasm` throws because the
 * loader would need to route through `WebAssembly.instantiate` /
 * component-model plumbing — that lives in `wasmos-ui-runtime`,
 * not here.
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
    throw new UnsupportedIsolationError("portable-wasm");
  }

  if (manifest.isolation === "worker") {
    return loadWorkerHostComponent(manifest, entrypointBase, options);
  }

  // trusted-realm — Phase-1 path.
  const specifier = resolveEntrypoint(manifest.entrypoint, entrypointBase);
  const module = (await import(specifier)) as object;
  const adapter = createHostAdapter(module, manifest.world);

  const implementation: ComponentImplementation = {
    kind: "host",
    execution: "trusted-realm",
    module,
    world: manifest.world,
  };

  return Object.freeze({ manifest, adapter, implementation });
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
  const bootstrapMessage: WorkerBootstrap = {
    kind: BOOTSTRAP_KIND,
    entrypoint: entrypointSpecifier,
    world: manifest.world,
  };

  const proxy: WorkerProxy = createWorkerProxy({
    worker,
    world: manifest.world,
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

  return Object.freeze({ manifest, adapter: proxy, implementation });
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
