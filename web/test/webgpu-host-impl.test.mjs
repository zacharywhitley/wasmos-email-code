// M15 sub-task 15.4 smoke test — validates the `browser:webgpu@0.9.0`
// JS satisfier's plumbing end-to-end WITHOUT the wasm side.
//
// # Scope
//
// - `createWebGpuHostImpl()` instantiates against the Node `webgpu`
//   npm package.
// - `Gpu.requestAdapter({...})` → returns a real adapter (option<adapter>,
//   no result wrapper — row 1.8).
// - `Adapter.requestDevice(adapter, descriptor)` → returns a real
//   device (row 1.6).
// - Round-trip:
//     `Device.createBuffer(size=N, usage=STORAGE|COPY_SRC|COPY_DST)`,
//     `Device.queueWriteBuffer(device, buf, 0, bytes)` (row 1.1 — queue
//         methods migrated to device),
//     create a staging buffer (MAP_READ|COPY_DST),
//     `Device.createCommandEncoder(device)` (no result wrapper — row 6.5),
//     `CommandEncoder.copyBufferToBuffer(...)` (no result wrapper — row 6.3),
//     `CommandEncoder.finish(enc)` (no result wrapper — row 6.4),
//     `Device.submit(device, [cmdBuffer])` (row 1.1),
//     `Buffer.mapAsync(READ)`,
//     `Buffer.getMappedRange(...)` → mapped-range resource (row 1.2),
//     `MappedRange.read(mr, 0, N)` → Uint8Array bytes,
//     `Buffer.unmap`,
//     assert the bytes came back verbatim.
//
// # Not in scope
//
// - Compute pipeline dispatch (M15.8 covers regression at composed-
//   pipeline scale).
// - Any wasm-side code (M15.3 C bridge; M15.5/15.6 composed variants).
// - WIT canon-lower / lift plumbing (M15.7 wires the router).

import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  createWebGpuHostImpl,
  hostWebGpuImplsFrom,
} from '../src/runtime/webgpu-host-impl.js';

test('browser:webgpu JS satisfier — adapter → device → buffer round-trip', async () => {
  const host = await createWebGpuHostImpl();
  const impls = hostWebGpuImplsFrom(host);

  // Root: request-adapter — returns option<adapter> directly (no result
  // wrapper per row 1.8). On JS failure returns null (option::none).
  const adapter = await impls.Gpu.requestAdapter({
    powerPreference: 'high-performance',
    forceFallbackAdapter: false,
  });
  assert.ok(adapter, 'adapter should be non-null under the Node webgpu backend');

  // Adapter: request-device — takes a device-descriptor. `null`
  // required-limits triggers the M14 max-out echo pattern (row 6.12).
  const deviceR = await impls.Adapter.requestDevice(adapter, {
    requiredFeatures: [],
    requiredLimits: null,
  });
  assert.equal(deviceR.tag, 'ok', 'requestDevice should succeed');
  const device = deviceR.val;

  // Storage buffer with COPY_SRC + COPY_DST for the writeBuffer + copy dance.
  const N = 64; // 16 x u32
  const storageR = impls.Device.createBuffer(device, {
    size: N,
    usage: { storage: true, copySrc: true, copyDst: true },
    mappedAtCreation: false,
  });
  assert.equal(storageR.tag, 'ok', `createBuffer(storage) should succeed: ${JSON.stringify(storageR)}`);
  const storage = storageR.val;
  assert.equal(host.bufferSize(storage), BigInt(N));

  // Upload known payload via device.queue-write-buffer (row 1.1 — was
  // queue.write-buffer in host:webgpu). Returns unit; no result wrapper.
  const src = new Uint8Array(N);
  for (let i = 0; i < N; i++) src[i] = (i * 7 + 3) & 0xff;

  impls.Device.queueWriteBuffer(device, storage, 0, src);

  // Staging buffer (MAP_READ | COPY_DST) — the readback path per WIT
  // contract. Modeled explicitly to exercise the batching seams.
  const stagingR = impls.Device.createBuffer(device, {
    size: N,
    usage: { mapRead: true, copyDst: true },
    mappedAtCreation: false,
  });
  assert.equal(stagingR.tag, 'ok', 'createBuffer(staging) should succeed');
  const staging = stagingR.val;

  // Encoder → copy → finish → submit. All four calls return raw values
  // (no result wrapper) per rows 6.3–6.5.
  const enc = impls.Device.createCommandEncoder(device);
  assert.ok(enc, 'createCommandEncoder should return an encoder');

  impls.CommandEncoder.copyBufferToBuffer(enc, storage, 0, staging, 0, N);
  const cmdBuf = impls.CommandEncoder.finish(enc);
  assert.ok(cmdBuf, 'CommandEncoder.finish should return a command-buffer');

  impls.Device.submit(device, [cmdBuf]);

  // map-async → get-mapped-range → mapped-range.read → unmap.
  const mapR = await impls.Buffer.mapAsync(staging, { read: true }, 0n, BigInt(N));
  assert.equal(mapR.tag, 'ok', `mapAsync should succeed: ${JSON.stringify(mapR)}`);

  // Row 1.2: get-mapped-range returns a mapped-range resource handle;
  // callers pull bytes via mapped-range.read.
  const rangeR = impls.Buffer.getMappedRange(staging, 0n, BigInt(N));
  assert.equal(rangeR.tag, 'ok', 'getMappedRange should return a mapped-range handle');
  const mappedRange = rangeR.val;

  // mapped-range.byte-size sanity check.
  assert.equal(
    impls.MappedRange.byteSize(mappedRange),
    BigInt(N),
    'mapped-range byte-size should match requested size',
  );

  // mapped-range.read returns list<u8> (no result wrapper — spec has
  // no failure mode beyond bounds, which throws to the router).
  const readBack = impls.MappedRange.read(mappedRange, 0n, BigInt(N));
  assert.equal(readBack.byteLength, N);
  for (let i = 0; i < N; i++) {
    assert.equal(readBack[i], src[i], `byte ${i} mismatch`);
  }

  impls.Buffer.unmap(staging);
  impls.Buffer.destroy(staging);
  impls.Buffer.destroy(storage);
});

