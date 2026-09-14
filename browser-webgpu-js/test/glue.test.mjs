// Regression harness for @tegmentum/browser-webgpu-js.
//
// Drives every WIT method through makeWebgpuImpls with a mock
// navigator.gpu, asserting that the marshalling side (flag → bitmask,
// variant → per-tag branch, enum name remap, resource wrap/unwrap,
// option<u64> → JS number | undefined) round-trips correctly. Runs
// under Node's built-in test runner — no npm deps.
//
//   node --test test/glue.test.mjs
//
// Adding a WIT method:
//   1. Add a wrapper method in ../src/webgpu.mjs.
//   2. Register the resource / update the Impls-bag key here.
//   3. Add a case below that calls the method and asserts on
//      { navigator/document/fakeDevice }-recorded arguments via `log`.

import { test } from 'node:test'
import assert from 'node:assert/strict'
import { makeWebgpuImpls } from '../src/webgpu.mjs'
import { makeMock } from './webgpu-mock.mjs'

// Some WIT-side records reference resources by their wrapper class;
// the tests need small helpers to reach through to the mock JS object.
function unwrap(w, key) { return w[key] }

// v0.8: request-device now takes a descriptor. Use this constant to keep
// the test bodies focused on their specific assertion.
const EMPTY_DEV_DESC = { requiredFeatures: [], requiredLimits: undefined }

// Convenience: build the Impls bag + return the top-level entry helpers.
function setup() {
  const mock = makeMock()
  const impls = makeWebgpuImpls({ document: mock.document, navigator: mock.navigator })
  const gpu = impls['browser:webgpu/gpu@0.9.0']
  return { mock, impls, gpu }
}

// ---- v0.1 triangle path ---------------------------------------------

test('v0.1 request-adapter → adapter → request-device → device chain', async () => {
  const { mock, gpu } = setup()
  const adapter = await gpu.requestAdapter({ powerPreference: 'high-performance', forceFallbackAdapter: false })
  assert.ok(adapter, 'adapter returned')
  const dev = await adapter.requestDevice(EMPTY_DEV_DESC)
  assert.equal(dev.tag, 'ok', 'device request returned Ok')
  assert.equal(mock.log[0].op, 'requestAdapter')
  assert.equal(mock.log[0].args[0].powerPreference, 'high-performance')
})

test('v0.1 preferred-canvas-format returns the mock string', () => {
  const { gpu } = setup()
  assert.equal(gpu.preferredCanvasFormat(), 'bgra8unorm')
})

test('v0.1 create-shader-module returns Ok wrapping mock module', async () => {
  const { gpu } = setup()
  const adapter = await gpu.requestAdapter({ forceFallbackAdapter: false })
  const dev = (await adapter.requestDevice(EMPTY_DEV_DESC)).val
  const sm = dev.createShaderModule('@vertex fn vs(){}')
  assert.equal(sm.tag, 'ok')
  assert.ok(sm.val._module)
})

test('v0.1 canvas get-context → configure → get-current-texture', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const ctx = dev.getCanvasContext('#screen')
  assert.ok(ctx, 'context returned for #screen')
  ctx.configure({ device: dev, format: 'bgra8unorm', alphaMode: 'opaque', presentMode: undefined })
  const tex = ctx.getCurrentTexture()
  assert.ok(tex._texture)
  const view = tex.createView(undefined)
  assert.equal(view._view.__view, 'swap-view')
  // Non-canvas selector returns undefined.
  assert.equal(dev.getCanvasContext('#missing'), undefined)
})

// ---- v0.2 buffers ----------------------------------------------------

test('v0.2 create-buffer marshals u64 size + flag bits', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const r = dev.createBuffer({
    size: 1024n, // bigint → mock sees Number(1024)
    usage: { vertex: true, copyDst: true },
    mappedAtCreation: false,
  })
  assert.equal(r.tag, 'ok')
  // The underlying GPUBuffer sees the numeric bitmask (WebGPU's shape);
  // the wrapper's usage() reconstitutes flags via buffer_usageBitsToFlags.
  assert.equal(r.val._buffer.size, 1024, 'size lowered to number')
  assert.equal(r.val._buffer.usage, 0x20 | 0x08, 'vertex|copyDst bits')
  assert.equal(r.val.size(), 1024n, 'wrapper size() lifts back to bigint')
  const flags = r.val.usage()
  assert.equal(flags.vertex, true)
  assert.equal(flags.copyDst, true)
  assert.equal(flags.uniform, undefined, 'unset flags not on the object')
})

