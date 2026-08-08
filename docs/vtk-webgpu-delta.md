# `browser:webgpu` vs VTK's `Rendering/WebGPU`

Status of the WIT surface against what VTK's `Rendering/WebGPU` needs — originally a roadmap, now a **completed-milestone changelog** plus the remaining VTK-side engineering work.

## Method

- Corpus: VTK HEAD `307920a2`, `Rendering/WebGPU/*.{cxx,h}` — 74 files, ~25 400 lines.
- Signal: every `wgpu::<Identifier>` occurrence, grouped by feature area. Raw dump at `/tmp/vtk-wgpu-usage.txt`.
- Volume: **187 distinct `wgpu::` identifiers**, spanning ~40 root types plus ~120 enum arms and free flag values.

## Shipped — every milestone through v0.7

At v0.7 the WIT surface covers every major shape VTK uses in its Dawn calls. The only remaining spec gap is compressed texture formats (BC / ETC2 / ASTC), which no VTK path currently relies on.

| ver | landed | VTK subsystems unblocked | changelog line |
|---|---|---|---|
| v0.1.0 | triangle path (adapter, device, shader-module, pipeline, canvas, encoder, render-pass, submit) | none — smoke test only | `feat(webgpu): minimum viable triangle interface — browser:webgpu@0.1.0` |
| v0.2.0 | buffers (create-buffer, map-async, mapped-range read/write, queue.write-buffer, buffer↔buffer/texture copies) | every mapper's point/cell staging (`vtkWebGPUPolyDataMapper` + siblings) | `feat(webgpu)!: v0.2.0 — buffers layer (create-buffer, map-async, copies)` |
| v0.3.0 | bind-group layouts + bind groups + explicit pipeline layouts + shader-stage flags | every non-trivial mapper (uniform buffers + textures), `vtkWebGPURenderTextureDeviceResource` samplers | `feat(webgpu)!: v0.3.0 — bind groups, explicit pipeline layouts, shader stages` |
| v0.4.0 | vertex-buffer-layout / vertex-attribute / set-vertex-buffer / set-index-buffer / draw-indexed; full `vertex-format` enum | `vtkWebGPUGlyph3DMapper` (instancing), any mapper wanting real vertex/index data | `feat(webgpu)!: v0.4.0 — vertex + index buffers wired into pipelines` |
| v0.5.0 | `device.create-texture` + `create-sampler`, expanded `texture-format` (~40 arms), `texture-view-descriptor` mip/array selection, `flags texture-usage`, sampler-descriptor + filter/address/compare enums | every texture-sampling shader path, `vtkWebGPUSkybox`, offscreen render targets | `feat(webgpu)!: v0.5.0 — textures + samplers (last WIT blocker for VTK)` |
| v0.6.0 | depth-stencil-state + attachment; blend-state + write-mask; widened primitive-state (front-face, cull-mode, strip-index-format); multisample-state; enums for blend/stencil ops | any correct 3D scene rendering (VTK defaults assume depth) | `feat(webgpu)!: v0.6.0 — depth/stencil + blend + cull/front-face + MSAA` |
| v0.7.0 | compute pipeline + pass encoder + dispatch; render-bundle encoder + `execute-bundles` | `vtkWebGPUComputeFrustumCuller`, `vtkWebGPUComputeOcclusionCuller`, `vtkWebGPUComputePass`, `vtkWebGPUComputePipeline`; render-bundle perf path | `feat(webgpu): v0.7.0 — compute pipelines + render bundles (feature complete)` |

