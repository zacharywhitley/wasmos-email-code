# browser:webnn — neutral WIT package

The interface definition for `browser:webnn@0.1.0` — Cognition's
Layer-1 primitive for the browser-OpenVINO lane.  Wasm components
that need to execute inference on a browser tab's WebNN
implementation import this interface; the browser-side satisfier
(JavaScript at `web/src/adopt/webnn-impl.js`, planned) implements
it against `navigator.ml`.

Sibling to `browser:webgpu@0.8.0` — same shape (browser-owned
capability, satisfied JS-side, imported by wasm components).

## Why this matters

Chromium 133 (2025-02) shipped WebNN GA with **OpenVINO as the
native backend on Windows and Linux Intel hardware**.  A wasm
component that speaks `browser:webnn@0.1.0` reaches OpenVINO's
C++ runtime already present in the browser — no custom OpenVINO
wasm build required.  Answers `docs/spec/OPENVINO-UPSTREAM-SPIKE.md`
§5's "No-blocked (hard)" verdict for the browser lane by
sidestepping the wasm-build question entirely.

## Composition

```text
  wasm guest speaking standard wasi:nn
    │  imports wasi:nn
    ▼
  wasi-nn-webnn-component.wasm  ← imports browser:webnn, exports wasi:nn
    │  imports browser:webnn@0.1.0
    ▼
  JS satisfier at web/src/adopt/webnn-impl.js
    │  calls navigator.ml.*
    ▼
  Chromium WebNN implementation
    │
    ▼
  OpenVINO (Windows/Linux Intel) / Core ML (macOS) /
  DirectML (Windows non-Intel)
```

## Ownership split (mirrors `host-openvino-runtime/README.md`)

This directory ships **the WIT and nothing else**.  The satisfier
implementations live elsewhere:

- **web/src/adopt/webnn-impl.js** (planned) — JS satisfier
  translating `browser:webnn` calls to `navigator.ml`.
- **crates/wasi-nn-webnn-component/** (planned) — wasm component
  importing this WIT + exporting `wasi:nn`.

## Layout

```
wit-packages/
  browser-webnn/
    README.md        — this file
    wit/
      webnn.wit      — the package definition (source of truth)
```

Vendored at `wit/deps/browser-webnn/` under the shared repo-root
tree so every crate whose world imports `browser:webnn@0.1.0`
resolves cleanly.

## Version discipline

Follows Cognition's WIT-extension preference (see auto-memory
`wit_extension_preference`): new needed surface lands as an
additive-semver `@0.2.0`, not as an in-place breaking change to
`@0.1.0`.

Anticipated `@0.2.0` additions when needed:

- Native WebNN JSON graph descriptors (build the MLGraphBuilder
  op-by-op from wasm-side; skip the JS-side ONNX parser)
- OpenVINO IR pass-through for browsers running the OpenVINO
  backend natively
- Additional `MLDeviceType` hints as WebNN adds them
- Async graph compilation + streaming compute (WebNN's
  `MLContext.dispatch` shape)
