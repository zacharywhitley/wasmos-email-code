// SPDX-License-Identifier: Apache-2.0
//
// Reference implementer for browser:webgpu@0.9.0 — binds the WIT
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
  async requestDevice(desc) {
    // v0.9: desc.requiredLimits now carries the full 32-field limits
    // record; drop-zero fields (host treats 0 as spec-default). The
    // v0.8 13-field caller can still be reproduced by leaving unset
    // limit fields at 0 or by passing requiredLimits: undefined.
    try {
      const jsDesc = {}
      if (desc?.requiredFeatures?.length) jsDesc.requiredFeatures = desc.requiredFeatures
      if (desc?.requiredLimits) {
        jsDesc.requiredLimits = witLimitsToJs(desc.requiredLimits, { dropZero: true })
      }
      const device = await this._adapter.requestDevice(jsDesc)
      // Task #48 diagnostic: surface any WebGPU validation error the
      // guest triggers. Without this, invalid create-* / render pass
      // configs silently produce zero output and the canvas stays
      // black.
      device.addEventListener("uncapturederror", (ev) => {
        console.error("[WebGPU uncaptured]", ev.error?.message ?? ev.error ?? ev);
      });
      return { tag: 'ok', val: new GpuDevice(device) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }
  info() {
    // v0.8/v0.9: GPUAdapterInfo — first four fields are strings; hosts
    // that don't populate them return "". v0.9 additions
    // (backend-type/adapter-type/vendor-id/device-id) fall back to
    // 'unknown'/'unknown'/0/0 when the host doesn't publish them.
    return adapterInfoFromJs(this._adapter.info)
  }
  // v0.9 additions
  getInfo() { return adapterInfoFromJs(this._adapter.info) }
  getFeatures() {
    // GPUAdapter.features is a GPUSupportedFeatures (Set-like).
    const set = this._adapter.features
    if (!set) return []
    const out = []
    for (const s of set) {
      const arm = featureNameFromJs(s)
      if (arm !== undefined) out.push(arm)
    }
    return out
  }
  getLimits() {
    return jsLimitsToWit(this._adapter.limits ?? {})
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
      // v0.3: `layout` is now a variant. `auto` → the string
      // WebGPU spec expects; `explicit(pl)` → the pipeline-layout
      // wrapper's underlying GPUPipelineLayout.
      const jsLayout = desc.layout.tag === 'auto'
        ? 'auto'
        : desc.layout.val._layout
      const jsDesc = {
        layout: jsLayout,
        vertex: {
          module: desc.vertex.module._module,
          entryPoint: desc.vertex.entryPoint,
          // v0.4: buffers list. Empty = no vertex buffers (v0.1/v0.2/v0.3
          // behavior). Nested attributes[] is 1:1 mapped.
          buffers: desc.vertex.buffers.map((b) => ({
            arrayStride: Number(b.arrayStride),
            stepMode: b.stepMode,
            attributes: b.attributes.map((a) => ({
              format: vertexFormatToJs(a.format),
              offset: Number(a.offset),
              shaderLocation: a.shaderLocation,
            })),
          })),
        },
        fragment: {
          module: desc.fragment.module._module,
          entryPoint: desc.fragment.entryPoint,
          // v0.6: color-target-state grew `blend?` and `write-mask`.
          targets: desc.fragment.targets.map(colorTargetStateToJs),
        },
        // v0.6: primitive-state widened with front-face, cull-mode,
        // strip-index-format?
        primitive: primitiveStateToJs(desc.primitive),
      }
      // v0.6: optional depth-stencil pipeline state.
      if (desc.depthStencil !== undefined) {
        jsDesc.depthStencil = depthStencilStateToJs(desc.depthStencil)
      }
      // v0.6: optional MSAA state.
      if (desc.multisample !== undefined) {
        jsDesc.multisample = {
          count: desc.multisample.count,
          mask: desc.multisample.mask,
          alphaToCoverageEnabled: desc.multisample.alphaToCoverageEnabled,
        }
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

  // v0.8 addition
  async onSubmittedWorkDone() {
    try {
      await this._device.queue.onSubmittedWorkDone()
      return 'success'
    } catch (e) {
      return e?.reason === 'destroyed' ? 'error' : 'unknown'
    }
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

  queueWriteTexture(destination, data, dataLayoutOffset,
                    dataLayoutBytesPerRow, dataLayoutRowsPerImage, writeSize) {
    // WebIDL GPUImageCopyTexture / GPUImageDataLayout / GPUExtent3DStrict —
    // straight remap from the WIT record shapes.
    const dest = {
      texture: destination.texture._texture,
      mipLevel: destination.mipLevel,
      origin: { x: destination.origin.x, y: destination.origin.y, z: destination.origin.z },
      aspect: destination.aspect,
    }
    const layout = { offset: Number(dataLayoutOffset) }
    if (dataLayoutBytesPerRow !== undefined) layout.bytesPerRow = dataLayoutBytesPerRow
    if (dataLayoutRowsPerImage !== undefined) layout.rowsPerImage = dataLayoutRowsPerImage
    const size = {
      width: writeSize.width,
      height: writeSize.height,
      depthOrArrayLayers: writeSize.depthOrArrayLayers,
    }
    this._device.queue.writeTexture(dest, data, layout, size)
  }

  // ---- v0.3 additions --------------------------------------------------

  createBindGroupLayout(desc) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const entries = desc.entries.map(bindGroupLayoutEntryToJs)
      const jsLayout = this._device.createBindGroupLayout({ entries })
      return { tag: 'ok', val: new GpuBindGroupLayout(jsLayout) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }
  createBindGroup(desc) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const entries = desc.entries.map(bindGroupEntryToJs)
      console.log(`[T46] createBindGroup: layout=${desc.layout._layout?.label || '?'} entries=${JSON.stringify(entries.map(e => ({b: e.binding, hasBuf: !!e.resource?.buffer, off: e.resource?.offset, sz: e.resource?.size})))}`)
      const jsGroup = this._device.createBindGroup({
        layout: desc.layout._layout,
        entries,
      })
      return { tag: 'ok', val: new GpuBindGroup(jsGroup) }
    } catch (e) {
      console.log(`[T46] createBindGroup FAILED: ${e.message}`)
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }
  createPipelineLayout(layouts) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const pl = this._device.createPipelineLayout({
        bindGroupLayouts: layouts.map((l) => l._layout),
      })
      return { tag: 'ok', val: new GpuPipelineLayout(pl) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }

  // ---- v0.5 additions --------------------------------------------------

  createTexture(desc) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const format = textureFormatToJs(desc.format)
      let usage = textureUsageFlagsToBits(desc.usage)
      // WebGPU spec: STORAGE_BINDING requires the format's guaranteed
      // capabilities to include "storage-binding". Common color formats
      // like bgra8unorm / bgra8unorm-srgb / any non-STORAGE-tagged
      // format WILL trap validation when created with STORAGE_BINDING.
      // Dawn/emscripten workflows sometimes request all-usage-flags
      // defensively; the browser is stricter. Drop STORAGE_BINDING
      // silently for formats that don't allow it — that matches the
      // Dawn behavior VTK's code expects.
      if ((usage & 0x08) && !FORMATS_ALLOWING_STORAGE_BINDING.has(format)) {
        usage &= ~0x08
      }
      const t = this._device.createTexture({
        size: { width: desc.size.width, height: desc.size.height, depthOrArrayLayers: desc.size.depthOrArrayLayers },
        mipLevelCount: desc.mipLevelCount,
        sampleCount: desc.sampleCount,
        dimension: viewDimensionToJs(desc.dimension),
        format,
        usage,
        viewFormats: desc.viewFormats.map(textureFormatToJs),
      })
      return { tag: 'ok', val: new GpuTexture(t) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }

  createSampler(desc) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const jsDesc = {
        addressModeU: desc.addressModeU,
        addressModeV: desc.addressModeV,
        addressModeW: desc.addressModeW,
        magFilter: desc.magFilter,
        minFilter: desc.minFilter,
        mipmapFilter: desc.mipmapFilter,
        lodMinClamp: desc.lodMinClamp,
        lodMaxClamp: desc.lodMaxClamp,
        maxAnisotropy: desc.maxAnisotropy,
      }
      if (desc.compare !== undefined) jsDesc.compare = desc.compare
      const s = this._device.createSampler(jsDesc)
      return { tag: 'ok', val: new GpuSampler(s) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }

  // ---- v0.7 additions --------------------------------------------------

  createComputePipeline(desc) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const layout = desc.layout.tag === 'auto' ? 'auto' : desc.layout.val._layout
      const p = this._device.createComputePipeline({
        layout,
        compute: {
          module: desc.compute.module._module,
          entryPoint: desc.compute.entryPoint,
        },
      })
      return { tag: 'ok', val: new GpuComputePipeline(p) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }

  // v0.9 addition
  getLimits() {
    return jsLimitsToWit(this._device.limits ?? {})
  }

  // v0.9: label writer — GPUDevice.label is a public assignable string.
  setLabel(label) { this._device.label = label }
  // v0.9: browser:webgpu has no queue resource; queue.set-label writes
  // through to the device's owned queue.
  setQueueLabel(label) { this._device.queue.label = label }

  createRenderBundleEncoder(desc) {
    if (this._lost) return { tag: 'err', val: { tag: 'device-lost', val: this._lost.message } }
    try {
      const jsDesc = {
        colorFormats: desc.colorFormats.map(textureFormatToJs),
        sampleCount: desc.sampleCount,
        depthReadOnly: desc.depthReadOnly,
        stencilReadOnly: desc.stencilReadOnly,
      }
      if (desc.depthStencilFormat !== undefined) jsDesc.depthStencilFormat = textureFormatToJs(desc.depthStencilFormat)
      return { tag: 'ok', val: new GpuRenderBundleEncoder(this._device.createRenderBundleEncoder(jsDesc)) }
    } catch (e) {
      return { tag: 'err', val: gpuErrorFromException(e) }
    }
  }

  [Symbol.dispose]() {
    this._device?.destroy?.()
    this._device = null
  }
}

// ---- v0.7 wrappers -------------------------------------------------------

class GpuComputePipeline {
  constructor(pipeline) { this._pipeline = pipeline }
  setLabel(label) { this._pipeline.label = label }
  [Symbol.dispose]() { this._pipeline = null }
}

class GpuComputePassEncoder {
  constructor(pass) { this._pass = pass }
  setPipeline(pipeline) { this._pass.setPipeline(pipeline._pipeline) }
  setBindGroup(index, group, dynamicOffsets) {
    this._pass.setBindGroup(index, group._group, dynamicOffsets)
  }
  dispatchWorkgroups(x, y, z) { this._pass.dispatchWorkgroups(x, y, z) }
  dispatchWorkgroupsIndirect(indirectBuffer, indirectOffset) {
    this._pass.dispatchWorkgroupsIndirect(indirectBuffer._buffer, Number(indirectOffset))
  }
  end() { this._pass.end() }
  [Symbol.dispose]() { this._pass = null }
}

class GpuRenderBundle {
  constructor(bundle) { this._bundle = bundle }
  [Symbol.dispose]() { this._bundle = null }
}

class GpuRenderBundleEncoder {
  constructor(encoder) { this._encoder = encoder }
  setPipeline(pipeline) { this._encoder.setPipeline(pipeline._pipeline) }
  setBindGroup(index, group, dynamicOffsets) {
    this._encoder.setBindGroup(index, group._group, dynamicOffsets)
  }
  setVertexBuffer(slot, buf, offset, size) {
    this._encoder.setVertexBuffer(
      slot,
      buf._buffer,
      offset === undefined ? undefined : Number(offset),
      size === undefined ? undefined : Number(size),
    )
  }
  setIndexBuffer(buf, format, offset, size) {
    this._encoder.setIndexBuffer(
      buf._buffer,
      format,
      offset === undefined ? undefined : Number(offset),
      size === undefined ? undefined : Number(size),
    )
  }
  draw(vertexCount, instanceCount, firstVertex, firstInstance) {
    this._encoder.draw(vertexCount, instanceCount, firstVertex, firstInstance)
  }
  drawIndexed(indexCount, instanceCount, firstIndex, baseVertex, firstInstance) {
    this._encoder.drawIndexed(indexCount, instanceCount, firstIndex, baseVertex, firstInstance)
  }
  finish() { return new GpuRenderBundle(this._encoder.finish()) }
  // v0.9 additions
  pushDebugGroup(label) { this._encoder.pushDebugGroup(label) }
  popDebugGroup() { this._encoder.popDebugGroup() }
  setLabel(label) { this._encoder.label = label }
  [Symbol.dispose]() { this._encoder = null }
}

// ---- v0.3 wrappers -------------------------------------------------------

class GpuBindGroupLayout {
  constructor(layout) { this._layout = layout }
  setLabel(label) { this._layout.label = label }
  [Symbol.dispose]() { this._layout = null }
}

class GpuBindGroup {
  constructor(group) { this._group = group }
  setLabel(label) { this._group.label = label }
  [Symbol.dispose]() { this._group = null }
}

class GpuPipelineLayout {
  constructor(layout) { this._layout = layout }
  setLabel(label) { this._layout.label = label }
  [Symbol.dispose]() { this._layout = null }
}

// Preview stub — v0.3 declares `resource sampler {}` so bind-group
// layouts can reference it; actual construction lands in v0.5.
class GpuSampler {
  constructor(sampler) { this._sampler = sampler }
  setLabel(label) { this._sampler.label = label }
  [Symbol.dispose]() { this._sampler = null }
}

function bindGroupLayoutEntryToJs(e) {
  const out = {
    binding: e.binding,
    // shader-stage flags → numeric bitmask matching GPUShaderStage.
    visibility:
      (e.visibility?.vertex ? 0x1 : 0) |
      (e.visibility?.fragment ? 0x2 : 0) |
      (e.visibility?.compute ? 0x4 : 0),
  }
  const t = e.ty
  switch (t.tag) {
    case 'buffer':
      out.buffer = {
        type: t.val.type,
        hasDynamicOffset: t.val.hasDynamicOffset,
      }
      if (t.val.minBindingSize !== undefined) {
        out.buffer.minBindingSize = Number(t.val.minBindingSize)
      }
      break
    case 'sampler':
      out.sampler = { type: t.val.type }
      break
    case 'texture':
      out.texture = {
        sampleType: t.val.sampleType,
        viewDimension: viewDimensionToJs(t.val.viewDimension),
        multisampled: t.val.multisampled,
      }
      break
    case 'storage-texture':
      out.storageTexture = {
        access: t.val.access,
        format: textureFormatToJs(t.val.format),
        viewDimension: viewDimensionToJs(t.val.viewDimension),
      }
      break
  }
  return out
}

function bindGroupEntryToJs(e) {
  let resource
  const r = e.resource
  switch (r.tag) {
    case 'buffer':
      resource = {
        buffer: r.val.buffer._buffer,
        offset: Number(r.val.offset),
      }
      if (r.val.size !== undefined) {
        // Task-55: WGPU_WHOLE_SIZE = UINT64_MAX overflows WebIDL's
        // 'unsigned long long' when converted with Number(bigint).
        // WebGPU treats undefined size as "whole buffer" — omit it
        // when the value is unrepresentable rather than blowing up.
        const asBig = typeof r.val.size === 'bigint' ? r.val.size : BigInt(r.val.size)
        if (asBig < BigInt(Number.MAX_SAFE_INTEGER)) {
          resource.size = Number(asBig)
        }
      }
      break
    case 'sampler':
      resource = r.val._sampler
      break
    case 'texture-view':
      resource = r.val._view
      break
  }
  return { binding: e.binding, resource }
}

// WIT `d1`/`d2`/`d2-array`/`cube`/`cube-array`/`d3` → WebGPU spec strings
// `1d`/`2d`/`2d-array`/`cube`/`cube-array`/`3d`.
function viewDimensionToJs(d) {
  return {
    'd1': '1d',
    'd2': '2d',
    'd2-array': '2d-array',
    'cube': 'cube',
    'cube-array': 'cube-array',
    'd3': '3d',
  }[d] ?? d
}

// v0.4: WIT `rgb10a2-unorm` → spec `unorm10-10-10-2` (WIT identifiers can't
// have bare-digit hyphen segments; every other v0.4 vertex-format arm
// happens to be spec-compatible after wit-js-bindgen's kebab-case lower).
function vertexFormatToJs(f) {
  if (f === 'rgb10a2-unorm') return 'unorm10-10-10-2'
  return f
}

// v0.8: WIT `astcNxM-unorm[-srgb]` → spec `astc-NxM-unorm[-srgb]`.
// Same WIT identifier constraint as vertex format — bare-digit hyphen
// segments aren't allowed, so `4x4` collapses into `astc4x4`. Regex
// undoes the collapse: `astc(\d+x\d+)-` → `astc-$1-`.
function textureFormatToJs(f) {
  return typeof f === 'string' ? f.replace(/^astc(\d+x\d+)-/, 'astc-$1-') : f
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
  setLabel(label) { this._buffer.label = label }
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
  setLabel(label) { this._module.label = label }
  [Symbol.dispose]() { this._module = null }
}

class GpuRenderPipeline {
  constructor(pipeline) { this._pipeline = pipeline }
  setLabel(label) { this._pipeline.label = label }
  [Symbol.dispose]() { this._pipeline = null }
}

class GpuCanvasContext {
  constructor(ctx, device) {
    this._ctx = ctx
    this._device = device
    // Most-recent swap-chain texture handed to the guest. Retained
    // so `captureLastRenderedFrame()` can do a copyTextureToBuffer
    // readback in the same JS turn as the render — WebGPU's spec
    // says a swap-chain texture "cannot be used" after the current
    // task completes, but before completion it IS usable, including
    // for copyTextureToBuffer. Consumers that call the capture
    // method must do so synchronously with the render pass (same
    // microtask window).
    this._lastTexture = null
    // Cached size (width/height/format) taken at configure() time —
    // the readback buffer allocation needs these and asking the
    // texture object post-hoc can trap if the texture has already
    // been retired.
    this._cfgWidth = 0
    this._cfgHeight = 0
    this._cfgFormat = null
  }
  configure(config) {
    const jsCfg = {
      device: config.device._device,
      format: textureFormatToJs(config.format),
      alphaMode: config.alphaMode,
      // The WIT canvas-configuration record doesn't carry a `usage`
      // field yet, so the guest can't request COPY_SRC. WebGPU
      // defaults `usage` to RENDER_ATTACHMENT when omitted — fine
      // for on-screen presentation but blocks every readback path:
      //   * canvas.toDataURL()
      //   * createImageBitmap(canvas)
      //   * OffscreenCanvas.drawImage(canvas, ...)
      //   * device.queue.copyTextureToBuffer on the swap-chain texture
      //
      // OR in COPY_SRC unconditionally. Cost is negligible (browsers
      // allocate the swap-chain texture with an extra usage flag;
      // presentation is unchanged). Payoff is that consumers doing
      // pixel-diff, equivalence-gate benchmarks, or cross-stack
      // visual verification can actually read the rendered pixels.
      //
      // Pattern originated in vtk-wasm's demo/tests/golden-render-pixel.mjs
      // (getContext hook that OR-in COPY_SRC per-canvas). This lifts
      // that fix into the shim so every consumer gets it
      // automatically.
      usage: (GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC),
    }
    // v0.8: optional present-mode. WebGPU's spec calls the option
    // `toneMapping` etc.; the correct spec field for present pacing
    // isn't stable yet across browsers, so this is best-effort — if
    // the host ignores it that's spec-conformant.
    if (config.presentMode !== undefined) jsCfg.presentMode = config.presentMode
    this._ctx.configure(jsCfg)
    // Cache dims / format for readback (see captureLastRenderedFrame).
    // The canvas element the context is bound to holds the current
    // size; format we take from the config we just applied.
    this._cfgFormat = jsCfg.format
    if (this._ctx.canvas) {
      this._cfgWidth = this._ctx.canvas.width
      this._cfgHeight = this._ctx.canvas.height
      // Bridge to user-space: attach a helper to the DOM canvas
      // element so consumers (bench harnesses, screenshot tools,
      // equivalence-gate benchmarks) can reach the readback method
      // without having to fish the GpuCanvasContext wrapper out of
      // vtk-wasm's handle table.
      //
      // Usage in a consumer:
      //   const canvas = element.querySelector('canvas');
      //   ...call render()...
      //   const { pixels, width, height, format } =
      //     await canvas.__browserWebgpuCapture();
      //
      // Naming is intentionally verbose so it's unlikely to collide
      // with any application-provided attribute.
      const self = this
      this._ctx.canvas.__browserWebgpuCapture = function () {
        return self.captureLastRenderedFrame()
      }
    }
    // Task-#67 replacement — no-op JS-side warmup was tried and
    // failed. Rationale: `context.configure()` alone leaves the
    // current frame in a state Chrome sometimes reports "Invalid
    // Texture" on the first `getCurrentTexture`. The shim's original
    // fix (return `Outdated` once) breaks single-render callers
    // because they never retry. Calling `getCurrentTexture` here to
    // warm the pipeline THEN calling `.destroy()` on the returned
    // texture invalidates the handle — Chrome hands VTK the SAME
    // texture on the next getCurrentTexture, now marked destroyed,
    // and the ensuing Queue.Submit fails ("Destroyed texture used in
    // a submit"). Just don't try to warm at this level — let VTK's
    // FIRST getCurrentTexture flow through naturally. When browsers
    // do produce the Invalid Texture, the demo shows the previous
    // frame or black; single-render callers wanting a guaranteed
    // paint should call Render() twice.
  }
  getCurrentTexture() {
    const rawTex = this._ctx.getCurrentTexture()
    this._lastTexture = rawTex
    // Refresh cached dims from the actual texture — canvas.width can
    // have changed since configure() (DPR resize) and the raw
    // texture carries the authoritative extent.
    if (rawTex && typeof rawTex.width === 'number') {
      this._cfgWidth = rawTex.width
      this._cfgHeight = rawTex.height
    }
    // If a capture was requested, enqueue the readback copy AT
    // TEXTURE-VALID TIME — inside the same JS task as the guest's
    // render passes, before the browser compositor takes ownership.
    // The mapAsync completes later; the copyTextureToBuffer command
    // captures the pixels while the texture is still usable.
    if (this._captureArmed) {
      try {
        this._issuePendingCapture(rawTex)
      } catch (e) {
        this._captureArmed = false
        this._capturePromise?.reject?.(e)
        this._capturePromise = null
      }
    }
    return new GpuTexture(rawTex)
  }

  _issuePendingCapture(tex) {
    const rawDevice = this._device && (this._device._device ?? this._device)
    if (!rawDevice) throw new Error('captureLastRenderedFrame: raw GPUDevice unreachable')
    const w = this._cfgWidth, h = this._cfgHeight, fmt = this._cfgFormat ?? 'bgra8unorm'
    const rawBytesPerRow = w * 4
    const bytesPerRow = Math.ceil(rawBytesPerRow / 256) * 256
    const totalBytes = bytesPerRow * h
    const buf = rawDevice.createBuffer({
      size: totalBytes,
      usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
      label: 'browser-webgpu-js:capture-readback',
    })
    const enc = rawDevice.createCommandEncoder({ label: 'browser-webgpu-js:capture-encoder' })
    enc.copyTextureToBuffer(
      { texture: tex },
      { buffer: buf, bytesPerRow, rowsPerImage: h },
      { width: w, height: h, depthOrArrayLayers: 1 },
    )
    rawDevice.queue.submit([enc.finish()])
    // Kick off mapAsync — its Promise resolves once the GPU
    // completes the copy. The texture may be retired by then, but
    // the destination buffer is stable because we own it.
    this._captureArmed = false
    const p = buf.mapAsync(GPUMapMode.READ)
    const pending = this._capturePromise
    this._capturePromise = null
    p.then(
      () => {
        const mapped = buf.getMappedRange()
        const pixels = new Uint8Array(mapped.slice(0))
        buf.unmap()
        buf.destroy()
        pending.resolve({ width: w, height: h, format: fmt, bytesPerRow, pixels })
      },
      (err) => {
        try { buf.destroy() } catch (_) { /* noop */ }
        pending.reject(err)
      },
    )
  }

  /**
   * "Arm" a one-shot capture of the NEXT rendered frame. Returns a
   * Promise that resolves with the row-major RGBA8 pixels once the
   * next `getCurrentTexture()` call fires and the copy completes.
   *
   * The capture MUST be armed BEFORE the render — not after — because
   * WebGPU's swap-chain texture becomes unusable at task boundary,
   * so the copyTextureToBuffer command has to be enqueued at
   * texture-valid time (i.e. inside the same JS task as the guest's
   * render passes). Arming the capture inserts the copy at the next
   * `getCurrentTexture()` call, before the guest's render passes run
   * against that texture — the copied pixels reflect the FRAME AFTER
   * the render pass since the copy is queued to run after render
   * completes on the GPU timeline (submissions to the same device
   * queue execute in order).
   *
   * Requires the swap chain to be configured with
   * `GPUTextureUsage.COPY_SRC` (this shim's configure() OR-s that
   * in automatically).
   *
   * @returns {Promise<{
   *   width: number,
   *   height: number,
   *   format: 'bgra8unorm' | 'rgba8unorm' | string,
   *   bytesPerRow: number,
   *   pixels: Uint8Array,
   * }>}
   */
  captureLastRenderedFrame() {
    if (this._captureArmed) {
      // Already armed — return the pending promise so multiple
      // arms coalesce. First getCurrentTexture wins.
      return this._capturePromise?.promise ?? Promise.reject(new Error('capture armed but no promise'))
    }
    let resolve, reject
    const promise = new Promise((res, rej) => { resolve = res; reject = rej })
    this._capturePromise = { resolve, reject, promise }
    this._captureArmed = true
    return promise
  }
  [Symbol.dispose]() {
    this._ctx?.unconfigure?.()
    this._ctx = null
  }
}

class GpuCommandEncoder {
  constructor(encoder) { this._encoder = encoder }
  beginRenderPass(desc) {
    const jsDesc = {
      colorAttachments: desc.colorAttachments.map((a) => ({
        view: a.view._view,
        loadOp: a.loadOp,
        storeOp: a.storeOp,
        clearValue: a.clearValue,
      })),
    }
    // v0.6: optional depth-stencil attachment.
    if (desc.depthStencilAttachment !== undefined) {
      const dsa = desc.depthStencilAttachment
      const out = { view: dsa.view._view }
      if (dsa.depthClearValue !== undefined) out.depthClearValue = dsa.depthClearValue
      if (dsa.depthLoadOp !== undefined) out.depthLoadOp = dsa.depthLoadOp
      if (dsa.depthStoreOp !== undefined) out.depthStoreOp = dsa.depthStoreOp
      out.depthReadOnly = dsa.depthReadOnly
      if (dsa.stencilClearValue !== undefined) out.stencilClearValue = dsa.stencilClearValue
      if (dsa.stencilLoadOp !== undefined) out.stencilLoadOp = dsa.stencilLoadOp
      if (dsa.stencilStoreOp !== undefined) out.stencilStoreOp = dsa.stencilStoreOp
      out.stencilReadOnly = dsa.stencilReadOnly
      jsDesc.depthStencilAttachment = out
    }
    return new GpuRenderPassEncoder(this._encoder.beginRenderPass(jsDesc))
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

  // v0.7: begin a compute pass. Spec's descriptor (label +
  // timestamp-writes) is elided; wit-bindgen call is nullary.
  beginComputePass() {
    return new GpuComputePassEncoder(this._encoder.beginComputePass())
  }

  // v0.9 additions
  pushDebugGroup(label) { this._encoder.pushDebugGroup(label) }
  popDebugGroup() { this._encoder.popDebugGroup() }
  setLabel(label) { this._encoder.label = label }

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
  // v0.3 addition
  setBindGroup(index, group, dynamicOffsets) {
    // GPURenderPassEncoder.setBindGroup accepts (index, bindGroup, dynamicOffsets)
    // where dynamicOffsets is Uint32Array | number[]; both are fine here.
    this._pass.setBindGroup(index, group._group, dynamicOffsets)
  }
  // v0.4 additions
  setVertexBuffer(slot, buf, offset, size) {
    this._pass.setVertexBuffer(
      slot,
      buf._buffer,
      offset === undefined ? undefined : Number(offset),
      size === undefined ? undefined : Number(size),
    )
  }
  setIndexBuffer(buf, format, offset, size) {
    this._pass.setIndexBuffer(
      buf._buffer,
      format,
      offset === undefined ? undefined : Number(offset),
      size === undefined ? undefined : Number(size),
    )
  }
  drawIndexed(indexCount, instanceCount, firstIndex, baseVertex, firstInstance) {
    this._pass.drawIndexed(indexCount, instanceCount, firstIndex, baseVertex, firstInstance)
  }
  // v0.7 addition
  executeBundles(bundles) {
    this._pass.executeBundles(bundles.map((b) => b._bundle))
  }
  end() { this._pass.end() }

  // v0.9 additions
  setViewport(x, y, width, height, minDepth, maxDepth) {
    this._pass.setViewport(x, y, width, height, minDepth, maxDepth)
  }
  setScissorRect(x, y, width, height) {
    this._pass.setScissorRect(x, y, width, height)
  }
  setBlendConstant(color) {
    // color arrives as WIT record {r, g, b, a} — GPURenderPassEncoder
    // accepts the same 4-field shape (or a length-4 array).
    this._pass.setBlendConstant({ r: color.r, g: color.g, b: color.b, a: color.a })
  }
  pushDebugGroup(label) { this._pass.pushDebugGroup(label) }
  popDebugGroup() { this._pass.popDebugGroup() }
  setLabel(label) { this._pass.label = label }

  [Symbol.dispose]() { this._pass = null }
}

class GpuCommandBuffer {
  constructor(buffer) { this._buffer = buffer }
  [Symbol.dispose]() { this._buffer = null }
}

class GpuTexture {
  constructor(texture) { this._texture = texture }
  createView(desc) {
    // v0.5: desc is now `option<texture-view-descriptor>`. undefined =
    // spec-default view; a record = pass through with WIT-name fixups.
    if (desc === undefined) {
      return new GpuTextureView(this._texture.createView())
    }
    const jsDesc = {}
    if (desc.format !== undefined) jsDesc.format = textureFormatToJs(desc.format)
    if (desc.dimension !== undefined) jsDesc.dimension = viewDimensionToJs(desc.dimension)
    jsDesc.aspect = desc.aspect
    jsDesc.baseMipLevel = desc.baseMipLevel
    if (desc.mipLevelCount !== undefined) jsDesc.mipLevelCount = desc.mipLevelCount
    jsDesc.baseArrayLayer = desc.baseArrayLayer
    if (desc.arrayLayerCount !== undefined) jsDesc.arrayLayerCount = desc.arrayLayerCount
    return new GpuTextureView(this._texture.createView(jsDesc))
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
  setLabel(label) { this._texture.label = label }
  [Symbol.dispose]() { this._texture = null }
}

class GpuTextureView {
  constructor(view) { this._view = view }
  setLabel(label) { this._view.label = label }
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

// v0.6: color-write-mask
const COLOR_WRITE_BITS = { red: 0x1, green: 0x2, blue: 0x4, alpha: 0x8 }
function colorWriteMaskFlagsToBits(flags) {
  let bits = 0
  for (const [name, bit] of Object.entries(COLOR_WRITE_BITS)) {
    if (flags?.[name]) bits |= bit
  }
  return bits
}

// v0.6 marshallers — kept out of the resource wrappers so they're
// reusable when the same shapes surface elsewhere (render bundles in
// v0.7 will reuse `colorTargetStateToJs` for their emulated pipelines).

function colorTargetStateToJs(t) {
  const out = { format: textureFormatToJs(t.format), writeMask: colorWriteMaskFlagsToBits(t.writeMask) }
  if (t.blend !== undefined) {
    out.blend = {
      color: blendComponentToJs(t.blend.color),
      alpha: blendComponentToJs(t.blend.alpha),
    }
  }
  return out
}

function blendComponentToJs(bc) {
  return {
    operation: bc.operation,
    srcFactor: bc.srcFactor,
    dstFactor: bc.dstFactor,
  }
}

function primitiveStateToJs(p) {
  const out = { topology: p.topology, frontFace: p.frontFace, cullMode: p.cullMode }
  if (p.stripIndexFormat !== undefined) out.stripIndexFormat = p.stripIndexFormat
  return out
}

function depthStencilStateToJs(ds) {
  return {
    format: textureFormatToJs(ds.format),
    depthWriteEnabled: ds.depthWriteEnabled,
    depthCompare: ds.depthCompare,
    stencilFront: stencilFaceStateToJs(ds.stencilFront),
    stencilBack: stencilFaceStateToJs(ds.stencilBack),
    stencilReadMask: ds.stencilReadMask,
    stencilWriteMask: ds.stencilWriteMask,
    depthBias: ds.depthBias,
    depthBiasSlopeScale: ds.depthBiasSlopeScale,
    depthBiasClamp: ds.depthBiasClamp,
  }
}

function stencilFaceStateToJs(f) {
  return {
    compare: f.compare,
    failOp: f.failOp,
    depthFailOp: f.depthFailOp,
    passOp: f.passOp,
  }
}

// ---------------------------------------------------------------------------
// v0.9: limits + adapter-info + feature-name marshalling
// ---------------------------------------------------------------------------
// LIMITS_FIELDS lists every field of the WIT `record limits`. Order is
// insignificant; used by both directions of the marshaller.
//   [WIT-camel field on the wit-js-bindgen boundary,
//    spec camelCase field on GPUSupportedLimits,
//    isU64 (WIT-side value is BigInt / spec-side is Number)]
const LIMITS_FIELDS = [
  ['maxTextureDimension1d', 'maxTextureDimension1D', false],
  ['maxTextureDimension2d', 'maxTextureDimension2D', false],
  ['maxTextureDimension3d', 'maxTextureDimension3D', false],
  ['maxTextureArrayLayers', 'maxTextureArrayLayers', false],
  ['maxBindGroups', 'maxBindGroups', false],
  ['maxBindGroupsPlusVertexBuffers', 'maxBindGroupsPlusVertexBuffers', false],
  ['maxBindingsPerBindGroup', 'maxBindingsPerBindGroup', false],
  ['maxDynamicUniformBuffersPerPipelineLayout', 'maxDynamicUniformBuffersPerPipelineLayout', false],
  ['maxDynamicStorageBuffersPerPipelineLayout', 'maxDynamicStorageBuffersPerPipelineLayout', false],
  ['maxSampledTexturesPerShaderStage', 'maxSampledTexturesPerShaderStage', false],
  ['maxSamplersPerShaderStage', 'maxSamplersPerShaderStage', false],
  ['maxStorageBuffersPerShaderStage', 'maxStorageBuffersPerShaderStage', false],
  ['maxStorageTexturesPerShaderStage', 'maxStorageTexturesPerShaderStage', false],
  ['maxUniformBuffersPerShaderStage', 'maxUniformBuffersPerShaderStage', false],
  ['maxUniformBufferBindingSize', 'maxUniformBufferBindingSize', true],
  ['maxStorageBufferBindingSize', 'maxStorageBufferBindingSize', true],
  ['minUniformBufferOffsetAlignment', 'minUniformBufferOffsetAlignment', false],
  ['minStorageBufferOffsetAlignment', 'minStorageBufferOffsetAlignment', false],
  ['maxVertexBuffers', 'maxVertexBuffers', false],
  ['maxBufferSize', 'maxBufferSize', true],
  ['maxVertexAttributes', 'maxVertexAttributes', false],
  ['maxVertexBufferArrayStride', 'maxVertexBufferArrayStride', false],
  ['maxInterStageShaderVariables', 'maxInterStageShaderVariables', false],
  ['maxColorAttachments', 'maxColorAttachments', false],
  ['maxColorAttachmentBytesPerSample', 'maxColorAttachmentBytesPerSample', false],
  ['maxComputeWorkgroupStorageSize', 'maxComputeWorkgroupStorageSize', false],
  ['maxComputeInvocationsPerWorkgroup', 'maxComputeInvocationsPerWorkgroup', false],
  ['maxComputeWorkgroupSizeX', 'maxComputeWorkgroupSizeX', false],
  ['maxComputeWorkgroupSizeY', 'maxComputeWorkgroupSizeY', false],
  ['maxComputeWorkgroupSizeZ', 'maxComputeWorkgroupSizeZ', false],
  ['maxComputeWorkgroupsPerDimension', 'maxComputeWorkgroupsPerDimension', false],
  ['maxImmediateSize', 'maxImmediateSize', false],
]

// WIT `limits` record → spec GPUSupportedLimits dict. On the
// required-limits path we drop 0/undefined fields so the host applies
// spec defaults instead of clamping.
function witLimitsToJs(wit, { dropZero = false } = {}) {
  const out = {}
  for (const [witKey, specKey, isU64] of LIMITS_FIELDS) {
    const v = wit[witKey]
    if (v === undefined) continue
    const num = isU64 ? Number(v) : v
    if (dropZero && !num) continue
    out[specKey] = num
  }
  return out
}

// Spec GPUSupportedLimits → WIT `limits` record. Missing fields
// (Firefox has omitted several historically) come back as 0 / 0n.
function jsLimitsToWit(js) {
  const out = {}
  for (const [witKey, specKey, isU64] of LIMITS_FIELDS) {
    const raw = js[specKey]
    if (isU64) out[witKey] = raw === undefined || raw === null ? 0n : BigInt(raw)
    else out[witKey] = raw === undefined || raw === null ? 0 : raw
  }
  return out
}

// GPUAdapterInfo (or undefined) → WIT `adapter-info` record. Spec
// browsers publish strings only; Dawn hosts add backend-type /
// adapter-type / vendor-id / device-id. Missing fields default to
// ''/undefined/0.
function adapterInfoFromJs(i) {
  const info = i ?? {}
  return {
    vendor: info.vendor ?? '',
    architecture: info.architecture ?? '',
    device: info.device ?? '',
    description: info.description ?? '',
    backendType: backendTypeFromJs(info.backendType ?? info.backend),
    adapterType: adapterTypeFromJs(info.adapterType ?? info.type),
    vendorId: info.vendorId ?? 0,
    deviceId: info.deviceId ?? 0,
  }
}

function backendTypeFromJs(s) {
  if (s == null) return 'undefined'
  if (s === 'null') return 'null-backend'
  // Dawn spellings — kebab-case on the wire matches WIT enum arms.
  // Defensive-normalize to lowercase: Chromium's swiftshader path
  // returns some fields uppercase; the WebGPU spec is lowercase.
  return String(s).toLowerCase()
}
function adapterTypeFromJs(s) {
  if (s == null) return 'unknown'
  // Dawn strings are already kebab-case (`discrete-gpu` etc.).
  // Chromium's swiftshader returns `"CPU"` uppercase — defensively
  // lowercase.
  // Chromium's Metal backend on macOS returns `"integrated gpu"` /
  // `"discrete gpu"` with SPACES instead of hyphens — normalise
  // whitespace to hyphens so the WIT `adapter-type` enum arm matches
  // (`integrated-gpu`, `discrete-gpu`).
  const norm = String(s).toLowerCase().trim().replace(/\s+/g, '-')
  // Guard against any other string sneaking through — the WIT enum
  // has a fixed set. Unknown values collapse to 'unknown' rather
  // than trapping the frame-bridge dispatcher.
  const KNOWN = new Set(['discrete-gpu', 'integrated-gpu', 'cpu', 'unknown'])
  return KNOWN.has(norm) ? norm : 'unknown'
}

// v0.9: GPUFeatureName string → WIT `feature-name` arm. Two spec arms
// end in `-3d` which WIT can't encode (bare-digit segment); the JS
// glue folds the trailing hyphen so `sliced-3d` becomes `sliced3d`.
function featureNameFromJs(s) {
  if (typeof s !== 'string') return undefined
  return s.replace(/-sliced-3d$/, '-sliced3d')
}
// (Inverse used when marshalling required-features WIT-side enums to
// spec strings — currently required-features is `list<string>` so this
// isn't wired into any code path, kept here for symmetry.)
// function featureNameToJs(s) {
//   return typeof s === 'string' ? s.replace(/-sliced3d$/, '-sliced-3d') : s
// }

// v0.5: texture-usage
const TEXTURE_USAGE_BITS = {
  copySrc: 0x01,
  copyDst: 0x02,
  textureBinding: 0x04,
  storageBinding: 0x08,
  renderAttachment: 0x10,
}

// Formats whose baseline capability includes storage-binding. Dawn/
// emscripten workflows often request usage=STORAGE_BINDING defensively
// on the color attachment; the WebGPU spec is stricter than Dawn and
// rejects the combination unless the format supports it. See createTexture.
const FORMATS_ALLOWING_STORAGE_BINDING = new Set([
  "r32uint","r32sint","r32float",
  "rgba8unorm","rgba8snorm","rgba8uint","rgba8sint",
  "rgba16uint","rgba16sint","rgba16float",
  "rg32uint","rg32sint","rg32float",
  "rgba32uint","rgba32sint","rgba32float",
])
function textureUsageFlagsToBits(flags) {
  let bits = 0
  for (const [name, bit] of Object.entries(TEXTURE_USAGE_BITS)) {
    if (flags?.[name]) bits |= bit
  }
  return bits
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
    'browser:webgpu/types@0.9.0': {},
    'browser:webgpu/gpu@0.9.0': {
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
      // v0.3 additions
      BindGroupLayout: GpuBindGroupLayout,
      BindGroup: GpuBindGroup,
      PipelineLayout: GpuPipelineLayout,
      Sampler: GpuSampler,
      // v0.7 additions
      ComputePipeline: GpuComputePipeline,
      ComputePassEncoder: GpuComputePassEncoder,
      RenderBundle: GpuRenderBundle,
      RenderBundleEncoder: GpuRenderBundleEncoder,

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
