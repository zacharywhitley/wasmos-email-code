import { createPrimitives, KNOWN_PRIMITIVES } from "./primitives.mjs";
import { createDescriptorTable } from "./descriptor-table.mjs";
import { defaultBrowserImpls } from "./default-impls.mjs";
import { ExitTrap } from "./errors.mjs";

const HOST_MODULE = "wasip2_host";
const KNOWN = new Set(KNOWN_PRIMITIVES);

class MemoryBox {
    constructor() {
        /** @type {WebAssembly.Memory | null} */
        this._m = null;
    }
    /** @param {WebAssembly.Memory} m */
    set(m) { this._m = m; }
    get() {
        if (!this._m) throw new Error(`${HOST_MODULE} import invoked before memory was resolved`);
        return this._m;
    }
}

/**
 * @param {Partial<import("../generated").BrowserImpls>} [user]
 * @returns {import("../generated").BrowserImpls}
 */
function mergeImpls(user) {
    const d = defaultBrowserImpls();
    const u = user ?? {};
    return {
        crypto:     u.crypto     ?? d.crypto,
        time:       u.time       ?? d.time,
        console:    u.console    ?? d.console,
        process:    u.process    ?? d.process,
        stdio:      u.stdio      ?? d.stdio,
        filesystem: u.filesystem ?? d.filesystem,
    };
}

/** @param {Partial<import("../generated").BrowserImpls>} [userImpls] */
export function createShim(userImpls) {
    const impls = mergeImpls(userImpls);
    const memBox = new MemoryBox();
    const descriptors = createDescriptorTable();
    const primitives = createPrimitives(impls, memBox, descriptors);

    /** @param {WebAssembly.Module} module */
    function linkTo(module) {
        /** @type {Set<string>} */
        const wanted = new Set();
        for (const imp of WebAssembly.Module.imports(module)) {
            if (imp.module !== HOST_MODULE) continue;
            if (!KNOWN.has(imp.name)) {
                throw new Error(
                    `wasi-p2 module imports ${HOST_MODULE}.${imp.name} but the browser shim has no binding for it`,
                );
            }
            wanted.add(imp.name);
        }
        /** @type {Record<string, Function>} */
        const bag = Object.create(null);
        for (const name of wanted) bag[name] = /** @type {Record<string, Function>} */ (primitives)[name];
        return { [HOST_MODULE]: bag };
    }

    /** @param {WebAssembly.Module | Promise<WebAssembly.Module>} moduleOrPromise */
    async function linkAndInstantiate(moduleOrPromise) {
        const module = await moduleOrPromise;
        const imports = linkTo(module);
        const instance = await WebAssembly.instantiate(module, imports);
        const memory = instance.exports.memory;
        if (!(memory instanceof WebAssembly.Memory)) {
            throw new Error("wasi-p2 module does not export 'memory'");
        }
        memBox.set(memory);
        return instance;
    }

    return {
        impls,
        primitives,
        descriptors,
        linkTo,
        linkAndInstantiate,
        /** @param {WebAssembly.Memory} memory */
        _setMemory(memory) { memBox.set(memory); },
    };
}

export { ExitTrap, HOST_MODULE, KNOWN_PRIMITIVES };
