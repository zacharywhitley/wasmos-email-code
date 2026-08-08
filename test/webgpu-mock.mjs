// Minimal `navigator.gpu` mock that records every call and returns
// enough state for makeWebgpuImpls to walk the whole triangle-plus-
// bindings-plus-textures path without needing a real GPU. Every mock
// object is a plain JS object satisfying the spec-shaped surface
// makeWebgpuImpls actually reaches for.
//
// Global side-effects: none — everything hangs off the returned
// { document, navigator, log } bundle. Tests instantiate a fresh mock
// per case.

export function makeMock() {
  const log = []
  const record = (op, ...args) => { log.push({ op, args }) }

  // Fake GPUBuffer — enough surface for the buffer & mapped-range paths.
  const makeBuffer = ({ size, usage, mappedAtCreation }) => {
    const ab = new ArrayBuffer(Number(size))
    let mapped = mappedAtCreation
    return {
      size: Number(size),
      usage,
      async mapAsync(mode, offset, sizeArg) {
        record('mapAsync', mode, offset, sizeArg)
        mapped = true
      },
      getMappedRange(offset = 0, sizeArg) {
        record('getMappedRange', offset, sizeArg)
        if (!mapped) throw new Error('not mapped')
        return sizeArg === undefined ? ab.slice(offset) : ab.slice(offset, offset + sizeArg)
      },
      unmap() { record('unmap'); mapped = false },
      destroy() { record('bufferDestroy') },
    }
  }

  const fakeDevice = {
    createShaderModule({ code }) {
      record('createShaderModule', code)
      return { __shader: code }
    },
    createRenderPipeline(desc) {
      record('createRenderPipeline', desc)
      return { __pipeline: 'render', desc }
    },
    createComputePipeline(desc) {
      record('createComputePipeline', desc)
      return { __pipeline: 'compute', desc }
    },
    createCommandEncoder() {
      record('createCommandEncoder')
      return {
        beginRenderPass(desc) {
          record('beginRenderPass', desc)
          const enc = {
            setPipeline(p) { record('rpSetPipeline', p.__pipeline) },
            setBindGroup(...args) { record('rpSetBindGroup', ...args) },
            setVertexBuffer(...args) { record('rpSetVertexBuffer', ...args) },
            setIndexBuffer(...args) { record('rpSetIndexBuffer', ...args) },
            draw(...args) { record('rpDraw', ...args) },
            drawIndexed(...args) { record('rpDrawIndexed', ...args) },
            executeBundles(bundles) { record('rpExecuteBundles', bundles.length) },
            end() { record('rpEnd') },
            // v0.9 additions
            setViewport(...args) { record('rpSetViewport', ...args) },
            setScissorRect(...args) { record('rpSetScissorRect', ...args) },
            setBlendConstant(color) { record('rpSetBlendConstant', color) },
            pushDebugGroup(l) { record('rpPushDebugGroup', l) },
            popDebugGroup() { record('rpPopDebugGroup') },
          }
          return enc
        },
        beginComputePass() {
          record('beginComputePass')
          return {
            setPipeline(p) { record('cpSetPipeline') },
            setBindGroup(...args) { record('cpSetBindGroup', ...args) },
            dispatchWorkgroups(...args) { record('cpDispatchWorkgroups', ...args) },
            dispatchWorkgroupsIndirect(...args) {
              record('cpDispatchWorkgroupsIndirect', ...args)
            },
            end() { record('cpEnd') },
          }
        },
        finish() { record('encoderFinish'); return { __cmd: 'buffer' } },
        copyBufferToBuffer(...args) { record('copyBufferToBuffer', ...args) },
        copyBufferToTexture(...args) { record('copyBufferToTexture', ...args) },
        copyTextureToBuffer(...args) { record('copyTextureToBuffer', ...args) },
        // v0.9 additions
        pushDebugGroup(l) { record('cePushDebugGroup', l) },
        popDebugGroup() { record('cePopDebugGroup') },
      }
    },
    createBuffer: makeBuffer,
    createTexture(desc) {
      record('createTexture', desc)
      return {
        width: desc.size.width,
        height: desc.size.height,
        depthOrArrayLayers: desc.size.depthOrArrayLayers,
        format: desc.format,
        createView(viewDesc) {
          record('createView', viewDesc)
          return { __view: 'texture-view' }
        },
        destroy() { record('textureDestroy') },
      }
    },
    createSampler(desc) {
      record('createSampler', desc)
      return { __sampler: true }
    },
    createBindGroupLayout(desc) {
      record('createBindGroupLayout', desc)
      return { __bgl: true }
    },
    createBindGroup(desc) {
      record('createBindGroup', desc)
      return { __bg: true }
    },
    createPipelineLayout(desc) {
      record('createPipelineLayout', desc)
      return { __pl: true }
    },
    createRenderBundleEncoder(desc) {
      record('createRenderBundleEncoder', desc)
      return {
        setPipeline() {}, setBindGroup() {}, setVertexBuffer() {},
        setIndexBuffer() {}, draw() {}, drawIndexed() {},
        finish() { return { __bundle: true } },
        // v0.9 additions
        pushDebugGroup(l) { record('rbePushDebugGroup', l) },
        popDebugGroup() { record('rbePopDebugGroup') },
      }
    },
    lost: new Promise(() => {}), // never resolves
    queue: {
      submit(buffers) { record('queueSubmit', buffers.length) },
      writeBuffer(buf, offset, data) {
        record('queueWriteBuffer', offset, data.length)
      },
      writeTexture(destination, data, layout, size) {
        record('queueWriteTexture',
          destination.mipLevel, data.length, layout.offset,
          layout.bytesPerRow, layout.rowsPerImage,
          size.width, size.height, size.depthOrArrayLayers)
      },
    },
    destroy() { record('deviceDestroy') },
  }

  // v0.9: adapter also carries `features` (Set) + `limits` +
  // `info`. Tests can override these on the returned fakeAdapter
  // after makeMock() if they need populated values.
  const fakeAdapter = {
    async requestDevice(desc) { record('requestDevice', desc); return fakeDevice },
    // Empty defaults — makes the "hosts that don't populate them"
    // path exercisable without any per-test wiring.
    features: new Set(),
    limits: {},
    info: undefined,
  }
  // v0.9: device.limits mirrors the adapter's shape at construction
  // time, so wire up an empty stub the same way.
  fakeDevice.limits = {}

  const navigator = {
    gpu: {
      async requestAdapter(opts) { record('requestAdapter', opts); return fakeAdapter },
      getPreferredCanvasFormat() { return 'bgra8unorm' },
    },
  }

  // Minimal document with querySelector returning a fake canvas whose
  // getContext('webgpu') is enough for get-canvas-context.
  const fakeCanvas = {
    tagName: 'CANVAS',
    getContext(kind) {
      record('canvasGetContext', kind)
      return {
        configure(cfg) { record('canvasConfigure', cfg) },
        getCurrentTexture() {
          record('canvasGetCurrentTexture')
          return {
            width: 1024, height: 1024, depthOrArrayLayers: 1, format: 'bgra8unorm',
            createView() { return { __view: 'swap-view' } },
            destroy() {},
          }
        },
        unconfigure() { record('canvasUnconfigure') },
      }
    },
  }
  const document = {
    querySelector(sel) {
      record('querySelector', sel)
      return sel === '#screen' ? fakeCanvas : null
    },
  }

  return { document, navigator, log, fakeDevice }
}
