# LiteRT WebGPU support — determination

**Date:** 2026-09-10.  **Purpose:** definitive answer to "is
LiteRT WebGPU supported in Cognition today, and if not,
what would it take?"

## Short answer

**LiteRT-native WebGPU is NOT supported today, in cognition or
upstream.**  LiteRT itself ships no WebGPU delegate.

**LiteRT models CAN run on WebGPU today via cognition's Path A**
(`litert-tvm-webgpu-adopt`, live 2026-09-08):

- Compile the `.tflite` through TVM's `relay.frontend.
  from_tflite` → TVM's WebGPU codegen produces WGSL compute
  shaders that ship inside a wasm loader.
- Numerics differ from LiteRT-native (different compiler,
  different codegen), but argmax + shape parity hold.
- Perf tier ~25 ms warm-min on MobileNetV2 — same tier as
  the sibling `tvm-mobilenet-webgpu-adopt` row.

For customers whose ask is "run this `.tflite` in the browser
with WebGPU perf," **Path A is the answer.**  Fully shipped;
no follow-on work needed.

For customers who specifically require **LiteRT's own numeric
behavior on WebGPU** (bit-exact parity with the CPU/OpenCL/
Vulkan LiteRT delegates), the answer is "not supported today —
would take ~3-4 weeks of code + a Google engagement to
upstream."  See "Path E" below.

## Why LiteRT has no WebGPU delegate

Direct filesystem evidence (2026-09-10):

```
$ ls ~/git/LiteRT/tflite/delegates/gpu/
android_hardware_buffer.cc
cl/       ← OpenCL delegate (43 op kernels)
gl/       ← OpenGL ES delegate (172 files)
metal/    ← Apple Metal (11 files)
… no webgpu/ subdirectory …
```

Plus:

```
$ ls ~/git/LiteRT/ml_drift_delegate/delegate/
delegate_vulkan.cc    ← Vulkan delegate (separate subtree)
… no webgpu equivalent …
```

None of the four native GPU backends (OpenCL, OpenGL ES,
Metal, Vulkan) speak `browser:webgpu@0.8.0`.  There is no
LiteRT release, upstream branch, or open PR that ships one.

## Why the browser-vs-host distinction matters

Path C (OpenCL → WebGPU shim) was investigated + shipped as
a reference crate (`crates/wasi-opencl-litert-shim/`), then
reconsidered:

- **In the browser:** OpenCL isn't in the browser platform
  surface.  Making LiteRT's OpenCL delegate work in a
  browser is Google's problem (or the customer's), not
  Cognition's.  We shouldn't invest in bridging.
- **On the host:** Cognition uses `wgpu-rs` directly for GPU
  work.  Native hosts already have real OpenCL runtimes if
  we wanted them; a shim over `wgpu` solves no problem we
  actually have.

Path C is preserved in the repo as reference, but the
follow-on `wgpu-opencl-driver` that would make it end-to-end
usable is explicitly not queued.  See
`docs/litert-webgpu-paths-status.md` for the reconsidered
status.

## What Cognition ships today for LiteRT + WebGPU

| Component | State | Location |
|---|---|---|
| Path A — TVM-consumes-TFLite | **LIVE** since 2026-09-08 | `scripts/tvm-compile-litert-mobilenet-webgpu.py`, `scripts/compose-tvm-mobilenet-webgpu-adopt.sh`, `scripts/bench-runtime-litert-tvm-mobilenet-webgpu.sh` |
| Path E foundation — WGSL codegen for LiteRT's DSL | **Shipped** 2026-09-10 | `crates/litert-wgsl-codegen/` (40 tests) |
| Path B scaffold — delegate C++ ready for LiteRT tree | **Shipped** 2026-09-10 | `crates/litert-webgpu-delegate/` (11 tests + `csrc/` drop-in) |
| Aggregator bench row | Live: `litert-tvm-webgpu-adopt` | ~25 ms warm-min on MobileNetV2 |

## What "supported" would require for LiteRT-native WebGPU

Path E is the recommended route.  Concrete steps + estimated
effort:

**E.4 — Delegate wrapper in LiteRT's tree** (~1 week):
1. Drop `crates/litert-webgpu-delegate/csrc/webgpu_delegate.{h,cc}`
   into `~/git/LiteRT/tflite/delegates/gpu/webgpu/`.
2. Add a `BUILD` file next to them declaring a `cc_library`
   that depends on:
   - `//tflite/c:common`
   - `//tflite/delegates/gpu/common:model`
   - `//tflite/delegates/gpu/common/task:gpu_operation`
   - The Rust static lib built by `cargo build --release -p
     litert-webgpu-delegate` (Rust FFI: `litert_wgsl_compile_op`
     + `litert_wgsl_free_string`).