Every milestone shipped a matching bump in [`tegmentum/browser-webgpu-js`](https://github.com/tegmentum/browser-webgpu-js) (the reference JS implementer over `navigator.gpu`) and [`tegmentum/vtk-wasm`](https://github.com/tegmentum/vtk-wasm) (vendored `webgpu.wit` copy + widened `vtk-with-webgpu` world import).

## Small remaining WIT gaps (deferred until a consumer needs them)

Native-only Dawn concepts that need translation, not passthrough, when they cross into the WIT boundary:

- `wgpu::StringView` (8 refs) — Dawn's non-owning string type. Not needed in WIT (the canonical ABI already handles strings by copy).
- `wgpu::CallbackMode` / `QueueWorkDoneStatus` / `WaitStatus` (native async polling API) — the browser doesn't expose `onSubmittedWorkDone()` synchronously; JS glue can wire this to a Promise but it's a distinct interface, likely lands as `queue.on-submitted-work-done: func() -> future<work-done-status>`.
- `wgpu::Instance` (2), `AdapterInfo`, `AdapterType`, `BackendType`, `DawnAdapterPropertiesPowerPreference` — Dawn-internal introspection. WIT equivalents land as `adapter.info() -> adapter-info { vendor, architecture, device, description }` when a consumer needs them; currently unused.
- `wgpu::Limits` (4) + `DeviceDescriptor` — feature/limit negotiation at device creation. Additive to `adapter.request-device` when someone needs to require a specific feature or limit.
- `wgpu::SurfaceDescriptor` + `PresentMode::Mailbox` — surface configuration exists on the JS side inside `context.configure`, so this is `canvas-configuration.present-mode: option<present-mode>` when a consumer cares.
- Compressed texture formats (BC / ETC2 / ASTC) — ~55 combined arms. Additive to `texture-format`; deferred until a consumer needs to sample from a compressed asset.

## What "port VTK's RenderingWebGPU" still costs

The WIT half is done. The engineering half:

1. **Turn on `RenderingWebGPU` in the wasi-p2 build.** Currently excluded from `vtk-wasm/component/build.sh`'s LIBS list. Reproducing whatever CMake flags the existing wasi-p2 build used for the SerializationManager stack, but with `-DVTK_MODULE_ENABLE_VTK_RenderingWebGPU=YES`. Expect KWSys-shaped `#ifdef` guards for any GLFW/SDL/native windowing paths (same pattern as `patches/vtk/wasi-guards.patch`).
2. **Rewrite the Dawn call sites.** `vtkWebGPUConfiguration`, `vtkWebGPURenderWindow`, and the ~10 mapper files together make ~187 `wgpu::` calls VTK expects to satisfy through Dawn. Each one becomes a wit-bindgen-generated call into `browser:webgpu`. Mostly mechanical now that the WIT surface is at v0.7 — every previously "unknown shape" call now has a WIT counterpart.
3. **Handle the `wgpu::Instance`/entry-point mismatch.** VTK's WebGPU code starts from a `wgpu::Instance` and negotiates a surface. In WIT/browser land, `navigator.gpu` is the instance and there's no negotiation — `context.configure` is one call. Non-trivial refactor in `vtkWebGPURenderWindow` to collapse the "create instance + create surface + configure" ceremony into `gpu.get-canvas-context(...) + context.configure(...)`.
4. **Update VTK's own shader emission.** VTK's WebGPU shaders are already WGSL — good — but they're written assuming Dawn's group/binding numbering. VTK will consistently use `layout: 'explicit'` (v0.3+) to preserve those.

Time budget in engineering-weeks (conservative, single engineer, no VTK internals expertise):

| phase | estimate |
|---|---|
| ~~WIT + JS glue for v0.2–v0.7~~ | **shipped** |
| VTK build enablement | 1–2 weeks |
| Dawn call-site rewrite | 3–5 weeks |
| Surface-init refactor + shader emission fixes | 1–2 weeks |
| **Total remaining** | **5–9 weeks** |

Halve those numbers if the engineer knows VTK's mapper layout already.

## Where this doc lives in the workflow

Historical function: guided the six WIT bumps in this repo. Ongoing function: the "what's shipped, what's left" reference for anyone picking up the VTK-side port. Future additive-only WIT bumps (compressed formats, `queue.on-submitted-work-done`, adapter-info, limits) get added to the "small remaining WIT gaps" list above once they land.
