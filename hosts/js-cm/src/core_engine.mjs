// wasmcm:host/core-engine — JS implementation.
//
// Fills the impls["wasmcm:host/core-engine@0.1.0"] slot the generated
// bindings at ../generated/wasmcm-host-full.impl.mjs (lines ~1280-1495)
// expect. Semantics track the wasmtime reference at hosts/rust-cm/src/lib.rs
// arm-for-arm; every WIT op maps to a WebAssembly.* primitive or a
// documented `unsupported-feature` fallback.
//
// # Runtime assumptions
//
// - Runs inside a Worker (browser Worker / Node worker_threads / Deno
//   Worker / Bun worker / Cloudflare Worker isolate) OR outside the
//   browser main thread. `compile` uses the sync `new WebAssembly.Module`
//   constructor because the WIT boundary is sync; browsers block that
//   constructor on the main thread for modules >4KB. See "Divergences
//   from rust-cm" §compile.
//
// - Function-binding imports are wired through the dispatcher-frame v1
//   protocol; call `GuestDispatch::new(instance, "wasmcm_dispatch")`
//   before any `instantiate` that supplies function bindings.
//
// # Divergences from rust-cm
//
// ## compile: sync-only
//
// Rust `wasmtime::Module::from_binary` is always sync. Baseline JS has:
//   - `WebAssembly.compile(bytes)` → Promise<Module>   (async, ergonomic)
//   - `new WebAssembly.Module(bytes)` → Module         (sync, restricted)
//
// The WIT signature `compile: func(bytes) -> result<module, error>` is
// synchronous, so we must use the sync ctor. Consequence: on browsers,
// this impl cannot run on the main thread with modules >4KB (the sync
// ctor is blocked). Workers, Node, Deno, Bun, Workerd all permit it.
// JSPI would unblock async compile, but wasm→JS import edges are still
// sync unless every consumer opts into JSPI everywhere — not worth it.
//
// ## module-imports / module-exports: kind but no signature
//
// Baseline `WebAssembly.Module.imports(mod)` / `exports(mod)` return
// `{ module, name, kind }` — kind is a string. The WIT contract wants
// `external-type` with full FuncType / MemoryType / TableType / GlobalType
// detail. Baseline JS gives us no way to reflect that.
//
// If the `WebAssembly.Function.type()` / `.type()` extensions from the
// type-reflection proposal are present, we use them; otherwise we return
// zero-detail placeholder types (FuncType {params:[], results:[]},
// MemoryType {minPages:0n, ...}, etc.). This is honest and defers to the
// consumer: the guest CM runtime already has the fully-parsed module so
// this introspection is used mainly for cross-checking, not correctness.
// A future opt-in probe (see `probeFunctionSignature` scaffold) can
// enrich the FuncType without changing this module's public API.
//
// ## func-type-of: cached at instance-export-func
//
// Same signature-reflection gap. We cache the FuncType captured at
// `instance-export-func` time (via `WebAssembly.Function.type()` if
// available). Fallback is `{params:[], results:[]}` — `call` degrades
// gracefully to raw JS return-value inspection when the type is unknown.
//
// ## table-grow / table-get / table-set: unsupported
//
// Matches rust-cm — funcref/externref construction across the WIT
// boundary is deferred there too. Returns
// `unsupported-feature` with parity wording.
//
// ## Shared Store parity
//
// Rust rust-cm has a Shared-Store invariant because wasmtime handles
// panic across stores. JS `WebAssembly.*` handles are per-Realm but not
// per-Store, so there is no equivalent constraint — all handles issued
// by a single core-engine coexist naturally. `determineImportStore`
// therefore has no JS analog and this module skips it.

import {
    encodeFrame as encodeDispatchFrame,
    decodeFrame as decodeDispatchFrame,
    frameLayout as dispatchFrameLayout,
} from "./dispatcher_frame.mjs";

const PAGE_BYTES = 65536;

