// Browser-lane implementation of `host:artifact-service@0.2.1` (wasmos
// ADR-0028). Mirrors the Layer-1 native satisfier at
// `~/git/wasmos/crates/wasmos-artifact-service-host/` in shape and
// failure taxonomy, so a composed .wasm that imports the interface
// runs byte-transparent across the two lanes.
//
// Two consumption surfaces:
//
//   * `createArtifactServiceImpl(backend)` — wit-js-bindgen-shaped
//     implementer object. Consumed by wit-js-bindgen-transpiled
//     satisfiers (`impls['host:artifact-service/service@0.2.1'] = ...`).
//
//   * `makeArtifactServiceRouter(impl, opts?)` — wasmcm-runtime router
//     closure (funcIdx, argsFrame) => resultFrame. Consumed by the
//     adopt-lane `buildImportSpec` entries in speech.js /
//     embed-common.js / gliner-common.js when a composed .wasm
//     declares `import host:artifact-service/service@0.2.1`. Present
//     BEFORE the composed artifacts declare that import; the spec
//     entry is only added when a backend is configured (mirrors the
//     `webgpuProvider` conditional pattern in speech.js).
//
// # Scope
//
// This module ONLY serves model + side-input bytes — piper voices,
// espeak-ng data, .onnx / .pte / .tflite weights, tokenizer.json.
// Composed .wasm component bytes stay on the existing
// `fetch('/runtime/*.wasm')` path (per Phase 5.6 Q2 answer).
//
// # Wire ABI shape (wit-js-bindgen implementer convention)
//
// The wit-js-bindgen `--role=implementer` output expects
// `impls["host:artifact-service/service@0.2.1"]` with:
//
//   {
//     Artifact: class,                                 // resource
//     lookup(name, hint) -> { tag: "ok"|"err", val },  // returns Artifact
//     listArtifacts() -> Array<manifest>,
//   }
//
// The `Artifact` class exposes `manifest()`, `read()`, and
// `[Symbol.dispose]()` — matching the WIT resource surface:
//
//   record artifact-manifest {
//     name, digest, size, content-type, role, source
//   }
//   resource artifact {
//     manifest: func() -> artifact-manifest;
//     read: func() -> result<list<u8>, artifact-error>;
//   }
//   lookup: func(name: string, hint: string)
//     -> result<artifact, artifact-error>;
//   list-artifacts: func() -> list<artifact-manifest>;
//
// v0.2.0 was buffered-only. v0.2.1 adds the `source: option<string>`
// provenance field to `artifact-manifest` (this file emits `none`
// unless the backend threads a value through). `open-stream` is still
// pending — the impl retains a `_streamViaFetch` helper that returns
// `Response.body` (a ReadableStream) for the eventual wire-in but
// does not expose it publicly through the implementer surface (wit-
// bindgen async runtime story blocker — see ADR-0028 §Read shape).
//
// # Backend
//
// This module ships one backend — `FetchBackend`, which maps
// `lookup(name)` to `fetch(baseUrl + '/' + name)`. Same shape as the
// `createFetchFsProvider` cache in `wasi-fs-impl.js`; can be seeded
// from an existing prefetch cache to avoid double-fetching bytes
// already resident. Callers wanting alternate transports (OPFS, an
// in-memory blob table, a workload-manifest walker) construct their
// own `HostArtifactServiceBackend`-shaped object and pass it to
// `createArtifactServiceImpl(backend)`.
//
// # Streaming (v0.2.1 pending)
//
// v0.2.0 WIT is buffered-only. This module retains a
// `_streamViaFetch` helper on the backend that returns
// `Response.body` (a ReadableStream) — that will be exposed through
// the wit-js-bindgen implementer surface when v0.2.1 lands
// `open-stream: func() -> result<stream<u8>, artifact-error>`.

/**
 * WIT `artifact-error` variant. Six arms, arm-for-arm identical to
 * the wasmos `wasmos:bootstrap-host/artifact-error`.
 */