test('v0.2 mapped-range read/write bounds-check', async () => {
  const { gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const buf = dev.createBuffer({
    size: 16n, usage: { mapWrite: true }, mappedAtCreation: true,
  }).val
  const rangeR = buf.getMappedRange(0n, 16n)
  assert.equal(rangeR.tag, 'ok')
  const mr = rangeR.val
  assert.equal(mr.byteSize(), 16n)
  const okWrite = mr.write(0n, new Uint8Array([1, 2, 3, 4]))
  assert.equal(okWrite.tag, 'ok', 'in-bounds write succeeds')
  const overflow = mr.write(14n, new Uint8Array([9, 9, 9, 9]))
  assert.equal(overflow.tag, 'err', 'overflow returns validation error')
  assert.equal(overflow.val.tag, 'validation')
  assert.match(overflow.val.val, /overflow/)
})

// ---- v0.3 bind groups + explicit layouts ----------------------------

test('v0.3 bind-group-layout marshals shader-stage flags + binding-type variant', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const bgl = dev.createBindGroupLayout({
    entries: [
      {
        binding: 0,
        visibility: { vertex: true, fragment: true },
        ty: { tag: 'buffer', val: { type: 'uniform', hasDynamicOffset: false } },
      },
      {
        binding: 1,
        visibility: { fragment: true },
        ty: { tag: 'texture', val: { sampleType: 'float', viewDimension: 'd2', multisampled: false } },
      },
    ],
  })
  assert.equal(bgl.tag, 'ok')
  const call = mock.log.find((e) => e.op === 'createBindGroupLayout')
  const entries = call.args[0].entries
  assert.equal(entries[0].visibility, 0x1 | 0x2, 'shader-stage vertex|fragment → 0x3')
  assert.equal(entries[0].buffer.type, 'uniform')
  assert.equal(entries[1].visibility, 0x2, 'fragment-only → 0x2')
  assert.equal(entries[1].texture.viewDimension, '2d', 'WIT d2 → spec 2d')
})

test('v0.3 pipeline-layout-option variant threads through', async () => {
  const { gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const bgl = dev.createBindGroupLayout({ entries: [] }).val
  const pl = dev.createPipelineLayout([bgl])
  assert.equal(pl.tag, 'ok')
  const shader = dev.createShaderModule('x').val
  const pipe = dev.createRenderPipeline({
    layout: { tag: 'explicit', val: pl.val },
    vertex: { module: shader, entryPoint: 'vs', buffers: [] },
    fragment: {
      module: shader, entryPoint: 'fs',
      targets: [{
        format: 'bgra8unorm', blend: undefined,
        writeMask: { red: true, green: true, blue: true, alpha: true },
      }],
    },
    primitive: {
      topology: 'triangle-list', stripIndexFormat: undefined,
      frontFace: 'ccw', cullMode: 'none',
    },
    depthStencil: undefined,
    multisample: undefined,
  })
  assert.equal(pipe.tag, 'ok', 'explicit layout pipeline builds')
})

// ---- v0.4 vertex/index buffers --------------------------------------

test('v0.4 vertex-format rgb10a2-unorm gets remapped to spec name', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const shader = dev.createShaderModule('x').val
  dev.createRenderPipeline({
    layout: { tag: 'auto' },
    vertex: {
      module: shader, entryPoint: 'vs',
      buffers: [{
        arrayStride: 16n, stepMode: 'vertex',
        attributes: [{ format: 'rgb10a2-unorm', offset: 0n, shaderLocation: 0 }],
      }],
    },
    fragment: {
      module: shader, entryPoint: 'fs',
      targets: [{
        format: 'bgra8unorm', blend: undefined,
        writeMask: { red: true, green: true, blue: true, alpha: true },
      }],
    },
    primitive: { topology: 'triangle-list', stripIndexFormat: undefined, frontFace: 'ccw', cullMode: 'none' },
    depthStencil: undefined, multisample: undefined,
  })
  const call = mock.log.find((e) => e.op === 'createRenderPipeline')
  assert.equal(
    call.args[0].vertex.buffers[0].attributes[0].format,
    'unorm10-10-10-2',
    'WIT rgb10a2-unorm → spec unorm10-10-10-2',
  )
})

