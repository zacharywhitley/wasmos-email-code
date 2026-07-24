// Load + drive runtime-guest.wasm using the layer-1 wasmcm-host-shim.
// Runtime-guest is the wasm-cm CM implementation compiled to wasm; its
// exports (wasmcm_parse_v2, wasmcm_instantiate_v2, wasmcm_call_export_v2,
// wasmcm_alloc, wasmcm_free, memory) are the surface component_runtime.mjs
// drives to satisfy compile/instantiate/invoke.

import { createCoreEngineShim } from "@tegmentum/wasmcm-host-shim";

/**
 * Instantiate runtime-guest from raw wasm bytes. Returns
 * { instance, shim, ex } where ex is the guest's exports and shim is the
 * wasmcm:host/core-engine JS satisfier the guest imports.
 */
export async function bootRuntimeGuest(runtimeGuestBytes, capabilities) {
    const module = await WebAssembly.compile(runtimeGuestBytes);
    const shim = createCoreEngineShim(capabilities);
    const instance = await shim.linkAndInstantiate(module);
    return { instance, shim, ex: instance.exports };
}

/**
 * Allocator/dispatcher wrapper. Assumes wasmcm_alloc, wasmcm_free,
 * wasmcm_parse_v2, wasmcm_instantiate_v2, wasmcm_call_export_v2, and
 * `memory` are exported. Throws at construction time otherwise.
 */
export class RuntimeGuest {
    constructor({ ex }) {
        const need = [
            "wasmcm_alloc", "wasmcm_free", "wasmcm_parse_v2",
            "wasmcm_instantiate_v2", "wasmcm_call_export_v2", "memory",
        ];
        for (const n of need) {
            if (typeof ex[n] === "undefined") {
                throw new Error(`runtime-guest missing export: ${n}`);
            }
        }
        this.ex = ex;
    }

    memory() { return this.ex.memory; }
    dv() { return new DataView(this.ex.memory.buffer); }

    alloc(size, align = 4) {
        return this.ex.wasmcm_alloc(size >>> 0, align >>> 0) >>> 0;
    }

    free(ptr, size) {
        if (ptr === 0) return;
        this.ex.wasmcm_free(ptr >>> 0, size >>> 0);
    }

    writeBytes(ptr, bytes) {
        new Uint8Array(this.ex.memory.buffer, ptr, bytes.byteLength).set(bytes);
    }

    readBytes(ptr, len) {
        return new Uint8Array(this.ex.memory.buffer, ptr, len).slice();
    }

    /**
     * Parse component bytes via wasmcm_parse_v2.
     * Returns component handle (u32) or throws with err_tag detail.
     */
    parseComponent(bytes) {
        const errPtr = this.alloc(16, 4);
        try {
            const bytesLen = bytes.byteLength;
            const bytePtr = this.alloc(Math.max(bytesLen, 1), 1);
            try {
                this.writeBytes(bytePtr, bytes);
                const handle = this.ex.wasmcm_parse_v2(bytePtr, bytesLen, errPtr) >>> 0;
                if (handle === 0) {
                    const tag = this.dv().getUint32(errPtr, true);
                    throw new Error(`wasmcm_parse_v2 failed with errTag=${tag}`);
                }
                return handle;
            } finally {
                this.free(bytePtr, bytesLen);
            }
        } finally {
            this.free(errPtr, 16);
        }
    }

    /**
     * Instantiate a parsed component via wasmcm_instantiate_v2.
     * Returns instance handle (u32) or throws.
     */
    instantiate(componentHandle) {
        const errPtr = this.alloc(16, 4);
        try {
            const inst = this.ex.wasmcm_instantiate_v2(componentHandle >>> 0, errPtr) >>> 0;
            if (inst === 0) {
                const tag = this.dv().getUint32(errPtr, true);
                throw new Error(`wasmcm_instantiate_v2 failed with errTag=${tag}`);
            }
            return inst;
        } finally {
            this.free(errPtr, 16);
        }
    }

    /**
     * Invoke an export via wasmcm_call_export_v2. args must be an already-encoded
     * runtime-guest arg frame (or empty buffer for no-args). Returns
     * decoded result-frame bytes as Uint8Array (or empty on success-no-result).
     */
    callExport(instanceHandle, exportName, argFrame) {
        const errPtr = this.alloc(16, 4);
        const nameBytes = new TextEncoder().encode(exportName);
        const namePtr = this.alloc(Math.max(nameBytes.byteLength, 1), 1);
        this.writeBytes(namePtr, nameBytes);
        const hasArgs = argFrame.byteLength > 0;
        const argPtr = hasArgs ? this.alloc(argFrame.byteLength, 8) : 0;
        if (hasArgs) this.writeBytes(argPtr, argFrame);
        try {
            const resPtr = this.ex.wasmcm_call_export_v2(
                instanceHandle >>> 0,
                namePtr, nameBytes.byteLength,
                argPtr, argFrame.byteLength,
                errPtr,
            ) >>> 0;
            const errTag = this.dv().getUint32(errPtr, true);
            if (resPtr === 0 && errTag !== 0) {
                throw new Error(`wasmcm_call_export_v2 failed with errTag=${errTag}`);
            }
            if (resPtr === 0) return new Uint8Array(0);
            const total = this.dv().getUint32(resPtr, true);
            const out = this.readBytes(resPtr, total);
            this.free(resPtr, total);
            return out;
        } finally {
            if (argPtr !== 0) this.free(argPtr, argFrame.byteLength);
            this.free(namePtr, nameBytes.byteLength);
            this.free(errPtr, 16);
        }
    }
}
