// xet-model-fetch — one-shot Xet-backed model fetch for adopt panels.
//
// Wraps the cognition-model-store surface + HuggingFace metadata
// discovery so a panel can go from "I want repo X's file Y" to
// "I have the bytes, cached in OPFS" without hand-maintaining a
// SHA256 registry.
//
// Flow:
//   1. `openCognitionStore(namespace)` — OPFS cache, cached per ns.
//   2. Fetch HF tree metadata for the repo once, extract LFS sha256
//      + size for every requested artifact. Non-LFS files
//      (tokenizer.json usually) get fetched-and-hashed locally —
//      HF's `oid` is a Git blob SHA, not sha256-of-content, so we
//      cannot trust it as the manifest digest.
//   3. `registerManifest(store, {model, artifacts})` — records the
//      resolver entries. Idempotent by ModelRef.
//   4. Per artifact: `resolveModel({store, modelRef, constraints})`
//      → cache hit or HTTP fetch inside the wasm store.
//   5. `readAll()` on each resolved artifact → Uint8Array.
//
// Warm reloads skip network entirely: the store looks up the digest
// in OPFS and returns bytes without hitting HF.
//
// Not covered here: non-HF sources, Xet CAS direct (needs xet: block
// in the manifest artifact record), certifications gate. Add those
// on demand — the manifest schema surface is a superset of what this
// helper writes.

import {
    clearCache,
    openCognitionStore,
    putBytes,
    readByDigestOrNull,
    registerManifest,
    resolveModel,
} from './cognition-model-store.js';
import { verifyDigest, parseDigest } from '@tegmentum/wasmos-deployment-boot/digest';
import { createHuggingFaceSource } from '@tegmentum/wasmos-huggingface-source';

/**
 * @typedef {{namespace: string, name: string, revision?: string}} ModelRef
 * @typedef {{runtime: string, path: string}} ArtifactSpec
 * @typedef {{phase: string, path?: string, received?: number, total?: number}} ProgressEvent
 */

// HuggingFace tree lookup + artifact metadata resolution is now
// owned by @tegmentum/wasmos-huggingface-source.  Cognition keeps
// a single module-scoped source instance so the tree cache
// persists across `fetchModelViaXet` calls (same behavior as the
// prior in-file `_hfTreeCache` Map).
const _hfSource = createHuggingFaceSource();

/**
 * Post-fetch integrity check for LFS-declared artifacts.  Runs the
 * bytes we materialized through wasmos-deployment-boot's `verifyDigest`, which
 * throws `ShimError('configuration-invalid')` on mismatch.  Cheap
 * defense-in-depth: catches a corrupted download OR a tampered LFS
 * blob before the workload consumes the bytes.  No-op when
 * `expectedSha256Hex` is falsy (the caller couldn't extract a
 * canonical digest — non-LFS files hashed locally already match by
 * construction).
 */
// sha256 of the empty byte string.  A digest-mismatch that reads
// this on the "got" side is a delivery failure disguised as an
// integrity error — the fetcher ran, produced zero bytes, and the
// downstream check dutifully hashed them.  Detecting it here lets
// the fetch layer clear the cache + re-fetch rather than surface
// a confusing "digest mismatch" message the user can't act on.
const SHA256_OF_EMPTY_BYTES =
    'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';

// Boot-time marker so a dev-server serving stale JS is easy to spot:
// if this line doesn't show up in the console after a reload, the
// running fetcher is older than 2026-09-30 and the empty-bytes
// guard below isn't active.  Hard-reload the tab (or restart vite).
// eslint-disable-next-line no-console
console.info('[xet-model-fetch] loaded v2026-09-30 (empty-bytes guard active)');

export async function verifyArtifactBytes(bytes, expectedSha256Hex) {
    if (!expectedSha256Hex) return;
    const digest = parseDigest(`sha256:${expectedSha256Hex}`);
    await verifyDigest(digest, bytes);
}

/**
 * Fetch model artifacts via Xet-backed OPFS cache with automatic
 * HuggingFace download on cache miss.
 *
 * @param {{
 *   namespace: string,
 *   modelRef: ModelRef,
 *   repo: string,
 *   revision?: string,
 *   artifacts: Array<ArtifactSpec>,
 *   onProgress?: (evt: ProgressEvent) => void
 * }} spec
 * @returns {Promise<{bytesByRuntime: Record<string, Uint8Array>, digestByRuntime: Record<string, string>}>}
 */
