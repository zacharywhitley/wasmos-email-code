# host:litert-runtime — Layer-1 LiteRT primitive

Canonical package for `host:litert-runtime/runtime@0.1.0` — the
ADR-0004 Layer-1 primitive that wasm satisfiers import to execute
LiteRT `.tflite` / `.litertmodel` programs against a linked LiteRT
C++ runtime.

Fourth sibling to `wit-packages/host-onnx-runtime/`,
`wit-packages/host-tvm-runtime/`, and
`wit-packages/host-executorch-runtime/` — same shape, same joint
5-arm error-mapping contract.

## Satisfiers

Wasm-side satisfiers of `tegmentum:ai/inference` and `wasi:nn` that
import this primitive:

- `crates/inference-provider-litert/` — cognition portable seam
  (`tegmentum:ai/inference`)
- `crates/wasi-nn-litert-component/` — standard `wasi:nn`

Host-side implementations:

- `crates/litert-runtime-native/` — native wasmtime host wrapping
  `libtensorflowlite_c.dylib` via bindgen against `tflite/c/c_api.h`
  (mirrors `crates/executorch-runtime-native/` and
  `crates/inflect-ort-kernel/`).

- `crates/litert-runtime-component/` — wasm-side satisfier built with
  wasi-sdk against LiteRT static archives at
  `$LITERT_SRC/cmake_build_wasi_sdk/` (analogous to
  `crates/tvm-runtime-component/`).

## Cross-repo history

Interface authored in the tegmentum-owned litert-wasm repo at
`~/git/litert-wasm/`. Phases 1-3c landed there; Phase 4 lifted the
consumer-facing satisfier crates and host wiring into cognition. The
canonical WIT bytes live here in cognition to keep every provider
build tree using an identical interface pin.
