// JS wrappers around the cognition:artifact-source@1.0.0 WIT
// resource — see wit/deps/cognition-artifact-source/
// artifact-source.wit and docs/spec/cognition-llm-runtime.md
// §32/§33.
//
// A composed wasm that imports the artifact-source interface
// receives a resource-handle for each artifact it needs to
// read from.  On the JS side, callers construct an
// implementation of this module's `ArtifactSource` interface
// (or use one of the shipped built-ins) and expose it to the
// composed wasm through a router that dispatches per-method
// calls (len/readRange/readAll/identity) to the caller's
// implementation.
//
// This module ships:
//   - The `ArtifactSource` contract documented in JSDoc.
//   - Three built-in implementations covering the common
//     browser + node sources: InMemoryArtifactSource,
//     BlobArtifactSource, OpfsArtifactSource.
//   - `makeArtifactSourceRegistry()` — a per-boot dispatch
//     table the router-side code queries by resource handle.
//     The router closure itself lives at compose time; this
//     module hands back the pieces a caller assembles into
//     the invoker's buildImportRouters entry.
//
// # Wire-frame router
//
// `makeArtifactSourceRouter({ registry, codec })` returns a
// `(funcIdx, argsFrame) => resultFrame` closure that matches
// the shape wasmos-browser's `driver.registerRouter(handle,
// router)` expects.  It maps the four method slots (len /
// read-range / read-all / identity) to
// `dispatchArtifactSourceCall`, decodes the first arg as the
// resource handle (WIT resource methods take `self:
// borrow<artifact-source>` as an implicit first param), and
// encodes the WIT return shape (u64 / result<list<u8>, error>
// / string) via the codec's `val.*` helpers.
//
// The `codec` argument (`{ encodeFrame, decodeFrame, val,
// encodeFrameListU8? }`) is the sibling codec module — the
// caller passes `web/src/runtime/codec.js`'s exports.  Keeping
// the codec injected instead of imported means the router
// module stays consumable by any host that speaks the same
// tagged-value shape, including future codec revisions.

/**
 * Contract for one artifact source.  Every method may return
 * either a value or a Promise resolving to that value; the
 * router awaits transparently.
 *
 * @typedef {Object} ArtifactSource
 * @property {() => bigint | Promise<bigint>}                          len
 * @property {(offset: bigint | number, length: bigint | number) => Uint8Array | Promise<Uint8Array>} readRange
 * @property {() => Uint8Array | Promise<Uint8Array>}                  readAll
 * @property {() => string}                                            identity
 */

/**
 * Error shape corresponding to the WIT
 * `artifact-source-error` variant.  `kind` is the variant
 * tag; `detail` carries the variant's payload (object for
 * out-of-range / digest-mismatch; string for io-error).
 *
 * ArtifactSource impls throw an ArtifactSourceError to
 * signal WIT-shape failures; the router translates into the
 * result<list<u8>, artifact-source-error> return.
 */
export class ArtifactSourceError extends Error {
    /**
     * @param {'out-of-range' | 'io-error' | 'digest-mismatch'} kind
     * @param {object | string} detail
     */
    constructor(kind, detail) {
        super(kindMessage(kind, detail));
        this.name = 'ArtifactSourceError';
        this.kind = kind;
        this.detail = detail;
    }
}

function kindMessage(kind, detail) {
    if (kind === 'out-of-range') {
        const { offset, length, total } = detail || {};
        return `artifact-source out-of-range: offset=${offset} length=${length} total=${total}`;
    }
    if (kind === 'digest-mismatch') {
        const { expected, actual } = detail || {};
        return `artifact-source digest-mismatch: expected=${expected} actual=${actual}`;
    }
    return `artifact-source io-error: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}`;
}

/**
 * In-memory artifact source — wraps a Uint8Array.  Cheapest
 * impl; use for tests + eager loaders + artifacts already
 * fetched before the composed wasm boot.
 */
export class InMemoryArtifactSource {
    /**
     * @param {Uint8Array} bytes
     * @param {string} identity - `teg:artifact/...@sha256:...` or plain content digest
     */
    constructor(bytes, identity) {
        if (!(bytes instanceof Uint8Array)) {
            throw new Error('InMemoryArtifactSource: bytes must be a Uint8Array');
        }
        this._bytes = bytes;
        this._identity = identity ?? '';
    }
    len() { return BigInt(this._bytes.length); }
    readRange(offset, length) {
        const off = Number(offset);
        const len = Number(length);
        const total = this._bytes.length;
        if (off < 0 || len < 0 || off + len > total) {
            throw new ArtifactSourceError('out-of-range', {
                offset: BigInt(off),
                length: BigInt(len),
                total: BigInt(total),
            });
        }
        return this._bytes.subarray(off, off + len);
    }
    readAll() { return this._bytes; }
    identity() { return this._identity; }
}