// ---- v0.5 textures + samplers ---------------------------------------

test('v0.5 create-texture marshals texture-usage flag bits', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const r = dev.createTexture({
    size: { width: 256, height: 256, depthOrArrayLayers: 1 },
    mipLevelCount: 1, sampleCount: 1, dimension: 'd2',
    format: 'rgba8unorm',
    usage: { textureBinding: true, copyDst: true },
    viewFormats: [],
  })
  assert.equal(r.tag, 'ok')
  const call = mock.log.find((e) => e.op === 'createTexture')
  assert.equal(call.args[0].usage, 0x04 | 0x02, 'textureBinding|copyDst bits')
  assert.equal(call.args[0].dimension, '2d')
})

test('v0.5 create-sampler passes optional compare through', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  dev.createSampler({
    addressModeU: 'clamp-to-edge', addressModeV: 'clamp-to-edge', addressModeW: 'clamp-to-edge',
    magFilter: 'linear', minFilter: 'linear', mipmapFilter: 'linear',
    lodMinClamp: 0, lodMaxClamp: 32,
    compare: 'less-equal', maxAnisotropy: 1,
  })
  const call = mock.log.find((e) => e.op === 'createSampler')
  assert.equal(call.args[0].compare, 'less-equal', 'compare threaded through')
})

// ---- v0.6 depth/stencil + blend + color-write ------------------------

test('v0.6 color-write-mask flags → bitmask', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const shader = dev.createShaderModule('x').val
  dev.createRenderPipeline({
    layout: { tag: 'auto' },
    vertex: { module: shader, entryPoint: 'vs', buffers: [] },
    fragment: {
      module: shader, entryPoint: 'fs',
      targets: [{
        format: 'bgra8unorm', blend: undefined,
        writeMask: { red: true, green: false, blue: true, alpha: false },
      }],
    },
    primitive: { topology: 'triangle-list', stripIndexFormat: undefined, frontFace: 'ccw', cullMode: 'none' },
    depthStencil: undefined, multisample: undefined,
  })
  const call = mock.log.find((e) => e.op === 'createRenderPipeline')
  // red=0x1, blue=0x4 → 0x5
  assert.equal(call.args[0].fragment.targets[0].writeMask, 0x5, 'RGBA mask R+B')
})

test('v0.6 depth-stencil-state threads through with nested stencil-face-state', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const shader = dev.createShaderModule('x').val
  const stencilFace = { compare: 'always', failOp: 'keep', depthFailOp: 'keep', passOp: 'keep' }
  dev.createRenderPipeline({
    layout: { tag: 'auto' },
    vertex: { module: shader, entryPoint: 'vs', buffers: [] },
    fragment: {
      module: shader, entryPoint: 'fs',
      targets: [{
        format: 'bgra8unorm', blend: undefined,
        writeMask: { red: true, green: true, blue: true, alpha: true },
      }],
    },
    primitive: { topology: 'triangle-list', stripIndexFormat: undefined, frontFace: 'ccw', cullMode: 'back' },
    depthStencil: {
      format: 'depth24plus', depthWriteEnabled: true, depthCompare: 'less',
      stencilFront: stencilFace, stencilBack: stencilFace,
      stencilReadMask: 0xff, stencilWriteMask: 0xff,
      depthBias: 0, depthBiasSlopeScale: 0, depthBiasClamp: 0,
    },
    multisample: undefined,
  })
  const call = mock.log.find((e) => e.op === 'createRenderPipeline')
  assert.equal(call.args[0].depthStencil.format, 'depth24plus')
  assert.equal(call.args[0].depthStencil.depthCompare, 'less')
  assert.equal(call.args[0].depthStencil.stencilFront.compare, 'always')
  assert.equal(call.args[0].primitive.cullMode, 'back')
})

// ---- v0.7 compute + render bundles ----------------------------------

