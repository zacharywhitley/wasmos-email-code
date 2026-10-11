// Option E Phase 2ℓ.3 — cognition-side JS host binding for
// `host:onnx-runtime/runtime@0.1.0` (Node lane).
//
// Adapts the wit-js-bindgen Phase 2j.2 reference implementation at
// `~/git/wit-js-bindgen/runtime/wasi-node-onnx.mjs` to cognition's
// adopt-mode wiring convention. Consumed by
// `web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs`, which
// wac-composes `wasi-nn-ort-mobilenet-smoke` onto the wasi-nn-ort
// satisfier WITHOUT the upstream ORT-wasm producer, so `host:onnx-runtime`
// stays open at the outer boundary and this module supplies the JS impl.
//
// # Distinguishing this module from `onnx-runtime-impl.js`
//
// `onnx-runtime-impl.js` is the BROWSER-lane host binding backed by
// `onnxruntime-web` (peer WIP is active there — do NOT co-edit). This
// module is the NODE-lane host binding backed by `onnxruntime-node`,
// only ever loaded from the Node bench driver. Sharing shape but not
// implementation keeps the two lanes independently swappable and
// leaves the peer's browser work uncontested.
//
// # Shape (flat wire the wit-js-bindgen transpile emitter installs)
//
//   `host:onnx-runtime/runtime@0.1.0`:
//     - `[static]session.load(bytes) -> result<handle, runtime-error>`      (sync via pre-warm cache)
//     - `[method]session.input-names(handle) -> list<string>`               (sync passthrough)
//     - `[method]session.output-names(handle) -> list<string>`              (sync passthrough)
//     - `[method]session.run(handle, inputs) -> result<..., runtime-error>` (Promise; wasm suspends under JSPI)
//     - `[resource-drop]session(handle) -> void`                            (sync)
//
// # Async gap discipline (unchanged from Phase 2j.2 pattern)
//
// `session::load` is declared synchronous in the WIT surface;
// `ort.InferenceSession.create()` is async. Callers must pre-warm every
// model the guest may load BEFORE entering the wasm call chain via
// `warmupSession(bytes)` — the JSPI wrap on `[static]session.load`
// (which Phase 2k.1's --async-imports installs) would technically
// support an async load too, but the pre-warm keeps the semantics
// identical to the wit-js-bindgen reference for A/B parity.

/// FNV-1a 32-bit + length — synchronous fingerprint suitable for the
/// pre-warm cache. Bytes-exact match with cognition's browser
/// `onnx-runtime-impl.js::contentFingerprint` and wit-js-bindgen's
/// `wasi-node-onnx.mjs::contentFingerprint` — keep in sync.
export function contentFingerprint(bytes) {
    let h = 0x811c9dc5;
    for (let i = 0; i < bytes.length; i++) {
        h ^= bytes[i];
        h = Math.imul(h, 0x01000193) >>> 0;
    }
    return `${bytes.length}:${h.toString(16)}`;
}

/// Import `onnxruntime-node` lazily. Cognition does not ship
/// `onnxruntime-node` as a `web/` dependency (avoids the ~100 MB
/// native-binary footprint on every `npm install`). The bench driver
/// resolves the module from a set of candidate sibling roots (see
/// `candidateOnnxRuntimeNodePaths` below) so a peer working on a
/// non-Inflect lane doesn't need to install it.
async function importOrt(moduleId) {
    const id = moduleId || "onnxruntime-node";
    try {
        const m = await import(id);
        return m.default || m;
    } catch (e) {
        throw new Error(
            `onnx-runtime-host: failed to import '${id}': ${e?.message ?? e}. ` +
            `Pass an absolute path via opts.moduleId, or install with: npm install onnxruntime-node`,
        );
    }
}

/// Candidate absolute paths where `onnxruntime-node` may be installed
/// on this host. The bench driver walks this list and passes the first
/// hit as `opts.moduleId`. Matches the wit-js-bindgen test harness's
/// `onnxruntime_node_module` discovery.
export const CANDIDATE_ONNX_RUNTIME_NODE_PATHS = [
    "/Users/zacharywhitley/git/inflect-tts/inference-nodejs/node_modules/onnxruntime-node/dist/index.js",
    "/Users/zacharywhitley/git/cognition/web/node_modules/onnxruntime-node/dist/index.js",
    "/Users/zacharywhitley/git/wit-js-bindgen/node_modules/onnxruntime-node/dist/index.js",
];

