# WebGPU LiteRT adopt lane — scoping note

**Status update 2026-09-09:** Path A **LIVE** as `litert-tvm-webgpu-adopt` in the aggregator.  Compose lane (`TVM_LOADER_VARIANT=litert bash scripts/tvm-mobilenet-webgpu-loader/build.sh` → `TVM_LOADER_VARIANT=litert bash scripts/compose-tvm-mobilenet-webgpu-adopt.sh` → `bash scripts/bench-runtime-litert-tvm-mobilenet-webgpu.sh`) end-to-end.  First run: cold ~337 ms, warm-min ~25 ms, warm-median ~178 ms on a noisy dev box (GPU contention amplifying variance); tier matches the sibling `tvm-mobilenet-webgpu-adopt` row.  Argmax=819 — the shared `mobilenetv2_sample.bin` fixture is a deterministic ramp (0.5, 0.75, 1.0, …, 37632.25 across 150528 fp32 elements), NOT a normalized image, so the number is a byte-parity smoke answer per weight-set × runtime, not a class prediction.  A real-image + LiteRT-preprocessed fixture would give a real 795; deferred as a distinct slice.  Paths B and C remain deferred; **Path D added 2026-09-09** as a clspv-based automated shim; corrected "Vulkan" → "OpenCL/OpenGL ES" throughout since LiteRT's `tflite/delegates/gpu/` has no Vulkan subtree.  See `docs/litert-cl-kernel-inventory.md` for the OpenCL delegate's op-kernel enumeration.

**Prior status (preserved):** SCOPING (2026-08-28).  Confirmed as the next actionable LiteRT slice by the 2026-09-08 shape audit of the 10 in-tree LiteRT crates (see `~/.claude/…/memory/litert_target.md`); Path A was the recommended starting point and did land.

## Why this would matter

Per `docs/adopt-vs-native-decomposition.md`, the 15× adopt-vs-native
gap on the LiteRT lane (~500 ms warm adopt vs ~30 ms warm native
after cache) is **wasm-vs-native LiteRT runtime substrate cost**,
not JS crossing overhead. Native runs `libtensorflowlite_c.dylib`
with ARM64 NEON; adopt runs `libtensorflowlite_c.a` under wasmtime
with wasm SIMD. XNNPACK's wasm microkernels are ~30-50× slower than
native NEON on this workload.

The two adopt-mode WebGPU rows that DO exist show the gap is
closeable:

- `executorch-adopt-webgpu`: **15 ms** warm-min — ExecuTorch's WebGPU
  delegate ships wasm-native.
- `tvm-mobilenet-webgpu-adopt`: **18-33 ms** warm-min — TVM's WebGPU
  backend does codegen for WebGPU compute shaders.

A LiteRT WebGPU adopt row would close the trilateral at the same
tier as ExecuTorch + TVM, and give LiteRT customers a wasm-shippable
path that matches native perf.

## What LiteRT ships

Native LiteRT ships **two GPU delegate trees**:

- `tflite/delegates/gpu/` — the canonical delegate.  Subdirs are
  `cl/` (OpenCL, 43 op kernels), `gl/` (OpenGL ES compute, 172
  files), and `metal/` (Apple-only, 11 files).  There is **no**
  `vk/` subdirectory here — an earlier draft of this doc said
  Vulkan lived here; corrected 2026-09-09.
- `ml_drift_delegate/` — a separate ML Drift delegate carrying
  a **Vulkan** implementation (`delegate_vulkan.cc` et al., ~501
  `.cc/.h` files total).  This is where LiteRT's real Vulkan
  runtime path lives, not under `tflite/delegates/gpu/`.

None of the four GPU backends (OpenCL, OpenGL ES, Metal,
Vulkan-via-ml-drift) are `browser:webgpu@0.8.0` directly
compatible.

Google's browser bindings for LiteRT (litert-js in the ORT-web /
tfjs pattern) DO use WebGPU under the hood, but that's a JavaScript
runtime, not wasm.

## Three paths, ranked by cost + parity

