# `browser:webgpu` roadmap — what VTK needs

Delta between what `browser:webgpu@0.1.0` covers today and what VTK's `Rendering/WebGPU` module needs before it can compile against the WIT surface. Written to guide version bumps: each bucket below is a concrete milestone that ships when there's a consumer ready to use it.

## Method

- Corpus: VTK HEAD `307920a2`, `Rendering/WebGPU/*.{cxx,h}` — 74 files, ~25 400 lines.
- Signal: every `wgpu::<Identifier>` occurrence, grouped by feature area. Raw dump at `/tmp/vtk-wgpu-usage.txt`.
- Volume: **187 distinct `wgpu::` identifiers**, spanning ~40 root types plus ~120 enum arms and free flag values.

## Already covered in v0.1.0

`Adapter`, `Device`, `ShaderModule`, `RenderPipeline`, `RenderPipelineDescriptor` (subset), `CommandEncoder`, `CommandBuffer`, `RenderPassEncoder`, `RenderPassDescriptor`, `Texture` (swapchain only), `TextureView`, `TextureFormat` (5-arm subset), `Color`, `Extent3D`, `FragmentState`, `VertexState`, `PrimitiveState`, `LoadOp`, `StoreOp`. About 15% of VTK's `wgpu::` surface. Enough for a WGSL-generated triangle; nothing more.

## The 6 milestones

Each row is (a) what VTK uses, (b) proposed WIT additions, (c) rough scope, (d) which VTK subsystems unblock.

### v0.2 — Buffers layer (biggest single ask)

| VTK uses | `wgpu::Buffer` (100 refs across 10 files), `BufferDescriptor` (13), `BufferUsage` flags (CopyDst/CopySrc/Storage/Uniform/MapRead/Vertex), `BufferBindingType` (ReadOnlyStorage/Uniform), `MapAsyncStatus`, `TexelCopyBufferInfo` |
| WIT additions | `resource buffer` with `map-async` / `get-mapped-range` / `unmap` / `destroy` / `size` / `usage`; `record buffer-descriptor { size, usage, mapped-at-creation }`; `flags buffer-usage`; `variant buffer-binding-type`; `enum map-async-status`; `queue.write-buffer(buffer, offset, data)`; `command-encoder.copy-buffer-to-buffer`; `command-encoder.copy-buffer-to-texture` + inverse |
| Scope | ~250 WIT lines. Async `map-async` follows the same JSPI pattern as `request-adapter`. The `get-mapped-range → list<u8>` return is the sharp edge — Chrome/Firefox expose `ArrayBuffer` views on the underlying GPU allocation, and copying into a WIT `list<u8>` is a real cost. Alternative: expose a `resource mapped-buffer` with `read` / `write` methods so the caller pulls chunks. |
| Unblocks | `vtkWebGPUPolyDataMapper`, `vtkWebGPUBatchedPolyDataMapper`, `vtkWebGPURenderer`'s uniform buffers, every mapper that stages point/cell arrays. |

### v0.3 — Bind groups + shader stages

| VTK uses | `BindGroup` (11), `BindGroupLayout` (11), `BindGroupLayoutEntry` (21), `BindGroupEntry` (24), `BindGroupDescriptor`, `ShaderStage::Vertex`/`Fragment` (28 combined) |
| WIT additions | `resource bind-group-layout`, `resource bind-group`; `record bind-group-layout-entry { binding, visibility: shader-stage-flags, ty: binding-type }`; `variant binding-type { buffer(buffer-binding-layout), sampler(sampler-binding-layout), texture(texture-binding-layout), storage-texture(...) }`; `flags shader-stage { vertex, fragment, compute }`; `device.create-bind-group-layout` / `device.create-bind-group`; `render-pass-encoder.set-bind-group(index, group, dynamic-offsets)`; ditto for compute passes. Also: `render-pipeline-descriptor.layout` widens from implicit-only to `variant { auto, explicit(pipeline-layout) }`. |
| Scope | ~300 WIT lines. This is the load-bearing shape — bind-group layouts drive most of the type wire between shader stages and app-side data. Errors in `variant binding-type` compose across the whole rendering pipeline. |
| Unblocks | Every non-trivial mapper (they all bind uniform buffers + textures), all `vtkWebGPURenderTextureDeviceResource` samplers. |

### v0.4 — Vertex buffers

