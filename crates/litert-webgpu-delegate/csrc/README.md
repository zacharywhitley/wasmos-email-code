# Path B — LiteRT delegate C++ drop-in

These two files (`webgpu_delegate.h` + `webgpu_delegate.cc`)
are meant to be **dropped into LiteRT's source tree** at
`tflite/delegates/gpu/webgpu/`.  They will NOT compile
standalone from this crate — they reference LiteRT-internal
headers (`tflite/c/common.h`, `TFL_CAPI_EXPORT`, `TfLiteStatus`,
etc.) that only exist inside Google's build environment.

## Upstream integration recipe

1. Copy `webgpu_delegate.h` + `webgpu_delegate.cc` into
   `<litert-tree>/tflite/delegates/gpu/webgpu/`.
2. Add a `BUILD` file next to them with the target described
   in the header of `webgpu_delegate.cc`.  The `cc_library`
   depends on:
   - `//tflite/c:common` — for `TfLiteDelegate` + `TfLiteContext`.
   - `//tflite/delegates/gpu/common:model` — for subgraph traversal.
   - `//tflite/delegates/gpu/common/task:gpu_operation` — for
     accessing each op's DSL source string.
   - The `litert-wgsl-codegen` Rust crate's static library
     (`liblitert_wgsl_codegen_rs.a`) — built via `cargo build
     --release -p litert-webgpu-delegate` in this workspace,
     linked into the LiteRT tree's build.
3. Register `TfLiteGpuWebGpuDelegateCreate` in LiteRT's
   delegate factory (mirrors `TfLiteGpuDelegateCreate` for
   the CL delegate).

## Downstream fork recipe (before upstream lands)

Maintain a Cognition-hosted LiteRT fork with the WebGPU
delegate dropped into the tree.  Cognition's build system
consumes that fork via `LITERT_LIB_DIR` (matches
`litert-runtime-native`'s build.rs pattern).

## Status

- **Skeleton:** landed 2026-09-09 as part of the Path B
  slice.  Registers the delegate with the Prepare/Invoke
  hooks + Rust FFI bridge to `litert_wgsl_compile_op`.
- **E.5 (op sweep):** still needs the real
  `context->GetNodeAndRegistration` walk + subgraph
  compilation.  Marked as `TODO(E.5)` in the source.
- **First-light on MobileNetV2:** ~3-4 weeks of E.5 work
  inside a real LiteRT build environment.

Diagnostic errors your editor shows on these files are
expected — they resolve inside LiteRT's tree.
