# LiteRT OpenCL delegate — kernel + DSL inventory

**Date:** 2026-09-09.  **Purpose:** feed the LiteRT WebGPU path
decision (`docs/wasi-nn-litert-webgpu-scoping.md` Paths C/D/E).
Answers three questions before we commit to a port strategy:

1. Which ops does the OpenCL delegate implement, and what's the
   effort to bring each to WebGPU?
2. What surface does the kernel-authoring DSL use?  (Determines
   whether we shim CL, transpile CL, or add a WGSL backend to
   the DSL.)
3. Which subset unblocks MobileNetV2 first-light?

## Architectural finding — the DSL

The kernels are **NOT** hand-written OpenCL C.  They're
written in a small macro-preprocessor DSL (`MAIN_FUNCTION`,
`GLOBAL_ID_0`, `FLT4`, `args.dst_tensor.Write(...)`) that the
CL/GL/Metal backends each lower to their target's actual
kernel language.  The CL lowering lives at
`tflite/delegates/gpu/cl/cl_operation.cc:GetCommonOpenCLDefines`
and supplies:

```c
#define GLOBAL_ID_0 get_global_id(0)
#define MAIN_FUNCTION __kernel void main_function
#define FLT4 float4
#define ACCUM_FLT4 float4
#define TO_FLT4 convert_float4
#define SUB_GROUP_LOCAL_ID get_sub_group_local_id()
#define LOCAL_MEM_BARRIER barrier(CLK_LOCAL_MEM_FENCE)
… (plus INIT_FLT, INIT_FLT4v4, TO_ACCUM_*, #pragma OPENCL EXTENSION cl_khr_3d_image_writes)
```

The `args.<tensor>.Read(X, Y, S)` / `Write(...)` syntax is a
second layer: a separate C++ argument-descriptor system
(`tflite/delegates/gpu/common/task/arguments.cc`) generates
target-specific tensor-access code (image2d for CL, texture2D
for GL, etc.).

### Consequence for the port strategy

Because kernels are DSL, not raw CL C:

- **Path C shim (OpenCL → WebGPU)** — must trigger the CL
  lowering FIRST, then shim the resulting `__kernel` code.
  Two-layer translation.
- **Path D clspv** — must trigger the CL lowering FIRST, then
  clspv compiles the lowered CL C.  Also two-layer.
- **Path E (new — recommended)** — add a `wgsl_operation.cc`
  alongside `cl_operation.cc` that supplies WGSL-flavored
  `#define`s and a WGSL argument-descriptor lowerer.  ONE
  layer of translation.  Reuses all 44 op sources verbatim.
  **This is the smallest technical bet.**

