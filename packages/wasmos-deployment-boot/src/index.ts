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

export {
  parseDigest,
  verifyDigest,
  computeDigest,
  computeDigestHex,
} from "./digest.js";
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

export { parseManifest, walkDigests } from "./manifest.js";
export type {
  Capability,
  ComponentRef,
  CompositionStep,
  DeploymentManifest,
  PlugStep,
  Preopen,
  WorkloadRef,
} from "./manifest.js";

export { TrustRoot, verifyManifestSignature } from "./signature.js";
export type { SignatureEnvelope } from "./signature.js";

export { resolveDigests } from "./resolve.js";
export type { ResolvedArtifacts } from "./resolve.js";

export {
  registerServiceWorker,
  unregisterServiceWorkers,
} from "./register-sw.js";
export type { RegisterServiceWorkerOptions } from "./register-sw.js";

export {
  IndexedDbSnapshotStore,
  MemorySnapshotStore,
  snapshotKey,
} from "./snapshot-cache.js";
export type {
  Snapshot,
  SnapshotStore,
} from "./snapshot-cache.js";

export {
  WASMOS_INIT_FIELD,
  WASMOS_INIT_STATUS,
  describeWasmosInitStatus,
  encodeWasmosInitConfig,
  instantiateWasmosInit,
} from "./wasmos-init.js";
export type {
  WasmosInitConfig,
  WasmosInitOptions,
  WasmosInitResult,
} from "./wasmos-init.js";

import { detectFeatures, type HostFeatures } from "./feature-detect.js";
import {
  type ArtifactSource,
  CacheStorageSource,
} from "./artifact-source.js";
import { ShimError } from "./errors.js";
import {
  type DeploymentManifest,
  parseManifest,
  walkDigests,
} from "./manifest.js";
import {
  type SignatureEnvelope,
  TrustRoot,
  verifyManifestSignature,
} from "./signature.js";
import { type ResolvedArtifacts, resolveDigests } from "./resolve.js";
import { registerServiceWorker } from "./register-sw.js";
import {
  type Snapshot,
  type SnapshotStore,
  snapshotKey as computeSnapshotKey,
} from "./snapshot-cache.js";
import {
  type WasmosInitConfig,
  type WasmosInitResult,
  describeWasmosInitStatus,
  instantiateWasmosInit,
} from "./wasmos-init.js";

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
  /**
   * Trust root of Ed25519 public keys the shim will accept as a
   * manifest signer. When present, the shim fetches
   * `${manifestUrl}.sig` and verifies before returning; when
   * absent, {@link BootOptions.signaturePolicy} decides whether
   * to allow an unsigned boot.
   */
  trustRoot?: TrustRoot;
  /**
   * Policy for handling manifests when no {@link BootOptions.trustRoot}
   * is supplied or the signature envelope is missing.
   *
   * - `"require"` (default) — reject with `policy-denied`.
   * - `"allow-unsigned"` — accept and continue. Intended for
   *   development; production deployments should leave this at
   *   the default.
   */
  signaturePolicy?: "require" | "allow-unsigned";
  /**
   * URL of the detached signature envelope. Defaults to
   * `${manifestUrl}.sig`.
   */
  signatureUrl?: string;
  /**
   * When `true` (default), `boot()` fetches every digest through
   * the source and returns them on `BootResult.artifacts`. Set to
   * `false` for callers that want to inspect the manifest before
   * committing to a full resolve.
   */
  resolveArtifacts?: boolean;
  /**
   * URL of the delivery Service Worker script to register during
   * boot. When absent, no SW registration is attempted. The SW
   * intercepts CAS and manifest URLs; see `src/sw.ts`.
   *
   * Registration failure is captured on
   * {@link BootResult.serviceWorkerError} and boot continues —
   * the SW is an accelerator, not a hard dependency.
   */
  serviceWorkerScriptUrl?: string;
  /**
   * Scope for the Service Worker registration. Defaults to the
   * browser default (directory containing the script).
   */
  serviceWorkerScope?: string;
  /**
   * Per-machine snapshot store. When present, `boot()` looks up
   * the manifest's snapshot key (sha256 of the manifest bytes)
   * and returns the cached snapshot's `verifiedByKid` +
   * `digestClosure` on hit — skipping signature verification and
   * digest walk. On miss, the boot proceeds normally and
   * populates the snapshot before returning.
   *
   * Callers who want to disable the snapshot cache omit this
   * option.
   */
  snapshotStore?: SnapshotStore;
  /**
   * The digest (wire form, e.g. `"blake3:eae0..."`) naming the
   * `wasmos-init.wasm` bytes inside the resolved artifact set. When
   * present AND {@link BootOptions.resolveArtifacts} is left at its
   * default of `true` AND the digest is a member of the walked
   * closure, `boot()` streaming-compiles + instantiates wasmos-init
   * and publishes the outcome on {@link BootResult.wasmosInit}.
   *
   * When absent, wasmos-init is not run and `BootResult.wasmosInit`
   * is left undefined — the caller has fetched every artifact but
   * has not asked the shim to actually enter the bootstrap floor.
   *
   * The current manifest schema has no `wasmos-init` slot (that
   * lives in the artifact-side `dist/wasmos-init.config.json`
   * sidecar `just wasmos-init` produces). Threading the digest
   * through options keeps deployers explicit about which
   * wasmos-init build enters bootstrap, and avoids coupling the
   * shim to a schema change ahead of the deployer story landing.
   */
  wasmosInitDigest?: string;
  /**
   * Optional config to hand wasmos-init. Defaults to the empty
   * envelope — magic + version + zero fields — which asks the
   * guest to boot with resolver defaults. Ignored when
   * {@link BootOptions.wasmosInitDigest} is not set.
   */
  wasmosInitConfig?: WasmosInitConfig;
}