test('v0.7 compute pipeline + dispatch-workgroups', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const shader = dev.createShaderModule('@compute @workgroup_size(64) fn cs(){}').val
  const cp = dev.createComputePipeline({
    layout: { tag: 'auto' },
    compute: { module: shader, entryPoint: 'cs' },
  })
  assert.equal(cp.tag, 'ok')
  const enc = dev.createCommandEncoder()
  const pass = enc.beginComputePass()
  pass.setPipeline(cp.val)
  pass.dispatchWorkgroups(8, 4, 2)
  pass.end()
  const cmd = enc.finish()
  dev.submit([cmd])
  assert.deepEqual(
    mock.log.find((e) => e.op === 'cpDispatchWorkgroups').args,
    [8, 4, 2],
  )
  assert.equal(mock.log.find((e) => e.op === 'queueSubmit').args[0], 1)
})

test('v0.7 render-bundle-encoder → finish → execute-bundles', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const rbe = dev.createRenderBundleEncoder({
    colorFormats: ['bgra8unorm'],
    depthStencilFormat: undefined,
    sampleCount: 1,
    depthReadOnly: false,
    stencilReadOnly: false,
  })
  assert.equal(rbe.tag, 'ok')
  const bundle = rbe.val.finish()
  const enc = dev.createCommandEncoder()
  const ctx = dev.getCanvasContext('#screen')
  ctx.configure({ device: dev, format: 'bgra8unorm', alphaMode: 'opaque', presentMode: undefined })
  const tex = ctx.getCurrentTexture()
  const view = tex.createView(undefined)
  const pass = enc.beginRenderPass({
    colorAttachments: [{
      view, loadOp: 'clear', storeOp: 'store',
      clearValue: { r: 0, g: 0, b: 0, a: 1 },
    }],
    depthStencilAttachment: undefined,
  })
  pass.executeBundles([bundle])
  pass.end()
  const bundleCall = mock.log.find((e) => e.op === 'rpExecuteBundles')
  assert.equal(bundleCall.args[0], 1, 'one bundle handed to executeBundles')
})

// ---- v0.8 polish batch -----------------------------------------------

test('v0.9 request-device threads required-features + full limits record', async () => {
  const { mock, gpu } = setup()
  const adapter = await gpu.requestAdapter({ forceFallbackAdapter: false })
  const r = await adapter.requestDevice({
    requiredFeatures: ['depth-clip-control', 'timestamp-query'],
    requiredLimits: {
      // v0.9: WIT field naming — `dimension1d` (segment starts with alpha).
      maxTextureDimension1d: 8192,
      maxTextureDimension2d: 8192,
      maxTextureDimension3d: 2048,
      maxTextureArrayLayers: 256,
      maxBindGroups: 4,
      maxUniformBufferBindingSize: 65536n,
      maxStorageBufferBindingSize: 134217728n,
      maxVertexBuffers: 8,
      maxVertexAttributes: 16,
      maxComputeWorkgroupSizeX: 256,
      maxComputeWorkgroupSizeY: 256,
      maxComputeWorkgroupSizeZ: 64,
      maxComputeWorkgroupsPerDimension: 65535,
      // Other fields left undefined → dropped from the spec dict so
      // the host applies its default (0 would clamp).
    },
  })
  assert.equal(r.tag, 'ok')
  const call = mock.log.find((e) => e.op === 'requestDevice')
  assert.deepEqual(call.args[0].requiredFeatures, ['depth-clip-control', 'timestamp-query'])
  // Field-name remap: WIT `dimension1d` → spec camelCase `Dimension1D`.
  assert.equal(call.args[0].requiredLimits.maxTextureDimension1D, 8192)
  assert.equal(call.args[0].requiredLimits.maxTextureDimension2D, 8192)
  assert.equal(call.args[0].requiredLimits.maxUniformBufferBindingSize, 65536, 'bigint lowered to number')
  // dropZero: undefined / 0 fields never reach the spec dict.
  assert.equal('maxBufferSize' in call.args[0].requiredLimits, false, 'unset field dropped')
})