/**
 * Blob-backed artifact source — for browser File / Blob
 * inputs from `<input type=file>` / `FormData` / fetch.
 * Async by nature (Blob.slice + arrayBuffer are Promise-
 * returning).
 */
export class BlobArtifactSource {
    /**
     * @param {Blob} blob
     * @param {string} identity
     */
    constructor(blob, identity) {
        if (typeof Blob === 'undefined') {
            throw new Error('BlobArtifactSource: Blob is not available in this runtime');
        }
        if (!(blob instanceof Blob)) {
            throw new Error('BlobArtifactSource: expected a Blob');
        }
        this._blob = blob;
        this._identity = identity ?? '';
    }
    len() { return BigInt(this._blob.size); }
    async readRange(offset, length) {
        const off = Number(offset);
        const len = Number(length);
        const total = this._blob.size;
        if (off < 0 || len < 0 || off + len > total) {
            throw new ArtifactSourceError('out-of-range', {
                offset: BigInt(off),
                length: BigInt(len),
                total: BigInt(total),
            });
        }
        const slice = this._blob.slice(off, off + len);
        return new Uint8Array(await slice.arrayBuffer());
    }
    async readAll() {
        return new Uint8Array(await this._blob.arrayBuffer());
    }
    identity() { return this._identity; }
}

/**
 * OPFS-backed artifact source — for artifacts fetched into
 * the browser's Origin Private File System (see
 * web/src/runtime/xet-model-fetch.js's cache layer).  Handle
 * is a `FileSystemFileHandle`; reads open the file per call
 * for concurrency safety.
 */
export class OpfsArtifactSource {
    /**
     * @param {any} fileHandle - FileSystemFileHandle from navigator.storage.getDirectory()
     * @param {string} identity
     */
    constructor(fileHandle, identity) {
        this._handle = fileHandle;
        this._identity = identity ?? '';
        this._cachedSize = null;
    }
    async _file() {
        return await this._handle.getFile();
    }
    async len() {
        if (this._cachedSize == null) {
            const f = await this._file();
            this._cachedSize = BigInt(f.size);
        }
        return this._cachedSize;
    }
    async readRange(offset, length) {
        const off = Number(offset);
        const len = Number(length);
        const f = await this._file();
        const total = f.size;
        if (off < 0 || len < 0 || off + len > total) {
            throw new ArtifactSourceError('out-of-range', {
                offset: BigInt(off),
                length: BigInt(len),
                total: BigInt(total),
            });
        }
        const slice = f.slice(off, off + len);
        return new Uint8Array(await slice.arrayBuffer());
    }
    async readAll() {
        const f = await this._file();
        return new Uint8Array(await f.arrayBuffer());
    }
    identity() { return this._identity; }
}

/**
 * A registry of ArtifactSource impls keyed by opaque handle
 * (u32 in the WIT resource ABI).  The invoker's router
 * consults this to dispatch resource-method calls from the
 * composed wasm.
 *
 * # Usage
 *
 *     const registry = makeArtifactSourceRegistry();
 *     const handle = registry.register(new InMemoryArtifactSource(bytes, 'sha256:abc'));
 *     // pass `handle` to the composed wasm through whatever
 *     // entry-point verb it uses (e.g. an `open-artifact`
 *     // call that takes a resource handle as a param).
 *     // ...
 *     registry.drop(handle);   // release when the wasm's done with it
 */
export function makeArtifactSourceRegistry() {
    let nextHandle = 1;
    const table = new Map();
    return {
        /**
         * Insert an ArtifactSource; return its handle.
         * @param {ArtifactSource} source
         * @returns {number}
         */
        register(source) {
            if (!source || typeof source.len !== 'function') {
                throw new Error('registry.register: source missing len()');
            }
            const h = nextHandle++;
            table.set(h, source);
            return h;
        },
        /** Look up an ArtifactSource by handle. Returns undefined if absent. */
        get(handle) { return table.get(handle); },
        /** Release a handle. Idempotent. */
        drop(handle) { return table.delete(handle); },
        /** How many entries are live. */
        size() { return table.size; },
        /** Enumerate handles (mostly for tests). */
        handles() { return Array.from(table.keys()); },
    };
}

