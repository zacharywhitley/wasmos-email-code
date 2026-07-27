import { createPrimitives, KNOWN_HOST_IMPORTS } from "./primitives.mjs";
import { defaultCapabilities } from "./capabilities.mjs";

// (func (export "f") (param i32) (result i32) local.get 0)
const I32_TO_I32_IDENTITY_MODULE = new WebAssembly.Module(new Uint8Array([
    0, 97, 115, 109, 1, 0, 0, 0,        // magic + version
    1, 6, 1, 96, 1, 127, 1, 127,        // type: (i32) -> i32
    3, 2, 1, 0,                          // func 0 uses type 0
    7, 5, 1, 1, 102, 0, 0,               // export "f" func 0
    10, 6, 1, 4, 0, 32, 0, 11,           // code: local.get 0; end
]));

// (func (export "f") (param i32))
const I32_TO_VOID_MODULE = new WebAssembly.Module(new Uint8Array([
    0, 97, 115, 109, 1, 0, 0, 0,
    1, 5, 1, 96, 1, 127, 0,              // type: (i32) -> ()
    3, 2, 1, 0,
    7, 5, 1, 1, 102, 0, 0,
    10, 4, 1, 2, 0, 11,                  // code: end
]));

// A typed-signature JS callable built by exporting a JS-imported func
// from a tiny wasm module whose export has the target signature.
// WebAssembly.Function type-reflection API isn't in stock Node ("not a
// constructor" on Node 26); this pattern gets the same typed-callable
// behavior via a two-module dance.
function makeTypedI32ToI32(jsFn) {
    // (module (import "i" "f" (func (param i32) (result i32))) (func (export "f") (param i32) (result i32) local.get 0 call 0))
    const trampoline = new WebAssembly.Module(new Uint8Array([
        0, 97, 115, 109, 1, 0, 0, 0,
        1, 6, 1, 96, 1, 127, 1, 127,             // type: (i32) -> i32
        2, 7, 1, 1, 105, 1, 102, 0, 0,           // import "i" "f" type 0
        3, 2, 1, 0,                              // func 1 type 0
        7, 5, 1, 1, 102, 0, 1,                   // export "f" func 1
        10, 8, 1, 6, 0, 32, 0, 16, 0, 11,        // code: local.get 0; call 0; end
    ]));
    const inst = new WebAssembly.Instance(trampoline, { i: { f: jsFn } });
    return inst.exports.f;
}

function makeTypedI32ToVoid(jsFn) {
    // (module (import "i" "f" (func (param i32))) (func (export "f") (param i32) local.get 0 call 0))
    const trampoline = new WebAssembly.Module(new Uint8Array([
        0, 97, 115, 109, 1, 0, 0, 0,
        1, 5, 1, 96, 1, 127, 0,                  // type: (i32) -> ()
        2, 7, 1, 1, 105, 1, 102, 0, 0,           // import "i" "f" type 0
        3, 2, 1, 0,                              // func 1 type 0
        7, 5, 1, 1, 102, 0, 1,                   // export "f" func 1
        10, 8, 1, 6, 0, 32, 0, 16, 0, 11,        // code: local.get 0; call 0; end
    ]));
    const inst = new WebAssembly.Instance(trampoline, { i: { f: jsFn } });
    return inst.exports.f;
}

// Pre-built noop for [resource-borrow-drop] (never needs backing state).
const I32_TO_VOID_NOOP = new WebAssembly.Instance(I32_TO_VOID_MODULE).exports.f;

/**
 * Create a wasmcm:host/core-engine shim for a transpile output.
 *
 * Usage:
 *   const shim = createCoreEngineShim();
 *   const imports = shim.linkTo(module);
 *   const instance = await WebAssembly.instantiate(module, imports);
 *   shim.attach(instance);   // let the shim reach guest memory
 *
 * The instance's exports carry the runtime-guest's C ABI:
 * wasmcm_parse_v2, wasmcm_instantiate_v2, wasmcm_call_export_v2, etc.
 * A convenience wrapper `linkAndInstantiate` does the whole dance.
 */