Path E should absorb the "Path B" native-delegate role too
— once WGSL codegen exists, the delegate that wraps it is
mechanical (mirrors `cl/cl_operation.cc`'s structure).

## Kernel inventory — 44 op sources

Layout: `tflite/delegates/gpu/common/tasks/*.cc`.  Non-test
`.cc` files only.

### Convolution family (12 files)

| File | Op | MobileNetV2 tier-1? |
|---|---|---|
| `conv_constants.cc` | Conv2D with weights inlined as constants | 1x1 pointwise convs — YES |
| `conv_generic.cc` | Generic Conv2D fallback | YES |
| `conv_metal_simd.cc` | Metal-specific SIMD path (skip for CL/WebGPU) | N (Metal only) |
| `conv_weights_converter.cc` | Weight layout transformations | Support code — YES |
| `convolution_transposed.cc` | Generic transposed conv | N (not in MobileNetV2) |
| `convolution_transposed_3x3.cc` | Fast 3x3 transposed | N |
| `convolution_transposed_3x3_thin.cc` | Thin-channel 3x3 transposed | N |
| `convolution_transposed_4x4.cc` | Fast 4x4 transposed | N |
| `convolution_transposed_thin.cc` | Thin-channel transposed | N |
| `depthwise_conv.cc` | Generic depthwise conv | YES |
| `depthwise_conv_3x3.cc` | Fast 3x3 depthwise | YES (MobileNetV2's hot path) |
| `depthwise_conv_3x3_stride_h2.cc` | 3x3 depthwise, stride-2-height | YES (downsample blocks) |

**Tier-1 for MobileNetV2:** 5 files (conv_constants, conv_generic,
conv_weights_converter, depthwise_conv, depthwise_conv_3x3).

### Elementwise family (6 files)

| File | Op | Tier-1? |
|---|---|---|
| `add.cc` | Add (broadcast + non-broadcast) | YES |
| `cast.cc` | Type cast between element types | Maybe |
| `elementwise.cc` | Generic unary/binary (relu, tanh, sigmoid, …) | YES (housing ReLU6) |
| `prelu.cc` | Parametric ReLU | N (not in MobileNetV2) |
| `quantize_and_dequantize.cc` | int8 ↔ float | N (fp inference only) |
| `relu.cc` | ReLU / ReLU6 / bounded ReLU | YES (via elementwise) |

**Tier-1:** 3 files (add, elementwise, relu).

### Reduction family (4 files)

| File | Op | Tier-1? |
|---|---|---|
| `mean_stddev_normalization.cc` | Layer norm | N |
| `reduce.cc` | Sum / max / min / mean along axis | GlobalAveragePool uses this — YES |
| `softmax.cc` | Standard softmax | Final layer — YES |
| `softmax1x1.cc` | Fast 1x1 softmax | N (uses standard) |

**Tier-1:** 2 files (reduce, softmax).

### Pooling (2 files)

| File | Op | Tier-1? |
|---|---|---|
| `pooling.cc` | Max/avg pooling, global variants | YES (GlobalAveragePool) |
| `max_unpooling.cc` | Unpooling from indices | N |

**Tier-1:** 1 file (pooling).

### Shape / layout (16 files)

| File | Op | Tier-1? |
|---|---|---|
| `concat_xy.cc` | Concat along W/H | N |
| `concat_z.cc` | Concat along C (channels) | N |
| `gather.cc` | Gather along axis | N |
| `one_hot.cc` | One-hot encoding | N |
| `padding.cc` | Constant / reflect / edge padding | Maybe (post-Conv) |
| `reshape.cc` | Generic reshape | YES |
| `reshapex4.cc` | Fast reshape when C divisible by 4 | YES (channel-vectorized) |
| `resize.cc` | Bilinear / nearest resize | N |
| `select_v2.cc` | Elementwise select | N |
| `space_to_depth.cc` | SpaceToDepth (yolo-style) | N |
| `split.cc` | Split along axis | N |
| `strided_slice.cc` | Slice with stride | N |
| `tile.cc` | Tile along axes | N |
| `transpose.cc` | General N-D transpose | N |
| `resampler.cc` | Grid sample | N |
| `conversion.cc` | Tensor-layout converter (BHWC ↔ HWDC4 etc.) | Support code — YES |

**Tier-1:** 3 files (reshape, reshapex4, conversion).

### Sequence / attention (2 files)

| File | Op | Tier-1? |
|---|---|---|
| `lstm.cc` | LSTM cell | N |
| `cumsum.cc` | Cumulative sum | N |

**Tier-1:** 0 files.

### Miscellaneous (2 files)

| File | Op | Tier-1? |
|---|---|---|
| `fully_connected.cc` | Dense/FC layer | YES (MobileNetV2 head) |
| `winograd.cc` | Winograd conv transform | N (optimization, not required) |

**Tier-1:** 1 file (fully_connected).

## Tier-1 total for MobileNetV2

**15 op files** deliver first-light on MobileNetV2:

```
add.cc
conv_constants.cc
conv_generic.cc
conv_weights_converter.cc
conversion.cc
depthwise_conv.cc
depthwise_conv_3x3.cc
depthwise_conv_3x3_stride_h2.cc  (needed for stride-2 blocks)
elementwise.cc
fully_connected.cc
pooling.cc
reduce.cc
reshape.cc
reshapex4.cc
softmax.cc
```

Plus the framework support:
- `common/task/arguments.cc` — tensor-argument code generator.
- `common/task/gpu_operation.cc` — grid dispatch.
- `common/tensor.cc` + linked storage classes — buffer / image2d abstractions.

## DSL macro budget

The full CL define set (from `cl/cl_operation.cc`):

**Thread-indexing:** GLOBAL_ID_[012], LOCAL_ID_[012],
GROUP_ID_[012], GROUP_SIZE_[012] — 12 macros, all have
direct WGSL equivalents (`workgroup_id`, `local_invocation_id`,
`global_invocation_id`, workgroup_size layout attribute).

**Barriers:** LOCAL_MEM_BARRIER, SIMD_LOCAL_MEM_BARRIER — WGSL
`workgroupBarrier()` covers both.

**Subgroup ops:** SUB_GROUP_LOCAL_ID, SUB_GROUP_BROADCAST —
WGSL had no subgroup extension until 2025; recent Chrome
supports `subgroupBroadcast`, `subgroupBallot` behind a
feature flag.  **Blocker for kernels that use these** —
enumerated below.

**Element-type macros:** FLT, FLT2, FLT3, FLT4, ACCUM_FLT4,
TO_FLT4, TO_ACCUM_TYPE, CONVERT_TO_INT4, etc. — all map
directly to WGSL `f32/vec2f/vec3f/vec4f/i32/vec4i` +
`bitcast<>()` / `f32()` conversions.  Straightforward.

**Init helpers:** INIT_FLOAT, INIT_FLOAT4v4, INIT_INT4v4,
etc. — WGSL constructor syntax handles these directly
(`vec4f(v0, v1, v2, v3)`).

**Precision-mode switches:** `CalculationsPrecision::{F32,
F16, F32_F16}` triggers a different macro block.  WGSL has
`f16` (via extension) — enable via `enable f16;`.

### Kernels that use subgroup ops (WGSL blocker candidates)

```bash
$ rg "SUB_GROUP" tflite/delegates/gpu/common/tasks/
```

- `softmax1x1.cc` — uses `SUB_GROUP_BROADCAST` for the
  1x1-fast-path reduction.  Fine — the standard `softmax.cc`
  doesn't; tier-1 uses the standard.
- `mean_stddev_normalization.cc` — uses subgroup reduce for
  the layer-norm mean/variance.  Not tier-1.
- `reduce.cc` — uses subgroup reduce along axis for the
  vectorized path.  **Tier-1 blocker** — need to either
  emit the WGSL subgroup extension conditionally OR fall
  back to the shared-memory reduction path (`GROUP_SIZE_*`
  + `LOCAL_MEM_BARRIER`).

### Tensor argument system

`args.dst_tensor.Read(X, Y, S)` / `Write(val, X, Y, S)` — the
argument-descriptor code generator emits target-specific
tensor access.  For CL it emits `image2d_t` sampler calls
(via `cl_khr_3d_image_writes`); for WGSL the equivalent is
`textureLoad` / `textureStore` on a `texture_storage_2d_array`.

Effort estimate: implementing the WGSL variant of
`common/task/arguments.cc`'s CL branch is the second-largest
piece of Path E after the macro-substitution table.  Should
land in a `wgsl_arguments.cc` companion.

## Recommendation

Adopt **Path E** (WGSL codegen backend for the LiteRT DSL) as
the primary strategy:

- 15 tier-1 op files → MobileNetV2 first-light.
- One `wgsl_operation.cc` (~600 LOC modelled on
  `cl_operation.cc`) + one `wgsl_arguments.cc` (~800 LOC
  modelled on the CL branch of `arguments.cc`).
- One tier-1 blocker (`reduce.cc` subgroup reduce) — either
  gate on WGSL subgroup extension or fall back to shared-mem
  reduction path.

Effort estimate for Path E first-light on MobileNetV2:
- E.1 — macro substitution table + minimal `wgsl_operation.cc`:
  ~3-5 days.
- E.2 — `wgsl_arguments.cc` (tensor read/write codegen):
  ~1-2 weeks.
- E.3 — 15 tier-1 ops passing argmax parity with Path A:
  ~2-3 weeks (each op is validated by re-running its existing
  test via the WGSL backend once the codegen works).
- **Total for first-light: ~4-6 weeks** — a fraction of
  Path B/C/D's multi-quarter timelines.

Path E also naturally becomes Path B once upstreamed — the
delegate that wraps the WGSL backend is `~200 LOC` mirroring
`cl/api.cc`'s structure.

## Cross-references

- `docs/wasi-nn-litert-webgpu-scoping.md` — the paths B/C/D/E
  design.
- `~/git/LiteRT/tflite/delegates/gpu/common/tasks/` — the op
  sources this doc walks.
- `~/git/LiteRT/tflite/delegates/gpu/cl/cl_operation.cc` — the
  CL backend Path E mirrors.
- `~/git/LiteRT/tflite/delegates/gpu/common/task/arguments.cc`
  — the argument-descriptor system Path E must extend.
