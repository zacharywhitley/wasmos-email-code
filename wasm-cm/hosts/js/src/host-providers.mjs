/**
 * Host-provider registry — ADR-006 embedder-callbacks/host-call dispatch.
 *
 * A HostProvider represents a host-implemented WIT interface. Guest wasm
 * (via wasmcm_host_call) invokes it by (provider-handle, func-idx, argsBytes).
 * Dispatch signature is bytes → bytes per ADR-006; typed convenience is a
 * follow-up layer.
 */

export class HostProvider {
    constructor(interfaceName, numFuncs, dispatch) {
        if (typeof interfaceName !== "string" || interfaceName.length === 0) {
            throw new TypeError("HostProvider: interfaceName must be a non-empty string");
        }
        if (!Number.isInteger(numFuncs) || numFuncs < 0) {
            throw new TypeError("HostProvider: numFuncs must be a non-negative integer");
        }
        if (typeof dispatch !== "function") {
            throw new TypeError("HostProvider: dispatch must be a function");
        }
        this.interfaceName = interfaceName;
        this.numFuncs = numFuncs;
        this.dispatch = dispatch;
    }
}

export function createProviderRegistry() {
    const providers = new Map();
    let nextHandle = 1;

    return {
        register(provider) {
            if (!(provider instanceof HostProvider)) {
                throw new TypeError("register: expected a HostProvider instance");
            }
            const handle = nextHandle++;
            providers.set(handle, provider);
            return handle;
        },
        lookup(handle) {
            if (handle === 0 || !Number.isInteger(handle)) return null;
            return providers.get(handle) ?? null;
        },
        dispatch(handle, funcIdx, argsBytes) {
            const p = this.lookup(handle);
            if (!p) return { err: `invalid provider handle ${handle}` };
            if (funcIdx >= p.numFuncs) {
                return { err: `func-idx ${funcIdx} out of bounds for ${p.interfaceName} (num-funcs=${p.numFuncs})` };
            }
            try {
                const r = p.dispatch(funcIdx, argsBytes);
                if (r && typeof r === "object" && (r.ok instanceof Uint8Array || typeof r.err === "string")) {
                    return r;
                }
                return { err: `provider ${p.interfaceName} returned malformed result` };
            } catch (e) {
                return { err: String(e?.message ?? e) };
            }
        },
        unregister(handle) {
            return providers.delete(handle);
        },
        size() {
            return providers.size;
        },
    };
}

/** Host-safe defaults for the ADR-006 embedder-callbacks primitives.
 *  Not wired to any runtime-guest wire import today — staged for when
 *  runtime-guest exposes now-monotonic-ns / read-random externs. */
export function defaultEmbedderCallbacks() {
    return {
        nowMonotonicNs() {
            return BigInt(Math.round(performance.now() * 1_000_000));
        },
        readRandom(len) {
            if (len === 0) return new Uint8Array(0);
            const buf = new Uint8Array(len);
            globalThis.crypto.getRandomValues(buf);
            return buf;
        },
    };
}