/**
 * Dispatch one WIT resource-method call to the appropriate
 * ArtifactSource in a registry.
 *
 * The invoker's router calls this per-invocation with the
 * decoded (handle, method, args) tuple and threads the
 * result back through the WIT-shape encoding.  The exact
 * frame codec is not this module's concern — see
 * web/src/runtime/codec.js for the sibling tagged-value codec
 * pattern.
 *
 * @param {ReturnType<typeof makeArtifactSourceRegistry>} registry
 * @param {number} handle
 * @param {'len' | 'read-range' | 'read-all' | 'identity'} method
 * @param {any[]} args
 * @returns {Promise<any>} - Method return, awaited if Promise-returning
 * @throws {ArtifactSourceError} - For WIT-shape errors
 * @throws {Error} - For "no such handle" / "unknown method"
 */
export async function dispatchArtifactSourceCall(registry, handle, method, args) {
    const src = registry.get(handle);
    if (!src) {
        throw new Error(`dispatchArtifactSourceCall: no such handle ${handle}`);
    }
    switch (method) {
        case 'len':
            return await src.len();
        case 'read-range': {
            const [offset, length] = args;
            return await src.readRange(offset, length);
        }
        case 'read-all':
            return await src.readAll();
        case 'identity':
            return src.identity();
        default:
            throw new Error(`dispatchArtifactSourceCall: unknown method ${method}`);
    }
}

// -----------------------------------------------------------
// Wire-frame router (wasmos-browser side)
// -----------------------------------------------------------

/**
 * cognition:artifact-source@1.0.0 exposes four instance
 * methods.  wasmos-browser assigns each a slot in the
 * component's imported-interface function table, in
 * declaration order (this matches how speech.js's ORT router
 * numbers Session.load/.input-names/.run at slots 0/1/2).
 *
 * @typedef {'len' | 'read-range' | 'read-all' | 'identity'} ArtifactSourceMethod
 */
const ARTIFACT_SOURCE_METHOD_ORDER = /** @type {ArtifactSourceMethod[]} */ ([
    'len',
    'read-range',
    'read-all',
    'identity',
]);

/** Number of methods this interface exposes — pass to
 *  `driver.registerHostProvider(interfaceName, numFuncs)`. */
export const ARTIFACT_SOURCE_NUM_FUNCS = ARTIFACT_SOURCE_METHOD_ORDER.length;

/** Canonical WIT interface name for the resource — pass to
 *  `driver.registerHostProvider(interfaceName, numFuncs)`. */
export const ARTIFACT_SOURCE_INTERFACE_NAME = 'cognition:artifact-source/artifact-source@1.0.0';

// Error-variant case indices in declaration order (matches
// wit/deps/cognition-artifact-source/artifact-source.wit).
const ARTIFACT_SOURCE_ERROR_CASES = ['out-of-range', 'io-error', 'digest-mismatch'];

function encodeErrorVariant(codec, err) {
    const { val } = codec;
    const kind = err?.kind ?? 'io-error';
    const idx = ARTIFACT_SOURCE_ERROR_CASES.indexOf(kind);
    if (idx < 0) {
        // Unknown kind — fall through as io-error with a
        // stringified detail.  Keeps the router robust against
        // impls that throw a plain Error (not an
        // ArtifactSourceError).
        return val.variant('io-error', 1, val.string(err?.message ?? String(err)));
    }
    if (kind === 'io-error') {
        return val.variant('io-error', 1, val.string(err.detail ?? err.message ?? ''));
    }
    // out-of-range + digest-mismatch both carry record payloads.
    const detail = err.detail ?? {};
    if (kind === 'out-of-range') {
        return val.variant('out-of-range', 0, val.record([
            ['offset', val.u64(detail.offset ?? 0n)],
            ['length', val.u64(detail.length ?? 0n)],
            ['total',  val.u64(detail.total ?? 0n)],
        ]));
    }
    // digest-mismatch
    return val.variant('digest-mismatch', 2, val.record([
        ['expected', val.string(detail.expected ?? '')],
        ['actual',   val.string(detail.actual ?? '')],
    ]));
}

