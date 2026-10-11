// §3.3 make_uniform: mapped range is null — Node+WebGPU repro
//
// Hypothesis (per docs/backlog-trigger-register.md §3.3): the JS-host
// implementation of `browser:webgpu-ext/buffer-mapped-range.get-mapped-range`
// isn't honouring `mappedAtCreation=true`'s spec-mapped initial state.
//
// The failing sequence (ExecuTorch's WebGPUUtils::make_uniform):
//   1. createBuffer({mappedAtCreation:true, size:16, usage:Uniform|CopyDst})
//   2. getMappedRange(0, 16)  → returns null → "mapped range is null" throw
//
// Test whether that fails at the *raw JS* WebGPU layer (proving the
// JS side is fine and the bug is in the WIT bridge) or at the JS layer
// itself (proving the bug is upstream of the bridge).

import { create as createWebGpu, globals } from '/Users/zacharywhitley/git/cognition/web/node_modules/webgpu/index.js';
// Node webgpu package: `create([])` returns a navigator.gpu-shaped
// object directly (per cognition's webgpu-host-impl.js:createWebGpuHostImpl).
const gpu = createWebGpu([]);
const { GPUBufferUsage } = globals;

async function main() {
    const adapter = await gpu.requestAdapter();
    if (!adapter) {
        console.error('no adapter');
        process.exit(1);
    }
    const device = await adapter.requestDevice();
    console.log('device:', device.constructor.name);

    // Reproduce the exact ExecuTorch make_uniform sequence.
    const desc = {
        size: 16,
        usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
        mappedAtCreation: true,
    };
    console.log('createBuffer with:', JSON.stringify(desc));
    const buf = device.createBuffer(desc);
    console.log('buf created:', buf.constructor.name, 'size=', buf.size, 'mapState=', buf.mapState);

    const range = buf.getMappedRange(0, 16);
    console.log('getMappedRange returned:',
        range ? `ArrayBuffer(byteLength=${range.byteLength})` : 'null');
    if (!range) {
        console.error('FAILURE reproduced at raw JS layer — bug is upstream of the WIT bridge');
        process.exit(2);
    }
    console.log('SUCCESS at raw JS layer — bug lives in the WIT bridge (not native WebGPU)');
    new Uint32Array(range)[0] = 42;
    buf.unmap();
    buf.destroy();
    console.log('cleanup OK');
}

main().catch(e => { console.error('ERROR:', e); process.exit(3); });
