// Browser + Node satisfier for `browser:webgpu/gpu@0.9.0`
// (the shared cross-org WIT surface M15 migrates cognition onto — vendored
// from tegmentum/browser-wit under `wit-packages/browser-webgpu/`).
//
// # Positioning
//
// Sibling to `web/src/runtime/onnx-runtime-impl.js`. Same shape as the M14
// host:webgpu@0.1.0 satisfier this replaces:
//   - Content-lives-here-JS-side impls of every WIT resource + method.
//   - A factory (`createWebGpuHostImpl`) that lets callers inject a
//     specific `navigator.gpu`-shaped object (browser default) or a
//     Node-backed one built from the `webgpu` npm package.
//   - Wire-up into `web/src/runtime/speech.js::configureRuntimePipeline` is
//     the deployer's responsibility — this module carries no globals.
//
// # Full-interface import (M15.1 decision)
//
// browser:webgpu@0.9.0's `gpu` interface bundles the full render +
// compute + canvas + textures + samplers surface. cognition's TVM path
// only touches the compute slice, but per the M15.1 partial-world
// decision we import the entire interface and stub the render half.
// Render-side methods (create-render-pipeline, canvas contexts,
// samplers, textures, etc.) either thin-passthrough to the underlying
// WebGPU JS API (works trivially — navigator.gpu / the `webgpu` npm
// package supports all of it) or route to `_notRouted(name)` which
// returns a `gpu-error::validation("render surface not routed in
// cognition")`. Passthrough is preferred where the JS-side shape is
// obvious; stubs land where a real host-side dependency would be
// required (canvas / DOM selectors).
//
// # WebGPU JS API assumed
//
// Both `navigator.gpu` (browser) and the object returned by
// `create([])` from the `webgpu` npm package (Node) expose the same
// surface (per the WebGPU IDL) — `requestAdapter()`,
// `adapter.requestDevice()`, `device.createBuffer()`,
// `device.queue.writeBuffer()`, `device.queue.submit()`,
// `buffer.mapAsync()`, `buffer.getMappedRange()`, `buffer.unmap()`,
// etc. The provider only calls into methods the WebGPU spec (W3C
// Recommendation) defines; either backend satisfies it.
//
// # Async surfaces
//
// `request-adapter`, `adapter.request-device`, `buffer.map-async`,
// `device.on-submitted-work-done` are declared as plain (synchronous)
// functions in the WIT per browser-wit's async-model doc-comment. This
// module returns a Promise from those methods; the runtime-guest's
// JSPI-shim (wit-js-bindgen's host-call wrapper) awaits the returned
// Promise inside the guest stack before writing the frame back to the
// caller. Matches the pattern `onnx-runtime-impl.js::SessionInstance.run`
// uses.
//
// # Handle-table model
//
// WIT resources cross the wasm boundary as opaque `own<T>` handles
// (u32 integers on the wire). The router in `speech.js` mints and
// resolves handles via a per-interface `Map<u32, jsObject>` — same
// pattern as `_sessionInstances` for host:onnx-runtime. This module
// stays handle-agnostic: it works with actual JS `GPUAdapter`,
// `GPUDevice`, `GPUBuffer`, ..., our own `MappedRange` wrapper for the
// new mapped-range resource, and lets the router upstream do the
// wire-level bookkeeping.
//
// # WIT vs host-owned resources
//
// Most resources correspond 1:1 to a JS `GPU*` object (device, buffer,
// shader-module, ...). Two are host-owned wrappers around JS state:
//   - `mapped-range` — wraps the ArrayBuffer returned by
//     `buffer.getMappedRange()`. The wrapper stores the ArrayBuffer so
//     later `read()` / `write()` calls can copy against it; the WebGPU
//     spec invalidates the ArrayBuffer on `unmap()` / `destroy()`,
//     which callers must sequence before the mapped-range handle drops.
//   - `pipeline-layout` — corresponds to JS `GPUPipelineLayout`. No
//     wrapper; a JS pipeline-layout object flows through the handle
//     table directly.

const HAS_NAVIGATOR_GPU =
  typeof navigator !== 'undefined' && navigator && 'gpu' in navigator;

function webgpuError(tag, message) {
  return { tag, val: String(message) };
}

/**
 * TVM 0.25's WGSL codegen (src/backend/webgpu/codegen/codegen_webgpu.cc)
 * emits the C99 float-infinity literal `inff` when lowering `tir.isinf(x)`
 * to `abs(x) == inff`. WGSL v1 has no such identifier — `inff` is neither
 * a keyword nor a builtin — so the shader fails to parse with
 * `error: unresolved value 'inff'`. Encoder-on-WebGPU (M14.6b) trips it
 * in the length-mask fusion kernel that pulls `isnan`/`isfinite`/`isinf`
 * together.
 *
 * WGSL const-eval rejects `bitcast<f32>(0x7f800000u)` with
 * `value inf cannot be represented as 'f32'` — no way to name +inf at
 * module scope. Substituting a large finite sentinel (max f32 =
 * 3.4028235e38) is functionally equivalent for finite operands: the
 * enclosing check is `abs(x) == inff`, so when x is finite the LHS is
 * finite and the equality is false either way. VITS TTS activations do
 * not reach +/- MAX_F32 in practice; the substituted branch stays false
 * for real inputs. Decoder-on-WebGPU (M14.7) has no `inff` — the
 * polyfill is inert there.
 */
const WGSL_INFF_SENTINEL = '1.0e37f';

export function patchWgsl(src) {
  if (/\binff\b/.test(src)) {
    return src.replace(/\binff\b/g, WGSL_INFF_SENTINEL);
  }
  return src;
}

/**
 * Convert a WIT `buffer-usage` flags value (an object like
 * `{ storage: true, copySrc: true, ... }` — the flags-decode shape
 * `web/src/runtime/codec.js` produces, or the jco-emitted camelCase
 * equivalent) into a WebGPU `GPUBufferUsage` bitmask. Accepts either
 * the decoded-object form (name-keyed) or a raw u32 bit-mask (some
 * hand-rolled routers pass the wire value through unmodified — bit
 * positions per the browser-wit WIT declaration order: `map-read=1<<0,
 * map-write=1<<1, copy-src=1<<2, copy-dst=1<<3, index=1<<4, vertex=1<<5,
 * uniform=1<<6, storage=1<<7, indirect=1<<8, query-resolve=1<<9`).
 * Note: browser-wit's declaration order differs from cognition's
 * retiring host:webgpu@0.1.0 — `storage` shifted from `1<<4` to `1<<7`
 * and `uniform` from `1<<5` to `1<<6` when `index` + `vertex` slid in
 * between `copy-dst` and the compute flags. Router code that constructs
 * raw masks must use the new bit positions.
 */
export function decodeBufferUsage(GPUBufferUsage, flags) {
  const f = flags ?? {};
  if (typeof f === 'number') {
    // Raw u32 mask per browser:webgpu WIT declaration order.
    let mask = 0;
    if (f & (1 << 0)) mask |= GPUBufferUsage.MAP_READ;
    if (f & (1 << 1)) mask |= GPUBufferUsage.MAP_WRITE;
    if (f & (1 << 2)) mask |= GPUBufferUsage.COPY_SRC;
    if (f & (1 << 3)) mask |= GPUBufferUsage.COPY_DST;
    if (f & (1 << 4)) mask |= GPUBufferUsage.INDEX;
    if (f & (1 << 5)) mask |= GPUBufferUsage.VERTEX;
    if (f & (1 << 6)) mask |= GPUBufferUsage.UNIFORM;
    if (f & (1 << 7)) mask |= GPUBufferUsage.STORAGE;
    if (f & (1 << 8)) mask |= GPUBufferUsage.INDIRECT;
    if (f & (1 << 9)) mask |= GPUBufferUsage.QUERY_RESOLVE;
    return mask;
  }
  const on = (a, b) => Boolean(f[a] || f[b]);
  let mask = 0;
  if (on('mapRead', 'map-read')) mask |= GPUBufferUsage.MAP_READ;
  if (on('mapWrite', 'map-write')) mask |= GPUBufferUsage.MAP_WRITE;
  if (on('copySrc', 'copy-src')) mask |= GPUBufferUsage.COPY_SRC;
  if (on('copyDst', 'copy-dst')) mask |= GPUBufferUsage.COPY_DST;
  if (on('index', 'index')) mask |= GPUBufferUsage.INDEX;
  if (on('vertex', 'vertex')) mask |= GPUBufferUsage.VERTEX;
  if (on('uniform', 'uniform')) mask |= GPUBufferUsage.UNIFORM;
  if (on('storage', 'storage')) mask |= GPUBufferUsage.STORAGE;
  if (on('indirect', 'indirect')) mask |= GPUBufferUsage.INDIRECT;
  if (on('queryResolve', 'query-resolve')) mask |= GPUBufferUsage.QUERY_RESOLVE;
  return mask;
}