// Feature probe cache — capture once per createCoreEngine.
function probeCapabilities() {
    // Static feature floor across V8/JSC/SM/Workerd.
    const caps = {
        multiValue: true,
        referenceTypes: true,
        bulkMemory: true,
        multiMemory: true,
        memory64: true,
        functionReferences: true,
        gc: true,
        exceptions: false,
        threads: typeof SharedArrayBuffer !== "undefined",
        simd: true,
        tailCall: true,
    };
    return caps;
}

// Best-effort function-type reflection using the type-reflection proposal.
// Returns { params, results } as arrays of core-val-type tag objects, or
// null if reflection is unavailable.
function reflectFunctionType(fn) {
    const F = globalThis.WebAssembly?.Function;
    if (!F || typeof F.type !== "function") return null;
    try {
        const ty = F.type(fn);
        // Shape per type-reflection proposal: { parameters: [...], results: [...] }.
        const params = (ty.parameters ?? []).map(coreTypeFromString);
        const results = (ty.results ?? []).map(coreTypeFromString);
        return { params, results };
    } catch {
        return null;
    }
}

function reflectMemoryType(memory) {
    // MemoryType.limits: { minimum, maximum?, shared, is64?, address? } (proposal-shaped).
    if (typeof memory.type !== "function") return null;
    try {
        const t = memory.type();
        return {
            minPages: BigInt(t.minimum ?? 0),
            maxPages: t.maximum == null ? undefined : BigInt(t.maximum),
            shared: !!t.shared,
            is64: t.address === "i64" || !!t.is64,
        };
    } catch { return null; }
}

function reflectTableType(table) {
    if (typeof table.type !== "function") return null;
    try {
        const t = table.type();
        return {
            element: coreTypeFromString(t.element ?? "funcref"),
            min: (t.minimum ?? 0) >>> 0,
            max: t.maximum == null ? undefined : (t.maximum >>> 0),
        };
    } catch { return null; }
}

function reflectGlobalType(global) {
    if (typeof global.type !== "function") return null;
    try {
        const t = global.type();
        return {
            content: coreTypeFromString(t.value ?? "i32"),
            mutable: !!t.mutable,
        };
    } catch { return null; }
}

function coreTypeFromString(s) {
    switch (s) {
        case "i32": return { tag: "i32" };
        case "i64": return { tag: "i64" };
        case "f32": return { tag: "f32" };
        case "f64": return { tag: "f64" };
        case "v128": return { tag: "v128" };
        case "funcref":
        case "anyfunc":
            return { tag: "funcref" };
        case "externref": return { tag: "externref" };
        default: return { tag: "i32" }; // best-effort placeholder
    }
}

// Error constructors — wording tracks the Rust helpers.
const mkErr = {
    compile: (msg) => ({ tag: "compile", val: String(msg) }),
    invalid: (msg) => ({ tag: "invalid", val: String(msg) }),
    unlinkable: (msg) => ({ tag: "unlinkable", val: String(msg) }),
    uninstantiable: (msg) => ({ tag: "uninstantiable", val: String(msg) }),
    unsupported: (msg) => ({ tag: "unsupported-feature", val: String(msg) }),
    invalidHandle: () => ({ tag: "invalid-handle" }),
    io: (msg) => ({ tag: "io", val: String(msg) }),
    trap: (msg) => ({ tag: "trap", val: { tag: "other", val: String(msg) } }),
    trapMemoryOOB: () => ({ tag: "trap", val: { tag: "memory-out-of-bounds" } }),
};

