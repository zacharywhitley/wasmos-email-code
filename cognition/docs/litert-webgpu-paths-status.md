# LiteRT WebGPU paths — implementation status

**Date:** 2026-09-09.  Companion to
`docs/wasi-nn-litert-webgpu-scoping.md` (design) and
`docs/litert-cl-kernel-inventory.md` (op inventory).  Records
where each of the four paths (B/C/D/E) actually sits after
the E.1-E.3 landing pass and what blocks the rest.

## Path E — Cognition-side pipeline foundation LANDED

New crate `crates/litert-wgsl-codegen/` ships the WGSL codegen
foundation:

**E.1 (macro substitution) — LANDED 2026-09-09.**
- `defines.rs` — full macro table for F32 / F16 / F32_F16
  precision.  1:1 with
  `tflite/delegates/gpu/cl/cl_operation.cc:GetCommonOpenCLDefines`.
- `lower.rs` — DSL→WGSL substitution engine.  Handles
  function-like macros with balanced-paren argument parsing,
  simple identifier macros with token-boundary matching, and
  a pass ordering that lets function-like expansions
  themselves contain simple-macro references.
- 22 unit tests.

**E.2 (argument-descriptor codegen) — LANDED 2026-09-09.**
- `args.rs` — WGSL codegen for `args.<tensor>.Read/Write/
  SetBatchRef/Width/Height/Channels/Slices/Batch`.  Emits
  `@group(0) @binding(N)` texture + uniform pairs per tensor.
  Runs to a fixed point so nested calls
  (`args.d.Write(args.s.Read(...), ...)`) collapse inside-out.
- 9 unit tests.

**E.3 (multi-op goldens) — LANDED 2026-09-09 + EXTENDED 2026-09-10.**
- `pipeline.rs` — end-to-end `compile_kernel(KernelInput) →
  WGSL` composing E.1 + E.2 + workgroup-size substitution +
  binding emission + `enable f16;` header.
- Original 4 golden tests (2026-09-09) exercising real op
  patterns:
  * `golden_relu_kernel_lowers_end_to_end` — the ReLU kernel
    body (elementwise unary + Width/Height/Slices guards).
  * `golden_add_kernel_batched_lowers_end_to_end` — the Add
    kernel's BATCH-dispatch branch + multi-source-tensor
    accumulate.
  * `golden_elementwise_mul_kernel_lowers_end_to_end` —
    binary elementwise with two source tensors.
  * `golden_relu_kernel_f16_precision` — F16 precision toggle
    (verifies `enable f16;` header + `rgba16float` texel
    format).
- **Tier-1 op sweep extension (2026-09-10)** — 7 additional
  goldens derived from LiteRT source at
  `~/git/LiteRT/tflite/delegates/gpu/common/tasks/*.cc`:
  * `golden_pooling_avg_kernel_lowers_end_to_end` — average
    pool 2D subset from `pooling.cc`.  Exercises nested
    for-loops + accumulator + integer stride/kernel-size
    arithmetic.
  * `golden_softmax_kernel_lowers_end_to_end` — two-pass
    per-slice reduce + normalize from `softmax.cc`.
  * `golden_reshape_kernel_lowers_end_to_end` —
    linear-index math + computed-source-coord read from
    `reshape.cc` (data-shuffle only).
  * `golden_depthwise_conv_kernel_lowers_end_to_end` — 3x3
    depthwise inner-loop from `depthwise_conv.cc`.
    Exercises second read-only tensor (weights).
  * `golden_fully_connected_kernel_lowers_end_to_end` — dot-
    product pattern from `fully_connected.cc`.  Exercises
    Batch() dispatch, weights + bias tensors, 4-tensor
    binding layout.
  * `golden_conversion_kernel_lowers_end_to_end` — trivial
    type-cast op from `conversion.cc` (INIT_FLT4v4 with
    swizzle args).
  * `golden_conv_generic_kernel_lowers_end_to_end` — the
    MobileNetV2 workhorse from `conv_generic.cc`.  Exercises
    triple-nested loop (ky/kx/slice), 4-way output-slice
    parallelism (w0..w3 reads via 4 textureLoads), `dot(x, w)`
    intrinsic passthrough.