export const ARTIFACT_ERROR_TAGS = Object.freeze({
    NOT_FOUND: 'not-found',
    INTEGRITY: 'integrity',
    IO: 'io',
    RESOURCE_EXHAUSTED: 'resource-exhausted',
    INTERNAL: 'internal',
});

/** Construct a wit-js-bindgen-shaped variant value. */
function makeArtifactError(tag, val) {
    // wit-js-bindgen convention: `{ tag, val }` for variants; `val`
    // is omitted for unit arms (`not-found`, `resource-exhausted`).
    if (tag === ARTIFACT_ERROR_TAGS.NOT_FOUND || tag === ARTIFACT_ERROR_TAGS.RESOURCE_EXHAUSTED) {
        return { tag };
    }
    return { tag, val };
}

/**
 * Reject path traversal (`.`, `..`, absolute paths, empty). Mirror
 * of `FsRootBackend::safe_join` in the native crate — same
 * `Internal` failure arm.
 */
function validateName(name) {
    if (!name || typeof name !== 'string') {
        return makeArtifactError(ARTIFACT_ERROR_TAGS.NOT_FOUND);
    }
    if (name.startsWith('/')) {
        return makeArtifactError(
            ARTIFACT_ERROR_TAGS.INTERNAL,
            `artifact name must be relative, got absolute: ${name}`,
        );
    }
    const parts = name.split('/');
    for (const p of parts) {
        if (p === '.' || p === '..') {
            return makeArtifactError(
                ARTIFACT_ERROR_TAGS.INTERNAL,
                `artifact name must contain only normal path segments, got: ${name}`,
            );
        }
    }
    return null; // valid
}

/**
 * @typedef {Object} FetchBackendOptions
 * @property {string} baseUrl                       — origin + path prefix, no trailing slash
 * @property {Map<string, Uint8Array>} [prefetched] — optional seeded cache (rel-path → bytes)
 * @property {Array<{ name: string, contentType?: string, role?: string, source?: string }>} [enumerate]
 *   — snapshot for `listArtifacts()`. Empty when the source is dynamic.
 * @property {string} [source]
 *   — v0.2.1 provenance token to stamp on every manifest this backend
 *     hands back (canonical values: `"cache"`, `"origin"`,
 *     `"workload-manifest"`). Optional; omitted → manifests emit `none`.
 */

/**
 * Fetch-backed HostArtifactServiceBackend. Default choice for the
 * adopt lane. `lookup(name)` HEAD-probes to populate the manifest;
 * `read()` GETs and caches. `openStream()` returns
 * `Response.body.getReader()`.
 *
 * @param {FetchBackendOptions} opts
 * @returns {HostArtifactServiceBackend}
 */
