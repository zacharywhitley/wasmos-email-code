// Shared impls for wit-js-bindgen `--role runtime-guest` panels.
// See docs/wit-js-bindgen-migration-2026-10-02.md.
//
// Each `make<Interface>Impls(...)` returns a named-method object
// matching the shape generated bindings declare in their `RootImports`
// interface for the corresponding WIT namespace.  Panels drop these
// into their createImpls() factory as needed.

import { hostOnnxRuntimeImpls } from './onnx-runtime-impl.js';
import { loadLiteRt, loadAndCompile, Tensor as LiteRtTensor, getDefaultEnvironment } from '@litertjs/core';

// -- host:onnx-runtime/runtime@0.1.0 ---------------------------------
//
// Two surface variants:
//   * 3-slot (narrow): load / input-names / run — used by panels built
//     against the pre-schema inference-provider-ort (gliner, embed-minilm).
//   * 6-slot (extended): adds load-with-options, input-schemas,
//     output-schemas — used by panels built with --features
//     wasmos-artifact-service or the newer inference-provider-ort
//     (detect, segment, ocr, embed-e5, embed-nomic, speech).
//
// The generated bindings include only the slots the composed artifact
// actually imports, so we return the full 6 methods — unused ones get
// stripped by the generator's dispatch table.

const _sessionInstances = new Map();
let _sessionSeq = 1;
function _mintSession(instance) {
    const h = _sessionSeq++;
    _sessionInstances.set(h, instance);
    return h;
}
function _resolveSession(h) {
    const inst = _sessionInstances.get(h >>> 0);
    if (!inst) throw new Error(`host:onnx-runtime: unknown session handle ${h}`);
    return inst;
}

const _DTYPE_TO_ENUM_IDX = {
    float32: 'float32', float16: 'float16', int32: 'int32',
    int64: 'int64', uint8: 'uint8', int8: 'int8',
};
function _schemasToResult(result) {
    if (result.tag === 'err') {
        return {
            tag: 'err',
            val: { tag: result.val.tag, val: result.val.val ?? '' },
        };
    }
    const items = (result.val ?? []).map((s) => ({
        name: s.name,
        dtype: _DTYPE_TO_ENUM_IDX[s.dtype] ?? s.dtype,
        shape: s.shape.map((d) => {
            if (d.case === 'fixed') return { tag: 'fixed', val: d.payload >>> 0 };
            return { tag: 'symbolic' };
        }),
    }));
    return { tag: 'ok', val: items };
}