| VTK uses | `VertexBufferLayout` (7), `VertexStepMode::Instance` (4), `VertexFormat::Float32x4` (2, but the enum has ~30 arms VTK will exercise more of once real meshes ship) |
| WIT additions | `record vertex-buffer-layout { array-stride, step-mode, attributes: list<vertex-attribute> }`; `record vertex-attribute { format, offset, shader-location }`; `enum vertex-format` (full spec set — ~30 arms; small); `enum vertex-step-mode { vertex, instance }`; `vertex-state.buffers: list<vertex-buffer-layout>` (currently absent — additive); `render-pass-encoder.set-vertex-buffer(slot, buffer, offset, size)`. |
| Scope | ~120 WIT lines. Depends on v0.2 (buffers). Straightforward once buffers exist. |
| Unblocks | `vtkWebGPUGlyph3DMapper` (uses instancing), any mapper wanting real vertex data instead of computed positions. |

### v0.5 — Textures beyond the swapchain + samplers

| VTK uses | `TextureDescriptor` (7), `TextureDimension::e2D` (4), `TextureUsage` flags (RenderAttachment/TextureBinding/CopySrc/CopyDst — 20+ refs), `TextureAspect`/`::All`, expanded `TextureFormat` (`RGBA32Uint`, `Depth24PlusStencil8`, `RGBA8Unorm`, `BGRA8Unorm`), `TextureViewDescriptor` (7), `TextureViewDimension::e2D`/`Cube`, `Sampler`, `SamplerBindingType::Filtering`, `FilterMode`, `MipmapFilterMode`, `AddressMode` (Repeat/MirrorRepeat/ClampToEdge/Undefined), `Origin3D` (8) |
| WIT additions | `device.create-texture(texture-descriptor)` returning `own<texture>`; expand `texture-format` to the spec's ~90 arms (mechanical; a chunk of enum); `flags texture-usage`; `enum texture-dimension`; enrich `texture-view-descriptor` (aspect, base-mip, mip-count, base-layer, layer-count, dimension) — arrives as `option<...>` on `create-view`; `resource sampler` + `device.create-sampler`; `enum filter-mode`, `enum mipmap-filter-mode`, `enum address-mode`. `texel-copy-{buffer,texture}-info` records for the copy commands. |
| Scope | ~350 WIT lines (mostly enum arms). Depends on v0.3 (samplers bind through bind groups). |
| Unblocks | Every texture-sampling shader path, `vtkWebGPUSkybox`, offscreen render targets. |

### v0.6 — Depth/stencil + blending + rasterizer state

| VTK uses | `CompareFunction` (11 arms including `LessEqual`, `Less`, `Greater`, `NotEqual`, `Never`, `Equal`, `Undefined`), `BlendFactor` (Zero/One/SrcAlpha and more), `CullMode::None`/`Back`/`Front`, `FrontFace::CCW`, `Depth24PlusStencil8` texture format |
| WIT additions | `record depth-stencil-state { format, depth-write-enabled, depth-compare, stencil-front, stencil-back, stencil-read-mask, stencil-write-mask, depth-bias, depth-bias-slope-scale, depth-bias-clamp }` on `render-pipeline-descriptor`; `enum compare-function` (8 arms); `record blend-component { operation, src-factor, dst-factor }`, `record blend-state { color, alpha }` on `color-target-state`; `enum blend-factor`, `enum blend-operation`; widen `primitive-state` to `{ topology, strip-index-format?, front-face, cull-mode, unclipped-depth }`; `enum cull-mode`, `enum front-face`, `enum index-format`; render pass gets `depth-stencil-attachment: option<depth-stencil-attachment>`. |
| Scope | ~200 WIT lines. Purely additive against `render-pipeline-descriptor` (via `option<...>` fields) and `render-pass-descriptor`. |
| Unblocks | Any correct 3D scene rendering — VTK today ships defaults that assume depth is on. |

### v0.7 — Compute pipelines + render bundles

| VTK uses | `ComputePipeline`, `ComputePipelineDescriptor`, `ComputePassEncoder`, `ComputePassDescriptor` (frustum/occlusion cullers) and `RenderBundleEncoder` (11 refs) + `RenderBundleEncoderDescriptor` |
| WIT additions | `resource compute-pipeline` with `device.create-compute-pipeline(compute-pipeline-descriptor)`; `resource compute-pass-encoder` (with `set-pipeline`, `set-bind-group`, `dispatch-workgroups`, `dispatch-workgroups-indirect`, `end`); `command-encoder.begin-compute-pass`. Separately: `resource render-bundle`, `resource render-bundle-encoder` mirroring the render-pass encoder surface plus `finish() -> render-bundle`; `render-pass-encoder.execute-bundles(list<render-bundle>)`. |
| Scope | ~180 WIT lines (compute is mostly a subset of render-pass shape). Depends on v0.2–v0.5. |
| Unblocks | `vtkWebGPUComputeFrustumCuller`, `vtkWebGPUComputeOcclusionCuller`, `vtkWebGPUComputePass`, `vtkWebGPUComputePipeline`. Render bundles are a perf optimisation VTK uses to record redundant draws once. |

## Beyond v0.7 — smaller polish items