### A. TVM-consumes-TFLite pipeline (recommended starting point)

TVM can import TFLite models via `relay.frontend.from_tflite` and
compile them to WebGPU compute shaders. This uses the existing
tvm-rt-wasm + browser:webgpu pipeline that already runs
`tvm-mobilenet-webgpu-adopt` at 18-33 ms.

**Effort:** small. Add a compile pipeline
(`scripts/tvm-compile-litert-mobilenet-webgpu.py`) that ingests the
`mobilenet_v2_1.0_224.tflite` fixture, produces a `.tar` bundle for
the wasm-side TVM runtime, and drops it in a new fixture directory
`~/git/cognition-models/mobilenet-v2-litert-tvm-webgpu/`. Wire a
new bench row `litert-tvm-webgpu-adopt` that reuses the
`tvm-mobilenet-webgpu-adopt` bench driver with the new fixture.

**Parity trade-off:** the numeric result is TVM's — same MobileNetV2
weights but different compiler + different WebGPU codegen than
LiteRT's native GPU delegate would produce. For a customer whose
requirement is "run this TFLite model in the browser with WebGPU
perf," this is transparent.

**Blocker:** need TVM-side TFLite frontend to accept the specific
opset MobileNetV2 uses (Conv2D + DepthwiseConv2D + Add + ReLU6 +
GlobalAveragePool + Reshape + FullyConnected). Should work with
current TVM 0.25.

### B. Wasm-native LiteRT GPU delegate (upstream work)

LiteRT would need to build its GPU delegate for the wasm32-wasip1
target with browser:webgpu as the backend. That's substantial
upstream engineering:

- Reimplement `~/git/LiteRT/tflite/delegates/gpu/cl/*.cc` (OpenCL
  backend) or `.../vulkan/*.cc` in terms of `browser:webgpu@0.8.0`
  compute shader dispatch.
- Route the delegate's OpKernel implementations through the shader
  compiler.
- Ship this as `libtensorflowlite_gpu_webgpu.a` alongside the
  existing wasm-side static libs.

**Effort:** multi-quarter. Not something cognition can drive; needs
Google/LiteRT team engagement.

### C. Shim LiteRT's GPU delegate to browser:webgpu

Rather than reimplementing, write a wasm-side shim that intercepts
LiteRT's Vulkan API calls and routes to browser:webgpu at the
graphics API level. Similar to the wasi-dawn-shim in the
`executorch-wasm` peer.

**Effort:** medium. Vulkan → WebGPU is a smaller API surface than
building a new delegate from scratch, but not trivial. Reference
implementation exists: peer's `wasi-dawn-shim` translates Dawn's
Vulkan-like C API to `browser:webgpu@0.8.0`.

**Blocker:** LiteRT's Vulkan usage is not identical to Dawn's; the
shim would need extension. Vulkan features LiteRT uses that WebGPU
doesn't have (or vice versa) would gate individual ops from working.

## Recommendation

**Start with (A) — TVM-consumes-TFLite.** Small scope, uses existing
infrastructure (tvm-rt-wasm + browser:webgpu proven at 18-33 ms), and
delivers a working `litert-tvm-webgpu-adopt` row within a session.
The result won't be "LiteRT running in wasm+WebGPU" but "the LiteRT
model running in wasm+WebGPU via TVM" — which for most callers is
functionally equivalent.

If a specific customer requires LiteRT's own numeric behavior
(matching bit-exact production Android/iOS output), escalate to (B)
or (C) as a real project rather than a batch item.

## Attempt 2026-08-29 — compile pipeline works, compose blocks

**Progress:**
- `scripts/tvm-compile-litert-mobilenet-webgpu.py` runs clean after
  downgrading tflite to `<2.10` for tflite2onnx compatibility.
  Produces a 13 MB webgpu-targeted .tar at
  `~/git/cognition-models/mobilenet-v2-litert-tvm-webgpu/mobilenet_v2_wasm.tar`
  (4 objects: `mob_devc.o` + `lib0.o`).