export function makeOnnxImpls({ debugLabel = null } = {}) {
    let _runLogged = false;
    return {
        '[static]session.load': (modelBytes) => {
            const bytes = modelBytes instanceof Uint8Array
                ? modelBytes
                : new Uint8Array(modelBytes);
            try {
                const res = hostOnnxRuntimeImpls.Session.load(bytes);
                if (res.tag === 'ok') {
                    return { tag: 'ok', val: _mintSession(res.val) };
                }
                return { tag: 'err', val: { tag: res.val.tag, val: res.val.val ?? '' } };
            } catch (e) {
                return {
                    tag: 'err',
                    val: { tag: 'invalid-model', val: e?.message ?? String(e) },
                };
            }
        },
        '[static]session.load-with-options': (modelBytes, _options) => {
            const bytes = modelBytes instanceof Uint8Array
                ? modelBytes
                : new Uint8Array(modelBytes);
            try {
                const res = hostOnnxRuntimeImpls.Session.loadWithOptions(bytes, null);
                if (res.tag === 'ok') {
                    return { tag: 'ok', val: _mintSession(res.val) };
                }
                return { tag: 'err', val: { tag: res.val.tag, val: res.val.val ?? '' } };
            } catch (e) {
                return {
                    tag: 'err',
                    val: { tag: 'invalid-model', val: e?.message ?? String(e) },
                };
            }
        },
        '[method]session.input-names': (self) => _resolveSession(self).inputNames(),
        '[method]session.input-schemas': (self) => _schemasToResult(_resolveSession(self).inputSchemas()),
        '[method]session.output-schemas': (self) => _schemasToResult(_resolveSession(self).outputSchemas()),
        '[method]session.run': async (self, inputs) => {
            // Optional one-shot diagnostic (debugLabel): dumps the
            // first batch of input tensors to console on the first
            // invocation.  Used while debugging gliner's tokenization
            // regression — the guest's own debug-dump path panics in
            // the current gliner-component build.
            if (debugLabel && !_runLogged) {
                _runLogged = true;
                try {
                    for (const nt of (inputs ?? [])) {
                        const data = nt?.value?.data;
                        const vals = data?.val;
                        let sample = '[?]';
                        if (Array.isArray(vals) || vals instanceof Int32Array || vals instanceof BigInt64Array) {
                            const n = Math.min(vals.length, 48);
                            const arr = Array.from(vals.slice ? vals.slice(0, n) : vals.subarray(0, n),
                                (x) => typeof x === 'bigint' ? Number(x) : x);
                            sample = JSON.stringify(arr);
                        } else if (vals instanceof Uint8Array || vals instanceof Float32Array) {
                            sample = JSON.stringify(Array.from(vals.subarray(0, 48)));
                        }
                        console.log(`[${debugLabel} onnx.run input] name=${nt?.name} shape=${JSON.stringify(nt?.value?.shape)} dtype=${data?.tag} first48=${sample}`);
                    }
                } catch { /* best-effort */ }
            }
            try {
                const out = await _resolveSession(self).run(inputs);
                if (out && out.tag === 'err') {
                    return { tag: 'err', val: { tag: out.val.tag, val: out.val.val ?? '' } };
                }
                const arr = Array.isArray(out) ? out : (out?.val ?? []);
                return { tag: 'ok', val: arr };
            } catch (e) {
                return {
                    tag: 'err',
                    val: { tag: 'execution-failed', val: e?.message ?? String(e) },
                };
            }
        },
    };
}

// -- host:litert-runtime/runtime@0.1.0 -------------------------------
//
// Browser-side LiteRT runtime backed by @litertjs/core.  session.load
// takes raw .tflite bytes + an optional delegate hint; session.run
// takes named input tensors + returns named output tensors.
//
// Resource lifecycle: session is minted on load() + resolved from a
// u32 handle on method invocations (mirrors makeOnnxImpls).  The
// underlying CompiledModel is kept alive for the handle's lifetime;
// drop isn't currently wired because the composed guests don't call
// drop in their session lifecycle today — the Model lives as long as
// the Classifier.

const _liteRtSessions = new Map();
let _liteRtSessionSeq = 1;
let _liteRtInitPromise = null;
function _liteRtInit() {
    if (!_liteRtInitPromise) {
        _liteRtInitPromise = (async () => {
            // loadLiteRt pulls the WASM blob + initializes the global
            // environment.  Idempotent — subsequent sessions share it.
            await loadLiteRt();
            return getDefaultEnvironment();
        })();
    }
    return _liteRtInitPromise;
}
function _mintLiteRtSession(instance) {
    const h = _liteRtSessionSeq++;
    _liteRtSessions.set(h, instance);
    return h;
}
function _resolveLiteRtSession(h) {
    const inst = _liteRtSessions.get(h >>> 0);
    if (!inst) throw new Error(`host:litert-runtime: unknown session handle ${h}`);
    return inst;
}

// WIT tensor-data variant → TypedArray.  Mirrors makeOnnxImpls'
// expectations — the composed guest sends `{tag, val}` where val is a
// list<T>, which wit-js-bindgen decodes to a TypedArray or Array.
function _witTensorToTyped(nt) {
    const data = nt?.value?.data;
    const vals = data?.val;
    if (!vals) throw new Error(`litert: input tensor '${nt?.name}' has no data`);
    const shape = (nt.value?.shape ?? []).map((d) => Number(d));
    switch (data.tag) {
        case 'float32':
            return { typed: vals instanceof Float32Array ? vals : Float32Array.from(vals), shape, dtype: 'float32' };
        case 'int32':
            return { typed: vals instanceof Int32Array ? vals : Int32Array.from(vals), shape, dtype: 'int32' };
        case 'int64':
            return { typed: vals instanceof BigInt64Array ? vals : BigInt64Array.from(vals), shape, dtype: 'int64' };
        case 'uint8':
            return { typed: vals instanceof Uint8Array ? vals : Uint8Array.from(vals), shape, dtype: 'uint8' };
        case 'int8':
            return { typed: vals instanceof Int8Array ? vals : Int8Array.from(vals), shape, dtype: 'int8' };
        case 'float16':
            // LiteRT handles fp16 as Uint16Array; the WIT variant also
            // stores it as list<u16>.  Pass through unchanged.
            return { typed: vals instanceof Uint16Array ? vals : Uint16Array.from(vals), shape, dtype: 'float16' };
        default:
            throw new Error(`litert: unsupported input dtype '${data.tag}'`);
    }
}

