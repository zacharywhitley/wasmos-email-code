// Cognition model store — wasmos-browser adopt-lane glue for the
// xet-wasm content-addressed cache.
//
// The bulk of the machinery is vendored under `web/public/runtime/`
// as `cognition_web.js` + `cognition_web_bg.wasm` (built via
// `~/git/xet-wasm/browser-extension/build.sh` — see
// `docs/xet-wasm-integration.md`). This module wraps init + gives
// adopt lanes a small, stable surface:
//
//   * `openCognitionStore(namespace)` — one-shot: fetches + inits the
//     vendored wasm, opens an OPFS-backed store scoped to `namespace`,
//     caches the handle keyed by namespace so repeat calls skip re-init.
//   * `resolveModel({store, modelRef, constraints})` — resolve a model
//     reference against the store; returns `{digest, size, readAll}`
//     mirroring the WIT `artifact` resource so downstream adopt code
//     doesn't leak wasm-bindgen resource shapes.
//   * `registerManifest(store, manifestJson)` — register a manifest
//     JSON payload (the wasm-bindgen surface takes a JsValue that
//     json-parses to a manifest — same schema as the native
//     `cognition-manifest` crate).
//
// The wrapper stays context-agnostic (Window OR WorkerGlobalScope)
// because cognition-web itself does — same reason the browser
// extension can share code between page and MV3 service worker.

/** @typedef {{namespace: string, inner: any}} CognitionStoreHandle */
/** @typedef {{namespace?: string, hfToken?: string, trustedKeys?: string[]}} OpenOptions */

// Where the vendored cognition-web dist lives, relative to the
// adopt page. Callers can override via the second arg to open() if
// they serve from a different mount.
const DEFAULT_JS_URL = new URL('/runtime/cognition_web.js', import.meta.url);
const DEFAULT_WASM_URL = new URL('/runtime/cognition_web_bg.wasm', import.meta.url);

// Cache the loaded module + per-namespace store handles across
// re-imports of this file. wasm-bindgen's init is idempotent per
// module URL — hoisting the promise avoids the redundant fetch on
// the second lane that opens.
let _initPromise = null;
const _storeByNamespace = new Map();

async function _initCognitionWeb(jsUrl = DEFAULT_JS_URL, wasmUrl = DEFAULT_WASM_URL) {
    if (_initPromise) return _initPromise;
    _initPromise = (async () => {
        const mod = await import(jsUrl.toString());
        await mod.default(wasmUrl);
        return mod;
    })();
    return _initPromise;
}

/**
 * Open (or reopen) the OPFS-backed cognition store for `namespace`.
 * Repeat calls with the same namespace reuse the cached handle.
 *
 * @param {string} namespace
 * @param {OpenOptions} [opts]
 * @returns {Promise<CognitionStoreHandle>}
 */
export async function openCognitionStore(namespace, opts = {}) {
    const hit = _storeByNamespace.get(namespace);
    if (hit) return hit;
    const mod = await _initCognitionWeb();
    const inner = await mod.Cognition.open(namespace);
    if (opts.hfToken) inner.setHfToken(opts.hfToken);
    if (Array.isArray(opts.trustedKeys) && opts.trustedKeys.length > 0) {
        inner.requireCertification(opts.trustedKeys);
    }
    const handle = { namespace, inner };
    _storeByNamespace.set(namespace, handle);
    return handle;
}

/**
 * Register a manifest (JSON-serializable per cognition-manifest schema)
 * into the store. Idempotent by ModelRef.
 *
 * @param {CognitionStoreHandle} handle
 * @param {object} manifest
 */
export async function registerManifest(handle, manifest) {
    // The wasm-bindgen'd `registerManifest` accepts only Uint8Array
    // (CBOR) or string (JSON/YAML) — a plain JS object is rejected as
    // `registerManifest expects Uint8Array (CBOR) or string
    // (JSON/YAML)`.  Serialize to JSON here so callers can pass the
    // object shape the docs advertise.
    const payload = typeof manifest === 'string' || manifest instanceof Uint8Array
        ? manifest
        : JSON.stringify(manifest);
    await handle.inner.registerManifest(payload);
}

/**
 * Canonical `model://ns/name[@rev]` form the wasm side parses via
 * `ModelRef::from_str`. Accepts an already-formatted string or an
 * object `{namespace, name, revision?}`.
 *
 * @param {string | {namespace: string, name: string, revision?: string}} modelRef
 */
export function formatModelRef(modelRef) {
    if (typeof modelRef === 'string') return modelRef;
    const { namespace, name, revision } = modelRef;
    if (!namespace || !name) {
        throw new TypeError(`modelRef requires {namespace, name}; got ${JSON.stringify(modelRef)}`);
    }
    return revision ? `model://${namespace}/${name}@${revision}` : `model://${namespace}/${name}`;
}

/**
 * Resolve a ModelRef+Constraints to a local artifact. Fetches from
 * origins if not already materialized. Returns a small POJO that
 * mirrors the WIT `artifact` resource: `{digest, size, readAll()}`.
 *
 * `digest` and `size` are wasm-bindgen getters on the `Artifact`
 * resource; `readAll` is an async method returning `Uint8Array`.
 * We snapshot digest+size upfront so the returned POJO stays usable
 * after the inner Artifact is GC'd (the wasm-bindgen `Artifact`
 * finalizer would otherwise invalidate the getters).
 *
 * @param {{store: CognitionStoreHandle, modelRef: string | {namespace: string, name: string, revision?: string}, constraints?: {runtime?: string, precision?: string, target?: string}}} args
 */
export async function resolveModel({ store, modelRef, constraints = {} }) {
    const refStr = formatModelRef(modelRef);
    const artifact = await store.inner.resolve(refStr, constraints);
    const digest = artifact.digest;
    const size = artifact.size;
    return {
        digest,
        size,
        readAll: async () => artifact.readAll(),
    };
}

/**
 * Insert raw bytes into the OPFS-backed CAS. Returns the sha256
 * digest string (`"sha256:<hex>"`) the caller pairs with
 * `readByDigestOrNull` / `readAllByDigest` later.
 *
 * Intended for the file-upload path in adopt panels: bytes picked
 * off the user's disk get seeded into the same content-addressed
 * store the HuggingFace download flow uses, so subsequent visits
 * (or sibling panels sharing the namespace) can warm-load without
 * re-uploading.
 *
 * @param {CognitionStoreHandle} handle
 * @param {Uint8Array} bytes
 * @returns {Promise<string>}  `"sha256:<hex>"`
 */
export async function putBytes(handle, bytes) {
    return handle.inner.putBytes(bytes);
}

/**
 * Read bytes for a previously-materialized content digest, or `null`
 * if the object is not in the cache. Convenience over the raw
 * `readAllByDigest` which throws on miss.
 *
 * @param {CognitionStoreHandle} handle
 * @param {string} digest  e.g. `"sha256:abc123…"`
 * @returns {Promise<Uint8Array | null>}
 */
export async function readByDigestOrNull(handle, digest) {
    try {
        return await handle.inner.readAllByDigest(digest);
    } catch (_) {
        return null;
    }
}

/**
 * Diagnostic: clear the OPFS cache for a namespace. Useful in tests
 * + when the manifest changes underneath a warm cache.
 *
 * @param {CognitionStoreHandle} handle
 */
export async function clearCache(handle) {
    await handle.inner.clearCache();
    _storeByNamespace.delete(handle.namespace);
}