- p1-target loader build (`scripts/tvm-mobilenet-webgpu-loader/
  build.sh` with `TAR=...litert.../mobilenet_v2_wasm.tar` +
  `OUT_DIR=.../build-litert`) succeeds, produces a 15 MB core wasm.

**UNBLOCKED 2026-08-29 (commit `2d69d14`).** Root cause: commit
`c87185a` dropped `-Wl,--skip-wit-component` from the loader build
because plain `wasm-ld` (p1 target) doesn't recognise it. But
wasm-component-ld (p2 target linker driver) DOES — and without
skipping, the driver auto-invokes `wit-component encode` on the
linked wasm, which fails on `browser:webgpu/gpu@0.9.0` imports
that aren't in the wasi-sysroot. Restored the flag conditionally
in `scripts/tvm-mobilenet-webgpu-loader/build.sh`.

Also parameterised `scripts/compose-tvm-mobilenet-webgpu-adopt.sh`
on `TVM_LOADER_VARIANT` so ORT + litert variants coexist under
`web/public/runtime/tvm-mobilenet-webgpu{-litert,}.runtime.wasm`.

Both artifacts now build clean end-to-end. Wiring the actual
bench row (headless driver + aggregator entry) is the remaining
follow-on to light up the `litert-tvm-webgpu-adopt` cell.

## Related work in the tree

- `docs/wasi-nn-native-lanes.md` — architecture note for the native
  trilateral+.
- `docs/adopt-vs-native-decomposition.md` — perf analysis that
  identified WebGPU as the perf lever.
- `scripts/bench-runtime-tvm-mobilenet-webgpu.sh` — the reference
  adopt-mode WebGPU bench driver.
- `~/git/executorch-wasm/examples/webgpu-lane/` — reference for how
  the executorch-adopt-webgpu row was wired end-to-end.

## Paths B and C — full design sketch (2026-09-09)

Path A is live.  This section commits Path B and Path C to a
concrete plan so a future session picks either up from a written
starting position rather than re-scoping from scratch.

### B. Wasm-native LiteRT GPU delegate — canonical port

**Goal.** Produce a `libtensorflowlite_gpu_webgpu.a` that LiteRT
loads via the standard `TfLiteDelegate` interface, backed by
`browser:webgpu@0.8.0` compute shader dispatch, and shipped
alongside the existing `libtensorflowlite_c.a` wasm-side static
libs.

**Repo layout.**

```
~/git/LiteRT/
    tflite/delegates/gpu/
        webgpu/                          NEW
            api.cc                       delegate registration + lifecycle
            command_encoder.cc           command buffer building
            shader_compiler/             WGSL codegen
                conv2d.cc
                depthwise_conv2d.cc
                add.cc
                relu6.cc
                global_average_pool.cc
                reshape.cc
                fully_connected.cc
                (…rest of MobileNetV2 opset first)
            kernels/                     per-op forward launchers
            runtime_options.h            fp16, prefer f16 accumulate, …
            BUILD                        bazel: cc_library, srcs= …
```

**Phasing.**

1. **B.1 Skeleton delegate.** Registers with LiteRT, accepts
   a subgraph, refuses every op → LiteRT falls back to CPU.
   Proves the delegate registration + wasm build path work
   before writing any WGSL.
2. **B.2 MobileNetV2 opset.** Seven ops (Conv2D + DepthwiseConv2D
   + Add + ReLU6 + GlobalAveragePool + Reshape + FullyConnected)
   in the priority order above.  Argmax parity vs Path A within
   ±1 top-logit is the acceptance gate.
3. **B.3 Broader opset.** Softmax, MaxPool2D, AvgPool2D,
   Concatenation, Pad, Mul, Sub — the next tier that unlocks
   MobileNet-family + EfficientNet-family.
4. **B.4 fp16 + tuning.** Storage f16, mixed-precision matmul,
   workgroup-size search.

**Estimated effort.** B.1 ~1 week, B.2 ~4-6 weeks, B.3 ~2-3
weeks, B.4 ~2 weeks.  Multi-quarter total.  Upstream engagement
required — the delegate lives inside LiteRT and needs Google
review to land in main.

