# TVM MobileNetV2 WebGPU adopt-mode — status + loader plan

**Status:** ✅ **COMPLETE** (2026-08-24). Blocker closed in commit `b3a5150` —
added `[method]device.create-compute-pipelines-async` to
`web/test/_webgpu-shim.mjs`. TVM MobileNetV2 WebGPU now runs end-to-end
and produces gold-correct output (argmax=470, argmax_value=15205.5078).
The `tvm-mobilenet-webgpu` row is live in the cross-runtime aggregator
at ~400 ms warm median.

Historical record follows below — kept as a reference for the
canonical ABI decoding pattern (useful for future TVM WebGPU workloads
that hit similar batched-codegen imports).

## What's landed

- `scripts/tvm-compile-mobilenet-webgpu.py` — spiked and confirmed
  working with TVM 0.25. Same recipe as
  `~/git/tegmentum/tvm-rt-wasm/test/compile_encoder_webgpu.py`:
  `Target("webgpu", host={"kind":"llvm","mtriple":"wasm32-wasi",
  "mattr":["+simd128","+bulk-memory"]})`. Applied the M13.7
  `system_lib_prefix` patch trick and set the prefix to `mob_` (mirrors
  the encoder's `enc_` / decoder's `dec_` convention).
- Compiled artifact: `~/git/cognition-models/mobilenet-v2-tvm-webgpu/
  mobilenet_v2.tar` (13.3 MB, contains `mob_devc.o` + `lib0.o`).
- `scripts/tvm-mobilenet-webgpu-loader/mobilenet_webgpu_test.c` +
  `build.sh` — the out-of-tree wasm-side loader. Extracts the `.tar`,
  generates the kernel stub via `~/git/tegmentum/tvm-rt-wasm/test/
  gen_kernel_stub.py` (58 kernels for MobileNet), links with
  tvm-rt-wasm's prebuilt libs (`libtvm-rt-core.a`,
  `libtvm-rt-backend-relax-vm.a`, `libtvm-rt-accelerator-webgpu.a`)
  into a 15MB `mobilenet_webgpu_test.wasm`. Same shape as
  tvm-rt-wasm's `encoder_webgpu_test.wasm`.
- `web/test/bench-tvm-mobilenet-webgpu.mjs` — Node driver mirroring
  `web/test/encoder-webgpu.test.mjs`'s discipline (`node:wasi` +
  JSPI-promising + cognition's `webgpu-host-impl.js`).

## Instantiation blocker (concrete, bounded fix)

Attempting to instantiate `mobilenet_webgpu_test.wasm` under the
current `_webgpu-shim.mjs` fails with:

```
LinkError: WebAssembly.instantiate(): Import #28 "browser:webgpu/gpu@0.9.0"
  "[method]device.create-compute-pipelines-async": function import
  requires a callable
```

TVM's WebGPU codegen for MobileNet emits calls to the **batched**
`create-compute-pipelines-async(descs: list<descriptor>) -> future<list<result<compute-pipeline, gpu-error>>>`
seam. The encoder-webgpu path didn't need this because the encoder's
kernel count is small enough that TVM emits per-kernel
`create-compute-pipeline` calls only.

`web/test/_webgpu-shim.mjs::makeBrowserWebGpuImports` provides the
scalar `create-compute-pipeline` (line 601) but NOT the batched
`create-compute-pipelines-async`.

**The fix** is to add a `[method]device.create-compute-pipelines-async`
entry to the `imports` table. Two implementation options:

1. **JS-level loop** (simpler, ~30 min): decode the input list of
   descriptors from canonical-ABI memory, call `host.createComputePipeline`
   in a loop (or `host.createComputePipelinesAsync` if the WebGpuHost
   already exposes it — cognition's `web/src/runtime/webgpu-host-impl.js`
   already has `createComputePipelinesAsync` per its line 767), then
   write the result list back to the ret-area. The async future
   handling wraps everything as promising.

2. **Native batched** (~60 min): follow the same JSPI + WebAssembly.Suspending
   pattern the existing async imports use in the shim; return a real
   future the wasm code can await.

Cognition's `web/src/runtime/webgpu-host-impl.js` at line 767 already
implements `createComputePipelinesAsync` — the shim just needs to
wire it up with canonical-ABI list decoding + result-list encoding.

