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

  [Symbol.dispose]() {
    this._device?.destroy?.()
    this._device = null
  }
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
  [Symbol.dispose]() { this._encoder = null }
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
  createView(/* desc */) {
    // v0.1.0 TextureViewDescriptor is empty — use the spec default view.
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
    'browser:webgpu/types@0.1.0': {},
    'browser:webgpu/gpu@0.1.0': {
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
