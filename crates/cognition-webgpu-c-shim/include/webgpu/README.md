# webgpu headers

This directory ships the shim's public C surface for consumers
that `#include <webgpu/webgpu.h>` or `#include <webgpu/webgpu_cpp.h>`
under wasi-sdk (e.g. `ggml-webgpu.cpp`).

- `webgpu.h` — mirrors the layouts published by
  https://github.com/webgpu-native/webgpu-headers, scoped to just
  the descriptor / enum / callback / prototype surface that the
  shim's C entry points consume. Pre-`WGPUStringView` layout with
  `char const * label` embedded in every descriptor; matches the
  shim's existing `wgpuFooSetLabel(handle, char const * label)`
  signatures.
- `webgpu_cpp.h` — a thin `#include "webgpu.h"` guard. A full
  Dawn-style C++ RAII wrapper is out of scope for this shim; the
  header carries a `WGPU_REQUIRE_CPP_WRAPPER` diagnostic that
  fires only when a consumer explicitly opts in without vendoring
  the wrapper themselves.

Both headers are exported to downstream C/C++ builds via
`cargo:include=…` from `build.rs`, so a CMake include-path
plumbing crate downstream (e.g. `llama-cpp-sys-2`) picks the
path up automatically when the shim is a build dependency.