test('v0.8/v0.9 adapter.info returns spec fields with "" / default fallbacks', async () => {
  const { gpu } = setup()
  const adapter = await gpu.requestAdapter({ forceFallbackAdapter: false })
  const info = adapter.info()
  // Mock adapter has no info field; helper substitutes empty strings.
  assert.equal(info.vendor, '')
  assert.equal(info.architecture, '')
  assert.equal(info.device, '')
  assert.equal(info.description, '')
  // v0.9 additions default to the "unknown" bucket + 0 ids.
  assert.equal(info.backendType, 'undefined')
  assert.equal(info.adapterType, 'unknown')
  assert.equal(info.vendorId, 0)
  assert.equal(info.deviceId, 0)
})

// ---- v0.9 introspection ---------------------------------------------

test('v0.9 adapter.get-info returns the full 8-field record', async () => {
  const { mock, gpu } = setup()
  // Populate the mock adapter's info with a Dawn-shaped record.
  const adapter = await gpu.requestAdapter({ forceFallbackAdapter: false })
  adapter._adapter.info = {
    vendor: 'apple', architecture: 'apple-family7',
    device: 'apple m2', description: 'Apple M2',
    backendType: 'metal', adapterType: 'integrated-gpu',
    vendorId: 0x106b, deviceId: 0x1234,
  }
  const info = adapter.getInfo()
  assert.equal(info.vendor, 'apple')
  assert.equal(info.backendType, 'metal')
  assert.equal(info.adapterType, 'integrated-gpu')
  assert.equal(info.vendorId, 0x106b)
  assert.equal(info.deviceId, 0x1234)
})

test('v0.9 adapter.get-info remaps spec "null" backend → WIT null-backend', async () => {
  const { gpu } = setup()
  const adapter = await gpu.requestAdapter({ forceFallbackAdapter: false })
  adapter._adapter.info = { backendType: 'null' }
  assert.equal(adapter.getInfo().backendType, 'null-backend')
})

test('v0.9 adapter.get-features enumerates the adapter features set', async () => {
  const { gpu } = setup()
  const adapter = await gpu.requestAdapter({ forceFallbackAdapter: false })
  adapter._adapter.features = new Set([
    'depth-clip-control', 'texture-compression-bc',
    'texture-compression-bc-sliced-3d', // → sliced3d via featureNameFromJs
  ])
  const features = adapter.getFeatures()
  assert.ok(features.includes('depth-clip-control'))
  assert.ok(features.includes('texture-compression-bc'))
  assert.ok(features.includes('texture-compression-bc-sliced3d'),
    'spec sliced-3d remapped to WIT sliced3d')
})

test('v0.9 adapter.get-limits marshals numeric + u64 fields', async () => {
  const { gpu } = setup()
  const adapter = await gpu.requestAdapter({ forceFallbackAdapter: false })
  adapter._adapter.limits = {
    maxTextureDimension1D: 8192,
    maxTextureDimension2D: 8192,
    maxTextureDimension3D: 2048,
    maxUniformBufferBindingSize: 65536,
    maxStorageBufferBindingSize: 134217728,
    maxBufferSize: 268435456,
    maxComputeWorkgroupsPerDimension: 65535,
  }
  const limits = adapter.getLimits()
  assert.equal(limits.maxTextureDimension1d, 8192)
  assert.equal(limits.maxTextureDimension2d, 8192)
  assert.equal(limits.maxTextureDimension3d, 2048)
  assert.equal(limits.maxUniformBufferBindingSize, 65536n, 'u64 lifted to bigint')
  assert.equal(limits.maxBufferSize, 268435456n)
  assert.equal(limits.maxComputeWorkgroupsPerDimension, 65535)
  // Missing spec fields fall back to 0 / 0n.
  assert.equal(limits.maxColorAttachments, 0)
  assert.equal(limits.maxImmediateSize, 0)
})

test('v0.9 device.get-limits mirrors adapter shape but off device.limits', async () => {
  const { gpu } = setup()
  const adapter = await gpu.requestAdapter({ forceFallbackAdapter: false })
  const dev = (await adapter.requestDevice(EMPTY_DEV_DESC)).val
  dev._device.limits = {
    maxTextureDimension2D: 4096,
    maxBufferSize: 100,
  }
  const limits = dev.getLimits()
  assert.equal(limits.maxTextureDimension2d, 4096)
  assert.equal(limits.maxBufferSize, 100n)
  assert.equal(limits.maxTextureDimension1d, 0, 'unset fields = 0')
})