function _typedToWitTensor(name, tensor) {
    const typed = tensor.toTypedArray();
    const shape = Array.from(tensor.type?.layout?.dimensions ?? []);
    let tag;
    if (typed instanceof Float32Array) tag = 'float32';
    else if (typed instanceof Int32Array) tag = 'int32';
    else if (typed instanceof BigInt64Array) tag = 'int64';
    else if (typed instanceof Uint8Array) tag = 'uint8';
    else if (typed instanceof Int8Array) tag = 'int8';
    else if (typed instanceof Uint16Array) tag = 'float16';
    else throw new Error(`litert: unsupported output dtype on tensor '${name}'`);
    return {
        name,
        value: {
            shape: shape.map((d) => d >>> 0),
            data: { tag, val: typed },
        },
    };
}

export function makeLiteRtImpls() {
    return {
        '[static]session.load': async (modelBytes, _delegate) => {
            try {
                await _liteRtInit();
                const bytes = modelBytes instanceof Uint8Array
                    ? modelBytes
                    : new Uint8Array(modelBytes);
                const compiled = await loadAndCompile(bytes);
                return { tag: 'ok', val: _mintLiteRtSession(compiled) };
            } catch (e) {
                return {
                    tag: 'err',
                    val: { tag: 'invalid-model', val: e?.message ?? String(e) },
                };
            }
        },
        '[method]session.signature-names': (self) => {
            const compiled = _resolveLiteRtSession(self);
            return Object.keys(compiled.signatures ?? { '': null });
        },
        '[method]session.input-names': (self, signature) => {
            try {
                const compiled = _resolveLiteRtSession(self);
                const runner = signature ? compiled.signatures?.[signature] : compiled;
                if (!runner) {
                    return { tag: 'err', val: { tag: 'invalid-input', val: `unknown signature '${signature}'` } };
                }
                const details = runner.getInputDetails?.() ?? compiled.getInputDetails();
                return { tag: 'ok', val: details.map((d) => d.name) };
            } catch (e) {
                return { tag: 'err', val: { tag: 'internal-error', val: e?.message ?? String(e) } };
            }
        },
        '[method]session.output-names': (self, signature) => {
            try {
                const compiled = _resolveLiteRtSession(self);
                const runner = signature ? compiled.signatures?.[signature] : compiled;
                if (!runner) {
                    return { tag: 'err', val: { tag: 'invalid-input', val: `unknown signature '${signature}'` } };
                }
                const details = runner.getOutputDetails?.() ?? compiled.getOutputDetails();
                return { tag: 'ok', val: details.map((d) => d.name) };
            } catch (e) {
                return { tag: 'err', val: { tag: 'internal-error', val: e?.message ?? String(e) } };
            }
        },
        '[method]session.run': async (self, signature, inputs) => {
            try {
                const compiled = _resolveLiteRtSession(self);
                // Convert WIT named-tensors → LiteRt Tensor map.
                const inputMap = {};
                for (const nt of (inputs ?? [])) {
                    const { typed, shape } = _witTensorToTyped(nt);
                    inputMap[nt.name] = new LiteRtTensor(typed, shape);
                }
                const outs = signature
                    ? await compiled.run(signature, inputMap)
                    : await compiled.run(inputMap);
                const result = [];
                for (const [name, tensor] of Object.entries(outs)) {
                    result.push(_typedToWitTensor(name, tensor));
                    tensor.delete?.();
                }
                for (const inp of Object.values(inputMap)) inp.delete?.();
                return { tag: 'ok', val: result };
            } catch (e) {
                return {
                    tag: 'err',
                    val: { tag: 'execution-failed', val: e?.message ?? String(e) },
                };
            }
        },
    };
}