export function createCoreEngineShim(capabilities, options = {}) {
    const caps = { ...defaultCapabilities(), ...(capabilities ?? {}) };
    const memoryBox = { memory: null, alloc: null, free: null };
    const { impls, tables } = createPrimitives(memoryBox, {
        providerRegistry: options.providerRegistry ?? null,
    });
    // Extra import bags contributed by higher layers (e.g. `hosts/js-cm`
    // supplies `wasmos:host/transport@0.1.0` + `wasmos:host/embedder-callbacks@0.1.0`
    // when driving an ADR-010 Phase 2A guest — the shim itself only knows
    // about the raw `env.host_*` C-ABI and the wit-bindgen resource
    // scaffolds under `[export]|[import]` prefixes). Keyed by wasm import
    // module name; values are `{ [funcName]: JsCallable }` bags that get
    // merged as-is into the linkTo output.
    const extraImports = options.extraImports ?? {};

    // Per-resource-name i32 handle tables backing the wit-bindgen
    // resource-lifecycle dispatchers. Keyed by "{module}::{resource-name}".
    // Handles start at 1 (0 reserved as null/invalid sentinel).
    const resourceTables = new Map();
    function resourceTableFor(module, resourceName) {
        const key = `${module}::${resourceName}`;
        let t = resourceTables.get(key);
        if (!t) {
            t = { slots: [null], free: [] };
            resourceTables.set(key, t);
        }
        return t;
    }

    function linkTo(module) {
        const imports = WebAssembly.Module.imports(module);
        const bag = {};
        for (const imp of imports) {
            if (imp.module === "env") {
                if (!KNOWN_HOST_IMPORTS.has(imp.name)) {
                    throw new Error(
                        `wasmcm-host-shim: transpile output declares unknown env.${imp.name} — refusing to link`,
                    );
                }
                if (!bag.env) bag.env = {};
                bag.env[imp.name] = impls[imp.name];
                continue;
            }
            // wit-bindgen synthesizes [export]<iface> and [import]<iface>
            // imports for exported/imported CM resources. Resource-lifecycle
            // hooks get real handle-tracking dispatchers so runtime-guest's
            // internal state tracking sees genuine create/read/drop, not
            // no-ops that would confuse its bookkeeping.
            if (imp.module.startsWith("[export]") || imp.module.startsWith("[import]")) {
                if (!bag[imp.module]) bag[imp.module] = {};
                bag[imp.module][imp.name] = witBindgenStub(imp.module, imp.name);
                continue;
            }
            // Higher-layer contributed WIT interface (e.g.
            // `wasmos:host/transport@0.1.0` from hosts/js-cm/src/transport.mjs).
            // The extra bag must expose the exact kebab-case names
            // wit-bindgen emits at the wasm boundary.
            const extra = extraImports[imp.module];
            if (extra && typeof extra[imp.name] === "function") {
                if (!bag[imp.module]) bag[imp.module] = {};
                bag[imp.module][imp.name] = extra[imp.name];
                continue;
            }
        }
        return bag;
    }

    function witBindgenStub(moduleName, fnName) {
        const NEW_PREFIX = "[resource-new]";
        const REP_PREFIX = "[resource-rep]";
        const DROP_PREFIX = "[resource-drop]";
        const BORROW_DROP_PREFIX = "[resource-borrow-drop]";
        if (fnName.startsWith(NEW_PREFIX)) {
            const resource = fnName.slice(NEW_PREFIX.length);
            const table = resourceTableFor(moduleName, resource);
            return makeTypedI32ToI32((rep) => {
                let slot;
                if (table.free.length > 0) {
                    slot = table.free.pop();
                    table.slots[slot] = rep;
                } else {
                    slot = table.slots.length;
                    table.slots.push(rep);
                }
                return slot;
            });
        }
        if (fnName.startsWith(REP_PREFIX)) {
            const resource = fnName.slice(REP_PREFIX.length);
            const table = resourceTableFor(moduleName, resource);
            return makeTypedI32ToI32((handle) => {
                if (handle < 1 || handle >= table.slots.length) return 0;
                const rep = table.slots[handle];
                return rep === null ? 0 : rep;
            });
        }
        if (fnName.startsWith(DROP_PREFIX)) {
            const resource = fnName.slice(DROP_PREFIX.length);
            const table = resourceTableFor(moduleName, resource);
            return makeTypedI32ToVoid((handle) => {
                if (handle < 1 || handle >= table.slots.length) return;
                if (table.slots[handle] === null) return;
                table.slots[handle] = null;
                table.free.push(handle);
            });
        }
        if (fnName.startsWith(BORROW_DROP_PREFIX)) {
            return I32_TO_VOID_NOOP;
        }
        return () => {
            throw new Error(
                `wasmcm-host-shim: wit-bindgen synthetic import '${moduleName} ${fnName}' invoked — this path requires component-model composition, not raw-wasm driving`,
            );
        };
    }

    function attach(instance) {
        memoryBox.memory = instance.exports.memory ?? null;
        memoryBox.alloc = typeof instance.exports.wasmcm_alloc === "function"
            ? (size, align) => instance.exports.wasmcm_alloc(size >>> 0, align >>> 0)
            : null;
        memoryBox.free = typeof instance.exports.wasmcm_free === "function"
            ? (ptr, size) => instance.exports.wasmcm_free(ptr >>> 0, size >>> 0)
            : null;
        return instance;
    }

    async function linkAndInstantiate(module) {
        const imports = linkTo(module);
        const instance = await WebAssembly.instantiate(module, imports);
        attach(instance);
        return instance;
    }

    function stats() {
        return {
            modules: tables.modules,
            instances: tables.instances,
            funcs: tables.funcs,
            memories: tables.memories,
            tables: tables.tables,
            globals: tables.globals,
            capabilities: caps,
        };
    }

    return { linkTo, attach, linkAndInstantiate, stats };
}