export function createFetchBackend(opts) {
    const baseUrl = opts.baseUrl.replace(/\/+$/, '');
    const cache = new Map(opts.prefetched || []);
    const enumerate = opts.enumerate || [];
    const defaultSource = typeof opts.source === 'string' ? opts.source : undefined;
    // Names seeded via `prefetched` legitimately came from the caller's
    // in-memory cache — stamp them "cache" when a caller hasn't overridden
    // the per-backend `source` token. Names resolved through fetch()
    // stamp "origin" (or the caller's override) by default.
    const prefetchedSource = defaultSource ?? 'cache';
    const fetchedSource = defaultSource ?? 'origin';

    return {
        async lookup(name, _hint) {
            const bad = validateName(name);
            if (bad) return { tag: 'err', val: bad };
            const cached = cache.get(name);
            if (cached !== undefined) {
                return {
                    tag: 'ok',
                    val: {
                        name,
                        size: BigInt(cached.length),
                        contentType: undefined,
                        role: undefined,
                        source: prefetchedSource,
                        cachedBytes: cached,
                    },
                };
            }
            const url = `${baseUrl}/${name.replace(/^\/+/, '')}`;
            let res;
            try {
                res = await fetch(url, { method: 'HEAD' });
            } catch (e) {
                return { tag: 'err', val: makeArtifactError(ARTIFACT_ERROR_TAGS.IO, String(e)) };
            }
            if (!res.ok) {
                if (res.status === 404) {
                    return { tag: 'err', val: makeArtifactError(ARTIFACT_ERROR_TAGS.NOT_FOUND) };
                }
                return {
                    tag: 'err',
                    val: makeArtifactError(
                        ARTIFACT_ERROR_TAGS.IO,
                        `HEAD ${url} -> ${res.status} ${res.statusText}`,
                    ),
                };
            }
            const contentLength = res.headers.get('content-length');
            const size = contentLength ? BigInt(contentLength) : 0n;
            return {
                tag: 'ok',
                val: {
                    name,
                    size,
                    contentType: res.headers.get('content-type') || undefined,
                    role: undefined,
                    source: fetchedSource,
                    cachedBytes: undefined,
                },
            };
        },

        async read(name, _hint, meta) {
            if (meta && meta.cachedBytes) return { tag: 'ok', val: meta.cachedBytes };
            const bad = validateName(name);
            if (bad) return { tag: 'err', val: bad };
            const url = `${baseUrl}/${name.replace(/^\/+/, '')}`;
            let res;
            try {
                res = await fetch(url);
            } catch (e) {
                return { tag: 'err', val: makeArtifactError(ARTIFACT_ERROR_TAGS.IO, String(e)) };
            }
            if (!res.ok) {
                if (res.status === 404) {
                    return { tag: 'err', val: makeArtifactError(ARTIFACT_ERROR_TAGS.NOT_FOUND) };
                }
                return {
                    tag: 'err',
                    val: makeArtifactError(
                        ARTIFACT_ERROR_TAGS.IO,
                        `GET ${url} -> ${res.status} ${res.statusText}`,
                    ),
                };
            }
            const bytes = new Uint8Array(await res.arrayBuffer());
            cache.set(name, bytes);
            return { tag: 'ok', val: bytes };
        },

        // v0.2.1 will expose this through the implementer surface as
        // `openStream()`. Retained under _streamViaFetch so the
        // wire-in is a rename + one class-method addition.
        async _streamViaFetch(name, _hint) {
            const bad = validateName(name);
            if (bad) return { tag: 'err', val: bad };
            const url = `${baseUrl}/${name.replace(/^\/+/, '')}`;
            let res;
            try {
                res = await fetch(url);
            } catch (e) {
                return { tag: 'err', val: makeArtifactError(ARTIFACT_ERROR_TAGS.IO, String(e)) };
            }
            if (!res.ok) {
                if (res.status === 404) {
                    return { tag: 'err', val: makeArtifactError(ARTIFACT_ERROR_TAGS.NOT_FOUND) };
                }
                return {
                    tag: 'err',
                    val: makeArtifactError(
                        ARTIFACT_ERROR_TAGS.IO,
                        `GET(stream) ${url} -> ${res.status} ${res.statusText}`,
                    ),
                };
            }
            return { tag: 'ok', val: res.body };
        },

        listArtifacts() {
            return enumerate.map((e) => ({
                name: e.name,
                digest: '',
                size: 0n,
                contentType: e.contentType,
                role: e.role,
                // Per-entry `source` overrides the backend-level default;
                // omitted → falls back to the caller's `source` or none.
                source: e.source ?? defaultSource,
            }));
        },
    };
}

/**
 * Construct the wit-js-bindgen implementer-shape object for
 * `host:artifact-service/service@0.2.0`. Wire this into the
 * `impls[...]` map the wit-js-bindgen generated implementer bridge
 * expects.
 *
 * @param {HostArtifactServiceBackend} backend
 * @returns {ArtifactServiceImpl}
 */
