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
export { detectFeatures } from "./feature-detect.js";
export { CacheStorageSource } from "./artifact-source.js";
export { ShimError } from "./errors.js";
export { parseManifest, walkDigests } from "./manifest.js";
export { TrustRoot, verifyManifestSignature } from "./signature.js";
export { resolveDigests } from "./resolve.js";
export { registerServiceWorker, unregisterServiceWorkers, } from "./register-sw.js";
export { IndexedDbSnapshotStore, MemorySnapshotStore, snapshotKey, } from "./snapshot-cache.js";
export { WASMOS_INIT_FIELD, WASMOS_INIT_STATUS, describeWasmosInitStatus, encodeWasmosInitConfig, instantiateWasmosInit, } from "./wasmos-init.js";
import { detectFeatures } from "./feature-detect.js";
import { CacheStorageSource, } from "./artifact-source.js";
import { ShimError } from "./errors.js";
import { parseManifest, walkDigests, } from "./manifest.js";
import { verifyManifestSignature, } from "./signature.js";
import { resolveDigests } from "./resolve.js";
import { registerServiceWorker } from "./register-sw.js";
import { snapshotKey as computeSnapshotKey, } from "./snapshot-cache.js";
import { describeWasmosInitStatus, instantiateWasmosInit, } from "./wasmos-init.js";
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
export async function boot(opts) {
    const features = detectFeatures();
    if (!features.webassembly) {
        throw new ShimError("runtime-unavailable", "WebAssembly is not available in this environment");
    }
    if (!features.subtleCrypto) {
        throw new ShimError("bootstrap-feature-detection-failed", "crypto.subtle is not available; digest verification cannot run");
    }
    const source = opts.source ?? new CacheStorageSource({ casOrigin: opts.casOrigin });
    let serviceWorker = null;
    let serviceWorkerError;
    if (opts.serviceWorkerScriptUrl) {
        try {
            const swOpts = {
                scriptUrl: opts.serviceWorkerScriptUrl,
                casOrigin: opts.casOrigin,
                manifestUrl: opts.manifestUrl,
            };
            if (opts.signatureUrl !== undefined)
                swOpts.signatureUrl = opts.signatureUrl;
            if (opts.serviceWorkerScope !== undefined)
                swOpts.scope = opts.serviceWorkerScope;
            serviceWorker = await registerServiceWorker(swOpts);
        }
        catch (err) {
            // Boot continues without the SW. Callers may inspect
            // BootResult.serviceWorkerError to log or surface it.
            serviceWorkerError = err instanceof ShimError
                ? err
                : new ShimError("internal-error", `service worker: ${err.message}`);
        }
    }
    // Network-first for the manifest: the URL is mutable (new
    // deployments serve a new body), so cache-first would pin an old
    // configuration.
    let manifestResponse;
    try {
        manifestResponse = await fetch(opts.manifestUrl, {
            cache: "no-cache",
            credentials: "omit",
            redirect: "error",
        });
    }
    catch (err) {
        throw new ShimError("configuration-load-failed", `manifest fetch failed: ${err.message}`);
    }
    if (!manifestResponse.ok) {
        throw new ShimError(manifestResponse.status === 404
            ? "configuration-provider-not-found"
            : "configuration-load-failed", `HTTP ${manifestResponse.status} fetching ${opts.manifestUrl}`);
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
    let cachedSnapshot = null;
    let snapshotKeyHex = null;
    if (snapshotStore) {
        snapshotKeyHex = await computeSnapshotKey(manifestBytes);
        cachedSnapshot = await snapshotStore.get(snapshotKeyHex);
    }
    let digests;
    let verifiedByKid;
    let snapshotOutcome;
    if (cachedSnapshot) {
        digests = cachedSnapshot.digestClosure;
        verifiedByKid = cachedSnapshot.verifiedKid;
        snapshotOutcome = "hit";
    }
    else {
        digests = walkDigests(manifest);
        const policy = opts.signaturePolicy ?? "require";
        const signatureUrl = opts.signatureUrl ?? `${opts.manifestUrl}.sig`;
        verifiedByKid = await verifyManifestOrPolicy(manifestBytes, signatureUrl, opts.trustRoot, policy);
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
    let artifacts;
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
    let wasmosInit;
    if (opts.wasmosInitDigest && artifacts) {
        const bytes = artifacts.get(opts.wasmosInitDigest);
        if (bytes) {
            const initOpts = opts.wasmosInitConfig !== undefined
                ? { config: opts.wasmosInitConfig }
                : {};
            wasmosInit = await instantiateWasmosInit(bytes, initOpts);
            if (wasmosInit.status !== 0) {
                // Non-zero is a real bootstrap failure the caller must
                // handle. Fold the status into a policy-denied error
                // rather than swallowing it — the invariant is that a
                // successful boot() implies wasmos-init reached RUNNING
                // when it was asked to run at all.
                throw new ShimError("policy-denied", `wasmos-init returned status ${wasmosInit.status} (${describeWasmosInitStatus(wasmosInit.status)})`);
            }
        }
        // Digest named but not in the resolved set — silently leave
        // `wasmosInit` undefined so the caller can inspect
        // BootResult.digests and reason about why. The alternative
        // (throw) would trap deployers whose manifest doesn't
        // reference wasmos-init at all, which is a valid state during
        // the delivery-layer / bootstrap-layer transition.
    }
    const base = {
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
async function verifyManifestOrPolicy(manifestBytes, signatureUrl, trustRoot, policy) {
    if (!trustRoot || trustRoot.size === 0) {
        if (policy === "require") {
            throw new ShimError("policy-denied", "signature required but no trustRoot was configured");
        }
        return null;
    }
    let sigResponse;
    try {
        sigResponse = await fetch(signatureUrl, {
            cache: "no-cache",
            credentials: "omit",
            redirect: "error",
        });
    }
    catch (err) {
        if (policy === "allow-unsigned")
            return null;
        throw new ShimError("policy-denied", `signature required but signature fetch failed: ${err.message}`);
    }
    if (!sigResponse.ok) {
        if (policy === "allow-unsigned")
            return null;
        throw new ShimError("policy-denied", `signature required but ${signatureUrl} returned HTTP ${sigResponse.status}`);
    }
    let envelope;
    try {
        envelope = (await sigResponse.json());
    }
    catch (err) {
        throw new ShimError("configuration-invalid", `signature envelope JSON parse failed: ${err.message}`);
    }
    return verifyManifestSignature(envelope, manifestBytes, trustRoot);
}
//# sourceMappingURL=index.js.map