# @tegmentum/browser-webgpu-js

Reference JavaScript implementer for [`browser:webgpu@0.1.0`](https://github.com/tegmentum/browser-wit/blob/main/webgpu.wit). Binds the WIT surface to `navigator.gpu` with minimal glue — enough to render a WGSL-shaded triangle to a canvas from a WIT-typed wasm component.

## Status

**v0.1.0** — matches `browser:webgpu@0.1.0` exactly. The triangle path is implemented (`request-adapter`, `request-device`, `create-shader-module`, `create-render-pipeline`, canvas configure + `get-current-texture`, command encoder + render pass, submit). Everything the WIT does not model (buffers, samplers, bind groups, compute, depth/stencil, MSAA) is likewise absent here and will be added in lockstep with WIT bumps.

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

Growth beats spec-order — features land when a real workload needs them. The next likely additions (mirroring the WIT roadmap):

1. Buffers (`create-buffer`, `map-async`, `write-buffer`).
2. Bind-group layouts + bind groups (unlocks `layout: 'explicit'`).
3. Textures beyond the swapchain surface (`create-texture`, sampled formats).
4. Depth/stencil attachment on render passes.

See `browser-wit/webgpu.wit`'s doc header for the versioning story.

## License

Apache-2.0 — see `LICENSE`.