/**
 * Convert a WIT `map-mode` flags value into a WebGPU `GPUMapMode`
 * bitmask. Same liberal-decode discipline as {@link decodeBufferUsage}.
 */
export function decodeMapMode(GPUMapMode, flags) {
  const f = flags ?? {};
  if (typeof f === 'number') {
    let mask = 0;
    if (f & (1 << 0)) mask |= GPUMapMode.READ;
    if (f & (1 << 1)) mask |= GPUMapMode.WRITE;
    return mask;
  }
  let mask = 0;
  if (f.read) mask |= GPUMapMode.READ;
  if (f.write) mask |= GPUMapMode.WRITE;
  return mask;
}

/**
 * Convert a WIT `shader-stage` flags value (vertex / fragment /
 * compute) into a WebGPU `GPUShaderStage` bitmask. Liberal decode
 * matching {@link decodeBufferUsage}.
 */
export function decodeShaderStage(GPUShaderStage, flags) {
  const f = flags ?? {};
  if (typeof f === 'number') {
    let mask = 0;
    if (f & (1 << 0)) mask |= GPUShaderStage.VERTEX;
    if (f & (1 << 1)) mask |= GPUShaderStage.FRAGMENT;
    if (f & (1 << 2)) mask |= GPUShaderStage.COMPUTE;
    return mask;
  }
  let mask = 0;
  if (f.vertex) mask |= GPUShaderStage.VERTEX;
  if (f.fragment) mask |= GPUShaderStage.FRAGMENT;
  if (f.compute) mask |= GPUShaderStage.COMPUTE;
  return mask;
}

/**
 * Convert the WIT `buffer-binding-type` enum arm (`uniform` /
 * `storage` / `read-only-storage`) into the JS
 * `GPUBufferBindingType` string. 1:1 rename modulo the browser-wit
 * decision to drop the `-buffer` suffix that host:webgpu@0.1.0 had.
 */
export function decodeBufferBindingType(t) {
  switch (t) {
    case 'uniform':
    case 'storage':
    case 'read-only-storage':
    case 'readOnlyStorage':
      return t === 'readOnlyStorage' ? 'read-only-storage' : t;
    default:
      throw webgpuError('validation',
        `unsupported buffer-binding-type '${t}'`);
  }
}

/**
 * Unwrap a WIT variant into a `{tag, val}` shape. jco emits variants
 * as `{tag: 'buffer', val: {...}}`; some hand-rolled decoders pass
 * `{tag, val}` differently. Be liberal and fall back to the object
 * itself if there is no explicit `tag` field (implicit-single-arm
 * carriers — rare but possible for `pipeline-layout-option::auto`
 * which has no payload).
 */
export function variantTag(v) {
  if (v && typeof v === 'object' && 'tag' in v) return { tag: v.tag, val: v.val };
  if (typeof v === 'string') return { tag: v, val: undefined };
  return { tag: undefined, val: v };
}

/**
 * Shared descriptor translator for `create-compute-pipeline` and the
 * batched `create-compute-pipelines-async`. Takes the wit-lowered
 * `{compute: {module, entryPoint}, layout: pipeline-layout-option}`
 * shape and returns the JS `GPUComputePipelineDescriptor` shape.
 *
 * Throws `webgpuError('validation', ...)` on unknown layout variants
 * (batched callers should catch per-descriptor so one bad entry
 * doesn't sink the whole batch).
 */
function _toJsComputePipelineDescriptor(descriptor) {
  const compute = descriptor.compute ?? {};
  const layoutOpt = descriptor.layout;
  const { tag: layoutTag, val: layoutVal } = variantTag(layoutOpt);
  let jsLayout;
  if (layoutTag === 'auto' || layoutTag == null) {
    jsLayout = 'auto';
  } else if (layoutTag === 'explicit') {
    jsLayout = layoutVal;
  } else {
    throw webgpuError('validation',
      `unknown pipeline-layout-option tag '${layoutTag}'`);
  }
  // WIT `compute-state.constants: list<constant-entry>` decodes as
  // `[{key: string, value: number}, ...]`.  WebGPU JS expects a
  // record `{[name]: number}` at `compute.constants`.  Convert.
  // ggml-webgpu declares pipeline-overridable constants like
  // `bytes_per_thread` and `wg_size`; without threading them
  // through, `createComputePipeline` silently produces an invalid
  // pipeline that only surfaces at dispatch time.
  const constants = {};
  const constantEntries = compute.constants ?? compute['constants'];
  if (Array.isArray(constantEntries)) {
    for (const entry of constantEntries) {
      if (!entry || typeof entry !== 'object') continue;
      const key = entry.key ?? entry['key'];
      const value = entry.value ?? entry['value'];
      if (key != null && Number.isFinite(Number(value))) {
        constants[String(key)] = Number(value);
      }
    }
  }
  return {
    layout: jsLayout,
    compute: {
      module: compute.module,
      entryPoint: String(compute.entryPoint ?? compute['entry-point'] ?? 'main'),
      constants,
    },
  };
}

/**
 * `mapped-range` — host-side wrapper around the ArrayBuffer returned by
 * `GPUBuffer.getMappedRange(...)`. The WIT `mapped-range` resource
 * doesn't have a direct JS counterpart; we synthesize one so `read` /
 * `write` / `byte-size` can be dispatched against a stable handle.
 *
 * Lifetime: the underlying ArrayBuffer is invalidated by the WebGPU
 * spec on `buffer.unmap()` / `buffer.destroy()`. Callers must drop the
 * mapped-range resource before unmapping (or accept that read/write
 * after invalidation raises `gpu-error::validation`). The router mints
 * an own<mapped-range> handle for this wrapper and drops it when the
 * guest drops its own<> handle.
 */
export class MappedRange {
  constructor(arrayBuffer) {
    this._ab = arrayBuffer;
  }
  byteSize() {
    return BigInt(this._ab?.byteLength ?? 0);
  }
  read(offset, size) {
    if (!this._ab) {
      throw webgpuError('validation', 'mapped-range: ArrayBuffer no longer valid (unmapped?)');
    }
    const off = Number(offset ?? 0);
    const sz = Number(size ?? (this._ab.byteLength - off));
    if (off < 0 || sz < 0 || off + sz > this._ab.byteLength) {
      throw webgpuError('validation',
        `mapped-range.read: [${off}, ${off + sz}) out of range [0, ${this._ab.byteLength})`);
    }
    const view = new Uint8Array(this._ab, off, sz);
    const out = new Uint8Array(sz);
    out.set(view);
    return out;
  }
  write(offset, data) {
    if (!this._ab) {
      throw webgpuError('validation', 'mapped-range: ArrayBuffer no longer valid (unmapped?)');
    }
    const off = Number(offset ?? 0);
    const bytes = data instanceof Uint8Array
      ? data
      : Uint8Array.from(data, (b) => (typeof b === 'number' ? b : b?.val ?? 0) & 0xff);
    if (off < 0 || off + bytes.byteLength > this._ab.byteLength) {
      throw webgpuError('validation',
        `mapped-range.write: [${off}, ${off + bytes.byteLength}) out of range [0, ${this._ab.byteLength})`);
    }
    new Uint8Array(this._ab, off, bytes.byteLength).set(bytes);
    return { tag: 'ok', val: null };
  }
}