test('v0.8 canvas configure passes presentMode through when set', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const ctx = dev.getCanvasContext('#screen')
  ctx.configure({ device: dev, format: 'bgra8unorm', alphaMode: 'opaque', presentMode: 'mailbox' })
  const call = mock.log.find((e) => e.op === 'canvasConfigure')
  assert.equal(call.args[0].presentMode, 'mailbox')
})

test('v0.8 compressed texture-format WIT→spec astc rename', () => {
  // The remap is on the JS side — verify by hitting createTexture,
  // whose format field runs through textureFormatToJs.
  const { mock } = setup()
  const impls = makeWebgpuImpls({ document: mock.document, navigator: mock.navigator })
  const gpu = impls['browser:webgpu/gpu@0.9.0']
  return gpu.requestAdapter({ forceFallbackAdapter: false }).then(async (a) => {
    const dev = (await a.requestDevice(EMPTY_DEV_DESC)).val
    dev.createTexture({
      size: { width: 8, height: 8, depthOrArrayLayers: 1 },
      mipLevelCount: 1, sampleCount: 1, dimension: 'd2',
      format: 'astc4x4-unorm', usage: { textureBinding: true },
      viewFormats: ['astc4x4-unorm', 'bgra8unorm'],
    })
    const call = mock.log.find((e) => e.op === 'createTexture')
    assert.equal(call.args[0].format, 'astc-4x4-unorm', 'WIT astc4x4-unorm → spec astc-4x4-unorm')
    assert.deepEqual(call.args[0].viewFormats, ['astc-4x4-unorm', 'bgra8unorm'])
  })
})

test('v0.8 device.onSubmittedWorkDone returns success from mock', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  // Mock queue needs onSubmittedWorkDone; patch it in.
  dev._device.queue.onSubmittedWorkDone = async () => {}
  const status = await dev.onSubmittedWorkDone()
  assert.equal(status, 'success')
  // Failure → 'unknown' for arbitrary thrown errors.
  dev._device.queue.onSubmittedWorkDone = async () => { throw new Error('bad') }
  assert.equal(await dev.onSubmittedWorkDone(), 'unknown')
})

// ---- v0.9 render-pass geometry + debug groups + labels --------------

test('v0.9 render-pass set-viewport / set-scissor-rect / set-blend-constant', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const ctx = dev.getCanvasContext('#screen')
  ctx.configure({ device: dev, format: 'bgra8unorm', alphaMode: 'opaque', presentMode: undefined })
  const view = ctx.getCurrentTexture().createView(undefined)
  const enc = dev.createCommandEncoder()
  const pass = enc.beginRenderPass({
    colorAttachments: [{
      view, loadOp: 'clear', storeOp: 'store',
      clearValue: { r: 0, g: 0, b: 0, a: 1 },
    }],
    depthStencilAttachment: undefined,
  })
  pass.setViewport(0, 0, 640, 480, 0, 1)
  pass.setScissorRect(10, 20, 100, 200)
  pass.setBlendConstant({ r: 0.25, g: 0.5, b: 0.75, a: 1 })
  pass.pushDebugGroup('phase')
  pass.popDebugGroup()
  pass.end()
  const vp = mock.log.find((e) => e.op === 'rpSetViewport')
  assert.deepEqual(vp.args, [0, 0, 640, 480, 0, 1])
  const sc = mock.log.find((e) => e.op === 'rpSetScissorRect')
  assert.deepEqual(sc.args, [10, 20, 100, 200])
  const bc = mock.log.find((e) => e.op === 'rpSetBlendConstant')
  assert.deepEqual(bc.args[0], { r: 0.25, g: 0.5, b: 0.75, a: 1 })
  assert.equal(mock.log.find((e) => e.op === 'rpPushDebugGroup').args[0], 'phase')
  assert.ok(mock.log.find((e) => e.op === 'rpPopDebugGroup'))
})

test('v0.9 command-encoder + render-bundle-encoder debug groups', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const enc = dev.createCommandEncoder()
  enc.pushDebugGroup('outer')
  enc.popDebugGroup()
  const rbe = dev.createRenderBundleEncoder({
    colorFormats: ['bgra8unorm'], depthStencilFormat: undefined,
    sampleCount: 1, depthReadOnly: false, stencilReadOnly: false,
  }).val
  rbe.pushDebugGroup('inner')
  rbe.popDebugGroup()
  assert.equal(mock.log.find((e) => e.op === 'cePushDebugGroup').args[0], 'outer')
  assert.ok(mock.log.find((e) => e.op === 'cePopDebugGroup'))
  assert.equal(mock.log.find((e) => e.op === 'rbePushDebugGroup').args[0], 'inner')
  assert.ok(mock.log.find((e) => e.op === 'rbePopDebugGroup'))
})

