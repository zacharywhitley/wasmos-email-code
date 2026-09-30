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
export { parseDigest, verifyDigest, computeDigest, computeDigestHex, } from "./digest.js";
export type { Digest, DigestAlgo } from "./digest.js";
export { detectFeatures } from "./feature-detect.js";
export type { HostFeatures } from "./feature-detect.js";
export { CacheStorageSource } from "./artifact-source.js";
export type { ArtifactSource, CacheStorageSourceOptions, } from "./artifact-source.js";
export { ShimError } from "./errors.js";
export type { ShimErrorTag } from "./errors.js";
export { parseManifest, walkDigests } from "./manifest.js";
export type { Capability, ComponentRef, CompositionStep, DeploymentManifest, PlugStep, Preopen, WorkloadRef, } from "./manifest.js";
export { TrustRoot, verifyManifestSignature } from "./signature.js";
export type { SignatureEnvelope } from "./signature.js";
export { resolveDigests } from "./resolve.js";
export type { ResolvedArtifacts } from "./resolve.js";
export { registerServiceWorker, unregisterServiceWorkers, } from "./register-sw.js";
export type { RegisterServiceWorkerOptions } from "./register-sw.js";
export { IndexedDbSnapshotStore, MemorySnapshotStore, snapshotKey, } from "./snapshot-cache.js";
export type { Snapshot, SnapshotStore, } from "./snapshot-cache.js";
export { WASMOS_INIT_FIELD, WASMOS_INIT_STATUS, describeWasmosInitStatus, encodeWasmosInitConfig, instantiateWasmosInit, } from "./wasmos-init.js";
export type { WasmosInitConfig, WasmosInitOptions, WasmosInitResult, } from "./wasmos-init.js";
import { type HostFeatures } from "./feature-detect.js";
import { type ArtifactSource } from "./artifact-source.js";
import { ShimError } from "./errors.js";
import { type DeploymentManifest } from "./manifest.js";
import { TrustRoot } from "./signature.js";
import { type ResolvedArtifacts } from "./resolve.js";
import { type SnapshotStore } from "./snapshot-cache.js";
import { type WasmosInitConfig, type WasmosInitResult } from "./wasmos-init.js";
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
export declare function boot(opts: BootOptions): Promise<BootResult>;