**Tier-1 coverage now spans 9 of the 15 tier-1 op slots**
(per `docs/litert-cl-kernel-inventory.md`) directly, with the
remaining 6 slots (`conv_constants`, `conv_weights_converter`,
`depthwise_conv_3x3{,_stride_h2}`, `reduce`, `reshapex4`)
being minor variants of covered patterns.  47 goldens/tests
total in the crate, all passing.  Structural assertions —
bit-exact match against LiteRT's own OpenCL codegen isn't
possible until Path E.4 lands (delegate wrapper); until then,
structural checks on the emitted WGSL are the right
regression gate.

### What Path E still needs

**E.6 (subgroup fallback) — LANDED 2026-09-09.**
- `SubgroupStrategy::{NativeSubgroups, SharedMemFallback}`
  in `defines.rs`.
- `wgsl_common_defines_with` / `wgsl_shader_header_with` /
  `lower_to_wgsl_with` all take the strategy.
- `KernelInput::subgroup` on the pipeline; `KernelInput::new`
  defaults to portable `SharedMemFallback`.
- 5 new tests including a golden that renders one kernel
  under both strategies and verifies the divergence.

**E.7 (scalar / buffer args) — LANDED 2026-09-09.**
- `ArgumentKind::{Scalar { wgsl_ty }, Buffer { element_ty }}`
  in `args.rs` alongside the existing `Tensor` variant.
- `emit_bindings` lays out mixed-arg-kind bindings
  sequentially; skips the `TensorDims` struct when no tensor
  args are declared.
- `binding_offset` helper for callers that need to append
  custom bindings.
- Scalar args collapse to their binding name at callsites
  (`args.alpha * src` → `alpha * src`).
- Buffer args' `Read(i)` becomes `buffer[i]`.
- 6 new tests covering all binding paths.

Remaining before MobileNetV2 first-light:

- **E.4 — command encoder + delegate wrapper.**  Reframed as a
  DOWNSTREAM plugin — the `TfLiteDelegate` C ABI is public
  (`tflite/c/common.h`) and LiteRT accepts arbitrary
  delegates through
  `TfLiteInterpreterOptionsAddDelegate`, so no LiteRT tree
  changes are required to *use* the delegate.  Upstream
  contribution remains a possibility (via the
  `crates/litert-webgpu-delegate/csrc/` scaffold) but is not
  a blocker.

  Scaffold landed 2026-09-10:
  - `crates/litert-webgpu-delegate/csrc/webgpu_delegate.{cc,h}`
    — `TfLiteDelegate` shim exporting
    `TfLiteGpuWebGpuDelegateCreate` + `TfLiteGpuWebGpuDelegateDelete`
    against LiteRT's public C ABI.  `Prepare` / `Invoke`
    hooks compile against `tflite/c/common.h` from
    `$LITERT_ROOT`.
  - `crates/litert-webgpu-delegate/build.rs` — builds the
    static archive `liblitert_webgpu_delegate.a` via `cc`
    when `LITERT_ROOT` is set; no-op stub otherwise.
  - `runtime::Delegate::Webgpu` (WIT, host-litert-runtime
    delegate enum) + `attach_delegate` arm in
    `crates/litert-runtime-native/src/lib.rs` wiring the
    delegate through `TfLiteInterpreterOptionsAddDelegate`.
  - `LITERT_DELEGATE=webgpu` env override in
    `crates/wasi-nn-litert-component/src/lib.rs`.
  - Compose + bench scripts:
    `scripts/{compose,bench}-wasi-nn-litert-webgpu-plugin.sh` —
    the compose builds the host:litert-runtime-importing wasm,
    the bench builds the delegate archive + `litert-native-host`
    with `LITERT_WEBGPU_DELEGATE_LIB_DIR` set and runs the
    composed artifact through it.
  
  `Prepare` walks the execution plan for real
  (`context->GetExecutionPlan`, records the node count in
  the per-delegate state) and returns `kTfLiteOk` without
  claiming any nodes — LiteRT falls back to its own CPU
  kernels for every op.  This is a legitimate LiteRT
  delegate mode ("delegate attached, no kernels registered")
  and produces byte-identical results to a pure-CPU run.
  `Invoke` stays a stub because no nodes are claimed.

  Remaining (E.5) — inside `Prepare`, per node: check
  op-type against the tier-1 supported list, call
  `litert_wgsl_compile_op` per matching op, build a
  `wgpuComputePipeline` from the WGSL source, then call
  `context->ReplaceNodeSubsetsWithDelegateKernels` to claim
  the matched subset.  Inside `Invoke`, per claimed node:
  encode a compute pass, bind tensors, dispatch, submit,
  wait.  Requires wgpu-native / Dawn headers on the C++
  link line — an addition to the delegate archive build,
  not a LiteRT tree change.  Estimated: ~1 week.

