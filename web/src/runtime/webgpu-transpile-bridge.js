// Option E Deployment Phase 2 — WebGPU JS-object bridge for the
// wit-js-bindgen transpile pipeline.
//
// # Positioning
//
// The wit-js-bindgen `transpile` emitter (Phase 2c + Phase 2k JSPI)
// dispatches every `[method]<resource>.<name>` import site as:
//
//     const _self = _ht_..._X.get(handle);
//     const _r = await _self.<methodName>(<descriptor>);
//     _lower_..._Y(_memory, _realloc, args[K], _r);
//
// where `_self` is the JS object at the resource's handle-table slot
// and `<descriptor>` is a JS-shape object whose fields carry
// flag-decoded property maps (e.g. `usage: {mapRead: false, storage:
// true, ...}` not the native GPUBufferUsage bitmask). The transpile
// output ALSO stores the returned value verbatim into the next
// resource's handle table — so every `create*` method must return
// either a Bridged* wrapper OR the raw JS resource (whichever the
// downstream method chain expects to `_self.<methodName>()` against).
//
// The interpreter path routes through
// `web/src/runtime/webgpu-host-impl.js::WebGpuHost` whose methods take
// `(rawResource, descriptor)` pairs and convert the WIT-decoded
// descriptor into a native WebGPU-JS-API descriptor internally. That
// shape doesn't match wit-js-bindgen's `_self.methodName(desc)`
// dispatch — this module wraps every raw `GPU*` object in a
// `Bridged<Xxx>` class whose method surface matches what the
// transpiled output calls, converting flag-object descriptors into
// GPUBufferUsage / GPUShaderStage / GPUMapMode bitmasks + wrapping
// results in `{tag:'ok', val:<Wrapper>}` for the result-typed WIT
// methods and unwrapping BridgedBuffer/etc back to raw resources
// when they arrive as method arguments.
//
// # Reusability
//
// TVM + ExecuTorch adopt lanes share the same `browser:webgpu@0.9.0`
// outer boundary, so this same bridge module is the shared adapter
// for the transpile pipeline across all cognition adopts. Only the
// bench driver / speech.js wire-up differs per lane.
//
// # Result-typed wrap discipline
//
// wit-js-bindgen's `_lower_anon<N>` helpers for `result<X, gpu-error>`
// expect `{tag: 'ok'|'err', val: ...}` — same shape cognition's
// WebGpuHost methods already return. This bridge preserves that
// shape: any wrapper method whose WIT signature returns
// `result<T, gpu-error>` returns `{tag:'ok', val: BridgedT}` on
// success or `{tag:'err', val: {tag:'validation', val:'<msg>'}}` on
// failure. Non-result methods return raw values (bufferSize returns
// bigint, dispatchWorkgroups returns undefined, etc.).
//
// # Handle-table interaction
//
// The bridge does NOT manage handles — that's the transpile output's
// job (`_ht_..._X.insert(v)` / `.get(handle)` inside the emitted
// code). This module just provides the JS objects the transpile
// output inserts / retrieves. Handle churn is fully driven by the
// WIT `[resource-drop]` calls the transpile pipeline emits.

import {
  MappedRange,
  decodeBufferUsage,
  decodeMapMode,
  decodeShaderStage,
  decodeBufferBindingType,
  variantTag,
  maxOutAdapterLimits,
  translateLimits,
  patchWgsl,
} from './webgpu-host-impl.js';

/**
 * Convert a `gpu-error`-style JS error into the WIT variant shape
 * `_lower_GpuError` expects. Same helper cognition WebGpuHost uses
 * internally.
 */
function webgpuError(tag, message) {
  return { tag, val: String(message) };
}

/**
 * Extract the raw JS resource from a Bridged* wrapper, or pass a raw
 * value through unchanged. Used at every arg-marshaling boundary
 * where the wit-js-bindgen transpile passes a wrapper (via handle
 * table lookup) that we need to hand to the underlying native
 * WebGPU JS API in raw form.
 */
function raw(w) {
  return w && typeof w === 'object' && '_raw' in w ? w._raw : w;
}

