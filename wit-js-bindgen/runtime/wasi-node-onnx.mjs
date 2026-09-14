// wit-js-bindgen — real ONNX Runtime provider for the Node WASI driver.
//
// Wires the `onnxruntime-node` npm package into the flattened
// `host:onnx-runtime/runtime@0.1.0` interface shape the transpile
// emitter's import bindings expect. Complements the fail-loud stub in
// `runtime/wasi-node.mjs`; callers opt in by:
//
//   import { hostImports } from "wit-js-bindgen/runtime/wasi-node.mjs";
//   import { createOnnxRuntimeProvider } from "wit-js-bindgen/runtime/wasi-node-onnx.mjs";
//
//   const ort = await createOnnxRuntimeProvider({
//       // Pre-warm cache: fingerprint → session. session.load() is
//       // SYNCHRONOUS per WIT; ort.InferenceSession.create() is async.
//       // The caller must invoke `warmupSession(bytes)` for every model
//       // the guest might load BEFORE entering the wasm call chain.
//       preWarmed: [{ bytes: modelBytes }, ...],
//   });
//   const exp = await instantiate(hostImports({ onnxRuntime: ort.impl }));
//
// # Async gap
//
// `session::run` is declared synchronous in the WIT surface
// (`result<list<named-tensor>, runtime-error>` returned directly).
// `onnxruntime-node`'s `session.run(feeds)` is inherently async
// (Promise<...>). The wit-js-bindgen transpile emitter DOES NOT
// yet support --async-imports (JSPI wrapping) — that gate is closed
// by `reject_unsupported_for_transpile` in `src/emit/transpile.rs`.
//
// Consequences:
//   - session.load, input-names, output-names, drop: fully wired.
//     load returns synchronously via the pre-warm cache.
//   - session.run: the binding returns a Promise, but the wasm caller
//     cannot suspend for it. Callers driving the guest through the
//     transpiled pipeline must either:
//       (a) run the guest under JSPI-wrapped imports (Phase 2k scope),
//       (b) invoke the guest's non-run entrypoints only (session.load
//           + name introspection), or
//       (c) mock session.run's return via `mockRun` in the options —
//           the mock is invoked synchronously and its return value
//           passes back to the guest as if it were the ORT output.
//
// # WIT ↔ onnxruntime-node type translation
//
// tensor-data (WIT variant) ⇄ ort.Tensor:
//   float32(list<f32>) ⇄ Tensor("float32", Float32Array, shape)
//   float16(list<u16>) ⇄ Tensor("float16", Uint16Array, shape)   [passthrough]
//   int32(list<s32>)   ⇄ Tensor("int32",   Int32Array,   shape)
//   int64(list<s64>)   ⇄ Tensor("int64",   BigInt64Array, shape)
//   uint8(list<u8>)    ⇄ Tensor("uint8",   Uint8Array,    shape)
//   int8(list<s8>)     ⇄ Tensor("int8",    Int8Array,     shape)
//
// Element-type mismatches (e.g. bool outputs from a debug graph) get
// mapped to `{ tag: "unsupported", val: "..." }` runtime-error.

/// FNV-1a 32-bit + length — synchronous fingerprint suitable for the
/// pre-warm cache. Sync in both Node and browser; identical to
/// cognition's onnx-runtime-impl.js `contentFingerprint`.
export function contentFingerprint(bytes) {
    let h = 0x811c9dc5;
    for (let i = 0; i < bytes.length; i++) {
        h ^= bytes[i];
        h = Math.imul(h, 0x01000193) >>> 0;
    }
    return `${bytes.length}:${h.toString(16)}`;
}

/// Import `onnxruntime-node` lazily so callers can `import` this module
/// without paying the ORT startup cost or crashing when ORT isn't
/// installed. Returns the default-export `ort` module. Throws with a
/// clear install command on failure.
async function importOrt(moduleId) {
    const id = moduleId || "onnxruntime-node";
    try {
        const m = await import(id);
        return m.default || m;
    } catch (e) {
        throw new Error(
            `wasi-node-onnx: failed to import '${id}': ${e?.message ?? e}. ` +
            `Install with: npm install onnxruntime-node`
        );
    }
}