test('v0.9 set-label propagates onto the JS object label field', async () => {
  const { gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  // Device + queue label (queue.set-label writes through device.queue.label).
  dev.setLabel('the-device')
  dev.setQueueLabel('the-queue')
  assert.equal(dev._device.label, 'the-device')
  assert.equal(dev._device.queue.label, 'the-queue')
  // Every resource wrapper's set-label writes through to `.label`.
  const buf = dev.createBuffer({ size: 4n, usage: { uniform: true }, mappedAtCreation: false }).val
  buf.setLabel('the-buffer')
  assert.equal(buf._buffer.label, 'the-buffer')
  const sm = dev.createShaderModule('x').val
  sm.setLabel('the-shader')
  assert.equal(sm._module.label, 'the-shader')
  const tex = dev.createTexture({
    size: { width: 8, height: 8, depthOrArrayLayers: 1 },
    mipLevelCount: 1, sampleCount: 1, dimension: 'd2',
    format: 'rgba8unorm', usage: { textureBinding: true }, viewFormats: [],
  }).val
  tex.setLabel('the-texture')
  assert.equal(tex._texture.label, 'the-texture')
  const view = tex.createView(undefined)
  view.setLabel('the-view')
  assert.equal(view._view.label, 'the-view')
  const bgl = dev.createBindGroupLayout({ entries: [] }).val
  bgl.setLabel('the-bgl')
  assert.equal(bgl._layout.label, 'the-bgl')
  const bg = dev.createBindGroup({ layout: bgl, entries: [] }).val
  bg.setLabel('the-bg')
  assert.equal(bg._group.label, 'the-bg')
  const pl = dev.createPipelineLayout([bgl]).val
  pl.setLabel('the-pl')
  assert.equal(pl._layout.label, 'the-pl')
  const samp = dev.createSampler({
    addressModeU: 'clamp-to-edge', addressModeV: 'clamp-to-edge', addressModeW: 'clamp-to-edge',
    magFilter: 'linear', minFilter: 'linear', mipmapFilter: 'linear',
    lodMinClamp: 0, lodMaxClamp: 1, compare: undefined, maxAnisotropy: 1,
  }).val
  samp.setLabel('the-sampler')
  assert.equal(samp._sampler.label, 'the-sampler')
  const cp = dev.createComputePipeline({
    layout: { tag: 'auto' }, compute: { module: sm, entryPoint: 'cs' },
  }).val
  cp.setLabel('the-compute')
  assert.equal(cp._pipeline.label, 'the-compute')
  const rp = dev.createRenderPipeline({
    layout: { tag: 'auto' },
    vertex: { module: sm, entryPoint: 'vs', buffers: [] },
    fragment: {
      module: sm, entryPoint: 'fs',
      targets: [{
        format: 'bgra8unorm', blend: undefined,
        writeMask: { red: true, green: true, blue: true, alpha: true },
      }],
    },
    primitive: { topology: 'triangle-list', stripIndexFormat: undefined, frontFace: 'ccw', cullMode: 'none' },
    depthStencil: undefined, multisample: undefined,
  }).val
  rp.setLabel('the-render')
  assert.equal(rp._pipeline.label, 'the-render')
  const enc = dev.createCommandEncoder()
  enc.setLabel('the-encoder')
  assert.equal(enc._encoder.label, 'the-encoder')
  const rbe = dev.createRenderBundleEncoder({
    colorFormats: ['bgra8unorm'], depthStencilFormat: undefined,
    sampleCount: 1, depthReadOnly: false, stencilReadOnly: false,
  }).val
  rbe.setLabel('the-rbe')
  assert.equal(rbe._encoder.label, 'the-rbe')
  const ctx = dev.getCanvasContext('#screen')
  ctx.configure({ device: dev, format: 'bgra8unorm', alphaMode: 'opaque', presentMode: undefined })
  const view2 = ctx.getCurrentTexture().createView(undefined)
  const pass = enc.beginRenderPass({
    colorAttachments: [{
      view: view2, loadOp: 'clear', storeOp: 'store',
      clearValue: { r: 0, g: 0, b: 0, a: 1 },
    }],
    depthStencilAttachment: undefined,
  })
  pass.setLabel('the-pass')
  assert.equal(pass._pass.label, 'the-pass')
})

test('v0.9 queue-write-texture threads layout options through', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const tex = dev.createTexture({
    size: { width: 64, height: 32, depthOrArrayLayers: 1 },
    mipLevelCount: 1, sampleCount: 1, dimension: 'd2',
    format: 'rgba8unorm',
    usage: { copyDst: true, textureBinding: true },
    viewFormats: [],
  }).val
  const payload = new Uint8Array(64 * 32 * 4)
  dev.queueWriteTexture(
    { texture: tex, mipLevel: 0, origin: { x: 0, y: 0, z: 0 }, aspect: 'all' },
    payload,
    0n,
    256, // bytesPerRow
    32,  // rowsPerImage
    { width: 64, height: 32, depthOrArrayLayers: 1 })
  const call = mock.log.find((e) => e.op === 'queueWriteTexture')
  assert.ok(call, 'queueWriteTexture reached the mock')
  const [mipLevel, payloadLen, offset, bpr, rpi, w, h, d] = call.args
  assert.equal(mipLevel, 0)
  assert.equal(payloadLen, 64 * 32 * 4)
  assert.equal(offset, 0)
  assert.equal(bpr, 256)
  assert.equal(rpi, 32)
  assert.equal(w, 64); assert.equal(h, 32); assert.equal(d, 1)
})