export function createArtifactServiceImpl(backend) {
    /**
     * The Artifact resource. `manifest()` returns the cached
     * manifest struct from the backend `lookup()` call; `read()`
     * lazy-fetches. v0.2.1 will add `openStream()` returning the
     * `ReadableStream<Uint8Array>` shape wit-js-bindgen lowers into
     * a WIT `stream<u8>`. `[Symbol.dispose]()` is a no-op in v0.2.0
     * (nothing to release once bytes are read).
     */
    class Artifact {
        constructor(name, hint, manifestRec) {
            this._name = name;
            this._hint = hint;
            this._manifest = {
                name: manifestRec.name,
                digest: manifestRec.digest || '',
                size: manifestRec.size,
                contentType: manifestRec.contentType,
                role: manifestRec.role,
                source: manifestRec.source,
            };
            this._cachedBytes = manifestRec.cachedBytes;
        }

        manifest() {
            return {
                name: this._manifest.name,
                digest: this._manifest.digest,
                size: this._manifest.size,
                contentType: this._manifest.contentType,
                role: this._manifest.role,
                source: this._manifest.source,
            };
        }

        async read() {
            if (this._cachedBytes) return { tag: 'ok', val: this._cachedBytes };
            const r = await backend.read(this._name, this._hint, {
                cachedBytes: this._cachedBytes,
            });
            if (r.tag !== 'ok') return r;
            // Defense-in-depth: when the manifest carries a canonical
            // digest, verify the fetched bytes match before handing
            // them to the composed wasm.  Consumes wasmos-deployment-boot's
            // digest layer (blake3 + sha256).  A mismatch surfaces as
            // an `io` artifact-error with a "digest mismatch" message
            // — bounds the failure to the artifact-service surface
            // rather than trapping the guest downstream.
            if (this._manifest.digest) {
                try {
                    const { parseDigest, verifyDigest } =
                        await import('@tegmentum/wasmos-deployment-boot/digest');
                    const d = parseDigest(this._manifest.digest);
                    await verifyDigest(d, r.val);
                } catch (e) {
                    return {
                        tag: 'err',
                        val: makeArtifactError(
                            ARTIFACT_ERROR_TAGS.IO,
                            `digest verify failed for '${this._name}': ${e && e.message ? e.message : String(e)}`,
                        ),
                    };
                }
            }
            this._cachedBytes = r.val;
            return r;
        }

        [Symbol.dispose]() {
            // no-op in v0.2.0 — nothing to release after read().
        }
    }

    return {
        Artifact,
        async lookup(name, hint) {
            const r = await backend.lookup(name, hint || '');
            if (r.tag === 'err') return r;
            const inst = new Artifact(name, hint || '', r.val);
            return { tag: 'ok', val: inst };
        },
        listArtifacts() {
            return backend.listArtifacts();
        },
    };
}

/**
 * @typedef {Object} HostArtifactServiceBackend
 * @property {(name: string, hint: string) => Promise<{ tag: 'ok'|'err', val: any }>} lookup
 * @property {(name: string, hint: string, meta?: any) => Promise<{ tag: 'ok'|'err', val: Uint8Array | any }>} read
 * @property {(name: string, hint: string) => Promise<{ tag: 'ok'|'err', val: ReadableStream<Uint8Array> | any }>} [_streamViaFetch]
 * @property {() => Array<any>} listArtifacts
 */

/**
 * @typedef {Object} ArtifactServiceImpl
 * @property {Function} Artifact
 * @property {(name: string, hint: string) => Promise<{ tag: 'ok'|'err', val: any }>} lookup
 * @property {() => Array<any>} listArtifacts
 */