/// Convert an `onnxruntime-node` Tensor into the WIT `tensor` record
/// shape the generated bindings deliver to the guest. Byte-identical
/// to wit-js-bindgen's `wasi-node-onnx.mjs::ortTensorToWit`.
function ortTensorToWit(name, tensor) {
    const shape = Array.from(tensor.dims).map((n) => n >>> 0);
    let data;
    switch (tensor.type) {
        case "float32":
            data = { tag: "float32", val: Array.from(tensor.data) };
            break;
        case "float16":
            data = { tag: "float16", val: Array.from(tensor.data) };
            break;
        case "int32":
            data = { tag: "int32", val: Array.from(tensor.data) };
            break;
        case "int64":
            data = { tag: "int64", val: Array.from(tensor.data, (v) => BigInt(v)) };
            break;
        case "uint8":
            data = { tag: "uint8", val: Array.from(tensor.data) };
            break;
        case "int8":
            data = { tag: "int8", val: Array.from(tensor.data) };
            break;
        case "bool":
            data = { tag: "uint8", val: Array.from(tensor.data) };
            break;
        default:
            throw runtimeError("unsupported", `ORT output dtype ${tensor.type} not wired`);
    }
    return { name, value: { shape, data } };
}

/// Convert a WIT `named-tensor` into an `onnxruntime-node` Tensor.
function witTensorToOrt(ortModule, name, tensor) {
    const shape = Array.from(tensor.shape).map((n) => n >>> 0);
    const data = tensor.data;
    switch (data.tag) {
        case "float32":
            return new ortModule.Tensor(
                "float32",
                data.val instanceof Float32Array ? data.val : Float32Array.from(data.val),
                shape,
            );
        case "int32":
            return new ortModule.Tensor(
                "int32",
                data.val instanceof Int32Array ? data.val : Int32Array.from(data.val),
                shape,
            );
        case "int64": {
            const arr = data.val instanceof BigInt64Array
                ? data.val
                : BigInt64Array.from(data.val, (v) => (typeof v === "bigint" ? v : BigInt(v)));
            return new ortModule.Tensor("int64", arr, shape);
        }
        case "uint8":
            return new ortModule.Tensor(
                "uint8",
                data.val instanceof Uint8Array ? data.val : Uint8Array.from(data.val),
                shape,
            );
        case "int8":
            return new ortModule.Tensor(
                "int8",
                data.val instanceof Int8Array ? data.val : Int8Array.from(data.val),
                shape,
            );
        case "float16":
            throw runtimeError("unsupported", `input '${name}': float16 not wired`);
        default:
            throw runtimeError("invalid-input", `input '${name}': unknown data tag '${data.tag}'`);
    }
}

function runtimeError(tag, message) {
    return { tag, val: String(message) };
}