// Marshal a lifted CoreValue → JS primitive suitable for direct call.
function coreValueToJs(cv) {
    switch (cv?.tag) {
        case "i32": return cv.val | 0;
        case "i64": return typeof cv.val === "bigint" ? cv.val : BigInt(cv.val ?? 0);
        case "f32":
        case "f64": return Number(cv.val ?? 0);
        case "v128":
            // JS API accepts BigInt64Array(2) / v128 typed value in newer engines.
            // For raw call(...) the caller MUST provide runtime v128 support;
            // pass the tuple through.
            return cv.val;
        case "funcref":
        case "externref":
            // MVP: only null-ref crosses the boundary; matches rust-cm.
            if (cv.val == null) return null;
            throw new Error(`funcref/externref across the WIT boundary — deferred (parity with hosts/rust-cm/src/lib.rs)`);
        default:
            throw new Error(`coreValueToJs: unknown tag ${cv?.tag}`);
    }
}

// Wrap a raw JS return value from a wasm export back to CoreValue.
// If `expectedType` is provided (a CoreValType tag), we trust it;
// otherwise infer from the JS value.
function jsToCoreValue(raw, expectedType) {
    if (expectedType) {
        switch (expectedType.tag ?? expectedType) {
            case "i32":
                return { tag: "i32", val: (typeof raw === "bigint" ? Number(raw) : raw) | 0 };
            case "i64":
                return { tag: "i64", val: typeof raw === "bigint" ? raw : BigInt(raw ?? 0) };
            case "f32":
                return { tag: "f32", val: Number(raw ?? 0) };
            case "f64":
                return { tag: "f64", val: Number(raw ?? 0) };
            case "v128":
                return { tag: "v128", val: raw };
            case "funcref":
                return { tag: "funcref", val: raw == null ? undefined : raw };
            case "externref":
                return { tag: "externref", val: raw == null ? undefined : raw };
        }
    }
    // Fallback inference — used when func-type reflection is unavailable.
    if (typeof raw === "number") {
        return Number.isInteger(raw) ? { tag: "i32", val: raw | 0 } : { tag: "f64", val: raw };
    }
    if (typeof raw === "bigint") return { tag: "i64", val: raw };
    return { tag: "i32", val: 0 };
}

/**
 * Build the wasmcm:host/core-engine impl bag.
 *
 * @returns {{ coreEngine: object, _internal: object }}
 *     `coreEngine` is the impls["wasmcm:host/core-engine@0.1.0"] object.
 *     `_internal` exposes hooks for tests (probeFunctionSignature, etc.).
 */