/**
 * Build the wasmos-browser `router` closure for the
 * cognition:artifact-source@1.0.0 imported interface.
 *
 * Wire it via:
 *
 *     const registry = makeArtifactSourceRegistry();
 *     const codec = await import('web/src/runtime/codec.js');
 *     const router = makeArtifactSourceRouter({ registry, codec });
 *     const providerHandle = driver.registerHostProvider(
 *         ARTIFACT_SOURCE_INTERFACE_NAME,
 *         ARTIFACT_SOURCE_NUM_FUNCS,
 *     );
 *     driver.registerRouter(providerHandle, router);
 *
 * The composed wasm's calls flow through this router:
 *
 *   guest calls `artifact.len()`
 *     → runtime-guest calls `router(0, argsFrame)`
 *     → argsFrame decodes to `[borrow<artifact-source>]`
 *       (u32 handle as arg[0])
 *     → dispatchArtifactSourceCall(registry, handle, 'len', [])
 *     → returns u64 length
 *     → router encodes `[val.u64(length)]` frame
 *
 * @param {object} opts
 * @param {ReturnType<typeof makeArtifactSourceRegistry>} opts.registry
 * @param {{ encodeFrame: Function, decodeFrame: Function, val: any, encodeFrameListU8?: Function }} opts.codec
 * @returns {(funcIdx: number, argsFrame: Uint8Array) => (Uint8Array | Promise<Uint8Array>)}
 */
export function makeArtifactSourceRouter({ registry, codec }) {
    if (!registry || typeof registry.get !== 'function') {
        throw new Error('makeArtifactSourceRouter: registry required (from makeArtifactSourceRegistry())');
    }
    if (!codec || typeof codec.encodeFrame !== 'function' || typeof codec.decodeFrame !== 'function' || !codec.val) {
        throw new Error(
            'makeArtifactSourceRouter: codec must expose { encodeFrame, decodeFrame, val } — ' +
                'pass `web/src/runtime/codec.js` (or the sibling module speaking the same shape)',
        );
    }
    const { encodeFrame, decodeFrame, val, encodeFrameListU8 } = codec;

    return (funcIdx, argsFrame) => {
        const method = ARTIFACT_SOURCE_METHOD_ORDER[funcIdx];
        if (!method) {
            throw new Error(
                `cognition:artifact-source: no function at slot ${funcIdx} ` +
                    `(known slots: ${ARTIFACT_SOURCE_METHOD_ORDER.join(', ')})`,
            );
        }
        // First arg is `self: borrow<artifact-source>` — its
        // decoded shape is `{ tag: 'borrow', val: <u32 handle> }`
        // OR (older codec revisions) a bare `{ tag: 'u32', val }`.
        // Fall through either.
        const args = decodeFrame(argsFrame);
        const selfArg = args[0]?.val;
        const handle = typeof selfArg === 'number' ? selfArg : Number(selfArg);
        const restArgs = args.slice(1).map((a) => a?.val);

        // Sync/async unified — the impl may be either.  Wrapping
        // the whole body in an async IIFE lets the router return
        // a Promise the runtime-guest awaits via its JSPI
        // host-call wrapper (see speech.js ORT session.run for
        // the same pattern).
        return (async () => {
            try {
                switch (method) {
                    case 'len': {
                        const len = await dispatchArtifactSourceCall(registry, handle, 'len', []);
                        return encodeFrame([val.u64(len)]);
                    }
                    case 'read-range': {
                        const bytes = await dispatchArtifactSourceCall(
                            registry, handle, 'read-range', restArgs,
                        );
                        // Fast path via TAG_LIST_U8_VIEW when the
                        // codec exposes it — matches how speech.js
                        // ships large `list<u8>` returns.
                        if (encodeFrameListU8 && bytes instanceof Uint8Array) {
                            // The frame we need to encode is
                            // `[result<list<u8>, err>::ok(bytes)]` — the
                            // fast-path helper covers only the bare
                            // `[list<u8>]` shape, so fall back to the
                            // generic encoder here.  Kept the branch to
                            // document the optimisation seam.
                        }
                        return encodeFrame([val.ok(val.listU8(bytes))]);
                    }
                    case 'read-all': {
                        const bytes = await dispatchArtifactSourceCall(registry, handle, 'read-all', []);
                        return encodeFrame([val.ok(val.listU8(bytes))]);
                    }
                    case 'identity': {
                        const id = await dispatchArtifactSourceCall(registry, handle, 'identity', []);
                        return encodeFrame([val.string(id)]);
                    }
                    default:
                        // Unreachable — the slot check above
                        // filters unknown funcIdx.
                        throw new Error(`impossible: method '${method}' unhandled`);
                }
            } catch (e) {
                // `len` + `identity` don't return `result` — a
                // thrown error is a host-level problem the
                // runtime-guest surfaces as a trap.  For
                // `read-range` + `read-all` (both return `result<T,
                // error>`), lower the throw into an err variant.
                if (method === 'read-range' || method === 'read-all') {
                    return encodeFrame([val.err(encodeErrorVariant(codec, e))]);
                }
                throw e;
            }
        })();
    };
}
