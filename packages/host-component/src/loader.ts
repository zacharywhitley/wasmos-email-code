import { parseManifest, ManifestError } from "./manifest.js";
import { createHostAdapter, AdapterError, type HostAdapter } from "./adapter.js";
import type {
  ComponentImplementation,
  WasmosExtensionManifest,
} from "./types.js";

/**
 * Structured failure for isolation modes the Phase-1 loader does
 * not support. `worker` lands in Phase-2 (worker-isolation
 * harness); `portable-wasm` lands in Phase-3 (`componentize-js`
 * fallback). The class carries both `mode` and `phaseLandingIn`
 * so a caller can surface a targeted message ("upgrade to
 * @wasmos/host-component 0.2.0 for worker isolation") without
 * string-matching the message text.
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
      `@wasmos/host-component: isolation mode "${mode}" is not supported in Phase-1 (D-019 ${phase} candidate)`,
    );
    this.mode = mode;
    this.phaseLandingIn = phase;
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
 * D-019 Phase-1 loader — fetches the manifest, dynamic-imports the
 * entrypoint, validates the module against the manifest's declared
 * world, and returns a `HostComponent` handle ready to register
 * against a `HostComponentRegistry`.
 *
 * Trusted-realm only in Phase-1. `worker` and `portable-wasm`
 * throw `UnsupportedIsolationError` at the isolation check — no
 * silent fallback to trusted-realm (that would silently downgrade
 * a marketplace-shaped extension's isolation policy).
 *
 * `browser-js` target only in Phase-1. `wasm` throws because the
 * loader would need to route through `WebAssembly.instantiate` /
 * component-model plumbing — that lives in `wasmos-ui-runtime`,
 * not here.
 */
export async function loadHostComponent(
  manifestUrl: string,
  entrypointBase: string,
): Promise<HostComponent> {
  const manifest = await fetchManifest(manifestUrl);

  if (manifest.isolation !== "trusted-realm") {
    throw new UnsupportedIsolationError(manifest.isolation);
  }
  if (manifest.target !== "browser-js") {
    throw new AdapterError(
      manifest.world,
      `loader: target "${manifest.target}" is not supported in Phase-1 (browser-js only)`,
    );
  }

  const specifier = resolveEntrypoint(manifest.entrypoint, entrypointBase);
  const module = (await import(specifier)) as object;
  const adapter = createHostAdapter(module, manifest.world);

  const implementation: ComponentImplementation = {
    kind: "host",
    module,
    world: manifest.world,
  };

  return Object.freeze({ manifest, adapter, implementation });
}