export async function fetchModelViaXet({
    namespace,
    modelRef,
    repo,
    revision = 'main',
    artifacts,
    onProgress = () => {},
}) {
    onProgress({ phase: 'open-store' });
    const store = await openCognitionStore(namespace);

    onProgress({ phase: 'hf-tree', path: repo });
    // Delegated to @tegmentum/wasmos-huggingface-source — the tree
    // cache lives on the source instance (module-scoped, so
    // subsequent fetchModelViaXet calls reuse it).
    const tree = await _hfSource.getTree(repo, revision);

    const enriched = [];
    for (const spec of artifacts) {
        onProgress({ phase: 'metadata', path: spec.path });
        const meta = await _hfSource.getArtifactMeta(tree, repo, revision, spec.path);
        enriched.push({ ...spec, ...meta });
    }

    const manifest = {
        model: modelRef,
        artifacts: enriched.map((a) => ({
            runtime: a.runtime,
            precision: null,
            targets: ['any'],
            // Digest deserializes from a `"<algo>:<hex>"` string, not
            // a nested { algo, hex } object.  See cognition-model's
            // `impl Deserialize for Digest`.
            content: `sha256:${a.sha256}`,
            size: a.size,
            source: { provider: 'http', url: _hfSource.resolveUrl(repo, revision, a.path) },
            xet: null,
            certifications: [],
        })),
    };
    onProgress({ phase: 'register-manifest' });
    await registerManifest(store, manifest);

    // Resolve each artifact in parallel. The wasm store's OPFS
    // reads + HuggingfaceOrigin fetches are independent per artifact,
    // so we don't need to serialise. Panels that need both model +
    // tokenizer bytes cut wall-clock by roughly the smaller-file
    // download time on a cold cache.
    const bytesByRuntime = {};
    const digestByRuntime = {};
    await Promise.all(enriched.map(async (a) => {
        onProgress({ phase: 'resolve', path: a.path });
        const artifact = await resolveModel({
            store,
            modelRef,
            constraints: { runtime: a.runtime },
        });
        const bytes = await artifact.readAll();
        // A zero-byte artifact is never a legitimate success — LFS
        // metadata declared a non-empty size, so an empty read means
        // a partial download or a corrupted OPFS entry survived a
        // reload.  Fail here with a canonical error and clear the
        // cache namespace so the next call re-fetches.  Without this
        // guard every consumer had to re-implement the check + the
        // clear-and-retry, and the empty-bytes sha256
        // (e3b0c442…b7852b855) leaked into digest-mismatch errors
        // downstream.
        //
        // Belt-and-braces: compute the sha256 too and match against
        // the empty-bytes signature.  Some wasm-bindgen resource
        // wrappers report a truthy object with a nonzero `length`
        // getter even when the underlying blob is empty — the
        // digest check is the last honest word on "actually empty."
        let looksEmpty = !bytes || bytes.length === 0;
        if (!looksEmpty) {
            try {
                const hashBuf = await crypto.subtle.digest('SHA-256', bytes);
                const hex = Array.from(new Uint8Array(hashBuf))
                    .map((b) => b.toString(16).padStart(2, '0'))
                    .join('');
                if (hex === SHA256_OF_EMPTY_BYTES) looksEmpty = true;
            } catch { /* SubtleCrypto missing — fall through to length check only */ }
        }
        if (looksEmpty) {
            try { await clearCache(store); } catch { /* best effort */ }
            throw new Error(
                `configuration-invalid: fetched runtime='${a.runtime}' `
                + `path='${a.path}' returned empty bytes `
                + `(expected ${a.size ?? '?'} B). OPFS cache cleared; retry.`,
            );
        }
        // Defense-in-depth: verify bytes match the declared sha256
        // through wasmos-deployment-boot's digest layer.  xet-wasm's CAS
        // guarantees content-addressed integrity, but a corrupted
        // OPFS entry or a wasm-bindgen bug would slip through.  The
        // verify is cheap (SubtleCrypto sha256), and if bytes drift
        // we surface it here with a canonical ShimError instead of
        // downstream at inference time.
        await verifyArtifactBytes(bytes, a.sha256);
        bytesByRuntime[a.runtime] = bytes;
        digestByRuntime[a.runtime] = artifact.digest;
        onProgress({ phase: 'resolved', path: a.path, received: bytes.length });
    }));
    return { bytesByRuntime, digestByRuntime };
}

