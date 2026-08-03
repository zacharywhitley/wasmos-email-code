/**
 * Shim entry point.
 *
 * Public shape: {@link boot} — fetch the manifest, boot wasmos-init,
 * return the resulting system handle plus diagnostics. Callers hand
 * `boot` a manifest URL and the CAS origin; everything else is
 * either detected or defaulted.
 *
 * D1 scope: expose the boot() shape, feature detection, digest, and
 * artifact-source machinery. The manifest fetcher, signature
 * verifier (D2), and the wasmos-init instantiation itself all bind
 * later — see the TODOs below and design §6.1 for the full
 * sequence.
 */

export { parseDigest, verifyDigest } from "./digest.js";
export type { Digest, DigestAlgo } from "./digest.js";

export { detectFeatures } from "./feature-detect.js";
export type { HostFeatures } from "./feature-detect.js";

export { CacheStorageSource } from "./artifact-source.js";
export type {
  ArtifactSource,
  CacheStorageSourceOptions,
} from "./artifact-source.js";

export { ShimError } from "./errors.js";
export type { ShimErrorTag } from "./errors.js";

import { detectFeatures, type HostFeatures } from "./feature-detect.js";
import {
  type ArtifactSource,
  CacheStorageSource,
} from "./artifact-source.js";
import { ShimError } from "./errors.js";

export interface BootOptions {
  /** URL of the runtime manifest (JSON). Revalidated every boot. */
  manifestUrl: string;
  /** CAS origin for content-addressed artifacts, e.g. `https://cas.wasmos.dev`. */
  casOrigin: string;
  /**
   * Optional pre-constructed source. When absent, a
   * {@link CacheStorageSource} is created from `casOrigin`.
   */
  source?: ArtifactSource;
}

export interface BootResult {
  readonly features: HostFeatures;
  readonly source: ArtifactSource;
  // The system handle from wasmos:bootstrap/bootstrap.init() will land
  // here in a later phase, once the shim knows how to instantiate
  // wasmos-init end-to-end. See TODO(D1-tail).
}

/**
 * Bring up WasmOS in adopt mode.
 *
 * D1 scaffold: constructs the artifact source and returns feature
 * flags. The manifest fetch, signature check (D2), wasmos-init
 * fetch/instantiate, and bootstrap-host import wiring bind in the
 * follow-up D1-tail change.
 */
export async function boot(opts: BootOptions): Promise<BootResult> {
  const features = detectFeatures();
  if (!features.webassembly) {
    throw new ShimError(
      "runtime-unavailable",
      "WebAssembly is not available in this environment",
    );
  }
  if (!features.subtleCrypto) {
    // sha256 verification requires SubtleCrypto. Blake3 support is
    // deferred until the wasm blake3 hasher lands (see digest.ts).
    throw new ShimError(
      "bootstrap-feature-detection-failed",
      "crypto.subtle is not available; digest verification cannot run",
    );
  }

  const source = opts.source ?? new CacheStorageSource({ casOrigin: opts.casOrigin });

  // TODO(D1-tail): fetch(opts.manifestUrl), parse into a
  // wasmos:manifest deployment-manifest, resolve digests via
  // `source.fetch(...)` in dependency order, streaming-compile
  // wasmos-init, instantiate with bootstrap-host imports, invoke
  // wasmos:bootstrap/bootstrap.init(), return the system handle.
  //
  // TODO(D2): before resolving components, fetch the manifest
  // signature envelope and verify against the shipped trust root.
  //
  // TODO(D4): before fetching, check IndexedDB for a per-machine
  // snapshot keyed by manifest digest; boot from that on hit.

  return { features, source };
}