**Cognition-side wiring after B ships.**

- Drop the delegate build into
  `crates/inference-provider-litert/build.rs`'s wasm-static path
  (currently ships `libtensorflowlite_c.a` +
  `libtensorflowlite_gpu.a` for CL/GL; add
  `libtensorflowlite_gpu_webgpu.a`).
- `LITERT_DELEGATE=webgpu` env-var picks it (parallel to the
  existing `xnnpack` / `gpu` selectors).
- New bench row `litert-webgpu-native` alongside
  `litert-tvm-webgpu-adopt`.

**Blockers.**

- Google/LiteRT team engagement (multi-quarter, non-trivial).
- WebGPU spec churn (webgpu.h → browser:webgpu@0.8.0 mapping is
  stable at HEAD but every upstream WebGPU rev needs a delegate
  rebuild).
- WGSL feature parity — subgroup ops, atomics on f16, etc.

### C. OpenCL-to-WebGPU shim — pragmatic port

**Correction 2026-09-09:** this path was previously described
as a "Vulkan-to-WebGPU" shim.  That was wrong on the LiteRT
side — the canonical `tflite/delegates/gpu/` tree has no
Vulkan implementation (see "What LiteRT ships" above).  The
best shim target is LiteRT's **OpenCL** delegate
(`tflite/delegates/gpu/cl/`) — smaller op surface than GL
(43 kernels vs 172 files), more portable, better tooling
story via `clspv`/`spirv-cross` (see Path D below).

**Goal.** Reuse LiteRT's existing OpenCL delegate, intercept
its OpenCL API calls at the wasm boundary, and translate them
to `browser:webgpu@0.8.0`.  Ship as one linkable static lib
the existing delegate consumes verbatim.

**Reference.** The executorch-wasm peer has a working
`wasi-dawn-shim` that translates Dawn's C API to
`browser:webgpu@0.8.0`.  Same shape at a different API
boundary:
`crates/wasi-opencl-litert-shim/` provides OpenCL symbols,
implemented as calls to browser:webgpu.

**Repo layout.**

```
crates/wasi-opencl-litert-shim/
    Cargo.toml           links = "opencl-litert-shim"
    build.rs             emit cargo:rustc-link-lib=static=…
    src/
        lib.rs           no_std wrapper crate
    csrc/
        opencl_impl.c    OpenCL API symbols → browser:webgpu
        wgpu_bridge.c    the actual translation
        program_cache.c  clCreateProgramWithSource caching
    wit/
        world.wit        imports browser:webgpu@0.8.0
```

**Phasing.**

1. **C.1 Symbol coverage.** Enumerate every OpenCL symbol the
   `cl/` delegate uses (rg on `tflite/delegates/gpu/cl/*.cc`
   for `cl[A-Z]`), emit stubs that trap on call.  This is
   the surface-area budget — see `docs/litert-cl-kernel-inventory.md`
   for the tier-1 shipped enumeration.
2. **C.2 Command queue bridge.** clEnqueueNDRangeKernel →
   WebGPU ComputePassEncoder.dispatchWorkgroups.  Buffer /
   image2d creation.  Kernel program compile → WGSL shader
   pipeline (see Path D — clspv makes this smaller than
   hand-porting).
3. **C.3 Op-set coverage.** Same seven-op MobileNetV2 sequence
   as Path B.2.  Argmax parity vs Path A ±1 top-logit gate.
4. **C.4 Broader coverage + tuning.**

**Estimated effort.** C.1 ~3-5 days, C.2 ~2-3 weeks, C.3 ~3-4
weeks.  Faster to first-light than Path B because no
op-kernel codegen — the shader work is done by LiteRT
already, and Path D can automate the CL C → WGSL step.

**Cognition-side wiring after C ships.**

- New crate `crates/wasi-opencl-litert-shim/` (see layout).
- `inference-provider-litert`'s wasm-static build depends on
  it under a `--features opencl-webgpu` gate.