export interface BootResult {
  readonly features: HostFeatures;
  readonly source: ArtifactSource;
  readonly manifest: DeploymentManifest;
  /** Digests the resolver will need, in fetch order, deduplicated. */
  readonly digests: readonly string[];
  /**
   * Key id whose signature verified the manifest, or `null` when
   * the manifest was accepted unsigned under `allow-unsigned`.
   */
  readonly verifiedByKid: string | null;
  /**
   * Resolved artifact bytes keyed by wire-form digest. Absent
   * (undefined) when `BootOptions.resolveArtifacts` was `false`.
   */
  readonly artifacts?: ResolvedArtifacts;
  /**
   * The Service Worker registration `boot()` obtained. `null`
   * when no `serviceWorkerScriptUrl` was configured or the
   * environment does not support Service Workers.
   */
  readonly serviceWorker: ServiceWorkerRegistration | null;
  /**
   * Registration error, when the shim was asked to register a SW
   * and the registration attempt failed. Boot succeeds regardless;
   * the SW is an accelerator, not a hard dependency.
   */
  readonly serviceWorkerError?: ShimError;
  /**
   * `"hit"` when the boot reused a cached snapshot (skipped
   * signature-verify + digest-walk). `"miss"` when the snapshot
   * was rebuilt and stored fresh. `"disabled"` when no
   * `snapshotStore` was configured.
   */
  readonly snapshot: "hit" | "miss" | "disabled";
  /**
   * Outcome of the wasmos-init run when the caller supplied
   * {@link BootOptions.wasmosInitDigest} and the digest resolved
   * to bytes. Absent otherwise. `status === 0` means the guest's
   * state machine reached RUNNING; non-zero maps to one of the
   * `InitErrorCause::status_code()` values from
   * `crates/wasmos-init/src/lib.rs` — see
   * {@link describeWasmosInitStatus}.
   */
  readonly wasmosInit?: WasmosInitResult;
}