// ── wasmcm-runtime router adapter ──────────────────────────────────
//
// Wire ordering (funcIdx) for `host:artifact-service/service@0.2.1`
// follows the WIT declaration order that wit-bindgen emits into
// composed components:
//
//   0  lookup(name: string, hint: string) -> result<own<artifact>, error>
//   1  list-artifacts() -> list<artifact-manifest>
//   2  [method]artifact.manifest(self: borrow<artifact>) -> artifact-manifest
//   3  [method]artifact.read(self: borrow<artifact>) -> result<list<u8>, error>
//
// `[resource-drop]artifact` is synthesized inside wasmcm-runtime's
// resource trampolines and does NOT route through this closure — the
// handle table below is pipeline-scoped (same tolerance as the ORT
// `_sessionInstances` map in speech.js).
//
// LTO on the composed component MAY strip unused funcs and shift the
// remaining wire order, matching the browser:webgpu variant handling.
// If a future composed artifact strips `list-artifacts` (adopt-lane
// consumers never call it — provider components exclusively use
// `lookup(name, hint)`), pass a custom `names` array through the
// `opts` param below and the router will dispatch by NAME rather than
// by declaration-order index.

export const ARTIFACT_SERVICE_NAMES_V1 = Object.freeze([
    'lookup',
    'list-artifacts',
    '[method]artifact.manifest',
    '[method]artifact.read',
]);

export const ARTIFACT_SERVICE_NUM_FUNCS = ARTIFACT_SERVICE_NAMES_V1.length;

const _ERROR_CASE_INDEX = Object.freeze({
    'not-found': 0,
    integrity: 1,
    io: 2,
    'resource-exhausted': 3,
    internal: 4,
});
const _ERROR_HAS_PAYLOAD = Object.freeze({
    'not-found': false,
    integrity: true,
    io: true,
    'resource-exhausted': false,
    internal: true,
});

/**
 * Encode an `artifact-error` variant value (as returned by the
 * backend, `{ tag, val }`) into the codec's `val.variant(...)`
 * shape. Unknown tags collapse to `internal(<stringified>)`.
 *
 * @param {{ tag: string, val?: string }} err
 * @param {(name: string, idx: number, payload: any) => any} variantCtor
 * @param {(s: string) => any} stringCtor
 */
function _encodeArtifactError(err, variantCtor, stringCtor) {
    const tag = err && typeof err.tag === 'string' && (err.tag in _ERROR_CASE_INDEX)
        ? err.tag
        : 'internal';
    const idx = _ERROR_CASE_INDEX[tag];
    const hasPayload = _ERROR_HAS_PAYLOAD[tag];
    if (!hasPayload) return variantCtor(tag, idx, null);
    const payload = err && typeof err.val === 'string'
        ? err.val
        : (tag === 'internal' ? String(err && err.val != null ? err.val : err) : '');
    return variantCtor(tag, idx, stringCtor(payload));
}

/**
 * Encode an `artifact-manifest` record value into the codec's
 * `val.record([...])` shape. Handles `option<string>` for
 * content-type, role, and (v0.2.1) source (undefined → none).
 *
 * Field ORDER matters — the wire is a positional tuple. Must match
 * the WIT declaration order in
 * `wit/deps/host-artifact-service/service.wit`:
 *   name, digest, size, content-type, role, source
 */
function _encodeArtifactManifest(m, val) {
    const size = typeof m.size === 'bigint' ? m.size : BigInt(m.size ?? 0);
    const contentType = m.contentType != null
        ? val.some(val.string(String(m.contentType)))
        : val.none();
    const role = m.role != null
        ? val.some(val.string(String(m.role)))
        : val.none();
    const source = m.source != null
        ? val.some(val.string(String(m.source)))
        : val.none();
    return val.record([
        ['name', val.string(String(m.name ?? ''))],
        ['digest', val.string(String(m.digest ?? ''))],
        ['size', val.u64(size)],
        ['content-type', contentType],
        ['role', role],
        ['source', source],
    ]);
}