- `LITERT_DELEGATE=opencl-webgpu` env-var picks it.
- New bench row `litert-opencl-webgpu-adopt`.

**Blockers.**

- OpenCL features LiteRT uses that WebGPU lacks (or the
  reverse): image2d sampler modes, workgroup atomics on f16,
  subgroup ops (`sub_group_reduce_*`), `cl_khr_fp16` extension.
  Enumerated in Path D's clspv spike output.
- OpenCL 2.x SVM (shared virtual memory) — WebGPU has no
  equivalent.  LiteRT's `cl/` delegate uses classical
  buffer/image2d, not SVM — should not bite.

### D. clspv-based op translation — automate the shader half

**Goal.** Instead of hand-porting or shimming, feed LiteRT's
OpenCL kernels through `clspv` (OpenCL C → SPIR-V) and
`spirv-cross` (SPIR-V → WGSL), then run the resulting WGSL
in a WebGPU compute pipeline.  Removes the largest chunk of
Path C effort — the shader work — and reduces the runtime
shim to buffer plumbing.

**Reference.** clspv is Google's OpenCL-to-Vulkan compiler
used by ANGLE and Iris; it's mature and production-tested.
spirv-cross's WGSL backend is newer but landed in the SPIRV-
Cross tree and is used by wgpu-native for consuming SPIR-V
shaders.

**Pipeline sketch.**

```
LiteRT cl/kernels/*.cc  (OpenCL C strings)
        │  clspv (LLVM-based OpenCL C → SPIR-V)
        ▼
    SPIR-V bytecode
        │  spirv-cross --wgsl
        ▼
      WGSL shader
        │  wgpuDeviceCreateShaderModule
        ▼
   WebGPU compute pipeline
```

**Phasing.**

1. **D.1 Toolchain spike.** Install clspv + spirv-cross;
   feed one representative LiteRT kernel (e.g.
   `cl/kernels/conv_generic.cc`) through both; land the
   generated WGSL and a note on what worked.  Deliverable:
   `docs/litert-clspv-spike.md`.  See the "Path D spike"
   subsection below for the first-cut results.
2. **D.2 Op-conversion harness.** A build-script that walks
   `cl/kernels/*.cc`, extracts embedded OpenCL C sources,
   and emits WGSL alongside each.
3. **D.3 Runtime shim.** The C.2 buffer plumbing but with
   D.2's shader as the compute-pipeline input.
4. **D.4 Op-set coverage.** Seven ops → broader.

**Estimated effort.** D.1 ~1-2 days.  Depending on the
outcome, D.2-D.4 fold into Path C or replace it.

**Blockers.**

- clspv's WGSL backend is still marked experimental; may
  need to route through spirv-cross instead.
- WGSL semantic gaps clspv can't paper over: subgroup ops,
  atomics on f16, images with sampler modes clspv doesn't
  emit.  Same enumeration as Path C blockers.

### E. WGSL codegen backend for the LiteRT DSL — recommended

**Discovered 2026-09-09** during the kernel-inventory pass
(see `docs/litert-cl-kernel-inventory.md`).  Supersedes
Paths B/C/D as the primary path.

**Key insight.** LiteRT's GPU op kernels are NOT hand-written
OpenCL C.  They're written in a small
macro-preprocessor DSL (`MAIN_FUNCTION`, `GLOBAL_ID_0`,
`FLT4`, `args.dst_tensor.Write(...)`).  Each backend supplies
its own `#define`s that lower the DSL to CL / GL / Metal.
The CL branch lives at
`tflite/delegates/gpu/cl/cl_operation.cc:GetCommonOpenCLDefines`
+ the CL branch of
`common/task/arguments.cc`.

**Goal.** Add a WGSL backend to the DSL — a
`wgsl_operation.cc` supplying WGSL-flavored `#define`s and a
`wgsl_arguments.cc` supplying WGSL tensor-access codegen.
All 44 op sources under `common/tasks/*.cc` compile through
it verbatim.  ONE layer of translation, not two.

