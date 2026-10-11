# Draft PR — `ggml-org/llama.cpp`

Not yet submitted.

- **Base:** `ggml-org/llama.cpp:master`
- **Head:** `zacharywhitley/llama.cpp:cognition/webgpu-header-only` (`96c0019`)
- **Diff:** `ggml/src/ggml-webgpu/CMakeLists.txt`, +33 lines

```
gh pr create \
  --repo ggml-org/llama.cpp \
  --base master \
  --head zacharywhitley:cognition/webgpu-header-only \
  --title "ggml-webgpu: add GGML_WEBGPU_HEADER_ONLY build option" \
  --body-file <(sed -n '/^---$/,$p' crates/cognition-webgpu-c-shim/docs/upstream-pr-draft.md | tail -n +2)
```

---

Adds a `GGML_WEBGPU_HEADER_ONLY` CMake option (default `OFF`) for
targets that supply `<webgpu/webgpu.h>` + `<webgpu/webgpu_cpp.h>` and
resolve `wgpu*` symbols at link time — needed for `wasm32-wasip2`,
where neither the native Dawn nor the Emscripten `emdawnwebgpu` branch
applies.

When `ON`, the caller sets `GGML_WEBGPU_HEADER_ONLY_INCLUDE_DIR`; the
build skips `find_package(Dawn)` and the Emscripten port flags, adds
the header dir as a `PRIVATE` include, and points `DawnWebGPU_TARGET`
at an INTERFACE stub so existing `target_link_libraries(...
${DawnWebGPU_TARGET})` sites keep working. Missing include-dir with
`ON` → `FATAL_ERROR`.

Default `OFF` preserves both existing branches; the change is a new
`if()` above the existing `if(EMSCRIPTEN) ... else() ...` (now
`elseif`).

Tested: `wasm32-wasip2` build with the option `ON` produces a
`ggml-webgpu.o` that links cleanly against a downstream shim + wasi-sdk
libc++/libc; `wasm-tools validate` accepts the linked module. Native
and Emscripten builds unchanged.

Downstream consumer: `cognition-webgpu-c-shim`
(https://github.com/tegmentum/cognition/tree/main/crates/cognition-webgpu-c-shim)
— maps the WebGPU C API to a Component Model WIT interface so JS
implements the surface at load time.

Companion packaging change on `utilityai/llama-cpp-rs` is separate.
