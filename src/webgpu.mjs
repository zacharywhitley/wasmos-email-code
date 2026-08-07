// SPDX-License-Identifier: Apache-2.0
//
// Reference implementer for browser:webgpu@0.1.0 — binds the WIT
// surface to navigator.gpu with the smallest possible amount of glue.
//
// Consumers: import `makeWebgpuImpls` and hand the returned object to
// wit-js-bindgen's generated `createImportBag`:
//
//     import { createImportBag } from './webgpu-host.impl.mjs'
//     import { makeWebgpuImpls } from '@tegmentum/browser-webgpu-js'
//     const impls = makeWebgpuImpls({ document, navigator })
//     const importBag = createImportBag(impls, memoryProvider)
//
// The `{ document, navigator }` injection is deliberate — the module
// takes no globals, so it composes cleanly inside workers, SSR test
// harnesses, and mock environments. Pass `globalThis` in a browser page
// unless you need to swap the sources.
//
// Async model: browser:webgpu@0.1.0 declares every JS-Promise-returning
// entrypoint (`request-adapter`, `request-device`) as synchronous. The
// WIT-generated wrappers use JSPI (`WebAssembly.Suspending`) so the
// guest sees a plain return value while the JS side awaits the Promise.
// JSPI availability is the caller's responsibility — wit-js-bindgen
// requires it when it emits `Suspending`-wrapped imports.
//
// Resource lifecycle: every resource returned from the entrypoint (or
// from a resource method) implements `[Symbol.dispose]()` so
// wit-js-bindgen's handle-table can free the wrapping JS object when
// the guest drops the corresponding WIT resource. The underlying
// GPU* objects are freed by the browser as their JS references drop.

// ---------------------------------------------------------------------------
// Resource wrappers
// ---------------------------------------------------------------------------
// Each wrapper mirrors the corresponding `*Instance` shape in
// webgpu-host.impl.d.ts. Methods are kebab-case in WIT but wit-js-bindgen
// lowerCamels them for JS, so `create-render-pipeline` on the WIT side
// becomes `createRenderPipeline` here.

