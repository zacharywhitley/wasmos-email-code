# vendor/llama-cpp-wasm/

Prebuilt libllama.a + libggml{,-base,-cpu}.a for wasm32-wasip2.
Static libraries that `crates/ggml-webgpu-consumer` links against for
Phase C real inference (the Generate panel's TinyLlama backend).

## Rebuild

```bash
bash scripts/build-llama-cpp-wasm.sh
```

The script runs `cmake` with the wasi-sdk-p2 toolchain file + the
WASI emulation flags (`-D_WASI_EMULATED_SIGNAL`, `-D_WASI_EMULATED_MMAN`,
`-D_WASI_EMULATED_PROCESS_CLOCKS`) that llama.cpp's signal.h /
sys/mman.h / clock_gettime calls need.  Expects:

* `~/git/llama-cpp-rs/llama-cpp-sys-2/llama.cpp` — source tree
  (`--llama-src <path>` to override)
* `~/wasi-sdk` — wasi-sdk install (`WASI_SDK_PREFIX=<path>` env var
  to override).  Needs wasi-sdk 33.0+ for the `wasi-sdk-p2.cmake`
  toolchain file.

Build takes ~5 minutes on an M-series Mac.

## Why `-DGGML_WEBGPU=OFF`

ggml-webgpu-consumer wires the WebGPU backend separately through the
`cognition:ggml-webgpu-consumer/backend@0.1.0` WIT seam (satisfied
browser-side by `web/src/runtime/ggml-webgpu-lane.js`).  Building
libggml.a WITH `-DGGML_WEBGPU=ON` adds a reference to
`ggml_backend_webgpu_reg` from the WebGPU-C API which isn't shipped
in wasi-sdk's sysroot and would fail to link.  OFF strips the
reference so the link resolves cleanly.

## Why committed binaries

Rebuilding from source is a ~5-minute cmake-wasi-sdk dance; it would
otherwise force every clone of the repo to run that build before the
Generate panel's TinyLlama backend works.  The four `.a` files total
~7 MB, which is small enough to commit directly without git LFS.