Native-only concepts VTK depends on that need translation, not passthrough, when they cross into the WIT boundary:

- `wgpu::StringView` (8 refs) — Dawn's non-owning string type. Not needed in WIT (the canonical ABI already handles strings by copy).
- `wgpu::CallbackMode` / `QueueWorkDoneStatus` / `WaitStatus` (native async polling API) — the browser doesn't expose `onSubmittedWorkDone()` synchronously; JS glue can wire this to a Promise but it's a distinct interface, likely lands as `queue.on-submitted-work-done: func() -> future<work-done-status>`.
- `wgpu::Instance` (2), `AdapterInfo`, `AdapterType`, `BackendType`, `DawnAdapterPropertiesPowerPreference` — Dawn-internal introspection. WIT equivalents land as `adapter.info() -> adapter-info { vendor, architecture, device, description }` when a consumer needs them; currently unused.
- `wgpu::Limits` (4) + `DeviceDescriptor` — feature/limit negotiation at device creation. `adapter.request-device(descriptor)` accepts a `record device-descriptor { required-features: list<feature-name>, required-limits: limits }`.
- `wgpu::SurfaceDescriptor` + `PresentMode::Mailbox` — surface configuration exists on the JS side inside `context.configure`, so this is `canvas-configuration.present-mode: option<present-mode>` when a consumer cares.

## Rough total scope

| Milestone | New WIT lines | Depends on |
|---|---|---|
| v0.2 buffers | ~250 | – |
| v0.3 bind groups | ~300 | v0.2 |
| v0.4 vertex buffers | ~120 | v0.2 |
| v0.5 textures + samplers | ~350 | v0.3 |
| v0.6 depth/stencil/blend/raster | ~200 | v0.5 |
| v0.7 compute + render bundles | ~180 | v0.2–v0.5 |
| — polish (Limits, PresentMode, AdapterInfo, work-done) | ~120 | independent |
| **Total** | **~1520 WIT lines** | – |

The JS implementer scales linearly — v0.1.0 is 246 lines, so extrapolating: v0.7 lands around 2000 lines of JS. Both numbers are for the WIT + a passthrough JS impl only; the real cost lives inside VTK, where every `wgpu::` call site currently uses Dawn's C++ API directly and would be rewritten to go through the wit-bindgen-generated Rust or C++ bindings.

## What "port VTK's RenderingWebGPU" actually costs

Wiring the WIT is the smaller half. The larger half:

1. **Turn on `RenderingWebGPU` in the wasi-p2 build.** Currently excluded from `vtk-wasm/component/build.sh`'s LIBS list. Reproducing whatever CMake flags the existing wasi-p2 build used for the SerializationManager stack, but with `-DVTK_MODULE_ENABLE_VTK_RenderingWebGPU=YES`. Expect KWSys-shaped `#ifdef` guards for any GLFW/SDL/native windowing paths.
2. **Rewrite the Dawn call sites.** `vtkWebGPUConfiguration`, `vtkWebGPURenderWindow`, and the ~10 mapper files together make ~187 `wgpu::` calls VTK expects to satisfy through Dawn. Each one becomes a wit-bindgen-generated call into `browser:webgpu`. Mostly mechanical once the WIT surface is at v0.7, but bounded by "did we get the shape right" — every wrong record field discovered here is a WIT bump.
3. **Handle the `wgpu::Instance`/entry-point mismatch.** VTK's WebGPU code starts from a `wgpu::Instance` and negotiates a surface. In WIT/browser land, `navigator.gpu` is the instance and there's no negotiation — `context.configure` is one call. Some non-trivial refactor in `vtkWebGPURenderWindow` to collapse the "create instance + create surface + configure" ceremony into `gpu.get-canvas-context(...) + context.configure(...)`.
4. **Update VTK's own shader emission.** VTK's WebGPU shaders are already WGSL — good — but they're written assuming Dawn's group/binding numbering. The `layout: 'auto'` path in v0.1.0 doesn't preserve those; expect a pass to normalise on `layout: 'explicit'` (which requires v0.3).

Time budget in engineering-weeks (conservative, single engineer, no VTK internals expertise): WIT + JS glue for v0.2–v0.7 = 2–3 weeks. VTK build enablement + Dawn call-site rewrite = 4–8 weeks. Total 6–11 weeks for a "vtk-wasm renders a real scene through browser:webgpu" milestone. Halve those numbers if the engineer knows VTK's mapper layout already.

## Where this doc lives in the workflow

Each milestone's WIT lands in this repo as an additive package version bump (`browser:webgpu@0.2.0`, etc.). Each ships with matching updates in `browser-webgpu-js`. Each VTK-side ratchet lands in `vtk-wasm` as an incremental bump of the world imports in `vtk-with-webgpu` (see `vtk-wasm/wit/`) and a corresponding widening of the shim.