/**
 * Build a wasmcm-runtime router for
 * `host:artifact-service/service@0.2.0`. The router mints a fresh
 * `own<artifact>` handle on `lookup` success and resolves subsequent
 * `[method]artifact.*` calls through an internal handle table keyed
 * by that handle.
 *
 * @param {ArtifactServiceImpl} impl
 *   — the object returned by `createArtifactServiceImpl(backend)`.
 * @param {{
 *   codec?: { encodeFrame: any, decodeFrame: any, val: any },
 *   names?: readonly string[],
 * }} [opts]
 *   `codec` — override the codec module (dependency injection for
 *   tests that don't want to reach into the wasmcm import graph).
 *   Defaults to a dynamic import of `./codec.js`.
 *   `names` — override the wire NAMES table when a composed artifact
 *   ships a stripped/reordered surface. Defaults to
 *   `ARTIFACT_SERVICE_NAMES_V1`.
 * @returns {(funcIdx: number, argsFrame: Uint8Array) => Uint8Array | Promise<Uint8Array>}
 */
export function makeArtifactServiceRouter(impl, opts = {}) {
    if (!impl || typeof impl.lookup !== 'function' || typeof impl.listArtifacts !== 'function') {
        throw new Error(
            'makeArtifactServiceRouter: impl must be the object returned by '
            + 'createArtifactServiceImpl(backend)',
        );
    }
    const NAMES = opts.names ?? ARTIFACT_SERVICE_NAMES_V1;
    const codecPromise = opts.codec
        ? Promise.resolve(opts.codec)
        : import('./codec.js');

    // Handle table — u32 handle → JS Artifact instance. Grows over
    // the pipeline's lifetime; resource-drop trampolines synthesized
    // by wasmcm-runtime don't reach here, so entries are never
    // reclaimed. Same tolerance as `_sessionInstances` in speech.js.
    const handles = new Map();
    let nextHandle = 1;

    function mint(inst) {
        const h = nextHandle++;
        handles.set(h, inst);
        return h;
    }
    function resolve(h) {
        const inst = handles.get(h >>> 0);
        if (!inst) {
            throw new Error(`host:artifact-service: unknown artifact handle ${h}`);
        }
        return inst;
    }

    return (funcIdx, argsFrame) => (async () => {
        const { encodeFrame, decodeFrame, val } = await codecPromise;
        const args = decodeFrame(argsFrame);
        const name = NAMES[funcIdx];
        switch (name) {
            case 'lookup': {
                const nameArg = String(args[0]?.val ?? '');
                const hintArg = String(args[1]?.val ?? '');
                const r = await impl.lookup(nameArg, hintArg);
                if (r.tag === 'err') {
                    return encodeFrame([val.err(_encodeArtifactError(r.val, val.variant, val.string))]);
                }
                const handle = mint(r.val);
                return encodeFrame([val.ok(val.own(handle))]);
            }
            case 'list-artifacts': {
                const list = impl.listArtifacts();
                return encodeFrame([val.list((list || []).map((m) => _encodeArtifactManifest(m, val)))]);
            }
            case '[method]artifact.manifest': {
                const self = args[0]?.val;
                const inst = resolve(self);
                const m = inst.manifest();
                return encodeFrame([_encodeArtifactManifest(m, val)]);
            }
            case '[method]artifact.read': {
                const self = args[0]?.val;
                const inst = resolve(self);
                const r = await inst.read();
                if (r.tag === 'err') {
                    return encodeFrame([val.err(_encodeArtifactError(r.val, val.variant, val.string))]);
                }
                const bytes = r.val instanceof Uint8Array ? r.val : new Uint8Array(r.val ?? 0);
                return encodeFrame([val.ok(val.listU8(bytes))]);
            }
            default:
                throw new Error(
                    `host:artifact-service/service@0.2.1: no function at slot ${funcIdx} `
                    + `(names table has ${NAMES.length} entr${NAMES.length === 1 ? 'y' : 'ies'})`,
                );
        }
    })();
}
