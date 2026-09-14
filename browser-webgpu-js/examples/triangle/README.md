# Triangle demo — `browser:webgpu@0.1.0` end-to-end

Renders a WGSL-shaded triangle from a WIT-typed wasm component to a canvas, using [`@tegmentum/browser-webgpu-js`](../..) as the JS-side implementer of `browser:webgpu`.

## What this proves

Three moving parts have to agree on the same interface:

1. **The guest** (`src/lib.rs`) — Rust, `cargo-component`-built. Imports `browser:webgpu/gpu@0.1.0` and drives it exactly per the WIT: `request-adapter` → `request-device` → `create-shader-module` → `create-render-pipeline` → `get-canvas-context` → per-frame `get-current-texture` → `begin-render-pass` / `set-pipeline` / `draw` / `end` / `finish` / `submit`.
2. **The JS glue** (`../../src/webgpu.mjs`) — implements every entrypoint + resource method against `navigator.gpu`, with WebGPU error classes mapped into the `gpu-error` WIT variant.
3. **The wit-js-bindgen wrappers** — bridge the two above via the canonical ABI. Generated at build time; not checked in.

A green triangle on the page proves all three agree, at the ABI level, on: string passing (WGSL source + selector), resource ownership (adapter, device, shader, pipeline, texture, view, encoder, pass, buffer), record shapes (RenderPipelineDescriptor and its nested vertex/fragment/target/primitive states), option/result marshalling (`request-adapter → option<adapter>`, `request-device → result<device, gpu-error>`), and async (JSPI-wrapped `request-adapter`/`request-device`).

## Build the guest

```sh
cd examples/triangle
cargo component build --release
# → target/wasm32-wasip1/release/triangle_guest.wasm
```

Verify with `wasm-tools component wit target/wasm32-wasip1/release/triangle_guest.wasm` — the imports section should show `browser:webgpu/gpu@0.1.0` and `browser:webgpu/types@0.1.0`.

## Generate the wit-js-bindgen wrappers

```sh
wit-js-bindgen wit/triangle.wit --world triangle \
  --role consumer   --out ./generated
wit-js-bindgen wit/triangle.wit --world triangle \
  --role implementer --out ./generated
```

This yields `./generated/triangle.mjs` + `.d.ts` (consumer, used to call the guest exports from JS) and `./generated/triangle.impl.mjs` + `.d.ts` (implementer, which produces the `createImportBag` used to satisfy the guest's imports).

## Serve

The demo is a set of static files. Any dev server will do. Vite example:

```sh
npx vite serve .
```

Open the printed URL and look for a warm terracotta triangle on a dark blue-grey field, at 512×512 CSS px (1024×1024 backing). The status bar should read `rendering` in green.

## Requirements at runtime

- A browser with WebGPU enabled (`navigator.gpu` truthy). See [caniuse](https://caniuse.com/webgpu).
- If any `browser:webgpu` async import is wrapped with `WebAssembly.Suspending` by wit-js-bindgen, the host must support [JSPI](https://github.com/WebAssembly/js-promise-integration). `request-adapter` and `request-device` are the current async surface; wit-js-bindgen's `--async-imports` flag controls the wrap.
