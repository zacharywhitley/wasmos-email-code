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
// We use three enrichment paths, in preference order:
//
//   1. `WebAssembly.Function.type()` / `Memory.type()` / etc. from the
//      type-reflection proposal, when the engine exposes them.
//   2. A probe-and-cache trampoline (see `probeModuleSignatures`): we
//      instantiate a fresh copy of the module with recording stub
//      imports, let the start function (if any) call through, and cache
//      the observed `(arity, per-arg JS type)` per `(module, name)` on
//      the Module handle via a WeakMap.
//   3. Zero-detail placeholder — for imports the guest never calls and
//      exports we can't reflect on.
//
// ### Lossy fallbacks (documented divergences)
//
// The probe trampoline only sees JS-level values at call time, which
// cannot losslessly recover wasm-level types:
//
//   a. **i32 vs f32 vs f64 (params & results):** all arrive as JS
//      `Number`. We report integer-valued Numbers as `i32` and
//      fractional Numbers as `f64`. A wasm import declared
//      `(param f32)` that receives `2.0` will be observed as `i32`.
//      Consumers that need type-exact signatures must supply them
//      out-of-band (e.g. from the parsed WIT world).
//
//   b. **v128 (params & results):** JS engines that do not expose the
//      type-reflection proposal have no observable v128 shape at the
//      import trampoline. We default to `i32` in that case and defer
//      to the proposal when available.
//
//   c. **result arity of imports:** the probe stub records `params`
//      from what wasm passes in, but cannot observe result arity — the
//      guest reads the JS return value once the stub returns. We
//      always report `results: []` from the probe. Type-reflection
//      (path 1) closes this gap for exports; for imports the result
//      signature stays a placeholder unless a consumer supplies it.
//
// i64 is distinguishable because wasm i64 crosses the JS boundary as a
// BigInt while everything else is a Number, so BigInt-typed args are
// reported as `i64`. Cache is keyed on the WebAssembly.Module object
// (WeakMap), so a repeated `module-imports` call on the same handle is
// free after the first probe.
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

// ---------------------------------------------------------------------------
// Probe-and-cache trampoline for signature reflection.
//
// See module docstring §module-imports/exports for the full rationale.
// ---------------------------------------------------------------------------

// Per-Module cache. Keyed on the WebAssembly.Module object so it survives
// as long as the handle does; probe() is a no-op after the first call.
const probeCache = new WeakMap();

/**
 * Instantiate `mod` with recording stub imports and observe which
 * imports the start function invokes. Also enrich each exported
 * function's signature via type-reflection or a length/smoke fallback.
 *
 * Cached on the Module. Best-effort — any failure short-circuits to
 * placeholder types (module-imports/exports never throw).
 *
 * Returns `{ imports, exports }` where each is a Map keyed by the
 * relevant name to `{ params, results }` (arrays of core-val-type tag
 * objects, matching the shape of `reflectFunctionType`).
 */
function probeModuleSignatures(mod) {
    const cached = probeCache.get(mod);
    if (cached) return cached;
    const cache = { imports: new Map(), exports: new Map() };
    // Cache *first* so re-entrant lookups during probing don't loop.
    probeCache.set(mod, cache);

    let importInfos, exportInfos;
    try {
        importInfos = WebAssembly.Module.imports(mod);
        exportInfos = WebAssembly.Module.exports(mod);
    } catch {
        return cache;
    }

    const importObject = {};
    for (const imp of importInfos) {
        const ns = importObject[imp.module] ??= {};
        const key = imp.module + "::" + imp.name;
        switch (imp.kind) {
            case "function":
                ns[imp.name] = makeProbeStub(cache.imports, key);
                break;
            case "memory":
                // We don't know the requested min/max/shared/is64. Try
                // a permissive default; linkage may still fail and
                // that's OK — errors are swallowed below.
                try {
                    ns[imp.name] = new WebAssembly.Memory({ initial: 0 });
                } catch { /* ignore */ }
                break;
            case "table":
                try {
                    ns[imp.name] = new WebAssembly.Table({
                        initial: 0, element: "anyfunc",
                    });
                } catch { /* ignore */ }
                break;
            case "global":
                try {
                    ns[imp.name] = new WebAssembly.Global(
                        { value: "i32", mutable: true }, 0,
                    );
                } catch { /* ignore */ }
                break;
        }
    }

    let probeInstance = null;
    try {
        probeInstance = new WebAssembly.Instance(mod, importObject);
    } catch {
        // Linkage error or start-trap. Import stubs may still have
        // recorded partial info before the failure — keep it.
    }

    for (const exp of exportInfos) {
        if (exp.kind !== "function") continue;
        let entry = null;
        if (probeInstance) {
            const fn = probeInstance.exports[exp.name];
            if (typeof fn === "function") {
                entry = reflectFunctionType(fn) ?? probeExportBySmoke(fn);
            }
        }
        cache.exports.set(exp.name, entry ?? { params: [], results: [] });
    }

    return cache;
}