/**
 * WIT limits (record with kebab-cased `max-*-*` fields) → JS
 * `requiredLimits` shape (`max*`). jco decodes fields to camelCase
 * which maps directly to the JS names; we accept both. Bare-digit
 * segments in the WIT spec (`max-texture-dimension-d1`) round-trip to
 * `maxTextureDimension1D` on the JS side per the browser-wit rebinding
 * note in `record limits`.
 */
const WIT_LIMITS_TO_JS = new Map([
  ['max-texture-dimension1d', 'maxTextureDimension1D'],
  ['max-texture-dimension2d', 'maxTextureDimension2D'],
  ['max-texture-dimension3d', 'maxTextureDimension3D'],
  ['max-texture-array-layers', 'maxTextureArrayLayers'],
  ['max-bind-groups', 'maxBindGroups'],
  ['max-uniform-buffer-binding-size', 'maxUniformBufferBindingSize'],
  ['max-storage-buffer-binding-size', 'maxStorageBufferBindingSize'],
  ['max-vertex-buffers', 'maxVertexBuffers'],
  ['max-vertex-attributes', 'maxVertexAttributes'],
  ['max-compute-workgroup-size-x', 'maxComputeWorkgroupSizeX'],
  ['max-compute-workgroup-size-y', 'maxComputeWorkgroupSizeY'],
  ['max-compute-workgroup-size-z', 'maxComputeWorkgroupSizeZ'],
  ['max-compute-workgroups-per-dimension', 'maxComputeWorkgroupsPerDimension'],
  // jco camelCase form — pass through
  ['maxTextureDimensionD1', 'maxTextureDimension1D'],
  ['maxTextureDimensionD2', 'maxTextureDimension2D'],
  ['maxTextureDimensionD3', 'maxTextureDimension3D'],
]);

export function translateLimits(witLimits) {
  const out = {};
  for (const [k, v] of Object.entries(witLimits)) {
    if (v == null) continue;
    const jsKey = WIT_LIMITS_TO_JS.get(k) ?? k;
    const n = typeof v === 'bigint' ? Number(v) : v;
    if (typeof n === 'number' && Number.isFinite(n)) out[jsKey] = n;
  }
  return out;
}

/**
 * WIT limits field ordering, kinds, JS-key mapping, and spec-default
 * fallback values. Encoded as an ordered table so
 * {@link limitsRecordFromJs} yields a WIT record whose field order
 * matches the WIT declaration in `wit-packages/browser-webgpu/wit/
 * webgpu.wit` (v0.8: 31 fields, widened from the v0.1-v0.7 13-field
 * subset per browser-wit commit `3d05984`). Kind selects u32 vs u64
 * on the wire; `default` is the WebGPU spec's default limit — used
 * only when a browser or the Node `webgpu` package omits the property
 * from `GPUSupportedLimits` (safe upper bound: never negotiates a
 * larger request than the adapter actually supports, since these are
 * *reported* limits, not *requested*).
 *
 * Source: WebGPU spec §GPUSupportedLimits (spec-default column) +
 * browser-wit `record limits` field declaration order at 3d05984.
 */
export const WIT_LIMITS_FIELDS = [
  // v0.1-v0.7 fields (unchanged; same declaration order)
  ['max-texture-dimension1d', 'u32', 'maxTextureDimension1D', 8192],
  ['max-texture-dimension2d', 'u32', 'maxTextureDimension2D', 8192],
  ['max-texture-dimension3d', 'u32', 'maxTextureDimension3D', 2048],
  ['max-texture-array-layers', 'u32', 'maxTextureArrayLayers', 256],
  ['max-bind-groups', 'u32', 'maxBindGroups', 4],
  ['max-uniform-buffer-binding-size', 'u64', 'maxUniformBufferBindingSize', 65536],
  ['max-storage-buffer-binding-size', 'u64', 'maxStorageBufferBindingSize', 134217728],
  ['max-vertex-buffers', 'u32', 'maxVertexBuffers', 8],
  ['max-vertex-attributes', 'u32', 'maxVertexAttributes', 16],
  ['max-compute-workgroup-size-x', 'u32', 'maxComputeWorkgroupSizeX', 256],
  ['max-compute-workgroup-size-y', 'u32', 'maxComputeWorkgroupSizeY', 256],
  ['max-compute-workgroup-size-z', 'u32', 'maxComputeWorkgroupSizeZ', 64],
  ['max-compute-workgroups-per-dimension', 'u32', 'maxComputeWorkgroupsPerDimension', 65535],
  // v0.8 widening (browser-wit `3d05984`): full 31-field parity.
  // Load-bearing new field is `max-compute-invocations-per-workgroup`
  // for ExecuTorch WebGPUUtils::clamp_workgroup_size (SwiftShader
  // caps at 128, real GPUs 256+).
  ['max-bind-groups-plus-vertex-buffers', 'u32', 'maxBindGroupsPlusVertexBuffers', 24],
  ['max-bindings-per-bind-group', 'u32', 'maxBindingsPerBindGroup', 640],
  ['max-dynamic-uniform-buffers-per-pipeline-layout', 'u32',
    'maxDynamicUniformBuffersPerPipelineLayout', 8],
  ['max-dynamic-storage-buffers-per-pipeline-layout', 'u32',
    'maxDynamicStorageBuffersPerPipelineLayout', 4],
  ['max-sampled-textures-per-shader-stage', 'u32', 'maxSampledTexturesPerShaderStage', 16],
  ['max-samplers-per-shader-stage', 'u32', 'maxSamplersPerShaderStage', 16],
  ['max-storage-buffers-per-shader-stage', 'u32', 'maxStorageBuffersPerShaderStage', 8],
  ['max-storage-textures-per-shader-stage', 'u32', 'maxStorageTexturesPerShaderStage', 4],
  ['max-uniform-buffers-per-shader-stage', 'u32', 'maxUniformBuffersPerShaderStage', 12],
  ['min-uniform-buffer-offset-alignment', 'u32', 'minUniformBufferOffsetAlignment', 256],
  ['min-storage-buffer-offset-alignment', 'u32', 'minStorageBufferOffsetAlignment', 256],
  ['max-buffer-size', 'u64', 'maxBufferSize', 268435456],
  ['max-vertex-buffer-array-stride', 'u32', 'maxVertexBufferArrayStride', 2048],
  // Spec renamed `maxInterStageShaderComponents` → `maxInterStageShader
  // Variables`; older browsers + wgpu 26 still expose the components
  // name. `limitsRecordFromJs` tries both.
  ['max-inter-stage-shader-variables', 'u32', 'maxInterStageShaderVariables', 16],
  ['max-color-attachments', 'u32', 'maxColorAttachments', 8],
  ['max-color-attachment-bytes-per-sample', 'u32', 'maxColorAttachmentBytesPerSample', 32],
  ['max-compute-workgroup-storage-size', 'u32', 'maxComputeWorkgroupStorageSize', 16384],
  ['max-compute-invocations-per-workgroup', 'u32', 'maxComputeInvocationsPerWorkgroup', 256],
  // v0.9 addition — GPUSupportedLimits full 32-field parity.
  ['max-immediate-size', 'u32', 'maxImmediateSize', 0],
];

// Legacy spec-name fallback: `maxInterStageShaderVariables` is the
// current spec name; older browsers + wgpu 26 report only
// `maxInterStageShaderComponents`. `limitsRecordFromJs` checks the
// modern name first and falls back through this map.
const _JS_LIMITS_FALLBACK = new Map([
  ['maxInterStageShaderVariables', 'maxInterStageShaderComponents'],
]);

/**
 * Read each field named in {@link WIT_LIMITS_FIELDS} from a JS
 * `GPUSupportedLimits`-shaped object and return `{witName: number}`
 * pairs suitable for handing to the router, which then encodes them
 * via {@link limitsRecordVal}.
 *
 * Falls back to the spec-default when the JS side omits a limit —
 * safe because the WIT record demands every field is present. Values
 * are kept as JS Numbers here; the router lifts u64 fields into
 * BigInt at encode time.
 */
