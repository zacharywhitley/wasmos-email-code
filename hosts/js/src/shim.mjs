import { createPrimitives, KNOWN_HOST_IMPORTS } from "./primitives.mjs";
import { defaultCapabilities } from "./capabilities.mjs";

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
            // hooks have well-known signatures (per wit-bindgen convention);
            // provide typed WebAssembly.Function stubs so call_indirect
            // through the guest's function table type-checks. Non-lifecycle
            // hooks get a panic-trap stub — invoked only if the host actually
            // drives a component-model call through the guest, which the
            // runtime-guest driving path does not.
            if (imp.module.startsWith("[export]") || imp.module.startsWith("[import]")) {
                if (!bag[imp.module]) bag[imp.module] = {};
                bag[imp.module][imp.name] = witBindgenStub(imp.module, imp.name);
                continue;
            }
        }
        return bag;
    }

    function witBindgenStub(moduleName, fnName) {
        // Resource-lifecycle hooks (wit-bindgen 0.36 convention).
        // Signatures are stable + spec-defined; typed wasm exports let
        // call_indirect through the guest's function table succeed.
        // WebAssembly.Function (type-reflection API) isn't in stock Node,
        // so we create the typed funcs by exporting them from tiny wasm
        // modules — the export gets the exact declared type we need.
        if (fnName.startsWith("[resource-new]") || fnName.startsWith("[resource-rep]")) {
            return I32_TO_I32_IDENTITY;
        }
        if (fnName.startsWith("[resource-drop]") || fnName.startsWith("[resource-borrow-drop]")) {
            return I32_TO_VOID_NOOP;
        }
        return () => {
            throw new Error(
                `wasmcm-host-shim: wit-bindgen synthetic import '${moduleName} ${fnName}' invoked — this path requires component-model composition, not raw-wasm driving`,
            );
        };
    }

    // (func (export "f") (param i32) (result i32) local.get 0)
    const I32_TO_I32_IDENTITY = new WebAssembly.Instance(
        new WebAssembly.Module(new Uint8Array([
            0, 97, 115, 109, 1, 0, 0, 0,        // magic + version
            1, 6, 1, 96, 1, 127, 1, 127,        // type: (i32) -> i32
            3, 2, 1, 0,                          // func 0 uses type 0
            7, 5, 1, 1, 102, 0, 0,               // export "f" func 0
            10, 6, 1, 4, 0, 32, 0, 11,           // code: local.get 0; end
        ])),
    ).exports.f;

    // (func (export "f") (param i32))
    const I32_TO_VOID_NOOP = new WebAssembly.Instance(
        new WebAssembly.Module(new Uint8Array([
            0, 97, 115, 109, 1, 0, 0, 0,
            1, 5, 1, 96, 1, 127, 0,              // type: (i32) -> ()
            3, 2, 1, 0,
            7, 5, 1, 1, 102, 0, 0,
            10, 4, 1, 2, 0, 11,                  // code: end
        ])),
    ).exports.f;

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
