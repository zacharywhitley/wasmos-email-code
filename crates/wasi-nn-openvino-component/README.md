# `wasi-nn-openvino-component`

Cognition's fifth satisfier for the standard
`wasi:nn@0.2.0-rc-2024-10-28` machine-learning inference
interface. Backed by the Phase 2N Layer-1
`host:openvino-runtime@0.1.0` primitive
(`wit-packages/host-openvino-runtime/`), which `wac plug`
resolves onto:

- **Browser lane** — `openvino-runtime-wasm-component` (wasi-sdk-
  built OpenVINO C++ inside a wasm component with `wasm-eh`).
- **Native lane** — `cognition-openvino-adapter-host` satisfier
  (Rust `wasmtime::component::Linker` over
  `cognition-openvino-adapter`).

Phase 2N slice 3 of the OpenVINO integration
(`docs/spec/cognition-openvino.md` §0.3 + §65.2).

## Position

Siblings in shape:

- `wasi-nn-tvm-component` — imports `host:tvm-runtime`.
- `wasi-nn-ort-component` — imports `host:onnx-runtime`.
- `wasi-nn-executorch-component` — imports `host:executorch-runtime`.
- `wasi-nn-litert-component` — imports `host:litert-runtime`.
- `wasi-nn-openvino-component` — imports `host:openvino-runtime`
  (this crate).

Five independent satisfiers behind one wasi:nn interface prove
the interface's cross-backend portability.

```
consumer wasm  →  wasi:nn/{graph, inference, tensor, errors}@0.2.0-rc-2024-10-28
                       ↓  (satisfied by ONE of)
       wasi-nn-tvm-component.wasm
                          OR
       wasi-nn-ort-component.wasm
                          OR
       wasi-nn-executorch-component.wasm
                          OR
       wasi-nn-litert-component.wasm
                          OR
       wasi-nn-openvino-component.wasm  ← this crate
                       ↓  (each internally imports)
              its runtime component (plus browser:webgpu when applicable)
```

Consumer source code stays identical across satisfiers — backend
choice lives in the composition.

## Encoding

Accepts wasi:nn `graph-encoding::onnx` (native OpenVINO ONNX
parse via `ov_core_read_model_from_memory_buffer`) and
`graph-encoding::autodetect` (first-byte protobuf-varint peek
dispatches to the ONNX arm). All other arms surface as
`unsupported-operation`.

OpenVINO IR (`.xml` + `.bin`) is a follow-on that needs the
multi-file `graph-builder` list to pass through as-is; this
first cut accepts single-blob loads only.

## Variant tagging

`WASI_NN_OPENVINO_VARIANT=cpu|gpu|npu|auto` env var at build
time emits `cfg(wasi_nn_variant_cpu)` / etc. — see `build.rs`.
No code branches on these gates today; they exist so
device-specific behavior can land additively.

## Session lifetime

Each `graph::load` call resolves to one `AdapterGraph` wrapping
one `host:openvino-runtime.session`. Graph state lives inside
an `Rc<GraphInner>`; the `GraphExecutionContext` shares the
same `Rc` so `compute()` reaches the session without exposing
the resource-rep pointer through unstable wit-bindgen APIs. No
session cache — OpenVINO's `session::load` is self-contained.

## Native input/output names

`session::input-names()` / `session::output-names()` return the
declared graph I/O in order — no `graph-io.json` sidecar
required.