function makeProbeStub(importsMap, key) {
    return function probeStub(...args) {
        // Only record the first observation — later calls may repeat
        // the same import with different values, but the shape is
        // fixed by the wasm import signature.
        if (!importsMap.has(key)) {
            importsMap.set(key, {
                params: args.map(inferCoreTypeFromJs),
                // Result arity is invisible at the trampoline call
                // site — see docstring §Lossy fallbacks (c).
                results: [],
            });
        }
        // Return `undefined`; the JS↔wasm boundary coerces it to 0 /
        // 0n / NaN depending on the wasm return type, which is fine
        // for a probe run.
        return undefined;
    };
}

/**
 * Fallback signature probe for exported functions when the
 * type-reflection proposal is unavailable. Uses
 * `Function.prototype.length` (WebAssembly exported functions expose
 * their param arity via `.length`) and, for zero-arity exports, an
 * optional smoke call to also observe result shape.
 *
 * Types are lossy — see module docstring §Lossy fallbacks (a).
 */
function probeExportBySmoke(fn) {
    const arity = Number(fn.length) | 0;
    const params = new Array(arity).fill(null).map(() => ({ tag: "i32" }));
    let results = arity === 0 ? [] : [{ tag: "i32" }];
    if (arity === 0) {
        try {
            const r = fn();
            if (r === undefined) results = [];
            else if (Array.isArray(r)) results = r.map(inferCoreTypeFromJs);
            else results = [inferCoreTypeFromJs(r)];
        } catch (e) {
            // Some engines throw a "expected N arguments, got 0"
            // TypeError before running the function. Parse it if
            // present to recover arity we didn't get from .length.
            const msg = String(e?.message ?? e);
            const m = /expected\s+(\d+)\s+arguments?/i.exec(msg);
            if (m) {
                const n = +m[1];
                params.length = 0;
                for (let i = 0; i < n; i++) params.push({ tag: "i32" });
            }
        }
    }
    return { params, results };
}

/**
 * Map a JS value observed at a probe stub call to a core-val-type
 * tag. BigInt → i64 is exact; every other case is lossy — see module
 * docstring §Lossy fallbacks (a).
 */
function inferCoreTypeFromJs(v) {
    if (typeof v === "bigint") return { tag: "i64" };
    if (typeof v === "number") {
        return Number.isInteger(v) ? { tag: "i32" } : { tag: "f64" };
    }
    // v128 in engines without the type-reflection proposal has no
    // stable JS shape at the import boundary; default to i32.
    return { tag: "i32" };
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
            const probe = probeModuleSignatures(mod);
            return WebAssembly.Module.imports(mod).map((imp) => {
                const observed = imp.kind === "function"
                    ? probe.imports.get(imp.module + "::" + imp.name)
                    : null;
                const externalType = externalTypeFromKind(imp.kind, observed);
                return [{ module: imp.module, name: imp.name }, externalType];
            });
        },

        "module-exports": (moduleWrapper) => {
            const mod = moduleWrapper?.module;
            if (!(mod instanceof WebAssembly.Module)) return [];
            const probe = probeModuleSignatures(mod);
            return WebAssembly.Module.exports(mod).map((exp) => {
                const observed = exp.kind === "function"
                    ? probe.exports.get(exp.name)
                    : null;
                return [exp.name, externalTypeFromKind(exp.kind, observed)];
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
                // Prefer type-reflection on the live function handle;
                // otherwise consult the probe cache for the parent
                // module (fills in from a prior probe run — never
                // invokes on the real instance) and fall back to the
                // zero-detail placeholder.
                let funcType = reflectFunctionType(fn);
                if (!funcType) {
                    const mod = instanceWrapper?.moduleWrapper?.module;
                    if (mod instanceof WebAssembly.Module) {
                        funcType = probeModuleSignatures(mod).exports.get(name)
                            ?? null;
                    }
                }
                return {
                    tag: "ok",
                    val: {
                        fn, name, instanceWrapper,
                        funcType: funcType ?? { params: [], results: [] },
                    },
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
            probeModuleSignatures,
            probeExportBySmoke,
            inferCoreTypeFromJs,
        },
    };
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function externalTypeFromKind(kind, observed) {
    // See module docstring §module-imports/exports. `observed` is
    // `{params, results}` from probeModuleSignatures when available;
    // otherwise the FuncType degrades to the zero-detail placeholder.
    switch (kind) {
        case "function":
            return {
                tag: "function",
                val: observed ?? { params: [], results: [] },
            };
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