test('browser:webgpu JS satisfier — WGSL shader-module + compute-pipeline creation', async () => {
  // Complements the round-trip test above — proves the
  // shader/pipeline-layout/bind-group-layout/compute-pipeline creation
  // calls succeed against real WGSL under the new WIT shapes (rows 1.3
  // and 1.4) without dispatching.
  const host = await createWebGpuHostImpl();
  const impls = hostWebGpuImplsFrom(host);

  const adapter = await impls.Gpu.requestAdapter({});
  const device = (await impls.Adapter.requestDevice(adapter, {
    requiredFeatures: [],
    requiredLimits: null,
  })).val;

  const wgsl = `
    @group(0) @binding(0) var<storage, read_write> data: array<u32>;
    @compute @workgroup_size(1)
    fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
      data[gid.x] = data[gid.x] + 1u;
    }
  `;
  const modR = impls.Device.createShaderModule(device, wgsl);
  assert.equal(modR.tag, 'ok', `createShaderModule should succeed: ${JSON.stringify(modR)}`);

  // Row 1.4: bind-group-layout entries carry visibility (shader-stage
  // flags) + ty (binding-type variant). Buffer entries specify the
  // buffer-binding-type via ty.val.type.
  const bglR = impls.Device.createBindGroupLayout(device, {
    entries: [
      {
        binding: 0,
        visibility: { compute: true },
        ty: { tag: 'buffer', val: { type: 'storage', hasDynamicOffset: false, minBindingSize: null } },
      },
    ],
  });
  assert.equal(bglR.tag, 'ok', `createBindGroupLayout should succeed: ${JSON.stringify(bglR)}`);

  // Row 1.3: pipeline-layout is now a first-class resource; callers
  // allocate it separately, then pass as pipeline-layout-option::explicit.
  const layoutR = impls.Device.createPipelineLayout(device, [bglR.val]);
  assert.equal(layoutR.tag, 'ok', `createPipelineLayout should succeed: ${JSON.stringify(layoutR)}`);

  const pipeR = impls.Device.createComputePipeline(device, {
    compute: { module: modR.val, entryPoint: 'main' },
    layout: { tag: 'explicit', val: layoutR.val },
  });
  assert.equal(pipeR.tag, 'ok', `createComputePipeline should succeed: ${JSON.stringify(pipeR)}`);
});

test('browser:webgpu JS satisfier — adapter.info + preferred-canvas-format + on-submitted-work-done', async () => {
  // v0.8 additions (rows 4a/4b): adapter-info, preferred-canvas-format,
  // device.on-submitted-work-done. Not exercised by cognition's compute
  // path but must be present in the satisfier so the router can wire
  // them.
  const host = await createWebGpuHostImpl();
  const impls = hostWebGpuImplsFrom(host);

  const adapter = await impls.Gpu.requestAdapter({});
  assert.ok(adapter);

  const info = impls.Adapter.info(adapter);
  assert.equal(typeof info.vendor, 'string');
  assert.equal(typeof info.architecture, 'string');
  assert.equal(typeof info.device, 'string');
  assert.equal(typeof info.description, 'string');

  const fmt = impls.Gpu.preferredCanvasFormat();
  assert.equal(typeof fmt, 'string');
  assert.ok(fmt.length > 0, 'preferredCanvasFormat returns a texture-format string');

  const deviceR = await impls.Adapter.requestDevice(adapter, {
    requiredFeatures: [],
    requiredLimits: null,
  });
  const device = deviceR.val;

  const status = await impls.Device.onSubmittedWorkDone(device);
  assert.ok(
    status === 'success' || status === 'error' || status === 'unknown',
    `onSubmittedWorkDone returned unexpected status: ${status}`,
  );
});