3. Fill in the `TODO(E.5)` markers in `webgpu_delegate.cc`:
   - Walk `TfLiteContext->GetNodeAndRegistration` per subgraph
     node.
   - Extract each op's `GPUOperation` (DSL source + arguments).
   - Call `litert_wgsl_compile_op` → get WGSL back.
   - Build a `wgpuComputePipeline` from each WGSL.
   - At `Invoke` time, bind tensors + dispatch.

**E.5 — Tier-1 op sweep** (~2-3 weeks):
- Run the 15 tier-1 op kernels enumerated in
  `docs/litert-cl-kernel-inventory.md` through the delegate.
- Validate argmax parity vs. Path A on MobileNetV2.
- Fix codegen bugs the current 40 tests don't cover.

**E.6 — Broader op-set coverage + tuning** (~2-4 weeks):
- The remaining 29 ops in `common/tasks/`.
- fp16 storage + subgroup extension when the target device
  advertises support.

**Total for MobileNetV2 first-light:** ~3-4 weeks, one
engineer, with a real LiteRT build environment.

**Total for broad op coverage:** ~2-3 months.

## What Cognition can't do in-session

- Compile Path E's delegate wrapper against LiteRT's tree +
  actually run inference — needs LiteRT's Bazel build to
  work end-to-end on this workstation + a WebGPU test target
  (browser or wgpu-native runner).  The local LiteRT clone has a
  `cmake_build_wasi_sdk/` scaffold but that builds
  `libtensorflowlite_c.a` for CPU, not the delegate.
- Land Path B upstream — needs Google/LiteRT team engagement.

## Determination

**Recommendation:** treat LiteRT + WebGPU as supported via
**Path A only** (TVM-consumes-TFLite) for cognition's
customer-facing story.

**LiteRT-native WebGPU** (Path E through Google's tree) sits
as a documented future project with a shipped foundation
(`litert-wgsl-codegen` + `litert-webgpu-delegate` scaffold).
Reach for it if and only if:

1. A customer specifically requires LiteRT's own numeric
   behavior on WebGPU (not TVM's).  Rare — most customers
   care about "TFLite model runs in browser with WebGPU
   perf," which Path A already delivers.
2. A ~3-4 week engineering allocation is available.
3. Ideally an upstream engagement path with Google is open
   so the delegate lands in main rather than living as a
   Cognition-hosted fork.

Otherwise: **do not build.**

## Cross-references

- `docs/wasi-nn-litert-webgpu-scoping.md` — original path
  design (B/C/D/E).
- `docs/litert-webgpu-paths-status.md` — per-path landed
  status.
- `docs/litert-cl-kernel-inventory.md` — the 44 op files +
  tier-1 subset.
- `docs/litert-clspv-spike.md` — Path D deprecated.
- `crates/litert-wgsl-codegen/` — Path E foundation.
- `crates/litert-webgpu-delegate/` — Path B scaffold.
- `crates/wasi-opencl-litert-shim/` — Path C reference
  (deprecated, do not build on).