// -- wasmos:browser/* defaults ---------------------------------------
//
// Shared no-op backends.  Panels that pre-warm sessions via
// `warmupSession(bytes)` don't exercise fs; the composed guest's
// preview1 adapter walks preopens and skips the file lookup when the
// list is empty.

export function makeBrowserPrimitivesImpls({ args = [], env = {} } = {}) {
    return {
        'wasmos:browser/env@0.1.0': {
            getEnv: () => Object.entries(env),
            getArgs: () => args.slice(),
        },
        'wasmos:browser/console@0.1.0': {
            writeStdout: (bytes) => {
                const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
                // eslint-disable-next-line no-console
                if (u8.length > 0) console.log(`[${args[0] ?? 'guest'} stdout]`, new TextDecoder().decode(u8));
            },
            writeStderr: (bytes) => {
                const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
                // eslint-disable-next-line no-console
                if (u8.length > 0) console.warn(`[${args[0] ?? 'guest'} stderr]`, new TextDecoder().decode(u8));
            },
            readStdin: () => [],
        },
        'wasmos:browser/clock@0.1.0': {
            wallNowNs: () => BigInt(Date.now()) * 1_000_000n,
            monotonicNowNs: () => BigInt(Math.round(performance.now() * 1_000_000)),
            monotonicResolutionNs: () => 1_000n,
        },
        'wasmos:browser/crypto@0.1.0': {
            randomBytes: (len) => {
                const n = Number(len);
                const out = new Uint8Array(n);
                for (let i = 0; i < n; i += 65536) {
                    crypto.getRandomValues(out.subarray(i, Math.min(i + 65536, n)));
                }
                return Array.from(out);
            },
        },
        'wasmos:browser/fetch@0.1.0': {
            readResponseChunk: () => ({
                tag: 'err',
                val: { tag: 'bad-handle', val: undefined },
            }),
        },
        'wasmos:browser/opfs@0.1.0': {
            listPreopens: () => [],
            open: () => ({ tag: 'err', val: { tag: 'not-found', val: undefined } }),
            read: () => ({ tag: 'err', val: { tag: 'bad-handle', val: undefined } }),
            write: () => ({ tag: 'err', val: { tag: 'bad-handle', val: undefined } }),
            stat: () => ({ tag: 'err', val: { tag: 'bad-handle', val: undefined } }),
        },
    };
}

// -- wasmos:browser/opfs — real OPFS backend ------------------------
//
// Backs the `wasmos:browser/opfs@0.1.0` interface against the real
// browser OPFS (`navigator.storage.getDirectory`).  Panels pass a
// list of {label, dirHandle} entries whose `label` becomes a preopen
// root (e.g. '/espeak-ng-data', '/models/inflect-nano') and
// `dirHandle` is an OPFS directory the guest reads/writes relative
// to.  Pass `writable: true` on an entry to allow createFile +
// createWritable (phonemizer-provider-piper extracts espeak data).
//
// Spread the result INSTEAD of the default opfs stub when a
// capability needs OPFS:
//
//     const impls = {
//         ...makeBrowserPrimitivesImpls({ args: ['speech'] }),
//         'wasmos:browser/opfs@0.1.0': makeOpfsImpls({
//             preopens: [
//                 { label: '/espeak-ng-data', dirHandle: espeakDir, writable: true },
//                 { label: '/models/inflect-nano', dirHandle: modelDir },
//             ],
//         }),
//     };

async function _opfsResolveFile(dirHandle, relPath, { create = false } = {}) {
    const parts = relPath.split('/').filter(Boolean);
    if (parts.length === 0) throw new Error('opfs: empty path');
    const fileName = parts.pop();
    let dir = dirHandle;
    for (const part of parts) {
        dir = await dir.getDirectoryHandle(part, { create });
    }
    const file = await dir.getFileHandle(fileName, { create });
    return file;
}