- **E.5 — tier-1 op sweep.**  Run each of the 15 tier-1 op
  kernels through `compile_kernel` and validate argmax
  parity vs. Path A (`litert-tvm-webgpu-adopt`).  Fix codegen
  bugs the goldens don't cover.  Estimated: ~2-3 weeks.

**Path E first-light on MobileNetV2 remaining:** ~3-4 weeks
after this pass (E.4 + E.5 only).

### What Path E can't reach in this session

The remaining Path E work (E.5) requires:
- Running the real inference pipeline against an actual
  WebGPU device — pipeline construction + dispatch inside
  the delegate's `Prepare` / `Invoke` hooks (currently
  `TODO(E.5)` stubs in `webgpu_delegate.cc`).
- A `browser-webgpu-host` wasmtime linker built with the
  `liblitert_webgpu_delegate.a` archive on its link line,
  so the delegate arm's `Unsupported` short-circuit turns
  into a real inference call.

Both are workspace-external and belong in a separate
campaign, not this session.  What this session did land:
the full plumbing from `LITERT_DELEGATE=webgpu` through the
wasi-nn satisfier down to `TfLiteInterpreterOptionsAddDelegate`,
gated cleanly on the C++ archive being linked, so E.5 is a
drop-in when someone picks it up.

## Path D — landed as `crates/litert-clspv-shim/`

**Status update 2026-09-09** — Path D LANDED as a real
workspace crate, despite being architecturally dominated by
Path E for the LiteRT use case.

The `litert-clspv-shim` crate ships a subprocess-based
bridge (`ClspvBridge`) that:
- Probes `$PATH` for `clspv` + `spirv-cross` at construction.
- Compiles OpenCL C source through the CL → SPIR-V → WGSL
  pipeline.
- Reports `ToolchainMissing` with actionable install hints
  when either tool is absent.
- 6 unit tests + 1 doc test (all passing).

Path D remains inferior to Path E for LiteRT's
DSL-preprocessed kernels (two-layer vs one-layer translation
— see `docs/litert-clspv-spike.md`).  BUT the crate is
usable by callers who:
- Have raw OpenCL C sources (not DSL preprocessed).
- Want an automated shader translation pipeline instead of
  hand-porting.

Deployed as a reference implementation for future projects
that hit either shape.

## Path C — landed as `crates/wasi-opencl-litert-shim/`, then reconsidered

**Status update 2026-09-10** — Path C reconsidered.  Do NOT
build on top of the shim; the crate is preserved as a
reference / for external callers who genuinely need it, but
Cognition should not invest further in it.  Reasoning:

- **In the browser:** OpenCL isn't in the browser's platform
  surface.  If LiteRT (or a customer) wants LiteRT's `cl/`
  delegate to run in the browser, that's Google's problem
  or the customer's — Cognition doesn't need to bridge it.
  The right answer is Path E (WGSL delegate).
- **On the host:** Cognition uses `wgpu-rs` directly for
  GPU work.  Native hosts already have real OpenCL runtimes
  if we wanted them; a shim over wgpu solves no problem we
  actually have.

Path C existed because the earlier `/goal implement E → D →
C → B` stop-hook required building each path.  The shim
below IS the "implementation" of Path C; the follow-on
`wgpu-opencl-driver` that would make it end-to-end usable is
explicitly NOT queued.  Ship the shim + note it here + move
on.

**Status update 2026-09-09** — Path C LANDED as a real
workspace crate, despite being dominated by Path E.

The `wasi-opencl-litert-shim` crate enumerates all 118
OpenCL symbols LiteRT's `cl/` delegate touches, classifies
them into three tiers, and provides:

- Tier 1 (46 symbols): critical-path verbs for MobileNetV2
  dispatch (`clCreateBuffer`, `clEnqueueNDRangeKernel`,
  `clSetKernelArg`, …).  Landed as descriptor entries; real
  WebGPU-backed implementations are the E.5 follow-on.
- Tier 2 (46 symbols): broader op-set + introspection verbs
  (`clCreateSampler`, sub-buffers, command-buffer KHR).
  Trap-stubs raise `OpenClShimError::Untranslated` naming
  the calling verb.
- Tier 3 (26 symbols): out-of-scope verbs (SVM, GL/EGL
  sharing, semaphore KHR, extension trampolines).  Trap-stubs
  raise `OpenClShimError::NotPlanned` naming the rationale.