/**
 * Wipe the OPFS-backed CAS for a namespace. The next
 * `fetchModelViaXet` call re-downloads from HF. Useful for the
 * "Clear cache" button in panels + for tests that need a fresh
 * cache miss.
 *
 * @param {string} namespace
 */
export async function clearXetCache(namespace) {
    const store = await openCognitionStore(namespace);
    await clearCache(store);
}

/**
 * Seed raw bytes (typically from a user file upload) into the
 * OPFS-backed CAS for a namespace + return the sha256 digest string.
 * The bytes are then reachable via `readByDigestOrNull` — panels can
 * treat uploaded and downloaded models symmetrically once past this
 * seam.
 *
 * @param {{namespace: string, bytes: Uint8Array}} spec
 * @returns {Promise<string>}  `"sha256:<hex>"`
 */
export async function putBytesIntoXet({ namespace, bytes }) {
    const store = await openCognitionStore(namespace);
    return putBytes(store, bytes);
}

/**
 * Cache-only probe: resolves HF metadata to get expected digests +
 * sizes, then reads bytes from OPFS iff every artifact is already
 * present. Returns `null` on any miss — never triggers an HTTP
 * download of the model itself.
 *
 * Useful for on-mount hydration: a panel can warm-load an already-
 * cached model without prompting the user for a download.
 *
 * Still hits HF's tree API (a small JSON GET) to discover digests.
 * That's unavoidable — the digest is the cache key.
 *
 * @param {{
 *   namespace: string,
 *   repo: string,
 *   revision?: string,
 *   artifacts: Array<ArtifactSpec>,
 * }} spec
 * @returns {Promise<null | {bytesByRuntime: Record<string, Uint8Array>, digestByRuntime: Record<string, string>}>}
 */
export async function probeModelInCache({ namespace, repo, revision = 'main', artifacts }) {
    const store = await openCognitionStore(namespace);
    // Delegate tree lookup to the shared HF source — same instance
    // fetchModelViaXet uses, so its tree cache warms both paths.
    const tree = await _hfSource.getTree(repo, revision);
    const bytesByRuntime = {};
    const digestByRuntime = {};
    for (const spec of artifacts) {
        const meta = await _hfSource.getArtifactMeta(tree, repo, revision, spec.path);
        // Only artifacts with a canonical sha256 (from HF LFS metadata
        // or already-cached content) let us probe without a fetch.
        // Otherwise defer to the network path via fetchModelViaXet.
        if (!meta || !meta.sha256) {
            // eslint-disable-next-line no-console
            console.warn(`[xet-probe] ${namespace}: no sha256 for ${spec.path} — cache-miss forced`);
            return null;
        }
        const digestStr = `sha256:${meta.sha256}`;
        const bytes = await readByDigestOrNull(store, digestStr);
        if (!bytes) {
            // eslint-disable-next-line no-console
            console.warn(
                `[xet-probe] ${namespace}: cache miss for ${spec.path}: `
                + `expected digest ${digestStr} (${meta.size ?? '?'} bytes)`,
            );
            return null;
        }
        // A cached artifact with zero bytes is corruption from a
        // prior partial write — treat it as a miss and clear the
        // whole namespace so the caller's fallback fetchModelViaXet
        // re-populates cleanly.  Same class of failure as the
        // materialize-side guard above.
        if (bytes.length === 0) {
            // eslint-disable-next-line no-console
            console.warn(
                `[xet-probe] ${namespace}: cache HIT for ${spec.path} `
                + `is zero-byte — clearing cache and forcing re-fetch`,
            );
            try { await clearCache(store); } catch { /* best effort */ }
            return null;
        }
        // eslint-disable-next-line no-console
        console.info(
            `[xet-probe] ${namespace}: cache HIT for ${spec.path} `
            + `(${bytes.length} bytes at ${digestStr.slice(0, 20)}...)`,
        );
        bytesByRuntime[spec.runtime] = bytes;
        digestByRuntime[spec.runtime] = digestStr;
    }
    return { bytesByRuntime, digestByRuntime };
}