export function makeOpfsImpls({ preopens = [] } = {}) {
    const openHandles = new Map();
    let nextHandle = 1;

    const mapError = (e) => {
        const name = e?.name ?? '';
        if (name === 'NotFoundError') return { tag: 'not-found', val: undefined };
        if (name === 'NotAllowedError' || name === 'SecurityError') {
            return { tag: 'permission-denied', val: undefined };
        }
        if (name === 'TypeError' || name === 'TypeMismatchError') {
            return { tag: 'invalid-arg', val: undefined };
        }
        return { tag: 'io-error', val: e?.message ?? String(e) };
    };

    return {
        listPreopens: () => preopens.map((p) => p.label),
        open: async (preopenIndex, path, write) => {
            const idx = preopenIndex >>> 0;
            const entry = preopens[idx];
            if (!entry) return { tag: 'err', val: { tag: 'invalid-arg', val: undefined } };
            if (write && !entry.writable) {
                return { tag: 'err', val: { tag: 'permission-denied', val: undefined } };
            }
            try {
                const fileHandle = await _opfsResolveFile(entry.dirHandle, path, { create: write });
                const h = nextHandle++;
                openHandles.set(h, { fileHandle, write });
                return { tag: 'ok', val: h };
            } catch (e) {
                return { tag: 'err', val: mapError(e) };
            }
        },
        read: async (handle, offset, max) => {
            const entry = openHandles.get(handle >>> 0);
            if (!entry) return { tag: 'err', val: { tag: 'bad-handle', val: undefined } };
            try {
                const file = await entry.fileHandle.getFile();
                const off = Number(offset);
                const n = Math.min(Number(max), MAX_CHUNK_BYTES, Math.max(0, file.size - off));
                if (n <= 0) return { tag: 'ok', val: new Uint8Array(0) };
                const slice = file.slice(off, off + n);
                const buf = new Uint8Array(await slice.arrayBuffer());
                return { tag: 'ok', val: buf };
            } catch (e) {
                return { tag: 'err', val: mapError(e) };
            }
        },
        write: async (handle, offset, bytes) => {
            const entry = openHandles.get(handle >>> 0);
            if (!entry) return { tag: 'err', val: { tag: 'bad-handle', val: undefined } };
            if (!entry.write) return { tag: 'err', val: { tag: 'permission-denied', val: undefined } };
            try {
                const writable = await entry.fileHandle.createWritable({ keepExistingData: true });
                await writable.seek(Number(offset));
                const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
                await writable.write(u8);
                await writable.close();
                return { tag: 'ok', val: BigInt(u8.length) };
            } catch (e) {
                return { tag: 'err', val: mapError(e) };
            }
        },
        stat: async (handle) => {
            const entry = openHandles.get(handle >>> 0);
            if (!entry) return { tag: 'err', val: { tag: 'bad-handle', val: undefined } };
            try {
                const file = await entry.fileHandle.getFile();
                return {
                    tag: 'ok',
                    val: {
                        kind: 'regular-file',
                        size: BigInt(file.size),
                        mtimeNs: BigInt(file.lastModified) * 1_000_000n,
                    },
                };
            } catch (e) {
                return { tag: 'err', val: mapError(e) };
            }
        },
    };
}

// -- wasmos:browser/opfs — in-memory backend ------------------------
//
// Same WIT interface as makeOpfsImpls, backed by a Map of
// relative-path → Uint8Array per preopen.  Used by capabilities whose
// guests want wasi:filesystem semantics (walking preopens, matching
// bundle shapes) but whose model bytes already live in RAM
// (xet-fetched / file-upload).  No navigator.storage persistence.
//
//     makeMemoryOpfsImpls({
//         preopens: [
//             { label: '/models/nomic-embed-text-v1.5',
//               files: new Map([
//                   ['model.onnx',    onnxBytes],
//                   ['tokenizer.json', tokenizerBytes],
//               ]) },
//         ],
//     });

// Cap per-read chunk size so wasi:io/streams#input-stream.blocking-read
// can never return more than this in one hop.  The canon-lower
// trampoline materialises the result list<u8> in guest linear memory
// as a single buffer; a 547 MB nomic model.onnx one-shot overflows
// the guest's memory.  Rust's std::io::default_read_to_end loops on
// short reads, so we honour that contract and return at most
// MAX_CHUNK_BYTES per call.
//
// 64 KiB matches typical preview1-adapter staging-buffer sizes and
// stays comfortably below any wasm32 linear-memory grow boundary.
const MAX_CHUNK_BYTES = 64 * 1024;

