# host:onnx-runtime — neutral WIT package

The interface definition for `host:onnx-runtime@0.1.0` — the ADR-0004
Layer-1 primitive that wasm providers import when they need to execute
ONNX graphs on a native ORT runtime provided by the embedder.

## Ownership split (per `docs/wasmos-integration-plan.md` §5, Q1)

This directory ships **the WIT and nothing else**. The runtime
implementation is not shipped from here; it is provided by whichever
host is going to satisfy the import. Two consumers exist today:

- **cognition** — provides the implementation in
  `crates/inflect-component-wasmos-host/src/host/onnx_runtime.rs` and
  `crates/inflect-component-wasmos-linked/src/host/onnx_runtime.rs`
  (parallel copies; both hand-wired `add_to_linker` calls against the
  wasmtime `ort` crate). `crates/inference-provider-ort/` is the
  wasm-side provider that imports this WIT.
- **wasmos** — vendors this WIT under `wit/deps/host-onnx-runtime/` so
  components loaded through `wasmos-runtime` that import
  `host:onnx-runtime@0.1.0` resolve. Wasmos does not implement the
  interface; the embedder is expected to supply the runtime.

## Layout

```
wit-packages/
  host-onnx-runtime/
    wit/
      onnx-runtime.wit   — the package definition (source of truth)
    README.md            — this file
```

Cognition's `wit/deps/host-onnx-runtime/onnx-runtime.wit` is a symlink
to the file above so cargo-component path-deps and
`wasmtime::component::bindgen!(path = "../../wit")` continue to resolve
the interface through the existing `wit/deps/` walk.

## Positioning inside ADR-0004

`host:onnx-runtime` is the C++-edge Layer-1 primitive. Callers do not
use it directly for portability — they call the portable
`tegmentum:ai/inference` interface, which is provided by a wasm
component (`inference-provider-ort`) that owns model-bundle assembly,
session cache, and error mapping. See
`docs/host-onnx-runtime-plan.md` for the design.