test('v0.9 queue-write-texture omits optional layout fields when undefined', async () => {
  const { mock, gpu } = setup()
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const tex = dev.createTexture({
    size: { width: 4, height: 1, depthOrArrayLayers: 1 },
    mipLevelCount: 1, sampleCount: 1, dimension: 'd2',
    format: 'rgba8unorm',
    usage: { copyDst: true },
    viewFormats: [],
  }).val
  dev.queueWriteTexture(
    { texture: tex, mipLevel: 0, origin: { x: 0, y: 0, z: 0 }, aspect: 'all' },
    new Uint8Array(16),
    0n, undefined, undefined,
    { width: 4, height: 1, depthOrArrayLayers: 1 })
  const call = mock.log.find((e) => e.op === 'queueWriteTexture')
  assert.strictEqual(call.args[3], undefined, 'bytesPerRow omitted')
  assert.strictEqual(call.args[4], undefined, 'rowsPerImage omitted')
})

// ---- Error mapping ---------------------------------------------------

test('gpu-error catches thrown GPUValidationError', async () => {
  const { navigator, document } = makeMock()
  // Poison createRenderPipeline so it throws a synthetic validation error.
  globalThis.GPUValidationError = class GPUValidationError extends Error {}
  const impls = makeWebgpuImpls({ document, navigator })
  const gpu = impls['browser:webgpu/gpu@0.9.0']
  const dev = (await (await gpu.requestAdapter({ forceFallbackAdapter: false })).requestDevice(EMPTY_DEV_DESC)).val
  const badShader = dev.createShaderModule('x').val
  // Force the mock device to throw on next createRenderPipeline.
  dev._device.createRenderPipeline = () => { throw new globalThis.GPUValidationError('bad') }
  const r = dev.createRenderPipeline({
    layout: { tag: 'auto' },
    vertex: { module: badShader, entryPoint: 'vs', buffers: [] },
    fragment: {
      module: badShader, entryPoint: 'fs',
      targets: [{
        format: 'bgra8unorm', blend: undefined,
        writeMask: { red: true, green: true, blue: true, alpha: true },
      }],
    },
    primitive: { topology: 'triangle-list', stripIndexFormat: undefined, frontFace: 'ccw', cullMode: 'none' },
    depthStencil: undefined, multisample: undefined,
  })
  assert.equal(r.tag, 'err')
  assert.equal(r.val.tag, 'validation')
  assert.equal(r.val.val, 'bad')
  delete globalThis.GPUValidationError
})