## What's needed AFTER the shim fix

The `.tar` is a compile-side output. To turn it into a running wasm
inference stack we need the tvm-rt-wasm-style loader:

### 1. Build a `mobilenet_webgpu_test.wasm` module

Follows the pattern of
`~/git/tegmentum/tvm-rt-wasm/build/encoder_webgpu_test.wasm` (which
imports `browser:webgpu/gpu@0.9.0` + wasi:* + a small runtime
library). The build steps in tvm-rt-wasm's CMake:

1. Extract `mob_devc.o` and `lib0.o` from `mobilenet_v2.tar`.
2. Generate a `mobilenet_kernels_stub.c` that references the
   `system_lib` entry points from `mob_devc.o`.
3. Link with `tvm_runtime` (tvm-rt-wasm's wasi-sdk-built libtvm).
4. Link with a small `main.c` that:
   - Reads MobileNetV2 input from a WASI preopen (600 KB f32 for
     the 1x3x224x224 fixture).
   - Calls `tvm_get_global_func("mob_main")` → TVMFunctionCall with the
     input tensor.
   - Prints output to wasi stdout: `TVM_OUT: argmax=<n>
     argmax_value=<f> elapsed_ms=<f>`.

Reference implementations: tvm-rt-wasm has this pattern for encoder +
decoder. Both use symbol prefixes; adapt the encoder shape.

### 2. Compose adopt-mode variant

Mirrors the ExecuTorch XNNPACK adopt recipe (commit `1436f51`):

1. `wac plug` the mobilenet_webgpu_test.wasm (already a wasm module —
   probably needs `wasm-tools component new` with the wasi_snapshot_preview1
   adapter to become a component).
2. `wac plug` the wasi-rs shim stack (satisfies wasi:*@0.2.6 → @0.2.3).
3. `wac plug` the terminal-null-shim.
4. `wasmcm-transpile` against the deployed runtime-guest.

Output: `web/public/runtime/tvm-mobilenet-webgpu.runtime.wasm`.

### 3. Node driver + bench wrapper

Sibling of `web/test/executorch-adopt-xnnpack.headless.mjs`:

- Boot wasmos-browser
- `configureRuntimePipeline({ composedUrl, fsProvider mounting /models, webgpuProvider: cognition's createWebGpuHostImpl, primitivesVariant: 'v2' })`
- Serve mobilenet_v2_sample.bin via wasi:filesystem preopen
- Call wasi:cli/run@0.2.0#run
- Parse `TVM_OUT: argmax=... argmax_value=... elapsed_ms=...` from guest stdout

And wrap with `scripts/bench-runtime-tvm-mobilenet-webgpu.sh` emitting the
standard `BENCH:` line.

### 4. Aggregator wiring

Add `tvm-mobilenet-webgpu` as an 11th row in
`scripts/bench-mobilenetv2-all-runtimes.sh`. Gold: argmax=470,
argmax_value=15205.5078 (same fixture as `tvm-mobilenet` +
`ort`/`ort-wasi-nn`).

## What we'd learn

- Whether TVM's WebGPU codegen works on MobileNet where its Metal
  codegen doesn't (commit `c16abde` — TVM Metal produces
  non-deterministic wrong output).
- Perf comparison: TVM-WebGPU-in-wasm vs `ort-wasi-nn` (both use
  WebGPU under the hood) vs `tvm-mobilenet` (CPU llvm).
- Confirmation that the tvm-rt-wasm loader pattern generalizes beyond
  the Inflect nano VITS workload it was originally built for.

## References

- Compile recipe (working):
  `~/git/tegmentum/tvm-rt-wasm/test/compile_encoder_webgpu.py`
- Loader CMake target:
  `~/git/tegmentum/tvm-rt-wasm/CMakeLists.txt` (look for
  `encoder_webgpu_test` and mirror for `mobilenet_webgpu_test`)
- Adopt-mode compose pattern (ExecuTorch XNNPACK, working):
  `scripts/compose-executorch-xnnpack-smoke.sh` (commit `1436f51`)
- Bench pattern:
  `scripts/bench-runtime-executorch-xnnpack.sh` +
  `web/test/executorch-adopt-xnnpack.headless.mjs` (commit `1436f51`)
