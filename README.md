# @tegmentum/browser-webgpu-js

Reference JavaScript implementer for [`browser:webgpu@0.3.0`](https://github.com/tegmentum/browser-wit/blob/main/webgpu.wit). Binds the WIT surface to `navigator.gpu` with minimal glue — enough to render a WGSL-shaded triangle to a canvas, stage GPU data through buffers, and bind uniform / storage buffers (and typed slots for samplers + textures + storage textures) to shaders through explicit pipeline layouts.

## Status

**v0.3.0** — matches `browser:webgpu@0.3.0`.

- **v0.1 triangle path** (implemented since v0.1.0): `request-adapter`, `request-device`, `create-shader-module`, `create-render-pipeline`, canvas configure + `get-current-texture`, command encoder + render pass, submit.
- **v0.2 buffers layer**: `device.create-buffer`, `device.queue-write-buffer`, `buffer.map-async` / `get-mapped-range` / `unmap` / `destroy` / `size` / `usage`, a `mapped-range` resource with `read` / `write` for staging, `command-encoder.copy-buffer-to-buffer` / `copy-buffer-to-texture` / `copy-texture-to-buffer` with the `texel-copy-buffer-info` and `texel-copy-texture-info` records.
- **v0.3 bind groups + layouts** (new — breaking bump because `render-pipeline-descriptor.layout` is now required): `device.create-bind-group-layout`, `device.create-bind-group`, `device.create-pipeline-layout`, `render-pass-encoder.set-bind-group`. Full type shapes for all four binding kinds (buffer / sampler / texture / storage-texture). Sampler creation still lands in v0.5 — v0.3 declares `resource sampler {}` as a preview stub so layouts can reference it.

Everything the WIT does not model (`device.create-sampler`, textures beyond the swapchain, compute, depth/stencil, MSAA) is likewise absent here and will be added in lockstep with WIT bumps.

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

## What's next

Growth beats spec-order — features land when a real workload needs them. The upcoming milestones (mirroring the WIT roadmap):

1. **v0.4** Vertex-buffer layouts wired into pipelines (`set-vertex-buffer`, `vertex-attribute`).
2. **v0.5** Textures beyond the swapchain surface (`create-texture`, sampled formats, `create-sampler`).
3. **v0.6** Depth/stencil attachment on render passes + blend/cull/front-face state.
4. **v0.7** Compute pipelines + render bundles.

See `browser-wit/docs/vtk-webgpu-delta.md` for the full 6-milestone roadmap grounded in VTK's `Rendering/WebGPU` usage.

## License

Apache-2.0 — see `LICENSE`.
