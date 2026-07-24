import { test } from "node:test";
import assert from "node:assert/strict";

import { createPrimitives } from "../src/primitives.mjs";
import { createProviderRegistry, HostProvider } from "../src/host-providers.mjs";
import { HOST_OK, HOST_ERR_INVALID, HOST_ERR_UNSUPPORTED } from "../src/errors.mjs";

// A minimal fake wasm memory + alloc that lets wasmcm_host_call
// exercise its full path without a real runtime-guest instance.
function makeMemoryBox(pageBytes = 65536) {
    const memory = new WebAssembly.Memory({ initial: 1 });
    // Simple bump allocator starting at offset 16 (leave a gap so 0 = null).
    let bump = 16;
    return {
        memory,
        alloc(size, _align) { const p = bump; bump += size; return p; },
        free(_p, _s) { /* no-op */ },
        _reset() { bump = 16; },
    };
}

test("wasmcm_host_call with no registry returns UNSUPPORTED", () => {
    const memoryBox = makeMemoryBox();
    const { impls } = createPrimitives(memoryBox);
    // Slots for outResultsPtr / outResultsLenPtr / outErrPtr — anywhere writable.
    const outResPtr = 1024, outLenPtr = 1028, outErrPtr = 1032;
    const rc = impls.wasmcm_host_call(1, 0, 0, 0, outResPtr, outLenPtr, outErrPtr);
    assert.equal(rc, HOST_ERR_UNSUPPORTED);
});

test("wasmcm_host_call round-trip with a registered provider writes results into guest memory", () => {
    const memoryBox = makeMemoryBox();
    const providerRegistry = createProviderRegistry();

    // Provider echoes args with a 0xAA prefix byte.
    const provider = new HostProvider("iface", 3, (funcIdx, args) => {
        const out = new Uint8Array(args.length + 2);
        out[0] = 0xAA;
        out[1] = funcIdx;
        out.set(args, 2);
        return { ok: out };
    });
    const handle = providerRegistry.register(provider);

    const { impls } = createPrimitives(memoryBox, { providerRegistry });

    // Write an args frame at ptr 512, length 4.
    const memBytes = new Uint8Array(memoryBox.memory.buffer);
    memBytes.set([1, 2, 3, 4], 512);

    const outResPtr = 1024, outLenPtr = 1028, outErrPtr = 1032;
    const rc = impls.wasmcm_host_call(handle, 2, 512, 4, outResPtr, outLenPtr, outErrPtr);
    assert.equal(rc, HOST_OK);

    const dv = new DataView(memoryBox.memory.buffer);
    const bufPtr = dv.getUint32(outResPtr, true);
    const bufLen = dv.getUint32(outLenPtr, true);
    assert.equal(bufLen, 6); // prefix (2) + args (4)

    const resBytes = new Uint8Array(memoryBox.memory.buffer, bufPtr, bufLen);
    assert.deepEqual(Array.from(resBytes), [0xAA, 2, 1, 2, 3, 4]);
});

test("wasmcm_host_call with invalid handle writes err and returns INVALID", () => {
    const memoryBox = makeMemoryBox();
    const providerRegistry = createProviderRegistry();
    const { impls } = createPrimitives(memoryBox, { providerRegistry });
    const outResPtr = 1024, outLenPtr = 1028, outErrPtr = 1032;
    const rc = impls.wasmcm_host_call(99, 0, 0, 0, outResPtr, outLenPtr, outErrPtr);
    assert.equal(rc, HOST_ERR_INVALID);
    const dv = new DataView(memoryBox.memory.buffer);
    // err slot layout: writeErrSlot writes tag at outErrPtr.
    assert.equal(dv.getUint32(outErrPtr, true), HOST_ERR_INVALID);
});