export function makeMemoryOpfsImpls({ preopens = [], debug = false } = {}) {
    const openHandles = new Map();
    let nextHandle = 1;
    const log = debug ? (...a) => console.log('[opfs]', ...a) : () => {};
    const notFound = () => ({ tag: 'err', val: { tag: 'not-found', val: undefined } });
    const badHandle = () => ({ tag: 'err', val: { tag: 'bad-handle', val: undefined } });
    const permDenied = () => ({ tag: 'err', val: { tag: 'permission-denied', val: undefined } });
    const invalidArg = () => ({ tag: 'err', val: { tag: 'invalid-arg', val: undefined } });

    function resolve(preopenIndex, path) {
        const entry = preopens[preopenIndex >>> 0];
        if (!entry) return null;
        const rel = path.replace(/^\/+/, '');
        return entry.files.get(rel) ?? null;
    }

    if (debug) {
        log('registered preopens:');
        for (let i = 0; i < preopens.length; i++) {
            const p = preopens[i];
            const files = [...p.files.entries()].map(([k, v]) => `${k} (${v?.length ?? 0}B)`).join(', ');
            log(`  [${i}] ${p.label} → ${files}`);
        }
    }

    return {
        listPreopens: () => {
            const labels = preopens.map((p) => p.label);
            log('listPreopens() →', labels);
            return labels;
        },
        open: (preopenIndex, path, write) => {
            log(`open(preopen=${preopenIndex}, path=${JSON.stringify(path)}, write=${write})`);
            if (write) return permDenied();
            if (!preopens[preopenIndex >>> 0]) { log('  → invalid-arg (no preopen)'); return invalidArg(); }
            const bytes = resolve(preopenIndex, path);
            if (bytes === null) { log('  → not-found'); return notFound(); }
            const h = nextHandle++;
            openHandles.set(h, bytes);
            log(`  → handle=${h}, bytes=${bytes.length}`);
            return { tag: 'ok', val: h };
        },
        read: (handle, offset, max) => {
            const bytes = openHandles.get(handle >>> 0);
            if (!bytes) { log(`read(h=${handle}, off=${offset}, max=${max}) → bad-handle`); return badHandle(); }
            const off = Number(offset);
            const n = Math.min(Number(max), MAX_CHUNK_BYTES, Math.max(0, bytes.length - off));
            log(`read(h=${handle}, off=${off}, max=${max}) → n=${n} (of ${bytes.length})`);
            if (n <= 0) return { tag: 'ok', val: new Uint8Array(0) };
            return { tag: 'ok', val: bytes.subarray(off, off + n) };
        },
        write: () => permDenied(),
        stat: (handle) => {
            const bytes = openHandles.get(handle >>> 0);
            if (!bytes) { log(`stat(h=${handle}) → bad-handle`); return badHandle(); }
            log(`stat(h=${handle}) → size=${bytes.length}`);
            return {
                tag: 'ok',
                val: { kind: 'regular-file', size: BigInt(bytes.length), mtimeNs: 0n },
            };
        },
    };
}

// -- host:artifact-service/service@0.2.1 -----------------------------
//
// In-memory lookup backed by a Map of `name -> Uint8Array`.  Used by
// panels built with `--features wasmos-artifact-service` (detect for
// now; segment / ocr / embed-* once rebuilt the same way).

export function makeArtifactServiceImpls(prefetched) {
    const artifacts = new Map();
    let nextHandle = 1;
    return {
        lookup: (name, _hint) => {
            const bytes = prefetched.get(name);
            if (bytes === undefined) {
                return { tag: 'err', val: { tag: 'not-found', val: undefined } };
            }
            const h = nextHandle++;
            artifacts.set(h, bytes);
            return { tag: 'ok', val: h };
        },
        '[method]artifact.read': (self) => {
            const bytes = artifacts.get(self >>> 0);
            if (bytes === undefined) {
                return { tag: 'err', val: { tag: 'not-found', val: undefined } };
            }
            return { tag: 'ok', val: Array.from(bytes) };
        },
    };
}