function limitsRecordFromJs(jsLimits) {
  const out = {};
  const src = jsLimits ?? {};
  for (const [witName, _kind, jsKey, def] of WIT_LIMITS_FIELDS) {
    let raw = src[jsKey];
    if (raw == null) {
      const fallbackKey = _JS_LIMITS_FALLBACK.get(jsKey);
      if (fallbackKey) raw = src[fallbackKey];
    }
    const n = typeof raw === 'bigint' ? Number(raw)
      : (typeof raw === 'number' && Number.isFinite(raw) ? raw : def);
    out[witName] = n;
  }
  return out;
}

/**
 * The M14 max-out pattern: echo every adapter-reported max-limit back
 * as `requiredLimits` so TVM kernel-shape ceilings don't hit the
 * spec-default limits (which are tight enough to reject some
 * VITS-decoder kernels). Retained verbatim from the retired
 * host:webgpu satisfier; used when `device-descriptor.required-limits`
 * decodes to `none`.
 */
export function maxOutAdapterLimits(adapter) {
  const limits = adapter.limits ?? {};
  const out = {};
  for (const key of [
    'maxBindGroups',
    'maxBindingsPerBindGroup',
    'maxBufferSize',
    'maxComputeInvocationsPerWorkgroup',
    'maxComputeWorkgroupSizeX',
    'maxComputeWorkgroupSizeY',
    'maxComputeWorkgroupSizeZ',
    'maxComputeWorkgroupStorageSize',
    'maxComputeWorkgroupsPerDimension',
    'maxDynamicStorageBuffersPerPipelineLayout',
    'maxDynamicUniformBuffersPerPipelineLayout',
    'maxStorageBufferBindingSize',
    'maxStorageBuffersPerShaderStage',
    'maxUniformBufferBindingSize',
    'maxUniformBuffersPerShaderStage',
    'minStorageBufferOffsetAlignment',
    'minUniformBufferOffsetAlignment',
  ]) {
    if (typeof limits[key] === 'number' && Number.isFinite(limits[key])) {
      out[key] = limits[key];
    }
  }
  return out;
}

class WebGpuHost {
  constructor(gpu, GPUBufferUsage, GPUMapMode, GPUShaderStage) {
    this._gpu = gpu;
    this._GPUBufferUsage = GPUBufferUsage;
    this._GPUMapMode = GPUMapMode;
    this._GPUShaderStage = GPUShaderStage;
  }

  _notRouted(name) {
    return { tag: 'err', val: webgpuError('validation',
      `${name}: render surface not routed in cognition`) };
  }

  // ── Gpu: request-adapter / preferred-canvas-format ────────────────
  async requestAdapter(options) {
    // WIT: request-adapter(options: adapter-options) -> option<adapter>
    // Row 1.8 / 6.9: result-wrapper collapsed; on JS failure return null
    // (option::none) — no error surface on this call.
    try {
      const opts = options ?? {};
      const pp = opts.powerPreference ?? opts['power-preference'];
      // powerPreference is option<power-preference> — jco may pass either
      // a string or `{tag,val}`; unwrap.
      const powerPreference = pp && typeof pp === 'object' && 'tag' in pp
        ? pp.val : (pp ?? 'high-performance');
      const forceFallbackAdapter = Boolean(
        opts.forceFallbackAdapter ?? opts['force-fallback-adapter'] ?? false);
      const adapter = await this._gpu.requestAdapter({
        powerPreference,
        forceFallbackAdapter,
      });
      return adapter ?? null;
    } catch {
      return null;
    }
  }

  preferredCanvasFormat() {
    // WIT: preferred-canvas-format() -> texture-format
    try {
      if (typeof this._gpu.getPreferredCanvasFormat === 'function') {
        return this._gpu.getPreferredCanvasFormat();
      }
    } catch {
      // fall through
    }
    return 'bgra8unorm';
  }

  // ── Adapter ────────────────────────────────────────────────────────
  async requestDevice(adapter, descriptor) {
    // WIT: adapter.request-device(desc: device-descriptor) -> result<device, gpu-error>
    // Row 1.6 / 6.12: descriptor with required-features + required-limits.
    // `required-limits: none` → M14 max-out echo pattern; `some(limits)` →
    // honor caller's declared subset.
    try {
      const desc = descriptor ?? {};
      const requiredFeatures = Array.from(
        desc.requiredFeatures ?? desc['required-features'] ?? []);
      const rlOpt = desc.requiredLimits ?? desc['required-limits'];
      let requiredLimits;
      if (rlOpt == null || (typeof rlOpt === 'object' && rlOpt.tag === 'none')) {
        requiredLimits = maxOutAdapterLimits(adapter);
      } else {
        // Either raw record ({max-...: n}) or option::some wrapper.
        const inner = (rlOpt && typeof rlOpt === 'object' && 'tag' in rlOpt)
          ? rlOpt.val : rlOpt;
        requiredLimits = translateLimits(inner);
      }
      const device = await adapter.requestDevice({
        requiredFeatures,
        requiredLimits,
      });
      return { tag: 'ok', val: device };
    } catch (e) {
      return { tag: 'err', val: webgpuError('other', e?.message ?? String(e)) };
    }
  }

  adapterInfo(adapter) {
    // WIT: adapter.info() -> adapter-info
    //
    // v0.9 grew the record: (vendor, architecture, device,
    // description) + (backend-type, adapter-type, vendor-id,
    // device-id).  GPUAdapter.info exposes {vendor,architecture,
    // device,description} directly; the enum-typed and numeric
    // fields have no direct JS API — return `unknown` / 0 when the
    // host can't advertise them.  Callers that need real
    // backend/adapter-type routing wire that via Dawn's non-spec
    // introspection or their own probing.
    //
    // Fields per browser:webgpu: {vendor, architecture, device,
    // description, backend-type, adapter-type, vendor-id, device-id}.
    // GPUAdapter.info may be a getter (browsers), a Promise
    // (requestAdapterInfo() on older backends), or missing (Dawn Node
    // sometimes returns undefined) — return empty strings when
    // unavailable per the browser-wit contract.
    const info = adapter?.info ?? {};
    return {
      vendor: String(info.vendor ?? ''),
      architecture: String(info.architecture ?? ''),
      device: String(info.device ?? ''),
      description: String(info.description ?? ''),
      // v0.9 additions.  Backend-type + adapter-type default to
      // `unknown` (WIT enum arm the WGSL spec reserves for
      // introspection-unavailable adapters).  The numeric IDs are
      // 0-when-unavailable per the browser-wit contract.
      'backend-type': String(info.backendType ?? info['backend-type'] ?? 'unknown'),
      'adapter-type': String(info.adapterType ?? info['adapter-type'] ?? 'unknown'),
      'vendor-id': (info.vendorId ?? info['vendor-id'] ?? 0) >>> 0,
      'device-id': (info.deviceId ?? info['device-id'] ?? 0) >>> 0,
    };
  }

  /**
   * v0.9 additive — `adapter.get-info() -> adapter-info`.
   * Same shape as `adapter.info()`; exposed under the getter form
   * used by the other v0.9 introspection methods (get-features,
   * get-limits).  Callers that prefer the getter-style API for
   * consistency will call this; existing v0.8 callers keep using
   * `adapter.info()`.  Both dispatch to the same JS backing.
   */
  adapterGetInfo(adapter) {
    return this.adapterInfo(adapter);
  }

  /**
   * v0.8 additive — `adapter.get-limits() -> limits`. Returns the
   * concrete limits the adapter advertises, mapped from
   * `GPUAdapter.limits` (JS side) into the WIT `limits` record shape
   * (31 fields per browser-wit `3d05984`). Missing JS fields fall
   * back to WebGPU spec defaults — see {@link limitsRecordFromJs}.
   *
   * Motivating consumer: ExecuTorch's WebGPUUtils::clamp_workgroup_size
   * reads `maxComputeInvocationsPerWorkgroup` to distinguish
   * SwiftShader (128 cap) from real GPUs (256+). Without this
   * accessor the backend can only assume the spec-default floor.
   */
  adapterGetLimits(adapter) {
    return limitsRecordFromJs(adapter?.limits);
  }