/// Build the ORT host provider. Returns:
///   - `impl`      — the flat binding shape the wit-js-bindgen
///                   transpile emitter installs into the composed
///                   component's imports table.
///   - `warmupSession(bytes)` — async; MUST be called for every model
///                   the guest may load before instantiate.
///   - `sessionCache` — Map<fingerprint, ort.InferenceSession>.
///   - `runDirect`  — async; bypasses the wasm boundary for
///                   asymptotic ORT ceiling measurements.
///   - `handleCount` — live-handle inspector for leak checks.
///
/// Options (all optional):
///   moduleId    — absolute path to `onnxruntime-node/dist/index.js`
///                 (or the string `"onnxruntime-node"` for a
///                 conventional install). Overrides the default
///                 `import("onnxruntime-node")`.
///   preWarmed   — [{ bytes }, ...]. Each is loaded synchronously by
///                 this factory before returning.
///   sessionOpts — passed to `ort.InferenceSession.create()`.
///                 Default: `{}` (auto-selects the CPU EP under Node).
export async function createOnnxRuntimeHost(opts = {}) {
    const ortModule = await importOrt(opts.moduleId);
    const sessionCache = new Map(); // fingerprint → ort.InferenceSession
    const sessionKey = new Map();   // handle → fingerprint (for lookup)
    let nextHandle = 1;             // handle 0 reserved

    const sessionOpts = opts.sessionOpts ?? {};

    async function warmupSession(bytes) {
        const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
        const key = contentFingerprint(src);
        if (sessionCache.has(key)) return key;
        const session = await ortModule.InferenceSession.create(src, sessionOpts);
        sessionCache.set(key, session);
        return key;
    }

    for (const entry of opts.preWarmed ?? []) {
        await warmupSession(entry.bytes);
    }

    function sessionForHandle(handle) {
        const key = sessionKey.get(handle);
        if (!key) return undefined;
        return sessionCache.get(key);
    }

    const impl = {
        "[static]session.load": (modelBytes) => {
            try {
                const bytes = modelBytes instanceof Uint8Array
                    ? modelBytes
                    : new Uint8Array(modelBytes);
                const key = contentFingerprint(bytes);
                const session = sessionCache.get(key);
                if (!session) {
                    return {
                        tag: "err",
                        val: runtimeError(
                            "invalid-model",
                            `session.load: no pre-warmed session for fingerprint=${key} ` +
                            `(bytes=${bytes.length}); caller must invoke warmupSession(bytes) ` +
                            `before entering the wasm call chain (session::load is sync in WIT; ` +
                            `ort.InferenceSession.create is async).`,
                        ),
                    };
                }
                const handle = nextHandle++;
                sessionKey.set(handle, key);
                return { tag: "ok", val: handle };
            } catch (e) {
                return { tag: "err", val: runtimeError("invalid-model", e?.message ?? String(e)) };
            }
        },
        "[method]session.input-names": (handle) => {
            const session = sessionForHandle(handle);
            if (!session) throw new Error(`session.input-names: unknown handle ${handle}`);
            return Array.from(session.inputNames);
        },
        "[method]session.output-names": (handle) => {
            const session = sessionForHandle(handle);
            if (!session) throw new Error(`session.output-names: unknown handle ${handle}`);
            return Array.from(session.outputNames);
        },
        "[method]session.run": async (handle, inputs) => {
            const session = sessionForHandle(handle);
            if (!session) throw new Error(`session.run: unknown handle ${handle}`);
            const feeds = {};
            try {
                for (const named of inputs) {
                    feeds[named.name] = witTensorToOrt(ortModule, named.name, named.value);
                }
            } catch (e) {
                if (e && e.tag) return { tag: "err", val: e };
                return { tag: "err", val: runtimeError("invalid-input", e?.message ?? String(e)) };
            }
            try {
                const outputs = await session.run(feeds);
                const out = [];
                for (const [name, value] of Object.entries(outputs)) {
                    out.push(ortTensorToWit(name, value));
                }
                return { tag: "ok", val: out };
            } catch (e) {
                if (e && e.tag) return { tag: "err", val: e };
                return { tag: "err", val: runtimeError("execution-failed", e?.message ?? String(e)) };
            }
        },
        "[resource-drop]session": (handle) => {
            sessionKey.delete(handle);
            // Session stays in the fingerprint-keyed cache so a subsequent
            // load with the same bytes returns fast.
        },
    };

    return {
        impl,
        warmupSession,
        sessionCache,
        get handleCount() {
            return sessionKey.size;
        },
        runDirect: async (handle, inputs) => {
            const session = sessionForHandle(handle);
            if (!session) throw new Error(`runDirect: unknown handle ${handle}`);
            const feeds = {};
            for (const named of inputs) {
                feeds[named.name] = witTensorToOrt(ortModule, named.name, named.value);
            }
            const outputs = await session.run(feeds);
            const out = [];
            for (const [name, value] of Object.entries(outputs)) {
                out.push(ortTensorToWit(name, value));
            }
            return out;
        },
    };
}

/// Convenience wrapper: given a pre-warmed `provider`, return the
/// `imports['host:onnx-runtime/runtime@0.1.0']` bag ready to hand
/// into the transpile output's `instantiate({...})` call.
export function hostOnnxRuntimeImports(provider) {
    return provider.impl;
}
