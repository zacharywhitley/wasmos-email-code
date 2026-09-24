// Registry mapping browser-WIT package identifiers (e.g. "browser:webgpu@0.9.0",
// "browser:fetch") to per-package probe functions. The feature-creature
// browser-detector wasm component calls `browser-probe.probe(pkg)` once per
// catalog entry at load time; this registry answers those calls by
// dispatching to whichever probe the caller registered for that package.
//
// A package with no registered probe → the wasm guest sees
// `capability-state::shim-missing`, which is the correct signal for
// "this loader has no implementer for that package on this platform".

export type SubfeatureState = "available" | "browser-missing";

export interface ProbeResult {
  state: "available" | "browser-missing";
  subfeatures?: Record<string, SubfeatureState>;
}

/**
 * A probe function returns either the result directly (sync probe) or
 * a Promise for it (async probe). Async probes are called via the
 * `--async-imports`-wrapped WIT binding so the wasm guest's plain sync
 * call transparently suspends while the probe awaits an underlying
 * async browser API (SubtleCrypto, StorageManager.estimate, etc.).
 */
export type ProbeFn = (env: ProbeEnv) => ProbeResult | Promise<ProbeResult>;

export interface ProbeEnv {
  navigator?: Navigator;
  document?: Document;
  // Individual shims may need more (e.g. self, globalThis), but the
  // registered probe accepts an open record — callers pass what their
  // probes need.
  [key: string]: unknown;
}

/**
 * A ProbeRegistry maps package identifiers to probe functions. Package
 * identifiers MUST match the form used in the feature-creature catalog
 * (`browser:webgpu@0.9.0`, `browser:fetch`, etc.) — the wasm guest passes
 * them through verbatim.
 */
export class ProbeRegistry {
  #probes = new Map<string, ProbeFn>();

  /** Register a probe for a WIT package. Overwrites any prior entry. */
  register(pkg: string, probe: ProbeFn): this {
    this.#probes.set(pkg, probe);
    return this;
  }

  /** Look up the probe for `pkg`, or undefined if none is registered. */
  lookup(pkg: string): ProbeFn | undefined {
    return this.#probes.get(pkg);
  }

  /** Package identifiers that have a registered probe. */
  knownPackages(): string[] {
    return Array.from(this.#probes.keys());
  }
}