  /**
   * v0.8 additive — `adapter.get-features() -> list<string>`. Returns
   * the concrete set of optional features `GPUAdapter.features`
   * advertises, as a list of GPUFeatureName strings. Callers walk
   * this list to decide which features to include in
   * `device-descriptor.required-features`.
   */
  adapterGetFeatures(adapter) {
    const features = adapter?.features;
    if (!features) return [];
    // GPUSupportedFeatures is a set-like — accept either the modern
    // set-iterator form (`Array.from(features)`) or an object with a
    // forEach method (some backends' polyfills).
    try {
      return Array.from(features).map((f) => String(f));
    } catch {
      const out = [];
      try { features.forEach((f) => out.push(String(f))); } catch { /* noop */ }
      return out;
    }
  }

  /**
   * v0.8 additive — `adapter.has-feature(feature) -> bool`. Sugar over
   * `get-features().contains(feature)` — matches Dawn's
   * `wgpuAdapterHasFeature` without materializing the list. Wired to
   * `adapter.features.has(feature)` when the backend exposes a
   * set-typed `features` accessor.
   */
  adapterHasFeature(adapter, feature) {
    const features = adapter?.features;
    if (!features) return false;
    const name = String(feature ?? '');
    if (typeof features.has === 'function') return !!features.has(name);
    // Fall back to a linear scan when the backend gives us an
    // iterable but no membership check.
    try {
      for (const f of features) if (String(f) === name) return true;
    } catch { /* noop */ }
    return false;
  }

  /**
   * v0.8 additive — `device.get-limits() -> limits`. Returns the
   * limits the device was actually created with (either the
   * caller-negotiated `device-descriptor.required-limits: some(...)`
   * subset or the adapter defaults). Same 31-field encoding as
   * {@link adapterGetLimits}.
   */
  deviceGetLimits(device) {
    return limitsRecordFromJs(device?.limits);
  }