export function createCoreEngine() {
    const capabilities = probeCapabilities();

    // Ambient dispatcher slot — set by GuestDispatch constructor, read
    // by instantiate() when it encounters function-binding imports.
    // Parity: hosts/rust-cm/src/resources.rs::DispatcherRegistry.
    let activeDispatcher = null; // { instanceWrapper, exportName }

    class GuestDispatchImpl {
        /**
         * @param {InstanceWrapper} instanceWrapper — from _ht_instance.get(rep)
         * @param {string} exportName — typically "wasmcm_dispatch"
         */
        constructor(instanceWrapper, exportName) {
            const ex = instanceWrapper?.instance?.exports;
            if (!ex) {
                throw new Error(`GuestDispatch: dispatcher instance has no exports`);
            }
            const dispatch = ex[exportName];
            const alloc = ex.wasmcm_alloc;
            const free = ex.wasmcm_free;
            const memory = ex.memory;
            if (typeof dispatch !== "function") {
                throw new Error(`GuestDispatch: export ${JSON.stringify(exportName)} is not a function`);
            }
            if (typeof alloc !== "function" || typeof free !== "function") {
                throw new Error(`GuestDispatch: dispatcher instance missing wasmcm_alloc / wasmcm_free`);
            }
            if (!(memory instanceof WebAssembly.Memory)) {
                throw new Error(`GuestDispatch: dispatcher instance missing "memory" export`);
            }
            this.instanceWrapper = instanceWrapper;
            this.exportName = exportName;
            this._dispatch = dispatch;
            this._alloc = alloc;
            this._free = free;
            this._memory = memory;
            // Register ambiently so subsequent instantiate(...) sees us.
            activeDispatcher = this;
        }
    }

    // Build a JS callback for a function-binding import. Body follows
    // dispatcher-frame v1 (hosts/rust-cm/src/lib.rs::invoke_dispatch):
    //   1. alloc arg buffer (or 0 if empty)
    //   2. encode + write arg frame
    //   3. dispatch(callback_id, arg_ptr) → result_ptr
    //   4. read + decode result frame
    //   5. free result buffer + arg buffer
    function buildDispatchCallback(funcBinding) {
        const dispatcher = activeDispatcher;
        if (!dispatcher) {
            throw new Error(
                "function-binding import requires a registered dispatcher — " +
                "call GuestDispatch::new(instance, \"wasmcm_dispatch\") before instantiate. " +
                "Parity: hosts/rust-cm/src/lib.rs::resolve_dispatcher_context.",
            );
        }
        const paramsTy = funcBinding.type.params;
        const resultsTy = funcBinding.type.results;
        const callbackId = funcBinding.callbackId;
        const argLayout = dispatchFrameLayout(paramsTy);
        const resLayout = dispatchFrameLayout(resultsTy);

        return function dispatchCallback(...jsArgs) {
            // JS args → CoreValue array (matches paramsTy)
            const coreArgs = jsArgs.map((raw, i) => jsToCoreValue(raw, paramsTy[i]));
            let argPtr = 0;
            if (argLayout.size > 0) {
                argPtr = dispatcher._alloc(argLayout.size, argLayout.align) >>> 0;
                const encoded = encodeDispatchFrame(coreArgs, paramsTy);
                new Uint8Array(dispatcher._memory.buffer, argPtr, encoded.byteLength).set(encoded);
            }
            const resultPtr = dispatcher._dispatch(callbackId, argPtr) >>> 0;
            let coreResults = [];
            if (resLayout.size > 0) {
                const raw = new Uint8Array(
                    dispatcher._memory.buffer,
                    resultPtr,
                    resLayout.size,
                ).slice();
                coreResults = decodeDispatchFrame(raw, resultsTy);
                dispatcher._free(resultPtr, resLayout.size);
            }
            if (argLayout.size > 0) dispatcher._free(argPtr, argLayout.size);
            // Marshal core results back to JS.
            if (coreResults.length === 0) return undefined;
            if (coreResults.length === 1) return coreValueToJs(coreResults[0]);
            return coreResults.map(coreValueToJs);
        };
    }

    const coreEngine = {
        // Class hook the generated bindings look up by name (see impl.mjs
        // ~line 1485). Only GuestDispatch needs a class ctor — others
        // are constructed inline by ops below and stored via handle-table
        // inserts driven by lift/lower.
        GuestDispatch: GuestDispatchImpl,

        // ----- capability query -------------------------------------------------
        "query-engine-capabilities": () => capabilities,

        // ----- modules ---------------------------------------------------------
        compile: (bytes) => {
            try {
                const src = bytes instanceof Uint8Array
                    ? bytes
                    : Uint8Array.from(bytes);
                // Sync — see module docstring §compile.
                const module = new WebAssembly.Module(src);
                return { tag: "ok", val: { module } };
            } catch (e) {
                return { tag: "err", val: mkErr.compile(e?.message ?? e) };
            }
        },

        "module-imports": (moduleWrapper) => {
            const mod = moduleWrapper?.module;
            if (!(mod instanceof WebAssembly.Module)) return [];
            return WebAssembly.Module.imports(mod).map((imp) => {
                const externalType = externalTypeFromKind(imp.kind);
                return [{ module: imp.module, name: imp.name }, externalType];
            });
        },

        "module-exports": (moduleWrapper) => {
            const mod = moduleWrapper?.module;
            if (!(mod instanceof WebAssembly.Module)) return [];
            return WebAssembly.Module.exports(mod).map((exp) => {
                return [exp.name, externalTypeFromKind(exp.kind)];
            });
        },

        // ----- instances -------------------------------------------------------
        instantiate: (moduleWrapper, imports) => {
            const mod = moduleWrapper?.module;
            if (!(mod instanceof WebAssembly.Module)) {
                return { tag: "err", val: mkErr.invalidHandle() };
            }
            try {
                // Build importObject by walking each extern-import.
                const importObject = {};
                for (const imp of imports) {
                    const { module: modName, name: impName } = imp.key;
                    const ns = importObject[modName] ??= {};
                    const b = imp.binding;
                    switch (b.tag) {
                        case "function":
                            ns[impName] = buildDispatchCallback(b.val);
                            break;
                        case "memory":
                            ns[impName] = b.val.memory;
                            break;
                        case "table":
                            ns[impName] = b.val.table;
                            break;
                        case "global":
                            ns[impName] = b.val.global;
                            break;
                        default:
                            return { tag: "err", val: mkErr.unlinkable(
                                `no binding provided for import ${modName}::${impName}`,
                            ) };
                    }
                }
                const instance = new WebAssembly.Instance(mod, importObject);
                return { tag: "ok", val: { instance, moduleWrapper } };
            } catch (e) {
                return { tag: "err", val: mkErr.uninstantiable(e?.message ?? e) };
            }
        },

        "instance-export-func": (instanceWrapper, name) => {
            try {
                const fn = instanceWrapper?.instance?.exports?.[name];
                if (typeof fn !== "function") return { tag: "ok", val: undefined };
                const funcType = reflectFunctionType(fn) ?? { params: [], results: [] };
                return {
                    tag: "ok",
                    val: { fn, name, instanceWrapper, funcType },
                };
            } catch (e) {
                return { tag: "err", val: mkErr.io(e?.message ?? e) };
            }
        },

        "instance-export-memory": (instanceWrapper, name) => {
            const mem = instanceWrapper?.instance?.exports?.[name];
            if (!(mem instanceof WebAssembly.Memory)) return { tag: "ok", val: undefined };
            return { tag: "ok", val: { memory: mem, name, instanceWrapper } };
        },

        "instance-export-table": (instanceWrapper, name) => {
            const tbl = instanceWrapper?.instance?.exports?.[name];
            if (!(tbl instanceof WebAssembly.Table)) return { tag: "ok", val: undefined };
            return { tag: "ok", val: { table: tbl, name, instanceWrapper } };
        },

        "instance-export-global": (instanceWrapper, name) => {
            const glb = instanceWrapper?.instance?.exports?.[name];
            if (!(glb instanceof WebAssembly.Global)) return { tag: "ok", val: undefined };
            return { tag: "ok", val: { global: glb, name, instanceWrapper } };
        },

        // ----- functions -------------------------------------------------------
        "func-type-of": (functionWrapper) => {
            return functionWrapper?.funcType ?? { params: [], results: [] };
        },

        call: (functionWrapper, args) => {
            const fn = functionWrapper?.fn;
            if (typeof fn !== "function") return { tag: "err", val: mkErr.invalidHandle() };
            try {
                const jsArgs = args.map(coreValueToJs);
                const raw = fn(...jsArgs);
                const resultsTy = functionWrapper.funcType?.results ?? [];
                let coreResults;
                if (resultsTy.length > 0) {
                    if (resultsTy.length === 1) {
                        coreResults = [jsToCoreValue(raw, resultsTy[0])];
                    } else {
                        const arr = Array.isArray(raw) ? raw : [raw];
                        coreResults = resultsTy.map((t, i) => jsToCoreValue(arr[i], t));
                    }
                } else {
                    // Unknown / empty type — infer from raw shape (fallback for
                    // the reflection-unavailable path).
                    if (raw === undefined) coreResults = [];
                    else if (Array.isArray(raw)) coreResults = raw.map((v) => jsToCoreValue(v));
                    else coreResults = [jsToCoreValue(raw)];
                }
                return { tag: "ok", val: coreResults };
            } catch (e) {
                return { tag: "err", val: mkErr.trap(e?.message ?? e) };
            }
        },

        // ----- memory ----------------------------------------------------------
        "memory-type-of": (memoryWrapper) => {
            return reflectMemoryType(memoryWrapper?.memory) ?? {
                minPages: 0n, maxPages: undefined, shared: false, is64: false,
            };
        },

        "memory-size-pages": (memoryWrapper) => {
            const mem = memoryWrapper?.memory;
            if (!(mem instanceof WebAssembly.Memory)) return 0;
            return Math.floor(mem.buffer.byteLength / PAGE_BYTES);
        },

        "memory-grow": (memoryWrapper, deltaPages) => {
            const mem = memoryWrapper?.memory;
            if (!(mem instanceof WebAssembly.Memory)) return { tag: "err", val: mkErr.invalidHandle() };
            try {
                const prev = mem.grow(Number(deltaPages));
                return { tag: "ok", val: prev };
            } catch (e) {
                return { tag: "err", val: mkErr.io(e?.message ?? e) };
            }
        },

        "memory-read": (memoryWrapper, offset, length) => {
            return withMemory(memoryWrapper, (mem) => {
                const off = Number(offset);
                const len = Number(length);
                const end = off + len;
                if (end > mem.buffer.byteLength) return { tag: "err", val: mkErr.trapMemoryOOB() };
                const bytes = new Uint8Array(mem.buffer, off, len).slice();
                // The generated lower expects a plain array-like — a Uint8Array
                // works because _writeList calls .set / iterates by index.
                return { tag: "ok", val: bytes };
            });
        },

        "memory-write": (memoryWrapper, offset, bytes) => {
            return withMemory(memoryWrapper, (mem) => {
                const off = Number(offset);
                const src = bytes instanceof Uint8Array ? bytes : Uint8Array.from(bytes);
                if (off + src.byteLength > mem.buffer.byteLength) {
                    return { tag: "err", val: mkErr.trapMemoryOOB() };
                }
                new Uint8Array(mem.buffer, off, src.byteLength).set(src);
                return { tag: "ok" };
            });
        },

        "memory-read-u8": (m, o) => readTyped(m, o, 1, (dv, off) => dv.getUint8(off)),
        "memory-read-u16": (m, o) => readTyped(m, o, 2, (dv, off) => dv.getUint16(off, true)),
        "memory-read-u32": (m, o) => readTyped(m, o, 4, (dv, off) => dv.getUint32(off, true)),
        "memory-read-u64": (m, o) => readTyped(m, o, 8, (dv, off) => dv.getBigUint64(off, true)),
        "memory-read-f32": (m, o) => readTyped(m, o, 4, (dv, off) => dv.getFloat32(off, true)),
        "memory-read-f64": (m, o) => readTyped(m, o, 8, (dv, off) => dv.getFloat64(off, true)),

        "memory-write-u8": (m, o, v) => writeTyped(m, o, 1, (dv, off) => dv.setUint8(off, v & 0xff)),
        "memory-write-u16": (m, o, v) => writeTyped(m, o, 2, (dv, off) => dv.setUint16(off, v & 0xffff, true)),
        "memory-write-u32": (m, o, v) => writeTyped(m, o, 4, (dv, off) => dv.setUint32(off, v >>> 0, true)),
        "memory-write-u64": (m, o, v) => writeTyped(m, o, 8, (dv, off) => dv.setBigUint64(off, typeof v === "bigint" ? v : BigInt(v), true)),
        "memory-write-f32": (m, o, v) => writeTyped(m, o, 4, (dv, off) => dv.setFloat32(off, Number(v), true)),
        "memory-write-f64": (m, o, v) => writeTyped(m, o, 8, (dv, off) => dv.setFloat64(off, Number(v), true)),

        // ----- tables ----------------------------------------------------------
        "table-type-of": (tableWrapper) => {
            return reflectTableType(tableWrapper?.table) ?? {
                element: { tag: "funcref" }, min: 0, max: undefined,
            };
        },

        "table-size": (tableWrapper) => {
            const t = tableWrapper?.table;
            return t instanceof WebAssembly.Table ? (t.length >>> 0) : 0;
        },

        "table-grow": () => ({
            tag: "err",
            val: mkErr.unsupported(
                "table-grow requires funcref/externref construction — deferred " +
                "(parity with hosts/rust-cm/src/lib.rs::table_grow)",
            ),
        }),

        "table-get": () => ({
            tag: "err",
            val: mkErr.unsupported(
                "table-get returns funcref/externref which don't cross the WIT boundary — deferred " +
                "(parity with hosts/rust-cm/src/lib.rs::table_get)",
            ),
        }),

        "table-set": () => ({
            tag: "err",
            val: mkErr.unsupported(
                "table-set requires funcref/externref construction — deferred " +
                "(parity with hosts/rust-cm/src/lib.rs::table_set)",
            ),
        }),

        // ----- globals ---------------------------------------------------------
        "global-type-of": (globalWrapper) => {
            return reflectGlobalType(globalWrapper?.global) ?? {
                content: { tag: "i32" }, mutable: false,
            };
        },

        "global-get": (globalWrapper) => {
            const g = globalWrapper?.global;
            if (!(g instanceof WebAssembly.Global)) return { tag: "i32", val: 0 };
            const raw = g.value;
            const ty = reflectGlobalType(g)?.content;
            return jsToCoreValue(raw, ty);
        },

        "global-set": (globalWrapper, coreValue) => {
            const g = globalWrapper?.global;
            if (!(g instanceof WebAssembly.Global)) return { tag: "err", val: mkErr.invalidHandle() };
            try {
                g.value = coreValueToJs(coreValue);
                return { tag: "ok" };
            } catch (e) {
                return { tag: "err", val: mkErr.io(e?.message ?? e) };
            }
        },
    };

    return {
        coreEngine,
        _internal: {
            capabilities,
            getActiveDispatcher: () => activeDispatcher,
            reflectFunctionType,
        },
    };
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function externalTypeFromKind(kind) {
    // Placeholders — see module docstring §module-imports/exports.
    switch (kind) {
        case "function":
            return { tag: "function", val: { params: [], results: [] } };
        case "memory":
            return {
                tag: "memory",
                val: { minPages: 0n, maxPages: undefined, shared: false, is64: false },
            };
        case "table":
            return {
                tag: "table",
                val: { element: { tag: "funcref" }, min: 0, max: undefined },
            };
        case "global":
            return {
                tag: "global",
                val: { content: { tag: "i32" }, mutable: false },
            };
        default:
            // Match the discriminant order in the generated bindings; unknown
            // kinds shouldn't happen but we fall through to function.
            return { tag: "function", val: { params: [], results: [] } };
    }
}

function withMemory(memoryWrapper, fn) {
    const mem = memoryWrapper?.memory;
    if (!(mem instanceof WebAssembly.Memory)) {
        return { tag: "err", val: mkErr.invalidHandle() };
    }
    try { return fn(mem); }
    catch (e) { return { tag: "err", val: mkErr.io(e?.message ?? e) }; }
}

function readTyped(memoryWrapper, offset, width, reader) {
    return withMemory(memoryWrapper, (mem) => {
        const off = Number(offset);
        if (off + width > mem.buffer.byteLength) return { tag: "err", val: mkErr.trapMemoryOOB() };
        const dv = new DataView(mem.buffer);
        return { tag: "ok", val: reader(dv, off) };
    });
}

function writeTyped(memoryWrapper, offset, width, writer) {
    return withMemory(memoryWrapper, (mem) => {
        const off = Number(offset);
        if (off + width > mem.buffer.byteLength) return { tag: "err", val: mkErr.trapMemoryOOB() };
        const dv = new DataView(mem.buffer);
        writer(dv, off);
        return { tag: "ok" };
    });
}
