import { createPrimitives, KNOWN_PRIMITIVES } from "./primitives.mjs";
import { createDescriptorTable } from "./descriptor-table.mjs";
import {
    defaultCrypto,
    defaultTime,
    defaultConsole,
    defaultProcess,
    defaultFs,
} from "./default-impls.mjs";
import { ExitTrap } from "./errors.mjs";

const HOST_MODULE = "wasip2_host";
const KNOWN = new Set(KNOWN_PRIMITIVES);

class MemoryBox {
    constructor() { this._m = null; }
    set(m) { this._m = m; }
    get() {
        if (!this._m) throw new Error(`${HOST_MODULE} import invoked before memory was resolved`);
        return this._m;
    }
}

function mergeImpls(user) {
    const u = user ?? {};
    return {
        crypto: u.crypto ?? defaultCrypto(),
        time: u.time ?? defaultTime(),
        console: u.console ?? defaultConsole(),
        process: { ...defaultProcess(), ...(u.process ?? {}) },
        fs: u.fs ?? defaultFs(),
        preopens: u.preopens ?? [],
    };
}

export function createShim(userImpls) {
    const impls = mergeImpls(userImpls);
    const memBox = new MemoryBox();
    const descriptors = createDescriptorTable();
    const primitives = createPrimitives(impls, memBox, descriptors);

    function linkTo(module) {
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
        const bag = Object.create(null);
        for (const name of wanted) bag[name] = primitives[name];
        return { [HOST_MODULE]: bag };
    }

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
        _setMemory(memory) { memBox.set(memory); },
    };
}

export { ExitTrap, HOST_MODULE, KNOWN_PRIMITIVES };