  /**
   * v0.8 additive — `device.create-query-set(desc) -> result<query-set,
   * gpu-error>`. Descriptor is `{type: 'occlusion'|'timestamp', count:
   * u32}`. Thin passthrough to `GPUDevice.createQuerySet`. Failure
   * (e.g. the `timestamp-query` feature not enabled at request-device)
   * surfaces as `gpu-error::validation`. Motivating consumer: the
   * ExecuTorch WebGPUQueryPool bench-only timestamp path.
   */
  deviceCreateQuerySet(device, descriptor) {
    try {
      const desc = descriptor ?? {};
      const type = String(desc.type ?? desc['%type'] ?? 'occlusion');
      const count = (desc.count ?? 0) >>> 0;
      const querySet = device.createQuerySet({ type, count });
      return { tag: 'ok', val: querySet };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  /**
   * v0.8 additive — `command-encoder.resolve-query-set(query-set,
   * first-query, query-count, destination, destination-offset)`. Thin
   * passthrough to `GPUCommandEncoder.resolveQuerySet`. No result
   * wrap per WIT — bad shape becomes a WebGPU async validation-error
   * at submit time.
   */
  encoderResolveQuerySet(
    encoder, querySet, firstQuery, queryCount, destination, destinationOffset,
  ) {
    encoder.resolveQuerySet(
      querySet,
      firstQuery >>> 0,
      queryCount >>> 0,
      destination,
      Number(destinationOffset ?? 0),
    );
  }

  /**
   * v0.8 additive — `query-set.%type() -> query-type`. Returns the
   * enum arm string (`'occlusion'` | `'timestamp'`) the caller passed
   * at `create-query-set` time (JS `GPUQuerySet.type` accessor).
   */
  querySetType(querySet) {
    return String(querySet?.type ?? 'occlusion');
  }

  /**
   * v0.8 additive — `query-set.count() -> u32`. Number of slots
   * declared at `create-query-set` time (JS `GPUQuerySet.count`).
   */
  querySetCount(querySet) {
    return (querySet?.count ?? 0) >>> 0;
  }

  /**
   * v0.8 additive — `query-set.destroy() -> ()`. Explicit release of
   * the GPU-side pool; dropping the resource has the same effect.
   */
  querySetDestroy(querySet) {
    if (querySet && typeof querySet.destroy === 'function') querySet.destroy();
  }

  // ── Device ─────────────────────────────────────────────────────────
  createBuffer(device, descriptor) {
    try {
      const size = typeof descriptor.size === 'bigint'
        ? Number(descriptor.size) : (descriptor.size >>> 0);
      const usage = decodeBufferUsage(this._GPUBufferUsage, descriptor.usage);
      const mappedAtCreation = Boolean(descriptor.mappedAtCreation
        ?? descriptor['mapped-at-creation']);
      const buffer = device.createBuffer({ size, usage, mappedAtCreation });
      return { tag: 'ok', val: buffer };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createShaderModule(device, wgslSource) {
    try {
      const module = device.createShaderModule({ code: patchWgsl(String(wgslSource)) });
      return { tag: 'ok', val: module };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createComputePipeline(device, descriptor) {
    // Row 1.3: descriptor is `{compute: {module, entryPoint}, layout: pipeline-layout-option}`.
    // Caller is responsible for creating the pipeline-layout via
    // create-pipeline-layout upstream and wrapping it as
    // `{tag: 'explicit', val: layoutHandle}` (or `{tag: 'auto'}`).
    //
    // Diagnostic: `createComputePipeline` is a synchronous API,
    // but a WGSL compile error doesn't `throw` — WebGPU stores
    // the invalid pipeline and later dispatch/getBindGroupLayout
    // report "Invalid ComputePipeline is invalid due to a previous
    // error".  Wrap in an error scope so we can log the real
    // reason to the console.  Async pop deferred so we don't stall
    // the router; each pop's rejection surfaces via the error
    // callback path.
    try {
      const jsDesc = _toJsComputePipelineDescriptor(descriptor);
      device.pushErrorScope('validation');
      const pipeline = device.createComputePipeline(jsDesc);
      device.popErrorScope().then((err) => {
        if (err) {
          // eslint-disable-next-line no-console
          console.error(
            '[webgpu-host-impl] createComputePipeline validation error:',
            err.message,
            '\n  entryPoint =', jsDesc?.compute?.entryPoint,
            '\n  label =', jsDesc?.label ?? '(unset)',
          );
        }
      }).catch(() => {});
      return { tag: 'ok', val: pipeline };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  /**
   * v0.8 `browser:webgpu@0.9.0` addition —
   * `device.create-compute-pipelines-async(descs)`. Drives
   * `createComputePipelineAsync` per descriptor and awaits every
   * promise with `Promise.all(...)` so WGSL compilation runs in
   * parallel where the underlying WebGPU implementation supports it.
   *
   * Returns a Promise<Array<{tag:'ok'|'err', val:...}>> — one entry per
   * input descriptor in matching order. A compile failure on
   * descriptor `i` yields `{tag:'err'}` at slot `i` without aborting
   * slots `j != i`. Motivating workload attribution lives in
   * `cognition/docs/guest-wasm-bottleneck-investigation.md` §
   * "GUEST-VMCREATE-DECODER-PIPELINE-BATCH".
   */
  async createComputePipelinesAsync(device, descriptors) {
    const jsDescs = descriptors.map((d) => _toJsComputePipelineDescriptor(d));
    const promises = jsDescs.map((jsDesc) =>
      device
        .createComputePipelineAsync(jsDesc)
        .then((pipeline) => ({ tag: 'ok', val: pipeline }))
        .catch((e) => ({
          tag: 'err',
          val: webgpuError('validation', e?.message ?? String(e)),
        })),
    );
    return Promise.all(promises);
  }

  createBindGroupLayout(device, descriptor) {
    // Row 1.4: `{entries: list<bind-group-layout-entry>}` wrapper record;
    // each entry: `{binding, visibility: shader-stage, ty: binding-type}`.
    try {
      const entriesIn = descriptor?.entries ?? descriptor ?? [];
      const jsEntries = Array.from(entriesIn, (entry) => {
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
                bbl.hasDynamicOffset ?? bbl['has-dynamic-offset'] ?? false),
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
            throw webgpuError('validation',
              `unknown binding-type tag '${tyTag}'`);
        }
        return jsEntry;
      });
      const layout = device.createBindGroupLayout({ entries: jsEntries });
      return { tag: 'ok', val: layout };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createBindGroup(device, descriptor) {
    // Row 1.5: each entry is `{binding, resource: binding-resource}` where
    // binding-resource is a variant over buffer/sampler/texture-view.
    try {
      const jsEntries = Array.from(descriptor.entries ?? [], (entry) => {
        const binding = entry.binding >>> 0;
        const { tag: rTag, val: rVal } = variantTag(
          entry.resource ?? entry['%resource']);
        switch (rTag) {
          case 'buffer': {
            const bb = rVal ?? {};
            const res = { buffer: bb.buffer };
            const offset = bb.offset;
            if (offset != null && Number(offset) > 0) res.offset = Number(offset);
            const size = bb.size;
            if (size != null) res.size = Number(size);
            return { binding, resource: res };
          }
          case 'sampler':
            return { binding, resource: rVal };
          case 'texture-view':
          case 'textureView':
            return { binding, resource: rVal };
          default:
            throw webgpuError('validation',
              `unknown binding-resource tag '${rTag}'`);
        }
      });
      const group = device.createBindGroup({
        layout: descriptor.layout,
        entries: jsEntries,
      });
      return { tag: 'ok', val: group };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createPipelineLayout(device, layouts) {
    // WIT: device.create-pipeline-layout(list<borrow<bind-group-layout>>)
    // -> result<pipeline-layout, gpu-error>
    try {
      const layout = device.createPipelineLayout({
        bindGroupLayouts: Array.from(layouts ?? []),
      });
      return { tag: 'ok', val: layout };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  createCommandEncoder(device) {
    // Row 6.5: no result wrapper — returns command-encoder directly.
    return device.createCommandEncoder();
  }

  // ── device: queue-side methods (row 1.1 collapse) ─────────────────
  deviceQueueWriteBuffer(device, buffer, dstOffset, data) {
    // Row 6.6: no result wrapper. `device.queue.writeBuffer` under the hood.
    const bytes = data instanceof Uint8Array
      ? data
      : Uint8Array.from(data, (b) => (typeof b === 'number' ? b : b?.val ?? 0) & 0xff);
    device.queue.writeBuffer(buffer, Number(dstOffset), bytes, 0, bytes.byteLength);
  }

  deviceSubmit(device, commandBuffers) {
    // Row 6.6: no result wrapper.
    device.queue.submit(Array.from(commandBuffers ?? []));
  }

  async deviceOnSubmittedWorkDone(device) {
    // v0.8 addition. Returns work-done-status enum.
    try {
      const status = await device.queue.onSubmittedWorkDone();
      // WebGPU JS may return a string or nothing (older browsers).
      // Spec's GPUQueueWorkDoneStatus enum: 'success' when settled;
      // browsers that don't populate return undefined → treat as success.
      if (status == null || status === 'success') return 'success';
      if (status === 'error') return 'error';
      return 'unknown';
    } catch {
      return 'error';
    }
  }

  // ── Buffer ─────────────────────────────────────────────────────────
  bufferSize(buffer) {
    return BigInt(buffer.size >>> 0);
  }

  bufferUsage(buffer) {
    // Return as raw u32 for the router to lower to buffer-usage flags.
    return (buffer.usage ?? 0) >>> 0;
  }

  async bufferMapAsync(buffer, modeFlags, offset, size) {
    try {
      const mode = decodeMapMode(this._GPUMapMode, modeFlags);
      await buffer.mapAsync(mode, Number(offset ?? 0), Number(size ?? buffer.size));
      return { tag: 'ok', val: null };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  bufferGetMappedRange(buffer, offset, size) {
    // Row 1.2 / 6.1: no longer returns bytes directly. Returns a
    // mapped-range resource wrapping the ArrayBuffer view; caller then
    // invokes `mapped-range.read` to pull bytes and drops the handle.
    try {
      const ab = buffer.getMappedRange(
        Number(offset ?? 0),
        Number(size ?? buffer.size));
      return { tag: 'ok', val: new MappedRange(ab) };
    } catch (e) {
      // Diagnostic: log the underlying WebGPU error so bench failures
      // like "make_uniform: mapped range is null" surface the real
      // cause rather than a generic validation string.
      console.error('[webgpu-host-impl] bufferGetMappedRange threw:',
        `offset=${offset} size=${size}`,
        `bufferSize=${buffer?.size}`,
        `mapState=${buffer?.mapState}`,
        e?.message ?? String(e));
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  bufferUnmap(buffer) { buffer.unmap(); }
  bufferDestroy(buffer) { buffer.destroy(); }

  // ── MappedRange ────────────────────────────────────────────────────
  mappedRangeByteSize(mr) {
    return mr.byteSize();
  }

  mappedRangeRead(mr, offset, size) {
    // Returns Uint8Array (list<u8>). Throws are the caller's problem —
    // the WIT method has no result wrapper, so a validation failure
    // surfaces as a component-model trap on the router side.
    return mr.read(offset, size);
  }

  mappedRangeWrite(mr, offset, data) {
    // Returns result<_, gpu-error> per WIT.
    try {
      return mr.write(offset, data);
    } catch (e) {
      // MappedRange.write throws a webgpuError-shaped object on
      // validation failure — pass through.
      if (e && typeof e === 'object' && 'tag' in e && 'val' in e) {
        return { tag: 'err', val: e };
      }
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }

  // ── CommandEncoder ────────────────────────────────────────────────
  encoderBeginComputePass(encoder) {
    // Row 6.8: no result wrapper; returns compute-pass-encoder directly.
    return encoder.beginComputePass();
  }

  encoderCopyBufferToBuffer(encoder, src, srcOffset, dst, dstOffset, size) {
    // Row 6.3: no result wrapper.
    encoder.copyBufferToBuffer(
      src, Number(srcOffset), dst, Number(dstOffset), Number(size));
  }

  encoderFinish(encoder) {
    // Row 6.4: no result wrapper.
    return encoder.finish();
  }

  // Render-side / texture-copy passthroughs. Descriptors flow through
  // decoded (records → JS objects, borrows → JS handles) by the router;
  // we do NOT attempt to re-normalize field names here. If a future
  // cognition consumer starts calling these, add proper decoders.
  encoderBeginRenderPass(encoder, desc) { return encoder.beginRenderPass(desc); }
  encoderCopyBufferToTexture(encoder, src, dst, copySize) {
    encoder.copyBufferToTexture(src, dst, copySize);
  }
  encoderCopyTextureToBuffer(encoder, src, dst, copySize) {
    encoder.copyTextureToBuffer(src, dst, copySize);
  }

  // ── ComputePassEncoder ────────────────────────────────────────────
  passSetPipeline(pass, pipeline) { pass.setPipeline(pipeline); }
  passSetBindGroup(pass, index, group, dynamicOffsets) {
    // Row 6.7: dynamic-offsets grew into a required parameter.
    const offs = dynamicOffsets ? Array.from(dynamicOffsets) : [];
    pass.setBindGroup(index >>> 0, group, offs);
  }
  passDispatchWorkgroups(pass, x, y, z) {
    pass.dispatchWorkgroups(x >>> 0, y >>> 0, z >>> 0);
  }
  passDispatchWorkgroupsIndirect(pass, indirectBuffer, indirectOffset) {
    pass.dispatchWorkgroupsIndirect(indirectBuffer, Number(indirectOffset ?? 0));
  }
  passDispatchConfigured(pass, pipeline, group, x, y, z) {
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, group, []);
    pass.dispatchWorkgroups(x >>> 0, y >>> 0, z >>> 0);
  }
  passEnd(pass) { pass.end(); }

  // ── Render surface (thin passthroughs / stubs) ────────────────────
  //
  // Render pipelines / bundles / render passes / canvas contexts /
  // samplers / textures live here. None are exercised by cognition
  // today; browser-wit requires them to be present in the world's
  // export set. We split into two tiers:
  //   - Passthrough: shape is trivial 1:1 with the JS API and would
  //     work if invoked (createTexture, createSampler,
  //     createRenderPipeline where the descriptor comes decoded).
  //   - Stub: DOM-dependent or complex-descriptor cases where a
  //     passthrough would require a real decode we haven't written
  //     (getCanvasContext — needs an actual DOM canvas element).

  createRenderPipeline(device, descriptor) {
    try {
      return { tag: 'ok', val: device.createRenderPipeline(descriptor) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }
  createRenderBundleEncoder(device, descriptor) {
    try {
      return { tag: 'ok', val: device.createRenderBundleEncoder(descriptor) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }
  createTexture(device, descriptor) {
    try {
      const usage = decodeBufferUsage(this._GPUBufferUsage, descriptor.usage);
      // NOTE: texture-usage flags are a separate flag-set from buffer-usage
      // (5 arms vs 10). This passthrough treats usage as opaque — if a
      // real consumer lands, wire a decodeTextureUsage helper.
      return { tag: 'ok', val: device.createTexture({ ...descriptor, usage }) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }
  createSampler(device, descriptor) {
    try {
      return { tag: 'ok', val: device.createSampler(descriptor) };
    } catch (e) {
      return { tag: 'err', val: webgpuError('validation', e?.message ?? String(e)) };
    }
  }
  getCanvasContext(device, selector) {
    // DOM-dependent — cognition has no canvas surface. Stubbed until a
    // consumer lands; return null (option::none).
    void device; void selector;
    return null;
  }

  // canvas-context.*
  canvasContextConfigure(ctx, config) { ctx.configure(config); }
  canvasContextGetCurrentTexture(ctx) { return ctx.getCurrentTexture(); }

  // texture.*
  textureCreateView(texture, descriptor) {
    return descriptor != null ? texture.createView(descriptor) : texture.createView();
  }
  textureDestroy(texture) { texture.destroy(); }
  textureSize(texture) {
    // WIT: extent3d{width, height, depth-or-array-layers}
    return {
      width: (texture.width ?? 0) >>> 0,
      height: (texture.height ?? 0) >>> 0,
      depthOrArrayLayers: (texture.depthOrArrayLayers ?? 1) >>> 0,
    };
  }
  textureFormat(texture) { return texture.format; }

  // render-pass-encoder.* (all thin passthroughs)
  renderPassSetPipeline(pass, pipeline) { pass.setPipeline(pipeline); }
  renderPassDraw(pass, vc, ic, fv, fi) { pass.draw(vc >>> 0, ic >>> 0, fv >>> 0, fi >>> 0); }
  renderPassSetBindGroup(pass, index, group, dynOffs) {
    pass.setBindGroup(index >>> 0, group, dynOffs ? Array.from(dynOffs) : []);
  }
  renderPassSetVertexBuffer(pass, slot, buf, offset, size) {
    if (size != null) pass.setVertexBuffer(slot >>> 0, buf, Number(offset ?? 0), Number(size));
    else if (offset != null) pass.setVertexBuffer(slot >>> 0, buf, Number(offset));
    else pass.setVertexBuffer(slot >>> 0, buf);
  }
  renderPassSetIndexBuffer(pass, buf, format, offset, size) {
    if (size != null) pass.setIndexBuffer(buf, format, Number(offset ?? 0), Number(size));
    else if (offset != null) pass.setIndexBuffer(buf, format, Number(offset));
    else pass.setIndexBuffer(buf, format);
  }
  renderPassDrawIndexed(pass, ic, instc, fi, bv, fInst) {
    pass.drawIndexed(ic >>> 0, instc >>> 0, fi >>> 0, bv | 0, fInst >>> 0);
  }
  renderPassExecuteBundles(pass, bundles) {
    pass.executeBundles(Array.from(bundles ?? []));
  }
  renderPassEnd(pass) { pass.end(); }

  // render-bundle-encoder.* (all thin passthroughs)
  renderBundleSetPipeline(enc, pipeline) { enc.setPipeline(pipeline); }
  renderBundleSetBindGroup(enc, index, group, dynOffs) {
    enc.setBindGroup(index >>> 0, group, dynOffs ? Array.from(dynOffs) : []);
  }
  renderBundleSetVertexBuffer(enc, slot, buf, offset, size) {
    if (size != null) enc.setVertexBuffer(slot >>> 0, buf, Number(offset ?? 0), Number(size));
    else if (offset != null) enc.setVertexBuffer(slot >>> 0, buf, Number(offset));
    else enc.setVertexBuffer(slot >>> 0, buf);
  }
  renderBundleSetIndexBuffer(enc, buf, format, offset, size) {
    if (size != null) enc.setIndexBuffer(buf, format, Number(offset ?? 0), Number(size));
    else if (offset != null) enc.setIndexBuffer(buf, format, Number(offset));
    else enc.setIndexBuffer(buf, format);
  }
  renderBundleDraw(enc, vc, ic, fv, fi) { enc.draw(vc >>> 0, ic >>> 0, fv >>> 0, fi >>> 0); }
  renderBundleDrawIndexed(enc, ic, instc, fi, bv, fInst) {
    enc.drawIndexed(ic >>> 0, instc >>> 0, fi >>> 0, bv | 0, fInst >>> 0);
  }
  renderBundleFinish(enc) { return enc.finish(); }
}

/**
 * Factory: build a `WebGpuHost` bound to a specific WebGPU JS backend.
 *
 * Options:
 *   - `gpu` — `navigator.gpu`-shaped object. Default: `navigator.gpu`
 *     if present (browser), otherwise loads the `webgpu` npm package
 *     (Node). Pass explicitly to inject a test double or select a
 *     different backend (`@webgpu/dawn.node`, ...).
 *   - `globals` — object exposing `GPUBufferUsage`, `GPUMapMode`,
 *     `GPUShaderStage` constants. Default: the browser globals, or the
 *     `globals` export from the `webgpu` npm package. Required when
 *     the backend uses non-globally-exposed constant classes (the Node
 *     package doesn't leak them to `globalThis`).
 *
 * Returns a `WebGpuHost` instance. Async: the Node backend has to
 * `import('webgpu')` before we can instantiate.
 */
export async function createWebGpuHostImpl(opts = {}) {
  let gpu = opts.gpu;
  let gpuGlobals = opts.globals;
  if (!gpu) {
    if (HAS_NAVIGATOR_GPU) {
      gpu = navigator.gpu;
      gpuGlobals = gpuGlobals ?? globalThis;
    } else {
      // Node — dynamic-import so the browser bundle doesn't try to
      // resolve `webgpu` at load time.
      const mod = await import('webgpu');
      gpu = mod.create([]);
      gpuGlobals = gpuGlobals ?? mod.globals;
    }
  }
  if (!gpuGlobals) gpuGlobals = globalThis;
  const GPUBufferUsage = gpuGlobals.GPUBufferUsage;
  const GPUMapMode = gpuGlobals.GPUMapMode;
  const GPUShaderStage = gpuGlobals.GPUShaderStage;
  if (!GPUBufferUsage || !GPUMapMode || !GPUShaderStage) {
    throw new Error(
      'createWebGpuHostImpl: missing WebGPU constants '
        + '(GPUBufferUsage / GPUMapMode / GPUShaderStage) on `globals`. '
        + 'In Node, pass `{ globals: (await import("webgpu")).globals }`.',
    );
  }
  return new WebGpuHost(gpu, GPUBufferUsage, GPUMapMode, GPUShaderStage);
}

/**
 * Shape that mirrors the WIT resource surface for router-side use.
 * Populated at wire time by `speech.js` (analogous to
 * `hostOnnxRuntimeImpls`); constructed by binding a `WebGpuHost` into
 * the closures the router calls.
 *
 * Groups match browser:webgpu@0.9.0 resource shapes 1:1. Empty groups
 * (BindGroup / BindGroupLayout / PipelineLayout / CommandBuffer /
 * ShaderModule / ComputePipeline / RenderPipeline / TextureView /
 * Sampler / RenderBundle) are omitted here — the router mints handles
 * for them but never needs to dispatch a method beyond
 * [resource-drop]. The `Queue` group from the retiring host:webgpu
 * satisfier is gone (row 1.1) — its methods migrated to `Device`.
 */
export function hostWebGpuImplsFrom(host) {
  return {
    Gpu: {
      requestAdapter: (options) => host.requestAdapter(options),
      preferredCanvasFormat: () => host.preferredCanvasFormat(),
    },
    Adapter: {
      requestDevice: (adapter, desc) => host.requestDevice(adapter, desc),
      info: (adapter) => host.adapterInfo(adapter),
      // v0.8 additive (browser-wit `589b777`)
      getLimits: (adapter) => host.adapterGetLimits(adapter),
      getFeatures: (adapter) => host.adapterGetFeatures(adapter),
      hasFeature: (adapter, feature) => host.adapterHasFeature(adapter, feature),
      // v0.9 additive — get-info alias of info (getter-style
      // introspection method, matches the v0.9 getter naming
      // convention used by getLimits + getFeatures).
      getInfo: (adapter) => host.adapterGetInfo(adapter),
    },
    Device: {
      createShaderModule: (device, src) => host.createShaderModule(device, src),
      createRenderPipeline: (device, d) => host.createRenderPipeline(device, d),
      createCommandEncoder: (device) => host.createCommandEncoder(device),
      getCanvasContext: (device, selector) => host.getCanvasContext(device, selector),
      submit: (device, cbs) => host.deviceSubmit(device, cbs),
      onSubmittedWorkDone: (device) => host.deviceOnSubmittedWorkDone(device),
      createBuffer: (device, d) => host.createBuffer(device, d),
      queueWriteBuffer: (device, buf, off, data) =>
        host.deviceQueueWriteBuffer(device, buf, off, data),
      createBindGroupLayout: (device, d) => host.createBindGroupLayout(device, d),
      createBindGroup: (device, d) => host.createBindGroup(device, d),
      createPipelineLayout: (device, layouts) => host.createPipelineLayout(device, layouts),
      createTexture: (device, d) => host.createTexture(device, d),
      createSampler: (device, d) => host.createSampler(device, d),
      createComputePipeline: (device, d) => host.createComputePipeline(device, d),
      createComputePipelinesAsync: (device, ds) =>
        host.createComputePipelinesAsync(device, ds),
      createRenderBundleEncoder: (device, d) => host.createRenderBundleEncoder(device, d),
      // v0.8 additive (browser-wit `589b777`)
      getLimits: (device) => host.deviceGetLimits(device),
      createQuerySet: (device, d) => host.deviceCreateQuerySet(device, d),
    },
    Buffer: {
      size: (buffer) => host.bufferSize(buffer),
      usage: (buffer) => host.bufferUsage(buffer),
      mapAsync: (buffer, mode, offset, size) =>
        host.bufferMapAsync(buffer, mode, offset, size),
      getMappedRange: (buffer, offset, size) =>
        host.bufferGetMappedRange(buffer, offset, size),
      unmap: (buffer) => host.bufferUnmap(buffer),
      destroy: (buffer) => host.bufferDestroy(buffer),
    },
    MappedRange: {
      byteSize: (mr) => host.mappedRangeByteSize(mr),
      read: (mr, offset, size) => host.mappedRangeRead(mr, offset, size),
      write: (mr, offset, data) => host.mappedRangeWrite(mr, offset, data),
    },
    CommandEncoder: {
      beginRenderPass: (encoder, desc) => host.encoderBeginRenderPass(encoder, desc),
      finish: (encoder) => host.encoderFinish(encoder),
      copyBufferToBuffer: (encoder, src, srcOff, dst, dstOff, size) =>
        host.encoderCopyBufferToBuffer(encoder, src, srcOff, dst, dstOff, size),
      copyBufferToTexture: (encoder, src, dst, copySize) =>
        host.encoderCopyBufferToTexture(encoder, src, dst, copySize),
      copyTextureToBuffer: (encoder, src, dst, copySize) =>
        host.encoderCopyTextureToBuffer(encoder, src, dst, copySize),
      beginComputePass: (encoder) => host.encoderBeginComputePass(encoder),
      // v0.8 additive (browser-wit `589b777`)
      resolveQuerySet: (encoder, qs, first, count, dst, dstOff) =>
        host.encoderResolveQuerySet(encoder, qs, first, count, dst, dstOff),
    },
    // v0.8 additive (browser-wit `589b777`) — query-set resource
    QuerySet: {
      type: (qs) => host.querySetType(qs),
      count: (qs) => host.querySetCount(qs),
      destroy: (qs) => host.querySetDestroy(qs),
    },
    ComputePassEncoder: {
      setPipeline: (pass, pipeline) => host.passSetPipeline(pass, pipeline),
      setBindGroup: (pass, i, group, dyn) => host.passSetBindGroup(pass, i, group, dyn),
      dispatchWorkgroups: (pass, x, y, z) => host.passDispatchWorkgroups(pass, x, y, z),
      dispatchWorkgroupsIndirect: (pass, buf, off) =>
        host.passDispatchWorkgroupsIndirect(pass, buf, off),
      dispatchConfigured: (pass, pipeline, group, x, y, z) =>
        host.passDispatchConfigured(pass, pipeline, group, x, y, z),
      end: (pass) => host.passEnd(pass),
    },
    CanvasContext: {
      configure: (ctx, cfg) => host.canvasContextConfigure(ctx, cfg),
      getCurrentTexture: (ctx) => host.canvasContextGetCurrentTexture(ctx),
    },
    Texture: {
      createView: (tex, desc) => host.textureCreateView(tex, desc),
      destroy: (tex) => host.textureDestroy(tex),
      size: (tex) => host.textureSize(tex),
      format: (tex) => host.textureFormat(tex),
    },
    RenderPassEncoder: {
      setPipeline: (pass, pipeline) => host.renderPassSetPipeline(pass, pipeline),
      draw: (pass, vc, ic, fv, fi) => host.renderPassDraw(pass, vc, ic, fv, fi),
      setBindGroup: (pass, i, group, dyn) =>
        host.renderPassSetBindGroup(pass, i, group, dyn),
      setVertexBuffer: (pass, slot, buf, off, size) =>
        host.renderPassSetVertexBuffer(pass, slot, buf, off, size),
      setIndexBuffer: (pass, buf, fmt, off, size) =>
        host.renderPassSetIndexBuffer(pass, buf, fmt, off, size),
      drawIndexed: (pass, ic, instc, fi, bv, fInst) =>
        host.renderPassDrawIndexed(pass, ic, instc, fi, bv, fInst),
      executeBundles: (pass, bundles) => host.renderPassExecuteBundles(pass, bundles),
      end: (pass) => host.renderPassEnd(pass),
    },
    RenderBundleEncoder: {
      setPipeline: (enc, pipeline) => host.renderBundleSetPipeline(enc, pipeline),
      setBindGroup: (enc, i, group, dyn) =>
        host.renderBundleSetBindGroup(enc, i, group, dyn),
      setVertexBuffer: (enc, slot, buf, off, size) =>
        host.renderBundleSetVertexBuffer(enc, slot, buf, off, size),
      setIndexBuffer: (enc, buf, fmt, off, size) =>
        host.renderBundleSetIndexBuffer(enc, buf, fmt, off, size),
      draw: (enc, vc, ic, fv, fi) => host.renderBundleDraw(enc, vc, ic, fv, fi),
      drawIndexed: (enc, ic, instc, fi, bv, fInst) =>
        host.renderBundleDrawIndexed(enc, ic, instc, fi, bv, fInst),
      finish: (enc) => host.renderBundleFinish(enc),
    },
  };
}