/**
 * `browser:webgpu/gpu@0.9.0::gpu` — the top-level `request-adapter` /
 * `preferred-canvas-format` funcs. Not a resource but exposed as a
 * bridged object so the driver can pass a single wrapped `gpu` handle
 * into the imports bag.
 */
export class BridgedGpu {
  constructor(rawGpu, gpuGlobals) {
    this._raw = rawGpu;
    this._globals = gpuGlobals;
  }

  async requestAdapter(options) {
    try {
      const opts = options ?? {};
      const pp = opts.powerPreference ?? opts['power-preference'];
      const powerPreference = pp && typeof pp === 'object' && 'tag' in pp
        ? pp.val
        : (pp ?? 'high-performance');
      const forceFallbackAdapter = Boolean(
        opts.forceFallbackAdapter ?? opts['force-fallback-adapter'] ?? false,
      );
      const rawAdapter = await this._raw.requestAdapter({
        powerPreference,
        forceFallbackAdapter,
      });
      // WIT: request-adapter -> option<adapter>. `null`/`undefined`
      // → option::none; wit-js-bindgen's `_lower_anon91` inserts
      // v via handle table on the `!== undefined` branch, so return
      // undefined (not null) for the none arm to match cognition's
      // WebGpuHost.requestAdapter fall-through convention.
      return rawAdapter ? new BridgedAdapter(rawAdapter, this._globals) : undefined;
    } catch {
      return undefined;
    }
  }

  preferredCanvasFormat() {
    try {
      if (typeof this._raw.getPreferredCanvasFormat === 'function') {
        return this._raw.getPreferredCanvasFormat();
      }
    } catch { /* fall through */ }
    return 'bgra8unorm';
  }
}

export class BridgedAdapter {
  constructor(rawAdapter, gpuGlobals) {
    this._raw = rawAdapter;
    this._globals = gpuGlobals;
  }

  async requestDevice(desc) {
    try {
      const d = desc ?? {};
      const requiredFeatures = Array.from(
        d.requiredFeatures ?? d['required-features'] ?? [],
      );
      const rlOpt = d.requiredLimits ?? d['required-limits'];
      let requiredLimits;
      if (rlOpt == null || (typeof rlOpt === 'object' && rlOpt.tag === 'none')) {
        requiredLimits = maxOutAdapterLimits(this._raw);
      } else {
        const inner = (rlOpt && typeof rlOpt === 'object' && 'tag' in rlOpt)
          ? rlOpt.val
          : rlOpt;
        requiredLimits = translateLimits(inner);
      }
      const rawDevice = await this._raw.requestDevice({
        requiredFeatures,
        requiredLimits,
      });
      return { tag: 'ok', val: new BridgedDevice(rawDevice, this._globals) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('other', e?.message ?? String(e)) };
    }
  }

  info() {
    const info = this._raw?.info ?? {};
    return {
      vendor: String(info.vendor ?? ''),
      architecture: String(info.architecture ?? ''),
      device: String(info.device ?? ''),
      description: String(info.description ?? ''),
    };
  }

  // v0.8 additive.
  getLimits() {
    // Reuse the interpreter-side limitsRecordFromJs semantics via
    // WebGpuHost helper. Import path avoided — reproduce the tiny
    // subset here to keep the bridge dependency-narrow.
    return _reifyLimits(this._raw?.limits);
  }

  getFeatures() {
    const features = this._raw?.features;
    if (!features) return [];
    try {
      return Array.from(features).map((f) => String(f));
    } catch {
      const out = [];
      try { features.forEach((f) => out.push(String(f))); } catch { /* noop */ }
      return out;
    }
  }

  hasFeature(feature) {
    const features = this._raw?.features;
    if (!features) return false;
    const name = String(feature ?? '');
    if (typeof features.has === 'function') return !!features.has(name);
    try {
      for (const f of features) if (String(f) === name) return true;
    } catch { /* noop */ }
    return false;
  }
}