/**
 * Bring up WasmOS in adopt mode.
 *
 * Current scope: feature-detect, fetch and parse the manifest,
 * enumerate the digest set the resolver will need. The manifest is
 * fetched network-first (revalidates every boot, per design §8.3);
 * artifacts are fetched cache-first via the {@link ArtifactSource}.
 *
 * Not yet wired: signature verification (D2 follow-up), wasmos-init
 * streaming compile + `bootstrap-host` import binding + `init()`
 * invocation (D1-tail), per-machine snapshot cache (D4).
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
    throw new ShimError(
      "bootstrap-feature-detection-failed",
      "crypto.subtle is not available; digest verification cannot run",
    );
  }

  const source = opts.source ?? new CacheStorageSource({ casOrigin: opts.casOrigin });

  let serviceWorker: ServiceWorkerRegistration | null = null;
  let serviceWorkerError: ShimError | undefined;
  if (opts.serviceWorkerScriptUrl) {
    try {
      const swOpts: import("./register-sw.js").RegisterServiceWorkerOptions = {
        scriptUrl: opts.serviceWorkerScriptUrl,
        casOrigin: opts.casOrigin,
        manifestUrl: opts.manifestUrl,
      };
      if (opts.signatureUrl !== undefined) swOpts.signatureUrl = opts.signatureUrl;
      if (opts.serviceWorkerScope !== undefined) swOpts.scope = opts.serviceWorkerScope;
      serviceWorker = await registerServiceWorker(swOpts);
    } catch (err) {
      // Boot continues without the SW. Callers may inspect
      // BootResult.serviceWorkerError to log or surface it.
      serviceWorkerError = err instanceof ShimError
        ? err
        : new ShimError("internal-error", `service worker: ${(err as Error).message}`);
    }
  }

  // Network-first for the manifest: the URL is mutable (new
  // deployments serve a new body), so cache-first would pin an old
  // configuration.
  let manifestResponse: Response;
  try {
    manifestResponse = await fetch(opts.manifestUrl, {
      cache: "no-cache",
      credentials: "omit",
      redirect: "error",
    });
  } catch (err) {
    throw new ShimError(
      "configuration-load-failed",
      `manifest fetch failed: ${(err as Error).message}`,
    );
  }
  if (!manifestResponse.ok) {
    throw new ShimError(
      manifestResponse.status === 404
        ? "configuration-provider-not-found"
        : "configuration-load-failed",
      `HTTP ${manifestResponse.status} fetching ${opts.manifestUrl}`,
    );
  }
  const manifestBytes = new Uint8Array(await manifestResponse.arrayBuffer());
  const manifest = parseManifest(manifestBytes);

  // Snapshot lookup: if the manifest bytes are byte-identical to a
  // prior boot's, reuse that boot's verified kid + digest closure.
  // Signature verification is skipped only when the trust root
  // that would have verified it is the same as last time; a caller
  // that rotates trust roots must clear the snapshot store, per
  // design §12.3 ("explicit via SnapshotStore::delete for callers
  // that detect trust ... staleness independently").
  const snapshotStore = opts.snapshotStore ?? null;
  let cachedSnapshot: Snapshot | null = null;
  let snapshotKeyHex: string | null = null;
  if (snapshotStore) {
    snapshotKeyHex = await computeSnapshotKey(manifestBytes);
    cachedSnapshot = await snapshotStore.get(snapshotKeyHex);
  }

  let digests: readonly string[];
  let verifiedByKid: string | null;
  let snapshotOutcome: "hit" | "miss" | "disabled";

  if (cachedSnapshot) {
    digests = cachedSnapshot.digestClosure;
    verifiedByKid = cachedSnapshot.verifiedKid;
    snapshotOutcome = "hit";
  } else {
    digests = walkDigests(manifest);
    const policy = opts.signaturePolicy ?? "require";
    const signatureUrl = opts.signatureUrl ?? `${opts.manifestUrl}.sig`;
    verifiedByKid = await verifyManifestOrPolicy(
      manifestBytes,
      signatureUrl,
      opts.trustRoot,
      policy,
    );
    snapshotOutcome = snapshotStore ? "miss" : "disabled";
    if (snapshotStore && snapshotKeyHex) {
      await snapshotStore.put(snapshotKeyHex, {
        schemaVersion: 1,
        manifestBytes,
        verifiedKid: verifiedByKid,
        digestClosure: digests,
        extensions: new Map(),
      });
    }
  }

  let artifacts: ResolvedArtifacts | undefined;
  if (opts.resolveArtifacts !== false) {
    artifacts = await resolveDigests(digests, source);
  }

  // D1-instantiate: when the caller named the wasmos-init digest
  // AND we resolved artifact bytes, streaming-compile the module
  // and invoke its `init()` entry. Default-features wasmos-init
  // has no host imports (see `src/wasmos-init.ts`) — the state
  // machine's Phase-2..9 hooks are compile-time absent on wasm32,
  // so there is nothing for the shim to satisfy beyond writing
  // config bytes into guest memory and calling the export.
  //
  // Follow-up TODO(D1-instantiate-imports): opt-in wasmos-init
  // builds (`--features cm-selector,handoff` for host-side
  // integration tests) DO declare imports; those will need a
  // paired bootstrap-host binding here once the WIT surface for
  // them is JS-addressable. The instantiator surfaces a specific
  // `internal-error` ShimError describing the imports it saw so
  // that pivot is unambiguous when it happens.
  let wasmosInit: WasmosInitResult | undefined;
  if (opts.wasmosInitDigest && artifacts) {
    const bytes = artifacts.get(opts.wasmosInitDigest);
    if (bytes) {
      const initOpts: import("./wasmos-init.js").WasmosInitOptions =
        opts.wasmosInitConfig !== undefined
          ? { config: opts.wasmosInitConfig }
          : {};
      wasmosInit = await instantiateWasmosInit(bytes, initOpts);
      if (wasmosInit.status !== 0) {
        // Non-zero is a real bootstrap failure the caller must
        // handle. Fold the status into a policy-denied error
        // rather than swallowing it — the invariant is that a
        // successful boot() implies wasmos-init reached RUNNING
        // when it was asked to run at all.
        throw new ShimError(
          "policy-denied",
          `wasmos-init returned status ${wasmosInit.status} (${describeWasmosInitStatus(
            wasmosInit.status,
          )})`,
        );
      }
    }
    // Digest named but not in the resolved set — silently leave
    // `wasmosInit` undefined so the caller can inspect
    // BootResult.digests and reason about why. The alternative
    // (throw) would trap deployers whose manifest doesn't
    // reference wasmos-init at all, which is a valid state during
    // the delivery-layer / bootstrap-layer transition.
  }

  const base: BootResult = {
    features,
    source,
    manifest,
    digests,
    verifiedByKid,
    serviceWorker,
    snapshot: snapshotOutcome,
  };
  const withSwError = serviceWorkerError
    ? { ...base, serviceWorkerError }
    : base;
  const withArtifacts = artifacts
    ? { ...withSwError, artifacts }
    : withSwError;
  return wasmosInit ? { ...withArtifacts, wasmosInit } : withArtifacts;
}

async function verifyManifestOrPolicy(
  manifestBytes: Uint8Array,
  signatureUrl: string,
  trustRoot: TrustRoot | undefined,
  policy: "require" | "allow-unsigned",
): Promise<string | null> {
  if (!trustRoot || trustRoot.size === 0) {
    if (policy === "require") {
      throw new ShimError(
        "policy-denied",
        "signature required but no trustRoot was configured",
      );
    }
    return null;
  }

  let sigResponse: Response;
  try {
    sigResponse = await fetch(signatureUrl, {
      cache: "no-cache",
      credentials: "omit",
      redirect: "error",
    });
  } catch (err) {
    if (policy === "allow-unsigned") return null;
    throw new ShimError(
      "policy-denied",
      `signature required but signature fetch failed: ${(err as Error).message}`,
    );
  }
  if (!sigResponse.ok) {
    if (policy === "allow-unsigned") return null;
    throw new ShimError(
      "policy-denied",
      `signature required but ${signatureUrl} returned HTTP ${sigResponse.status}`,
    );
  }

  let envelope: SignatureEnvelope;
  try {
    envelope = (await sigResponse.json()) as SignatureEnvelope;
  } catch (err) {
    throw new ShimError(
      "configuration-invalid",
      `signature envelope JSON parse failed: ${(err as Error).message}`,
    );
  }
  return verifyManifestSignature(envelope, manifestBytes, trustRoot);
}
