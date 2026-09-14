# @tegmentum/browser-webgpu-js

Reference JavaScript implementer for [`browser:webgpu@0.4.0`](https://github.com/tegmentum/browser-wit/blob/main/webgpu.wit). Binds the WIT surface to `navigator.gpu` with minimal glue — enough to render WGSL-shaded meshes to a canvas: vertex/index/uniform/storage buffers, bind groups with explicit pipeline layouts, per-vertex and per-instance vertex-buffer layouts, indexed draws.

## Status

**v0.8.0** — matches `browser:webgpu@0.4.0`.

- **v0.1 triangle path** (implemented since v0.1.0): `request-adapter`, `request-device`, `create-shader-module`, `create-render-pipeline`, canvas configure + `get-current-texture`, command encoder + render pass, submit.
- **v0.2 buffers layer**: `device.create-buffer`, `device.queue-write-buffer`, `buffer.map-async` / `get-mapped-range` / `unmap` / `destroy` / `size` / `usage`, a `mapped-range` resource with `read` / `write` for staging, `command-encoder.copy-buffer-to-buffer` / `copy-buffer-to-texture` / `copy-texture-to-buffer` with the `texel-copy-buffer-info` and `texel-copy-texture-info` records.
- **v0.3 bind groups + layouts**: `device.create-bind-group-layout`, `device.create-bind-group`, `device.create-pipeline-layout`, `render-pass-encoder.set-bind-group`. Full type shapes for all four binding kinds (buffer / sampler / texture / storage-texture); sampler creation still lands in v0.5 (preview-stub resource today).
- **v0.4 vertex + index buffers** (breaking bump because `vertex-state.buffers` is required): `vertex-buffer-layout` / `vertex-attribute` records; full `vertex-format` enum (~34 arms including `rgb10a2-unorm` — see `vertexFormatToJs` for the WIT→spec name remap on the packed format); `vertex-step-mode`; `index-format`; `render-pass-encoder.set-vertex-buffer` / `set-index-buffer` / `draw-indexed`.
- **v0.5 textures + samplers** (mildly breaking — `texture.create-view()` now takes `option<texture-view-descriptor>` instead of no args): `device.create-texture(texture-descriptor)` + `device.create-sampler(sampler-descriptor)`; expanded `texture-format` enum (~40 arms); `flags texture-usage`; `enum texture-dimension`; enriched `texture-view-descriptor`; `sampler` resource with `filter-mode` / `mipmap-filter-mode` / `address-mode` / `compare-function` enums.
- **v0.6 depth/stencil + blend + rasterizer** (breaking — `primitive-state` and `color-target-state` each grow required fields; existing v0.5 callers add `strip_index_format: None`, `front_face: Ccw`, `cull_mode: None`, `blend: None`, `write_mask: <all four channels>` respectively): `depth-stencil-state`; `depth-stencil-attachment`; `blend-state` + `write-mask`; widened `primitive-state`; `multisample-state`; `stencil-face-state`; `blend-component`; `flags color-write-mask`; enums `blend-factor` (~17 arms), `blend-operation`, `stencil-operation`, `cull-mode`, `front-face`.
- **v0.7 compute + render bundles** (new — additive over v0.6): `device.create-compute-pipeline`; `command-encoder.begin-compute-pass`; `compute-pass-encoder` with `set-pipeline` / `set-bind-group` / `dispatch-workgroups` / `dispatch-workgroups-indirect` / `end`; `device.create-render-bundle-encoder`; `render-bundle-encoder` mirroring the render-pass recording surface minus depth-stencil, plus `finish() -> render-bundle`; `render-pass-encoder.execute-bundles`. **At v0.7 every major shape in VTK's `Rendering/WebGPU` has a WIT counterpart.**

The only remaining spec gap for VTK is compressed texture formats (BC / ETC2 / ASTC — additive to `texture-format`, deferred until a consumer needs them).

## Use

```js
import { createImportBag } from './webgpu-host.impl.mjs' // wit-js-bindgen output
import { makeWebgpuImpls } from '@tegmentum/browser-webgpu-js'

const impls = makeWebgpuImpls({ document, navigator })
const importBag = createImportBag(impls, memoryProvider)
// ... pass importBag to instantiateWithImports on the runtime-guest driver
```

`{ document, navigator }` is injected rather than pulled from globals so the module composes cleanly inside workers, SSR test harnesses, and mock environments. Pass `globalThis` in a normal browser page unless you need to swap the sources (a worker with `OffscreenCanvas` still needs a `document`-like resolver for the canvas-selector path).

## Async model

`browser:webgpu@0.1.0` declares JS-Promise-returning entrypoints (`request-adapter`, `request-device`) as synchronous. The generated wrappers use JSPI (`WebAssembly.Suspending`) so the guest sees plain returns while JS awaits. JSPI availability is on the caller — wit-js-bindgen requires it when it emits `Suspending`-wrapped imports.

## Resource lifecycle

Every wrapper implements `[Symbol.dispose]()`. wit-js-bindgen's handle table calls it when the guest drops the corresponding WIT resource. The underlying `GPU*` objects are freed by the browser as their JS references become unreachable.

## Error mapping

`gpu-error` (WIT variant) is produced from thrown JS errors:

| JS error class | WIT arm |
|---|---|
| `GPUValidationError` | `validation` |
| `GPUOutOfMemoryError` | `out-of-memory` |
| `GPUInternalError` | `internal` |
| `GPUDeviceLostInfo` (via `device.lost`) | `device-lost` |
| anything else | `other` |

Strings are the JS error `message` verbatim — host-formatted, not part of the stable ABI.

## Requirements

- A host that supports [WebGPU](https://caniuse.com/webgpu) (`navigator.gpu`).
- [JSPI](https://github.com/WebAssembly/js-promise-integration) if the runtime-guest wires async imports through `WebAssembly.Suspending`.

## Tests

`npm test` (or `node --test test/glue.test.mjs`) runs the regression harness — 16 cases covering every polarity-sensitive marshaller across v0.1-v0.7:

- Adapter/device chain, shader/pipeline creation, canvas configure/getCurrentTexture.
- Buffer flag bitmasks + mapped-range bounds-checking.
- Bind-group-layout shader-stage flags + binding-type variant dispatch; explicit-vs-auto pipeline-layout marshalling.
- Vertex-format WIT→spec remap (`rgb10a2-unorm` → `unorm10-10-10-2`).
- Texture-usage flags; sampler descriptor with `compare` option.
- Color-write-mask bit packing; depth-stencil-state with nested stencil-face-state.
- Compute pipeline + dispatch; render-bundle-encoder → finish → execute-bundles.
- `gpu-error` catching thrown `GPUValidationError`.

The mock in `test/webgpu-mock.mjs` records every mock-`navigator.gpu` call — extend the mock and add a case there when a WIT method changes shape.

## What's next

Growth beats spec-order — features land when a real workload needs them. The upcoming milestones (mirroring the WIT roadmap):

1. **v0.8+** Compressed texture formats (BC / ETC2 / ASTC — purely additive to the `texture-format` enum). Any consumer that hits a use case for compressed formats gets these; nothing on the roadmap needs them today.

Beyond v0.7 the WIT is feature-complete against VTK's needs. Further work is on the *consumer* side: turning on `RenderingWebGPU` in the wasi-p2 VTK build, and rewriting ~187 Dawn call sites to hit these WIT imports. See `browser-wit/docs/vtk-webgpu-delta.md` for the cost estimate.

See `browser-wit/docs/vtk-webgpu-delta.md` for the full 6-milestone roadmap grounded in VTK's `Rendering/WebGPU` usage.

## License

Apache-2.0 — see `LICENSE`.
