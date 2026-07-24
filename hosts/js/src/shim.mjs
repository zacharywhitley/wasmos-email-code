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
            // imports for exported/imported CM resources. On the raw-wasm
            // linker path they get panic-trap stubs — invoked only if the
            // host actually drives a component-model call through the
            // guest, which the runtime-guest driving path does not.
            if (imp.module.startsWith("[export]") || imp.module.startsWith("[import]")) {
                if (!bag[imp.module]) bag[imp.module] = {};
                bag[imp.module][imp.name] = witBindgenStub(imp.module, imp.name);
                continue;
            }
        }
        return bag;
    }

    function witBindgenStub(moduleName, fnName) {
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