export class BridgedDevice {
  constructor(rawDevice, gpuGlobals) {
    this._raw = rawDevice;
    this._globals = gpuGlobals;
    this._GPUBufferUsage = gpuGlobals.GPUBufferUsage;
    this._GPUMapMode = gpuGlobals.GPUMapMode;
    this._GPUShaderStage = gpuGlobals.GPUShaderStage;
  }

  createShaderModule(wgslSource) {
    try {
      const code = patchWgsl(String(wgslSource));
      const rawModule = this._raw.createShaderModule({ code });
      return { tag: 'ok', val: new BridgedShaderModule(rawModule) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createBuffer(descriptor) {
    try {
      const size = typeof descriptor.size === 'bigint'
        ? Number(descriptor.size)
        : (descriptor.size >>> 0);
      const usage = decodeBufferUsage(this._GPUBufferUsage, descriptor.usage);
      const mappedAtCreation = Boolean(
        descriptor.mappedAtCreation ?? descriptor['mapped-at-creation'],
      );
      const rawBuffer = this._raw.createBuffer({ size, usage, mappedAtCreation });
      return { tag: 'ok', val: new BridgedBuffer(rawBuffer) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createCommandEncoder() {
    // No result wrapper — WIT direct return.
    return new BridgedCommandEncoder(this._raw.createCommandEncoder());
  }

  createBindGroupLayout(descOrEntries) {
    try {
      const entriesIn = (descOrEntries && typeof descOrEntries === 'object' && 'entries' in descOrEntries)
        ? descOrEntries.entries
        : descOrEntries;
      const jsEntries = Array.from(entriesIn ?? [], (entry) => {
        const jsEntry = {
          binding: entry.binding >>> 0,
          visibility: decodeShaderStage(this._GPUShaderStage, entry.visibility),
        };
        const { tag: tyTag, val: tyVal } = variantTag(entry.ty ?? entry.type);
        switch (tyTag) {
          case 'buffer': {
            const bbl = tyVal ?? {};
            const jsBuffer = {
              type: decodeBufferBindingType(bbl.type ?? bbl['%type'] ?? 'storage'),
              hasDynamicOffset: Boolean(
                bbl.hasDynamicOffset ?? bbl['has-dynamic-offset'] ?? false,
              ),
            };
            const mbs = bbl.minBindingSize ?? bbl['min-binding-size'];
            if (mbs != null) jsBuffer.minBindingSize = Number(mbs);
            jsEntry.buffer = jsBuffer;
            break;
          }
          case 'sampler': {
            const sbl = tyVal ?? {};
            jsEntry.sampler = { type: sbl.type ?? sbl['%type'] ?? 'filtering' };
            break;
          }
          case 'texture': {
            const tbl = tyVal ?? {};
            jsEntry.texture = {
              sampleType: tbl.sampleType ?? tbl['sample-type'] ?? 'float',
              viewDimension: tbl.viewDimension ?? tbl['view-dimension'] ?? '2d',
              multisampled: Boolean(tbl.multisampled),
            };
            break;
          }
          case 'storage-texture':
          case 'storageTexture': {
            const stbl = tyVal ?? {};
            jsEntry.storageTexture = {
              access: stbl.access ?? 'write-only',
              format: stbl.format,
              viewDimension: stbl.viewDimension ?? stbl['view-dimension'] ?? '2d',
            };
            break;
          }
          default:
            throw webgpuError('validation', `unknown binding-type tag '${tyTag}'`);
        }
        return jsEntry;
      });
      const layout = this._raw.createBindGroupLayout({ entries: jsEntries });
      return { tag: 'ok', val: new BridgedBindGroupLayout(layout) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createBindGroup(descriptor) {
    // In the transpile call site, the `layout` arg to create-bind-group
    // is passed EXTERNALLY (as the second arg, not inside the descriptor);
    // the emitted call is:
    //   _self.createBindGroup({ layout: _ht_...bind_group_layout.get(args[1]),
    //                           entries: _readList(...) })
    // So `descriptor.layout` here IS a BridgedBindGroupLayout wrapper.
    try {
      const layout = raw(descriptor.layout);
      const jsEntries = Array.from(descriptor.entries ?? [], (entry) => {
        const binding = entry.binding >>> 0;
        const { tag: rTag, val: rVal } = variantTag(entry.resource ?? entry['%resource']);
        switch (rTag) {
          case 'buffer': {
            const bb = rVal ?? {};
            const res = { buffer: raw(bb.buffer) };
            const offset = bb.offset;
            if (offset != null && Number(offset) > 0) res.offset = Number(offset);
            const size = bb.size;
            if (size != null) res.size = Number(size);
            return { binding, resource: res };
          }
          case 'sampler':
            return { binding, resource: raw(rVal) };
          case 'texture-view':
          case 'textureView':
            return { binding, resource: raw(rVal) };
          default:
            throw webgpuError('validation', `unknown binding-resource tag '${rTag}'`);
        }
      });
      const group = this._raw.createBindGroup({ layout, entries: jsEntries });
      return { tag: 'ok', val: new BridgedBindGroup(group) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createPipelineLayout(layouts) {
    // Transpile emits: `_self.createPipelineLayout(_readList(..., readElem))`
    // where readElem gets each list element from `_ht_..._bind_group_layout.get(u32)`.
    // So each element is a BridgedBindGroupLayout wrapper.
    try {
      const bindGroupLayouts = Array.from(layouts ?? [], (l) => raw(l));
      const layout = this._raw.createPipelineLayout({ bindGroupLayouts });
      return { tag: 'ok', val: new BridgedPipelineLayout(layout) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createComputePipeline(descriptor) {
    // Transpile emits: `_self.createComputePipeline({
    //   compute: { module: _ht_..._shader_module.get(args[1]),
    //              entryPoint: _readString(...) },
    //   layout: (variant-tag-dispatch) })`
    try {
      const compute = descriptor.compute ?? {};
      const module = raw(compute.module);
      const entryPoint = String(compute.entryPoint ?? compute['entry-point'] ?? 'main');
      const { tag: layoutTag, val: layoutVal } = variantTag(descriptor.layout);
      let jsLayout;
      if (layoutTag === 'auto' || layoutTag == null) {
        jsLayout = 'auto';
      } else if (layoutTag === 'explicit') {
        jsLayout = raw(layoutVal);
      } else {
        throw webgpuError('validation', `unknown pipeline-layout-option tag '${layoutTag}'`);
      }
      const pipeline = this._raw.createComputePipeline({
        layout: jsLayout,
        compute: { module, entryPoint },
      });
      return { tag: 'ok', val: new BridgedComputePipeline(pipeline) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  async onSubmittedWorkDone() {
    try {
      const status = await this._raw.queue.onSubmittedWorkDone();
      if (status == null || status === 'success') return 'success';
      if (status === 'error') return 'error';
      return 'unknown';
    } catch {
      return 'error';
    }
  }

  queueWriteBuffer(buffer, dstOffset, data) {
    // Transpile call site passes buffer as _ht_..._buffer.get(handle) —
    // a BridgedBuffer wrapper. Unwrap.
    const rawBuffer = raw(buffer);
    const off = typeof dstOffset === 'bigint' ? Number(dstOffset) : Number(dstOffset);
    const bytes = data instanceof Uint8Array
      ? data
      : Uint8Array.from(data, (b) => (typeof b === 'number' ? b : b?.val ?? 0) & 0xff);
    this._raw.queue.writeBuffer(rawBuffer, off, bytes, 0, bytes.byteLength);
  }

  submit(commandBuffers) {
    // Transpile passes each element as _ht_..._command_buffer.get(u32) —
    // BridgedCommandBuffer wrappers.
    const raws = Array.from(commandBuffers ?? [], (cb) => raw(cb));
    this._raw.queue.submit(raws);
  }

  // v0.8 additive — device.get-limits().
  getLimits() {
    return _reifyLimits(this._raw?.limits);
  }

  // Render-side stubs — cognition doesn't drive them in ORT, but the
  // transpile output enumerates them all. Return validation errors so
  // any caller gets a clean diagnostic.
  createRenderPipeline() { return { tag: 'err', val: webgpuError('validation', 'render-pipeline not routed in transpile bridge') }; }
  createRenderBundleEncoder() { return { tag: 'err', val: webgpuError('validation', 'render-bundle-encoder not routed in transpile bridge') }; }
  createTexture() { return { tag: 'err', val: webgpuError('validation', 'texture not routed in transpile bridge') }; }
  createSampler() { return { tag: 'err', val: webgpuError('validation', 'sampler not routed in transpile bridge') }; }
  getCanvasContext() { return null; }
  createQuerySet() { return { tag: 'err', val: webgpuError('validation', 'query-set not routed in transpile bridge') }; }
}

/**
 * Reify the JS `GPUSupportedLimits`-shaped object into the WIT
 * `limits` record shape (kebab-cased field names). Duplicates a
 * subset of webgpu-host-impl.js::limitsRecordFromJs — kept narrow to
 * avoid a circular JS-side import. WIT_LIMITS_FIELDS in
 * webgpu-host-impl.js is the canonical order + defaults.
 */
function _reifyLimits(jsLimits) {
  const src = jsLimits ?? {};
  const map = [
    ['max-texture-dimension-d1', 'maxTextureDimension1D', 8192],
    ['max-texture-dimension-d2', 'maxTextureDimension2D', 8192],
    ['max-texture-dimension-d3', 'maxTextureDimension3D', 2048],
    ['max-texture-array-layers', 'maxTextureArrayLayers', 256],
    ['max-bind-groups', 'maxBindGroups', 4],
    ['max-uniform-buffer-binding-size', 'maxUniformBufferBindingSize', 65536],
    ['max-storage-buffer-binding-size', 'maxStorageBufferBindingSize', 134217728],
    ['max-vertex-buffers', 'maxVertexBuffers', 8],
    ['max-vertex-attributes', 'maxVertexAttributes', 16],
    ['max-compute-workgroup-size-x', 'maxComputeWorkgroupSizeX', 256],
    ['max-compute-workgroup-size-y', 'maxComputeWorkgroupSizeY', 256],
    ['max-compute-workgroup-size-z', 'maxComputeWorkgroupSizeZ', 64],
    ['max-compute-workgroups-per-dimension', 'maxComputeWorkgroupsPerDimension', 65535],
  ];
  const out = {};
  for (const [wit, js, def] of map) {
    const raw = src[js];
    const n = typeof raw === 'bigint' ? Number(raw)
      : (typeof raw === 'number' && Number.isFinite(raw) ? raw : def);
    out[wit] = n;
  }
  return out;
}

export class BridgedBuffer {
  constructor(rawBuffer) {
    this._raw = rawBuffer;
  }
  size() { return BigInt(this._raw.size >>> 0); }
  usage() { return (this._raw.usage ?? 0) >>> 0; }
  async mapAsync(modeFlags, offset, size) {
    try {
      const globals = globalThis.GPUMapMode ? globalThis : null;
      // Fall back through _raw._gpuGlobals if present. This bridge does
      // not carry GPUMapMode locally — reach through the raw's globals.
      const GPUMapMode = globals?.GPUMapMode
        ?? (this._raw._GPUMapMode) // legacy path (some polyfills)
        ?? _GLOBAL_GPU_MAP_MODE;
      const mode = decodeMapMode(GPUMapMode, modeFlags);
      const off = typeof offset === 'bigint' ? Number(offset) : Number(offset ?? 0);
      const sz = typeof size === 'bigint' ? Number(size) : Number(size ?? this._raw.size);
      await this._raw.mapAsync(mode, off, sz);
      return { tag: 'ok', val: null };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }
  getMappedRange(offset, size) {
    try {
      const off = typeof offset === 'bigint' ? Number(offset) : Number(offset ?? 0);
      const sz = typeof size === 'bigint' ? Number(size) : Number(size ?? this._raw.size);
      const ab = this._raw.getMappedRange(off, sz);
      return { tag: 'ok', val: new BridgedMappedRange(new MappedRange(ab)) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }
  unmap() { this._raw.unmap(); }
  destroy() { this._raw.destroy(); }
}

// Populated by installGlobalGpuGlobals() at driver boot so
// BridgedBuffer.mapAsync can decode the flag-object → bitmask without
// carrying the globals reference through every wrapper.
let _GLOBAL_GPU_MAP_MODE = null;

export function installGpuGlobalsForBridge(globals) {
  if (globals?.GPUMapMode) _GLOBAL_GPU_MAP_MODE = globals.GPUMapMode;
}

export class BridgedMappedRange {
  constructor(mappedRange) {
    this._raw = mappedRange;
  }
  byteSize() { return this._raw.byteSize(); }
  read(offset, size) {
    const off = typeof offset === 'bigint' ? Number(offset) : Number(offset ?? 0);
    const sz = typeof size === 'bigint' ? Number(size) : Number(size ?? 0);
    return this._raw.read(off, sz);
  }
  write(offset, data) {
    const off = typeof offset === 'bigint' ? Number(offset) : Number(offset ?? 0);
    return this._raw.write(off, data);
  }
}

export class BridgedShaderModule {
  constructor(rawModule) { this._raw = rawModule; }
}
export class BridgedComputePipeline {
  constructor(rawPipeline) { this._raw = rawPipeline; }
}
export class BridgedBindGroupLayout {
  constructor(rawLayout) { this._raw = rawLayout; }
}
export class BridgedBindGroup {
  constructor(rawGroup) { this._raw = rawGroup; }
}
export class BridgedPipelineLayout {
  constructor(rawLayout) { this._raw = rawLayout; }
}

export class BridgedCommandEncoder {
  constructor(rawEncoder) { this._raw = rawEncoder; }
  beginComputePass() { return new BridgedComputePassEncoder(this._raw.beginComputePass()); }
  finish() { return new BridgedCommandBuffer(this._raw.finish()); }
  copyBufferToBuffer(src, srcOffset, dst, dstOffset, size) {
    this._raw.copyBufferToBuffer(
      raw(src),
      typeof srcOffset === 'bigint' ? Number(srcOffset) : Number(srcOffset),
      raw(dst),
      typeof dstOffset === 'bigint' ? Number(dstOffset) : Number(dstOffset),
      typeof size === 'bigint' ? Number(size) : Number(size),
    );
  }
}

export class BridgedCommandBuffer {
  constructor(rawCmdBuffer) { this._raw = rawCmdBuffer; }
}

export class BridgedComputePassEncoder {
  constructor(rawPass) { this._raw = rawPass; }
  setPipeline(pipeline) { this._raw.setPipeline(raw(pipeline)); }
  setBindGroup(index, group, dynamicOffsets) {
    const offs = dynamicOffsets ? Array.from(dynamicOffsets) : [];
    this._raw.setBindGroup(index >>> 0, raw(group), offs);
  }
  dispatchWorkgroups(x, y, z) {
    this._raw.dispatchWorkgroups(x >>> 0, y >>> 0, z >>> 0);
  }
  end() { this._raw.end(); }
}

/**
 * Build a `browser:webgpu/gpu@0.9.0` imports bag from a raw
 * `navigator.gpu`-shaped object + WebGPU JS-global constants.
 * Suitable for handing to wit-js-bindgen-transpiled modules that
 * declared `--async-imports=browser:webgpu/gpu@0.9.0`.
 *
 * The returned bag exposes ONLY the free-standing top-level function
 * `request-adapter`. Every subsequent `[method]<resource>.<name>` is
 * dispatched by the transpile output directly on the Bridged*
 * wrapper the previous call inserted into its handle table — so
 * only the entry point needs to appear in the imports bag.
 */
export function createBridgedWebGpuImports(rawGpu, gpuGlobals) {
  installGpuGlobalsForBridge(gpuGlobals);
  const bridged = new BridgedGpu(rawGpu, gpuGlobals);
  return {
    'request-adapter': async (options) => bridged.requestAdapter(options),
    'preferred-canvas-format': () => bridged.preferredCanvasFormat(),
  };
}