/// Convert an `onnxruntime-node` Tensor into the WIT `tensor` record
/// shape the generated bindings deliver to the guest.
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
            // MobileNetV2 doesn't output bool but some debug models do.
            // Surface as uint8 so downstream still sees the payload.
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
                shape
            );
        case "int32":
            return new ortModule.Tensor(
                "int32",
                data.val instanceof Int32Array ? data.val : Int32Array.from(data.val),
                shape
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
                shape
            );
        case "int8":
            return new ortModule.Tensor(
                "int8",
                data.val instanceof Int8Array ? data.val : Int8Array.from(data.val),
                shape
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

/// Build an ONNX Runtime provider that exports:
///   - `impl`     — the flat `[static]session.load` / `[method]session.*`
///                  binding shape the transpile emitter installs into
///                  the composed component's imports table.
///   - `warmupSession(bytes)` — async pre-warm; MUST be called for every
///                  model the guest may load before entering the wasm
///                  call chain (session.load is synchronous per WIT and
///                  ort.InferenceSession.create is async — pre-warm
///                  bridges the two).
///   - `sessionCache` — the underlying Map, exposed for advanced
///                  callers that want to seed it directly.
///
/// Options:
///   moduleId      — override the ORT npm module id (default:
///                   "onnxruntime-node"). Useful for tests that pin an
///                   absolute path.
///   preWarmed     — array of `{ bytes }` entries; each is warmed
///                   synchronously with this factory before returning.
///                   Equivalent to calling warmupSession N times.
///   mockRun       — optional function `(sessionKey, inputs) -> result`.
///                   When set, session.run bypasses ORT and returns the
///                   mock's value synchronously (useful for testing the
///                   CM boundary without a JSPI wrap).
///   sessionOpts   — options passed to `ort.InferenceSession.create()`.
///                   Defaults to `{ executionProviders: ["cpu"] }` for
///                   deterministic Node timing.
export async function createOnnxRuntimeProvider(opts = {}) {
    const ortModule = await importOrt(opts.moduleId);
    const sessionCache = new Map(); // fingerprint → session
    const sessionKey = new Map();   // handle → fingerprint (for lookup)
    let nextHandle = 1;             // handle 0 reserved as sentinel

    // Default execution provider selection. onnxruntime-node auto-
    // detects; passing an empty options object matches what most
    // callers want. Overridable via `sessionOpts`.
    const sessionOpts = opts.sessionOpts ?? {};

    async function warmupSession(bytes) {
        const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
        const key = contentFingerprint(src);
        if (sessionCache.has(key)) return key;
        const session = await ortModule.InferenceSession.create(src, sessionOpts);
        sessionCache.set(key, session);
        return key;
    }

    // Pre-warm any bytes supplied at construction time.
    for (const entry of opts.preWarmed ?? []) {
        await warmupSession(entry.bytes);
    }

    /// Look up a session by its live handle. Returns undefined if the
    /// handle is unknown or was dropped.
    function sessionForHandle(handle) {
        const key = sessionKey.get(handle);
        if (!key) return undefined;
        return sessionCache.get(key);
    }

    // The flat binding shape wit-js-bindgen's transpile emitter
    // expects for `host:onnx-runtime/runtime@0.1.0`. Session handles
    // are opaque u32s minted here; the wit bindings marshal them
    // through the guest's resource-handle table.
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
                            `before entering the wasm call chain (WIT declares session::load ` +
                            `synchronous; ort.InferenceSession.create is async)`
                        ),
                    };
                }
                const handle = nextHandle++;
                sessionKey.set(handle, key);
                return { tag: "ok", val: handle };
            } catch (e) {
                return {
                    tag: "err",
                    val: runtimeError("invalid-model", e?.message ?? String(e)),
                };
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
        "[method]session.run": (handle, inputs) => {
            const session = sessionForHandle(handle);
            if (!session) throw new Error(`session.run: unknown handle ${handle}`);
            if (opts.mockRun) {
                return opts.mockRun(sessionKey.get(handle), inputs);
            }
            // Real path: build ORT feeds + return a Promise. The wasm
            // caller cannot suspend for a Promise without JSPI (which
            // the transpile emitter does not yet emit — Phase 2k).
            // Callers who need synchronous return must pass `mockRun`
            // or run the guest under a JSPI-wrapped instantiation.
            const feeds = {};
            try {
                for (const named of inputs) {
                    feeds[named.name] = witTensorToOrt(ortModule, named.name, named.value);
                }
            } catch (e) {
                if (e && e.tag) return { tag: "err", val: e };
                return {
                    tag: "err",
                    val: runtimeError("invalid-input", e?.message ?? String(e)),
                };
            }
            // Returning a Promise here; the transpile emitter's sync
            // marshal path will hand this back to wasm which cannot
            // unwrap it. Documented gap; see the header comment.
            return session.run(feeds).then(
                (outputs) => {
                    const out = [];
                    try {
                        for (const [name, value] of Object.entries(outputs)) {
                            out.push(ortTensorToWit(name, value));
                        }
                    } catch (e) {
                        return {
                            tag: "err",
                            val: e && e.tag ? e : runtimeError("unsupported", String(e)),
                        };
                    }
                    return { tag: "ok", val: out };
                },
                (e) => ({
                    tag: "err",
                    val: runtimeError("execution-failed", e?.message ?? String(e)),
                })
            );
        },
        "[resource-drop]session": (handle) => {
            sessionKey.delete(handle);
            // The session itself stays in the cache (fingerprint-keyed)
            // so a subsequent load with the same bytes returns fast.
        },
    };

    return {
        impl,
        warmupSession,
        sessionCache,
        // Exposed so tests can synchronously call run() outside the
        // wasm boundary — useful for A/B measurements where we
        // want to time the ORT wall separately from CM overhead.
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