**Repo layout.**

```
~/git/LiteRT/
    tflite/delegates/gpu/
        wgsl/                              NEW
            wgsl_operation.cc              DSL macro table + main-function shape
            wgsl_operation.h
            wgsl_arguments.cc              WGSL branch of the tensor-argument codegen
            wgsl_arguments.h
            wgsl_command_encoder.cc        ComputePipeline + BindGroup builder
            wgsl_shader_compiler.cc        WGSL → wgpuShaderModule
            api.cc                         delegate registration (mirrors cl/api.cc)
            BUILD
```

**Phasing.**

1. **E.1 Macro substitution table.** Port every macro from
   `cl/cl_operation.cc:GetCommonOpenCLDefines` to WGSL
   equivalents.  Deliverable: `wgsl_operation.cc` that
   accepts one op source and emits valid WGSL that
   compiles under `wgpuDeviceCreateShaderModule`.  ~3-5
   days.
2. **E.2 Tensor argument codegen.** Port the CL branch of
   `common/task/arguments.cc` to WGSL — `args.<tensor>.Read
   (X, Y, S)` → `textureLoad`/`textureStore` on WGSL
   `texture_storage_2d_array`.  ~1-2 weeks.
3. **E.3 Tier-1 op sweep.** Run the existing 15 tier-1 op
   tests (see inventory doc) through the WGSL backend;
   fix codegen bugs until argmax parity vs Path A is
   within ±1 top-logit.  ~2-3 weeks.
4. **E.4 Command encoder + delegate wrapper.** Wire the
   WGSL shaders into a `TfLiteDelegate` (mirrors
   `cl/api.cc`); mount under
   `crates/inference-provider-litert`'s wasm-static build.
5. **E.5 Broader op-set coverage** — the other 29 ops.
6. **E.6 fp16 + subgroup extension.** `enable f16;` +
   opt-in `subgroupBroadcast` behind a feature flag for
   the fast paths.

**Estimated effort.** E.1-E.3 first-light: **~4-6 weeks**
total, one engineer.  Fraction of B/C/D's timelines.

**Cognition-side wiring after E ships.**

- Drop the delegate build into
  `crates/inference-provider-litert/build.rs`'s wasm-static
  path (same slot Path B targeted).
- `LITERT_DELEGATE=webgpu` env-var picks it.
- New bench row `litert-wgsl-webgpu-adopt` (or `-native`
  if we start with the native-host wiring first).

**Blockers.**

- WGSL subgroup ops (`subgroupBroadcast`, `subgroupReduce`)
  are behind a Chrome feature flag as of late 2025.  Only
  one tier-1 kernel uses them (`reduce.cc`'s vectorized
  path); fall back to the shared-memory reduction if the
  feature isn't available.
- Storage f16 (`enable f16;`) may not be available on all
  WebGPU implementations; keep f32 default with an f16
  opt-in flag.
- Upstream engagement — Google would need to accept the
  new backend into LiteRT main.  We can ship it downstream
  as a patch first (Cognition-hosted fork), matching the
  Path D toolchain-first approach where we don't need
  Google engagement until the shape is proven.

### Recommendation across B/C/D/E

**Do Path E.** It's a fraction of the other paths' effort,
reuses LiteRT's own kernel authoring pattern, and produces
the same delegate Path B would ultimately land.  The
one-layer-of-translation vs two-layer of C/D is the
architectural win.

**Fall back to Path D (clspv)** only if E's WGSL codegen
hits blockers we can't work around (subgroup gaps that
affect too many kernels, e.g.).

**Path C (OpenCL shim)** is now strictly worse than
D — same shim work but without the CL→SPIR-V→WGSL
automation.  Deprecated.

**Path B (Google-driven canonical delegate)** is what
Path E becomes once upstreamed.  No separate work.

Neither B, C, D, nor E is a batch item — all are multi-week
to multi-quarter.  Path A covers the "run this TFLite model
in the browser with WebGPU
perf" ask today, at the cost of TVM's numeric behavior instead
of LiteRT's.