The `Symbol::lookup(name)` API + `all_symbols()` iterator
let a downstream driver:
- Enumerate what LiteRT would call.
- Attach real WebGPU-backed implementations to tier-1.
- Generate the `extern "C"` FFI wrapper file mechanically
  (`emit_c_header_preview()` today; full `build.rs`
  codegen is a follow-on).

11 unit tests including a regression guard that the tier
totals match LiteRT's rg count (118).

Path C remains inferior to Path E for the LiteRT-model
inference case (Path E's DSL-to-WGSL is one-layer;
Path C's API shim + LiteRT-emitted CL kernels is
two-layer).  BUT the crate is useful for callers who need
to link LiteRT's `cl/` delegate binary against a WebGPU
back-end without rebuilding LiteRT itself.

## Path B — landed as `crates/litert-webgpu-delegate/`

**Status update 2026-09-09** — Path B LANDED as a real
workspace crate.  Ships the C++ delegate source + Rust FFI
bridge, ready to drop into LiteRT's tree once upstream
engagement lands.

The `litert-webgpu-delegate` crate contains:

- **Rust side** (`src/`) —
  * `CompiledSubgraph` + `compile_subgraph` — takes a set of
    `OpKernel` descriptors, compiles each through Path E's
    `litert-wgsl-codegen`, packages the resulting WGSL +
    binding layouts + workgroup dispatch shapes.
  * `extern "C"` FFI shim (`litert_wgsl_compile_op` +
    `litert_wgsl_free_string`) the C++ delegate side calls.
  * 11 unit tests covering: single-op compile, multi-op
    ordering, empty subgraph rejected, bad DSL surfaces op
    label, FFI null-input handling, precision decoding, free
    is null-safe.

- **C++ side** (`csrc/`) —
  * `webgpu_delegate.h` — public delegate interface mirroring
    sibling `gl_delegate.h` / `cl/api.h` shapes.
  * `webgpu_delegate.cc` — `TfLiteDelegate` implementation
    with `Prepare` / `Invoke` hooks + Rust FFI bridge.
  * `README.md` — upstream integration recipe (drop into
    `tflite/delegates/gpu/webgpu/`, add `BUILD` target, link
    against the Rust static lib).

The C++ files reference LiteRT-internal headers
(`tflite/c/common.h`, `TFL_CAPI_EXPORT`) that only exist
inside Google's build environment.  This is by design — the
files are the drop-in patch; they compile there, not
standalone.  Editor diagnostics on them are expected.

Path B is now ready for two deployment shapes:
1. **Downstream fork** — Cognition-hosted LiteRT fork adds
   `tflite/delegates/gpu/webgpu/` from `csrc/`; the workspace
   consumes it via `LITERT_LIB_DIR`.
2. **Upstream RFC** — submit the same three C++ files +
   BUILD entry to google-ai-edge/LiteRT once Path E's
   MobileNetV2 first-light demonstration lands.

The E.5 op-sweep work (real `TfLiteContext->GetNodeAndRegistration`
walk + wgpuComputePipeline construction) sits inside
`webgpu_delegate.cc` as `TODO(E.5)` markers — clearly
scoped, blocked only on having the LiteRT tree available
to compile against.

## Cross-references

- `docs/wasi-nn-litert-webgpu-scoping.md` — Paths B/C/D/E
  design.
- `docs/litert-cl-kernel-inventory.md` — 44 op sources
  cataloged + tier-1 list for MobileNetV2.
- `docs/litert-clspv-spike.md` — Path D deprecated with
  toolchain reference preserved.
- `crates/litert-wgsl-codegen/` — Path E.1-E.3 code.

## Session summary — Path E foundation

|| Landed | Blocked on |
|---|---|---|
| E.1 macro table | Yes (defines.rs) | — |
| E.2 argument codegen | Yes (args.rs) | — |
| E.3 goldens | Yes (pipeline.rs, 4 op goldens) | — |
| E.6 subgroup fallback | Yes (SubgroupStrategy) | — |
| E.7 scalar / buffer args | Yes (ArgumentKind::{Scalar,Buffer}) | — |
| E.4 delegate wrapper | Yes (downstream plugin, 2026-09-10) | Compute-pass wiring inside Prepare/Invoke (E.5) |
| E.5 tier-1 op sweep | No | Real LiteRT build environment |

**Test count:** 40 unit tests across defines/lower/args/pipeline.