class GpuAdapter {
  constructor(adapter) {
    this._adapter = adapter
  }
  async requestDevice() {
    try {
      const device = await this._adapter.requestDevice()
      return { tag: 'ok', val: new GpuDevice(device) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }
  [Symbol.dispose]() { this._adapter = null }
}

class GpuDevice {
  constructor(device) {
    this._device = device
    // uncaughtErrorEvents propagate up as `device-lost`; hosts wanting
    // fine-grained scoping should replace this with error-scope work
    // once browser:webgpu@0.2 adds it.
    device.lost.then((info) => {
      this._lost = info
    })
    this._lost = null
  }

  createShaderModule(wgsl) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const m = this._device.createShaderModule({ code: wgsl })
      return { tag: 'ok', val: new GpuShaderModule(m) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }

  createRenderPipeline(desc) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const jsDesc = {
        layout: 'auto',
        vertex: {
          module: desc.vertex.module._module,
          entryPoint: desc.vertex.entryPoint,
        },
        fragment: {
          module: desc.fragment.module._module,
          entryPoint: desc.fragment.entryPoint,
          targets: desc.fragment.targets.map((t) => ({ format: t.format })),
        },
        primitive: {
          topology: desc.primitive.topology,
        },
      }
      const p = this._device.createRenderPipeline(jsDesc)
      return { tag: 'ok', val: new GpuRenderPipeline(p) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }

  createCommandEncoder() {
    // The spec's descriptor is `{ label? }`; v0.1.0 omits it entirely.
    return new GpuCommandEncoder(this._device.createCommandEncoder())
  }

  getCanvasContext(selector) {
    const el = this._document.querySelector(selector)
    if (!el || el.tagName !== 'CANVAS') return undefined
    const ctx = el.getContext('webgpu')
    if (!ctx) return undefined
    return new GpuCanvasContext(ctx, this)
  }

  submit(buffers) {
    // wit-js-bindgen hands us the wrapper objects; unwrap to GPUCommandBuffer.
    // The v0.1.0 spec allows an empty list (no-op) — GPUQueue.submit accepts [].
    this._device.queue.submit(buffers.map((b) => b._buffer))
  }

  // ---- v0.2 additions --------------------------------------------------

  createBuffer(desc) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const buf = this._device.createBuffer({
        size: Number(desc.size), // WIT u64 arrives as bigint; WebGPU wants number
        usage: buffer_usageFlagsToBits(desc.usage),
        mappedAtCreation: desc.mappedAtCreation,
      })
      return { tag: 'ok', val: new GpuBuffer(buf) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }

  queueWriteBuffer(buf, bufferOffset, data) {
    // `data` is a JS Uint8Array on the wit-js-bindgen boundary; queue.writeBuffer
    // accepts BufferSource so we can pass it straight through.
    this._device.queue.writeBuffer(buf._buffer, Number(bufferOffset), data)
  }

  [Symbol.dispose]() {
    this._device?.destroy?.()
    this._device = null
  }
}

// ---- v0.2 buffer wrappers -------------------------------------------------

class GpuBuffer {
  constructor(buf) { this._buffer = buf }
  async mapAsync(mode, offset, size) {
    try {
      await this._buffer.mapAsync(mapModeFlagsToBits(mode), Number(offset), Number(size))
      return { tag: 'ok', val: undefined }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }
  getMappedRange(offset, size) {
    try {
      const ab = this._buffer.getMappedRange(Number(offset), Number(size))
      return { tag: 'ok', val: new GpuMappedRange(ab) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }
  unmap() { this._buffer.unmap() }
  destroy() { this._buffer.destroy() }
  size() { return BigInt(this._buffer.size) }
  usage() { return buffer_usageBitsToFlags(this._buffer.usage) }
  [Symbol.dispose]() { this._buffer = null }
}

class GpuMappedRange {
  constructor(arrayBuffer) {
    this._ab = arrayBuffer
    this._view = new Uint8Array(arrayBuffer)
  }
  byteSize() { return BigInt(this._view.byteLength) }
  read(offset, size) {
    const o = Number(offset)
    const s = Number(size)
    // Return a fresh copy — wit-js-bindgen will lower into guest memory.
    return this._view.slice(o, o + s)
  }
  write(offset, data) {
    try {
      const o = Number(offset)
      // `data` may be a Uint8Array from wit-js-bindgen; copy directly.
      if (o + data.length > this._view.byteLength) {
        return { tag: 'err', val: { tag: 'validation', val: `write overflows mapped range (offset=${o}, len=${data.length}, size=${this._view.byteLength})` } }
      }
      this._view.set(data, o)
      return { tag: 'ok', val: undefined }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }
  [Symbol.dispose]() { this._ab = null; this._view = null }
}

class GpuShaderModule {
  constructor(module) { this._module = module }
  [Symbol.dispose]() { this._module = null }
}

class GpuRenderPipeline {
  constructor(pipeline) { this._pipeline = pipeline }
  [Symbol.dispose]() { this._pipeline = null }
}

class GpuCanvasContext {
  constructor(ctx, device) {
    this._ctx = ctx
    this._device = device
  }
  configure(config) {
    this._ctx.configure({
      device: config.device._device,
      format: config.format,
      alphaMode: config.alphaMode,
    })
  }
  getCurrentTexture() {
    return new GpuTexture(this._ctx.getCurrentTexture())
  }
  [Symbol.dispose]() {
    this._ctx?.unconfigure?.()
    this._ctx = null
  }
}

class GpuCommandEncoder {
  constructor(encoder) { this._encoder = encoder }
  beginRenderPass(desc) {
    const pass = this._encoder.beginRenderPass({
      colorAttachments: desc.colorAttachments.map((a) => ({
        view: a.view._view,
        loadOp: a.loadOp,
        storeOp: a.storeOp,
        clearValue: a.clearValue,
      })),
    })
    return new GpuRenderPassEncoder(pass)
  }
  finish() {
    return new GpuCommandBuffer(this._encoder.finish())
  }

  // ---- v0.2 additions --------------------------------------------------

  copyBufferToBuffer(src, srcOffset, dst, dstOffset, size) {
    this._encoder.copyBufferToBuffer(
      src._buffer, Number(srcOffset),
      dst._buffer, Number(dstOffset),
      Number(size),
    )
  }
  copyBufferToTexture(src, dst, copySize) {
    this._encoder.copyBufferToTexture(
      texelCopyBufferInfoToJs(src),
      texelCopyTextureInfoToJs(dst),
      extent3dToJs(copySize),
    )
  }
  copyTextureToBuffer(src, dst, copySize) {
    this._encoder.copyTextureToBuffer(
      texelCopyTextureInfoToJs(src),
      texelCopyBufferInfoToJs(dst),
      extent3dToJs(copySize),
    )
  }

  [Symbol.dispose]() { this._encoder = null }
}

function texelCopyBufferInfoToJs(info) {
  const out = { buffer: info.buffer._buffer, offset: Number(info.offset) }
  if (info.bytesPerRow !== undefined) out.bytesPerRow = info.bytesPerRow
  if (info.rowsPerImage !== undefined) out.rowsPerImage = info.rowsPerImage
  return out
}
function texelCopyTextureInfoToJs(info) {
  return {
    texture: info.texture._texture,
    mipLevel: info.mipLevel,
    origin: { x: info.origin.x, y: info.origin.y, z: info.origin.z },
    aspect: info.aspect === 'all' ? 'all'
      : info.aspect === 'stencil-only' ? 'stencil-only'
      : 'depth-only',
  }
}
function extent3dToJs(e) {
  return { width: e.width, height: e.height, depthOrArrayLayers: e.depthOrArrayLayers }
}

class GpuRenderPassEncoder {
  constructor(pass) { this._pass = pass }
  setPipeline(pipeline) { this._pass.setPipeline(pipeline._pipeline) }
  draw(vertexCount, instanceCount, firstVertex, firstInstance) {
    this._pass.draw(vertexCount, instanceCount, firstVertex, firstInstance)
  }
  end() { this._pass.end() }
  [Symbol.dispose]() { this._pass = null }
}

class GpuCommandBuffer {
  constructor(buffer) { this._buffer = buffer }
  [Symbol.dispose]() { this._buffer = null }
}

class GpuTexture {
  constructor(texture) { this._texture = texture }
  createView() {
    // v0.1.0 create-view takes no args; uses the spec default view.
    return new GpuTextureView(this._texture.createView())
  }
  destroy() { this._texture.destroy() }
  size() {
    return {
      width: this._texture.width,
      height: this._texture.height,
      depthOrArrayLayers: this._texture.depthOrArrayLayers,
    }
  }
  format() { return this._texture.format }
  [Symbol.dispose]() { this._texture = null }
}

class GpuTextureView {
  constructor(view) { this._view = view }
  [Symbol.dispose]() { this._view = null }
}

// ---------------------------------------------------------------------------
// v0.2 flag ⇄ bits helpers
// ---------------------------------------------------------------------------
// wit-js-bindgen lowers WIT `flags` types as `{ name: bool, ... }` objects
// (per its README). WebGPU takes numeric bitmasks. These helpers marshal
// between the two shapes; the ordering matches the WIT `flags buffer-usage`
// declaration.

const BUFFER_USAGE_BITS = {
  mapRead: 0x0001,
  mapWrite: 0x0002,
  copySrc: 0x0004,
  copyDst: 0x0008,
  index: 0x0010,
  vertex: 0x0020,
  uniform: 0x0040,
  storage: 0x0080,
  indirect: 0x0100,
  queryResolve: 0x0200,
}

function buffer_usageFlagsToBits(flags) {
  let bits = 0
  for (const [name, bit] of Object.entries(BUFFER_USAGE_BITS)) {
    if (flags?.[name]) bits |= bit
  }
  return bits
}
function buffer_usageBitsToFlags(bits) {
  const out = {}
  for (const [name, bit] of Object.entries(BUFFER_USAGE_BITS)) {
    if ((bits & bit) !== 0) out[name] = true
  }
  return out
}

const MAP_MODE_BITS = { read: 0x0001, write: 0x0002 }
function mapModeFlagsToBits(flags) {
  return (flags?.read ? MAP_MODE_BITS.read : 0)
       | (flags?.write ? MAP_MODE_BITS.write : 0)
}

// ---------------------------------------------------------------------------
// Error mapping
// ---------------------------------------------------------------------------

function gpuErrorFromException(e) {
  const msg = e?.message ?? String(e)
  if (e instanceof GPUValidationError) return { tag: 'validation', val: msg }
  if (typeof GPUOutOfMemoryError !== 'undefined' && e instanceof GPUOutOfMemoryError) {
    return { tag: 'out-of-memory', val: msg }
  }
  if (typeof GPUInternalError !== 'undefined' && e instanceof GPUInternalError) {
    return { tag: 'internal', val: msg }
  }
  if (e?.reason === 'destroyed' || e?.reason === 'unknown') {
    return { tag: 'device-lost', val: msg }
  }
  return { tag: 'other', val: msg }
}

// ---------------------------------------------------------------------------
// Impls-bag entry point
// ---------------------------------------------------------------------------

/**
 * Build the Impls bag the wit-js-bindgen-generated `createImportBag`
 * expects for the `webgpu-host` world.
 *
 * @param {object} env
 * @param {Document} env.document  — used to resolve canvas selectors
 * @param {Navigator} env.navigator — must expose `.gpu`
 * @returns {object} Impls bag
 */
export function makeWebgpuImpls({ document, navigator }) {
  if (!navigator?.gpu) {
    throw new Error(
      'browser:webgpu — navigator.gpu unavailable; this environment does not support WebGPU',
    )
  }
  // Wire the document reference into the device wrapper so
  // get-canvas-context can resolve selectors.
  GpuDevice.prototype._document = document

  return {
    'browser:webgpu/types@0.2.0': {},
    'browser:webgpu/gpu@0.2.0': {
      // Resource constructors — wit-js-bindgen tables these when the
      // guest imports the resource type. We never new them ourselves.
      Adapter: GpuAdapter,
      Device: GpuDevice,
      ShaderModule: GpuShaderModule,
      RenderPipeline: GpuRenderPipeline,
      CanvasContext: GpuCanvasContext,
      CommandEncoder: GpuCommandEncoder,
      RenderPassEncoder: GpuRenderPassEncoder,
      CommandBuffer: GpuCommandBuffer,
      Texture: GpuTexture,
      TextureView: GpuTextureView,
      // v0.2 additions
      Buffer: GpuBuffer,
      MappedRange: GpuMappedRange,

      // Interface-level functions.
      requestAdapter: async (options) => {
        const jsOptions = {
          forceFallbackAdapter: options.forceFallbackAdapter,
        }
        if (options.powerPreference !== undefined) {
          jsOptions.powerPreference = options.powerPreference
        }
        const adapter = await navigator.gpu.requestAdapter(jsOptions)
        return adapter ? new GpuAdapter(adapter) : undefined
      },
      preferredCanvasFormat: () => navigator.gpu.getPreferredCanvasFormat(),
    },
  }
}
