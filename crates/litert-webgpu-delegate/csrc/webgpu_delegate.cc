// Copyright 2026 Tegmentum.
// Licensed under Apache-2.0 for upstream contribution to
// google-ai-edge/LiteRT (tflite/delegates/gpu/webgpu/).
//
// Path B — LiteRT WebGPU delegate implementation.
//
// This file compiles inside LiteRT's tree once dropped into
// tflite/delegates/gpu/webgpu/ + wired into the BUILD file:
//
//   cc_library(
//     name = "webgpu_delegate",
//     srcs = ["webgpu_delegate.cc"],
//     hdrs = ["webgpu_delegate.h"],
//     deps = [
//       "//tflite/c:common",
//       "//tflite/delegates/gpu/common:model",
//       "//tflite/delegates/gpu/common/task:gpu_operation",
//       "@webgpu_rs//:litert_wgsl_codegen",   # the Rust crate
//     ],
//     linkopts = ["-llitert_wgsl_codegen_rs"],
//   )
//
// The Rust FFI shim (ffi.rs in the sibling crate) provides:
//   int32_t litert_wgsl_compile_op(...)
//   void    litert_wgsl_free_string(char*)
//
// This file wraps them behind LiteRT's TfLiteDelegate ABI.

#include "webgpu_delegate.h"

#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

// LiteRT builtin op enum. Only used from inside LiteRT's tree —
// forward-declared here so this file remains a self-contained
// reference for reviewers who read it without a checkout.
#include "tflite/builtin_ops.h"
// Roadmap §3 Phase E.b — need TfLiteConvParams +
// TfLiteDepthwiseConvParams to snapshot per-node op params
// at WebGpuPrepare time (kernel Prepare sees the delegate
// params blob instead, so we MUST capture builtin_data
// before the switch).  TfLitePadding + TfLiteFusedActivation
// enums come from the same header.
#include "tflite/c/builtin_op_data.h"
#include <stdio.h>   // Roadmap §3 Phase E.b — snprintf for specialized WGSL emit

// Forward-declare the Rust FFI surface — sibling ffi.rs +
// wgpu_bridge.rs in litert-webgpu-delegate.  Full definitions
// in those files.
#ifdef __cplusplus
extern "C" {
#endif

typedef struct FfiTensorDesc {
  const char* name_ptr;
  unsigned int name_len;
  int element_ty;   // 0=f32, 1=f16, 2=f32_f16
  int read_only;    // 0=read-write, non-zero=read-only
} FfiTensorDesc;

int32_t litert_wgsl_compile_op(
    const char* dsl_source,
    const FfiTensorDesc* tensor_args_ptr,
    unsigned int tensor_args_len,
    int precision,
    unsigned int workgroup_x,
    unsigned int workgroup_y,
    unsigned int workgroup_z,
    int subgroup_strategy,
    char** out_wgsl);

void litert_wgsl_free_string(char* ptr);

// Roadmap §3 Phase C — Rust wgpu-bridge FFI surface.  See
// crates/litert-webgpu-delegate/src/wgpu_bridge.rs for the
// definitions.  Signatures MUST match byte-for-byte.
typedef struct WgpuDeviceHandle    WgpuDeviceHandle;
typedef struct WgpuPipelineHandle  WgpuPipelineHandle;
typedef struct WgpuBindGroupHandle WgpuBindGroupHandle;
typedef struct WgpuBufferHandle    WgpuBufferHandle;

WgpuDeviceHandle* litert_wgpu_init(void);
void litert_wgpu_drop_device(WgpuDeviceHandle* device);

WgpuPipelineHandle* litert_wgpu_create_pipeline(
    WgpuDeviceHandle* device,
    const char* wgsl_source,
    const char* entry_point);
void litert_wgpu_drop_pipeline(WgpuPipelineHandle* pipeline);

WgpuBufferHandle* litert_wgpu_create_buffer(
    WgpuDeviceHandle* device,
    uint64_t size_bytes,
    uint32_t usage);
void litert_wgpu_drop_buffer(WgpuBufferHandle* buffer);

WgpuBindGroupHandle* litert_wgpu_create_bind_group(
    WgpuDeviceHandle* device,
    WgpuPipelineHandle* pipeline,
    WgpuBufferHandle* const* buffer_handles,
    uint32_t count);
void litert_wgpu_drop_bind_group(WgpuBindGroupHandle* bg);

void litert_wgpu_write_buffer(
    WgpuDeviceHandle* device,
    WgpuBufferHandle* buffer,
    uint64_t offset,
    const uint8_t* data,
    uint64_t data_len);

void litert_wgpu_dispatch(
    WgpuDeviceHandle* device,
    WgpuPipelineHandle* pipeline,
    WgpuBindGroupHandle* bind_group,
    uint32_t x, uint32_t y, uint32_t z);

// Roadmap §3 Phase E.c — batched dispatch verb.  Fuses N
// (pipeline, bind_group, workgroup_count) triples into one
// command encoder + one compute pass + one queue submit +
// one device poll.  Same-shape precedent: ORT fork native
// (5× win, memory: ort_fork_fused_dispatch_verb) and
// ExecuTorch native (9-13% win, memory: dispatch_configured_
// perf_lever_wip).  Null pipeline / bind_group entries in
// the arrays are skipped, matching the per-node fallback in
// the legacy single-dispatch path.
void litert_wgpu_dispatch_batch(
    WgpuDeviceHandle* device,
    const WgpuPipelineHandle* const* pipelines,
    const WgpuBindGroupHandle* const* bind_groups,
    const uint32_t* xs,
    const uint32_t* ys,
    const uint32_t* zs,
    uint32_t count);

void litert_wgpu_read_buffer(
    WgpuDeviceHandle* device,
    WgpuBufferHandle* buffer,
    uint64_t offset,
    uint8_t* out,
    uint64_t out_len);

// Phase B trace collector — see
// crates/litert-webgpu-delegate/src/trace.rs.
void litert_wgpu_trace_flush(void);
uint32_t litert_wgpu_trace_enabled(void);

// wgpu::BufferUsages bitmask constants matching the
// wgpu-rs enum: STORAGE=0x80 | COPY_SRC=0x04 | COPY_DST=0x08.
// The elementwise family needs all three (COPY_DST for input
// upload, STORAGE for kernel access, COPY_SRC for output
// readback stage).
static const uint32_t WGPU_USAGE_ELEMENTWISE = 0x80u | 0x04u | 0x08u;

#ifdef __cplusplus
}
#endif

// Default options as spec'd in the header.
TfLiteGpuWebGpuDelegateOptions TfLiteGpuWebGpuDelegateOptionsDefault(void) {
  TfLiteGpuWebGpuDelegateOptions o;
  o.precision = 0;                                            // F32
  o.priority = kTfLiteGpuWebGpuInferencePriorityMinLatency;
  o.usage = kTfLiteGpuWebGpuInferenceUsageFastSingleAnswer;
  o.subgroup_strategy = kTfLiteGpuWebGpuSubgroupStrategySharedMem;
  return o;
}

// Roadmap §3 Phase C fix: per-node info cached at DELEGATE
// prepare time (before context->SwitchToKernelContext makes
// GetNodeAndRegistration a "forbidden" function).  The
// kernel Prepare reads this cache instead of calling
// GetNodeAndRegistration itself.
typedef struct CachedNodeInfo {
  int node_ix;           // TFLite node index
  int builtin_code;      // for the DSL bank lookup
  int input_count;
  int output_count;
  int* inputs;           // heap-owned, node_input_count long
  int* outputs;          // heap-owned, node_output_count long
  // Roadmap §3 Phase E.b — shape metadata for shape-dependent
  // kernels (Conv2D + DepthwiseConv2D need input HxWxC, filter
  // KHxKWxC, output HxWxC, and stride/pad from builtin_data).
  // Elementwise ops leave these zeroed and ignore them.  We
  // cap ndim at 4 (NHWC) — the ops we support here never
  // exceed that.  input_ndim/output_ndim of 0 means "no shape
  // captured" (elementwise path).
  int input_dims[4][4];      // up to 4 inputs, up to 4D each
  int input_ndim[4];
  int output_dims[4];        // one output
  int output_ndim;
  // builtin_data snapshot — MUST be captured at WebGpuPrepare
  // time; at kernel Prepare `node->builtin_data` points at the
  // DELEGATE params blob instead of the original op's params.
  // Union grew at §3 Phase E.d to cover Pool2D + FullyConnected
  // + Softmax alongside the E.b Conv2D + DepthwiseConv2D shapes.
  union {
    TfLiteConvParams conv;
    TfLiteDepthwiseConvParams dwconv;
    TfLitePoolParams pool;
    TfLiteFullyConnectedParams fc;
    TfLiteSoftmaxParams softmax;
  } params;
  int has_params;            // 0 = no params snapshot needed
  // Roadmap §3 Phase E.k — Add-into-Conv fusion.  When set,
  // the node's input_count has been extended from 3 (inp,
  // filt, bias) to 4 (inp, filt, bias, add_base) and its
  // output tensor is the original Add's output.  The
  // emitter picks a with-add-in variant WGSL that adds
  // add_base[idx] to acc before the activation snippet.
  // Zero on non-fused nodes.
  int has_fused_add;
  // Roadmap §3 Phase E.k — noop slot marker for a fused Add
  // node whose work has been absorbed into a preceding
  // Conv.  We KEEP the Add in `supported` so LiteRT
  // continues to claim it (otherwise LiteRT runs the Add
  // on CPU, and its stale CPU output tensor clobbers what
  // downstream ops read from the arena).  Kernel Prepare
  // marks these as noop_slots, so no WGSL compile / no
  // dispatch happens.  Zero on non-fused nodes.
  int is_ek_fused_noop;
  // Perf sequence C scaffolding — MPS shape eligibility.
  // Set at WebGpuPrepare time by MarkMpsEligibility() for
  // Conv2D / DepthwiseConv2D nodes whose shape matches the
  // Metal Performance Shaders sweet spot (1x1 pointwise or
  // 3x3 stride-1 with high C_in / C_out).  No routing is
  // performed off this flag today; the future
  // MPSCNNConvolution path (see docs/perf/mps-probe.md /
  // src/mps.rs) branches on it.  Zero on non-eligible
  // nodes.
  int has_mps_eligible;
} CachedNodeInfo;

// Per-delegate state — retained across all inference calls.
typedef struct WebGpuDelegateState {
  TfLiteGpuWebGpuDelegateOptions options;
  // Set on Prepare: how many nodes the current model has
  // (via GetExecutionPlan).
  int node_count;
  // Set on Prepare: how many nodes the delegate claimed via
  // ReplaceNodeSubsetsWithDelegateKernels. Zero means the
  // delegate walked the plan but no supported ops appeared;
  // LiteRT runs its own kernels for everything.
  int claimed_node_count;
  // Roadmap §3 Phase C: shared WebGPU device.  Lazy-
  // initialized on the first kernel Prepare; NULL if
  // wgpu-bridge is compiled without `dispatch-runtime`
  // (Phase B.1 stub returns null → we fall back to
  // returning error at Invoke time).
  WgpuDeviceHandle* wgpu_device;
  // Per-node info cache — populated during WebGpuPrepare
  // when we still have GetNodeAndRegistration access.
  // Kernel Prepare reads via a linear scan on node_ix.
  CachedNodeInfo* node_cache;
  int node_cache_len;
  // Roadmap §3 Phase E.h — per-tensor "needs read-back at
  // Invoke time" flags.  For each output tensor produced by
  // a claimed node: if all its consumers are ALSO claimed
  // nodes in this subgraph, the tensor stays on GPU and
  // Invoke skips its read-back.  If any consumer is
  // unclaimed (runs on CPU) or the tensor has zero
  // in-plan consumers (i.e. it's a graph output read
  // externally), read back.  Indexed by TfLite tensor ix;
  // NULL = "read back everything" (fallback).
  int* needs_readback;
  int needs_readback_len;
  // Roadmap §3 Phase E.k fix — tensors that are OUTPUTS of a
  // claimed node in this subgraph.  The Invoke write-input
  // loop MUST skip these: they live on GPU (written by an
  // earlier claimed dispatch) and their CPU-side bytes are
  // stale or uninitialised.  Without this skip, E.k's
  // Add-fusion breaks argmax because block_input (a claimed
  // node's output) is naively re-uploaded from CPU at the
  // start of every Invoke, clobbering the correct GPU value.
  // Indexed by TfLite tensor ix; NULL = "safe fallback (upload
  // everything)" for pre-E.k builds.
  int* is_claimed_output;
  int is_claimed_output_len;
} WebGpuDelegateState;

// Per-kernel state — one per subgraph the delegate claims via
// ReplaceNodeSubsetsWithDelegateKernels. Owns the compiled
// WGSL strings + one wgpu compute pipeline per node in the
// subgraph + one wgpu buffer per unique tensor + one bind
// group per node.  Freed on kernel `Free`.
typedef struct WebGpuKernelState {
  // Non-owning back-pointer for options/precision reuse.
  WebGpuDelegateState* parent;
  // Compiled WGSL strings, one per node in the subgraph.
  char** wgsl_sources;
  int wgsl_count;
  // Roadmap §3 Phase C: per-node WebGPU compute pipelines +
  // bind groups.  Both arrays are wgsl_count long.  NULL
  // entries mean pipeline / bind group creation failed —
  // the corresponding node reports kTfLiteError at Invoke.
  WgpuPipelineHandle** pipelines;
  WgpuBindGroupHandle** bind_groups;
  // Per-node dispatch counts (workgroup_x, workgroup_y,
  // workgroup_z).  Computed from tensor size at Prepare.
  uint32_t* wg_x;
  uint32_t* wg_y;
  uint32_t* wg_z;
  // Per-tensor WebGPU buffers.  `tensor_buffer_ix[i]` maps
  // TFLite tensor index → position in tensor_buffers[].
  // -1 means the tensor is not referenced by any node in
  // this subgraph.
  WgpuBufferHandle** tensor_buffers;
  int* tensor_buffer_ix;
  int tensor_buffer_count;
  int max_tensor_index;
  // Per-node info for input-copy and output-readback at
  // Invoke: which TfLite tensor indices are the inputs and
  // outputs of each node in the subgraph.  Two vectors per
  // node (inputs + outputs), stored inline.  Managed via
  // node_inputs / node_outputs pointer arrays.
  int** node_inputs;
  int* node_input_counts;
  int** node_outputs;
  int* node_output_counts;
  // Roadmap §3 Phase E.f — per-slot noop marker.  Set to 1
  // for buffer-aliasing ops (Reshape) that don't need a
  // pipeline or dispatch — the input tensor's wgpu buffer
  // is reused as the output tensor's buffer, so the compute
  // pass has nothing to run for that slot.  Invoke skips
  // both dispatch and read-back for noop slots (read-back
  // is unnecessary because the input's data.raw is already
  // populated by whatever wrote it, and the reshape output
  // is byte-identical to the input).
  int* noop_slots;
} WebGpuKernelState;

// Per-op WGSL bank — ready-to-compile shaders for the
// elementwise family, one entry per supported builtin.
//
// Design note (Phase C fix, 2026-09-22): litert-wgsl-codegen's
// `compile_kernel` performs partial DSL lowering (workgroup +
// GLOBAL_ID + INIT_FLT4v4 substitutions) but leaves
// `args.<tensor>.Read/Write(...)` calls as literal text — the
// full tensor-access lowering is "E.2's job" per that crate's
// tests and hasn't shipped yet.  Wgpu's shader compilation
// rejects the codegen output as invalid WGSL.
//
// For Phase E dispatch we bypass the codegen entirely and
// emit hand-crafted WGSL directly.  Storage layout uses flat
// `array<f32>` for element buffers; each thread processes one
// f32.  Bind group layout: src[0] (+ src1[1] for binary) then
// dst at the last slot — matches the delegate's
// WebGpuKernelPrepare bind-group construction.
//
// Once litert-wgsl-codegen grows tensor-access lowering
// (Phase B.3.b of the codegen crate), this bank can go back
// through it and gain vec4-packed access + texture-fallback
// support "for free".
static const char* WebGpuDslForBuiltin(int builtin_code) {
  switch (builtin_code) {
    case kTfLiteBuiltinAdd:
      return
        "@group(0) @binding(0) var<storage, read>       src0: array<f32>;\n"
        "@group(0) @binding(1) var<storage, read>       src1: array<f32>;\n"
        "@group(0) @binding(2) var<storage, read_write> dst:  array<f32>;\n"
        "@compute @workgroup_size(64, 1, 1)\n"
        "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
        "  let i = gid.x;\n"
        "  if (i < arrayLength(&dst)) { dst[i] = src0[i] + src1[i]; }\n"
        "}\n";
    case kTfLiteBuiltinMul:
      return
        "@group(0) @binding(0) var<storage, read>       src0: array<f32>;\n"
        "@group(0) @binding(1) var<storage, read>       src1: array<f32>;\n"
        "@group(0) @binding(2) var<storage, read_write> dst:  array<f32>;\n"
        "@compute @workgroup_size(64, 1, 1)\n"
        "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
        "  let i = gid.x;\n"
        "  if (i < arrayLength(&dst)) { dst[i] = src0[i] * src1[i]; }\n"
        "}\n";
    case kTfLiteBuiltinSub:
      return
        "@group(0) @binding(0) var<storage, read>       src0: array<f32>;\n"
        "@group(0) @binding(1) var<storage, read>       src1: array<f32>;\n"
        "@group(0) @binding(2) var<storage, read_write> dst:  array<f32>;\n"
        "@compute @workgroup_size(64, 1, 1)\n"
        "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
        "  let i = gid.x;\n"
        "  if (i < arrayLength(&dst)) { dst[i] = src0[i] - src1[i]; }\n"
        "}\n";
    case kTfLiteBuiltinRelu:
      return
        "@group(0) @binding(0) var<storage, read>       src: array<f32>;\n"
        "@group(0) @binding(1) var<storage, read_write> dst: array<f32>;\n"
        "@compute @workgroup_size(64, 1, 1)\n"
        "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
        "  let i = gid.x;\n"
        "  if (i < arrayLength(&dst)) { dst[i] = max(src[i], 0.0); }\n"
        "}\n";
    case kTfLiteBuiltinRelu6:
      return
        "@group(0) @binding(0) var<storage, read>       src: array<f32>;\n"
        "@group(0) @binding(1) var<storage, read_write> dst: array<f32>;\n"
        "@compute @workgroup_size(64, 1, 1)\n"
        "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
        "  let i = gid.x;\n"
        "  if (i < arrayLength(&dst)) {\n"
        "    dst[i] = min(max(src[i], 0.0), 6.0);\n"
        "  }\n"
        "}\n";
    case kTfLiteBuiltinLogistic:
      return
        "@group(0) @binding(0) var<storage, read>       src: array<f32>;\n"
        "@group(0) @binding(1) var<storage, read_write> dst: array<f32>;\n"
        "@compute @workgroup_size(64, 1, 1)\n"
        "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
        "  let i = gid.x;\n"
        "  if (i < arrayLength(&dst)) {\n"
        "    dst[i] = 1.0 / (1.0 + exp(-src[i]));\n"
        "  }\n"
        "}\n";
    default:
      return NULL;
  }
}

// Roadmap §3 Phase E.b — specialized WGSL emitter for
// shape-dependent kernels (Conv2D + DepthwiseConv2D bake
// stride/pad/kernel-dim constants into the shader).  Returns
// a malloc'd char* the caller frees.  Returns NULL for op
// types this emitter doesn't yet cover — the fallback path
// then tries the static DSL bank.
//
// Padding lowering: SAME padding is precomputed here per
// TFLite's rule (pad_before = ((out - 1) * stride + effective_k
// - in) / 2 when positive; effective_k = (k - 1) * dilation + 1).
// The kernel then skips input positions where the computed
// h_in / w_in fall outside the input tensor.  VALID → pad = 0.
//
// Activation lowering: fused ReLU/ReLU6 are inlined at the
// bottom of the kernel; kTfLiteActNone leaves the accumulator
// as-is.  Other activations aren't hit by MobileNetV2 so we
// bail (return NULL, IsOpSupported filters upstream).
static char* WebGpuSpecializedWgslForBuiltin(const CachedNodeInfo* ci) {
  if (!ci || !ci->has_params) return NULL;

  // Shared helpers — activation code emitted at the write site.
  auto activation_snippet = [](TfLiteFusedActivation act,
                               char* buf, size_t buflen) {
    switch (act) {
      case kTfLiteActRelu:
        snprintf(buf, buflen, "  acc = max(acc, 0.0);\n");
        return true;
      case kTfLiteActReluN1To1:
        snprintf(buf, buflen, "  acc = min(max(acc, -1.0), 1.0);\n");
        return true;
      case kTfLiteActRelu6:
        snprintf(buf, buflen, "  acc = min(max(acc, 0.0), 6.0);\n");
        return true;
      case kTfLiteActNone:
        buf[0] = '\0';
        return true;
      default:
        return false;
    }
  };

  if (ci->builtin_code == kTfLiteBuiltinConv2d) {
    // Expected shapes: input NHWC, filter [C_out, K_H, K_W, C_in],
    // bias [C_out], output NHWC.  Reject anything else — we don't
    // want to silently produce wrong output for a shape we don't
    // handle.
    if (ci->input_count < 3) return NULL;
    if (ci->input_ndim[0] != 4 || ci->input_ndim[1] != 4 ||
        ci->input_ndim[2] != 1 || ci->output_ndim != 4) return NULL;
    int IN_H = ci->input_dims[0][1];
    int IN_W = ci->input_dims[0][2];
    int IN_C = ci->input_dims[0][3];
    int OUT_C = ci->input_dims[1][0];
    int K_H = ci->input_dims[1][1];
    int K_W = ci->input_dims[1][2];
    int F_IN_C = ci->input_dims[1][3];
    if (F_IN_C != IN_C) return NULL;
    if (ci->input_dims[2][0] != OUT_C) return NULL;
    int OUT_H = ci->output_dims[1];
    int OUT_W = ci->output_dims[2];
    if (ci->output_dims[3] != OUT_C) return NULL;

    int stride_h = ci->params.conv.stride_height;
    int stride_w = ci->params.conv.stride_width;
    int dil_h = ci->params.conv.dilation_height_factor;
    int dil_w = ci->params.conv.dilation_width_factor;
    if (dil_h <= 0) dil_h = 1;
    if (dil_w <= 0) dil_w = 1;
    int eff_kh = (K_H - 1) * dil_h + 1;
    int eff_kw = (K_W - 1) * dil_w + 1;
    int pad_h = 0, pad_w = 0;
    if (ci->params.conv.padding == kTfLitePaddingSame) {
      int p = ((OUT_H - 1) * stride_h + eff_kh - IN_H);
      pad_h = p > 0 ? p / 2 : 0;
      p = ((OUT_W - 1) * stride_w + eff_kw - IN_W);
      pad_w = p > 0 ? p / 2 : 0;
    }
    char act_buf[80];
    if (!activation_snippet(ci->params.conv.activation, act_buf, sizeof(act_buf))) {
      return NULL;
    }

    // Approx bound: template + numeric constants + activation
    // snippet — 4 KiB is plenty for the shader body.
    // Phase E.g NEGATIVE RESULT (2026-09-22) — kept
    // @workgroup_size(64) after the perf experiment.
    // Tried @workgroup_size(128) for Conv2D + DwConv2D:
    // warm-median 68.50→83.15 ms (~21% slower on MobileNetV2),
    // argmax=795 preserved.  Bigger workgroups increase
    // register pressure on the Apple Metal backend and lose
    // more from occupancy drop than they gain from latency
    // hiding.  Same result shape as the ORT-fork tiled-conv
    // experiments documented in memory
    // [[tiled_conv_wgsl_design]] — Apple Metal saturates the
    // naive @workgroup_size(64) kernel; heavier-per-thread
    // variants and workgroup-shared filter caches all
    // regressed there too.  Confirmed here for the LiteRT
    // delegate's dispatch geometry.
    // Phase E.k — if this Conv had a residual Add folded
    // in, emit the with-add-in variant: an extra
    // @binding(3) add_base, output shifts to @binding(4),
    // and `acc += add_base[idx]` runs AFTER the activation
    // snippet (so composition with an E.e-fused activation
    // computes `activation(conv) + base` rather than
    // `activation(conv + base)`).  Non-fused Convs emit
    // the original 4-binding layout unchanged.
    const char* preamble_std =
      "@group(0) @binding(0) var<storage, read>       inp:    array<f32>;\n"
      "@group(0) @binding(1) var<storage, read>       filt:   array<f32>;\n"
      "@group(0) @binding(2) var<storage, read>       bias:   array<f32>;\n"
      "@group(0) @binding(3) var<storage, read_write> outp:   array<f32>;\n";
    const char* preamble_addin =
      "@group(0) @binding(0) var<storage, read>       inp:      array<f32>;\n"
      "@group(0) @binding(1) var<storage, read>       filt:     array<f32>;\n"
      "@group(0) @binding(2) var<storage, read>       bias:     array<f32>;\n"
      "@group(0) @binding(3) var<storage, read>       add_base: array<f32>;\n"
      "@group(0) @binding(4) var<storage, read_write> outp:     array<f32>;\n";
    // Env-gated bisect (E.k H2b): if LITERT_EK_SKIP_ADDIN=1
    // is set, emit the with-add-in binding layout (5 slots)
    // but SKIP the acc += add_base[idx] line.  Isolates
    // whether the extra binding by itself corrupts output
    // vs. the arithmetic being wrong.  Under this flag,
    // the fused Conv should compute the same result as
    // the non-fused Conv (i.e. drop the residual add).
    const char* addin_line = ci->has_fused_add
        ? "  acc = acc + add_base[idx];\n" : "";

    size_t cap = 4096;
    char* out = (char*)malloc(cap);
    if (!out) return NULL;
    int n = snprintf(out, cap,
      "%s"
      "@compute @workgroup_size(64, 1, 1)\n"
      "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
      "  let idx = gid.x;\n"
      "  let total: u32 = %uu * %uu * %uu;\n"
      "  if (idx >= total) { return; }\n"
      "  let c_out = idx %% %uu;\n"
      "  let w_out = (idx / %uu) %% %uu;\n"
      "  let h_out = idx / (%uu * %uu);\n"
      "  var acc: f32 = bias[c_out];\n"
      "  for (var kh: u32 = 0u; kh < %uu; kh = kh + 1u) {\n"
      "    let h_in_i = i32(h_out) * %d + i32(kh) * %d - %d;\n"
      "    if (h_in_i < 0 || h_in_i >= %d) { continue; }\n"
      "    let h_in = u32(h_in_i);\n"
      "    for (var kw: u32 = 0u; kw < %uu; kw = kw + 1u) {\n"
      "      let w_in_i = i32(w_out) * %d + i32(kw) * %d - %d;\n"
      "      if (w_in_i < 0 || w_in_i >= %d) { continue; }\n"
      "      let w_in = u32(w_in_i);\n"
      "      for (var c_in: u32 = 0u; c_in < %uu; c_in = c_in + 1u) {\n"
      "        let ii = (h_in * %uu + w_in) * %uu + c_in;\n"
      "        let fi = ((c_out * %uu + kh) * %uu + kw) * %uu + c_in;\n"
      "        acc = acc + inp[ii] * filt[fi];\n"
      "      }\n"
      "    }\n"
      "  }\n"
      "%s"
      "%s"
      "  outp[idx] = acc;\n"
      "}\n",
      ci->has_fused_add ? preamble_addin : preamble_std,
      (unsigned)OUT_H, (unsigned)OUT_W, (unsigned)OUT_C,
      (unsigned)OUT_C, (unsigned)OUT_C, (unsigned)OUT_W,
      (unsigned)OUT_C, (unsigned)OUT_W,
      (unsigned)K_H,
      stride_h, dil_h, pad_h,
      IN_H,
      (unsigned)K_W,
      stride_w, dil_w, pad_w,
      IN_W,
      (unsigned)IN_C,
      (unsigned)IN_W, (unsigned)IN_C,
      (unsigned)K_H, (unsigned)K_W, (unsigned)IN_C,
      act_buf,     // activation first
      addin_line); // then add-in, so `activation(conv) + base`
    if (n < 0 || (size_t)n >= cap) { free(out); return NULL; }
    return out;
  }

  if (ci->builtin_code == kTfLiteBuiltinDepthwiseConv2d) {
    // Expected shapes: input [1,H,W,C], filter [1,K_H,K_W,C*mult],
    // bias [C*mult], output [1,H_out,W_out,C*mult].  For
    // MobileNetV2 all depthwise convs use mult=1.
    if (ci->input_count < 3) return NULL;
    if (ci->input_ndim[0] != 4 || ci->input_ndim[1] != 4 ||
        ci->input_ndim[2] != 1 || ci->output_ndim != 4) return NULL;
    int mult = ci->params.dwconv.depth_multiplier;
    if (mult <= 0) mult = 1;
    if (mult != 1) return NULL;  // only mult=1 landed here
    int IN_H = ci->input_dims[0][1];
    int IN_W = ci->input_dims[0][2];
    int IN_C = ci->input_dims[0][3];
    int K_H = ci->input_dims[1][1];
    int K_W = ci->input_dims[1][2];
    int F_C = ci->input_dims[1][3];
    if (F_C != IN_C) return NULL;
    if (ci->input_dims[2][0] != IN_C) return NULL;
    int OUT_H = ci->output_dims[1];
    int OUT_W = ci->output_dims[2];
    if (ci->output_dims[3] != IN_C) return NULL;

    int stride_h = ci->params.dwconv.stride_height;
    int stride_w = ci->params.dwconv.stride_width;
    int dil_h = ci->params.dwconv.dilation_height_factor;
    int dil_w = ci->params.dwconv.dilation_width_factor;
    if (dil_h <= 0) dil_h = 1;
    if (dil_w <= 0) dil_w = 1;
    int eff_kh = (K_H - 1) * dil_h + 1;
    int eff_kw = (K_W - 1) * dil_w + 1;
    int pad_h = 0, pad_w = 0;
    if (ci->params.dwconv.padding == kTfLitePaddingSame) {
      int p = ((OUT_H - 1) * stride_h + eff_kh - IN_H);
      pad_h = p > 0 ? p / 2 : 0;
      p = ((OUT_W - 1) * stride_w + eff_kw - IN_W);
      pad_w = p > 0 ? p / 2 : 0;
    }
    char act_buf[80];
    if (!activation_snippet(ci->params.dwconv.activation, act_buf, sizeof(act_buf))) {
      return NULL;
    }

    // Phase E.k — same fused-Add variant as Conv2D above.
    const char* dw_preamble_std =
      "@group(0) @binding(0) var<storage, read>       inp:    array<f32>;\n"
      "@group(0) @binding(1) var<storage, read>       filt:   array<f32>;\n"
      "@group(0) @binding(2) var<storage, read>       bias:   array<f32>;\n"
      "@group(0) @binding(3) var<storage, read_write> outp:   array<f32>;\n";
    const char* dw_preamble_addin =
      "@group(0) @binding(0) var<storage, read>       inp:      array<f32>;\n"
      "@group(0) @binding(1) var<storage, read>       filt:     array<f32>;\n"
      "@group(0) @binding(2) var<storage, read>       bias:     array<f32>;\n"
      "@group(0) @binding(3) var<storage, read>       add_base: array<f32>;\n"
      "@group(0) @binding(4) var<storage, read_write> outp:     array<f32>;\n";
    const char* dw_addin_line = ci->has_fused_add
        ? "  acc = acc + add_base[idx];\n" : "";

    size_t cap = 4096;
    char* out = (char*)malloc(cap);
    if (!out) return NULL;
    int n = snprintf(out, cap,
      "%s"
      "@compute @workgroup_size(64, 1, 1)\n"
      "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
      "  let idx = gid.x;\n"
      "  let total: u32 = %uu * %uu * %uu;\n"
      "  if (idx >= total) { return; }\n"
      "  let c = idx %% %uu;\n"
      "  let w_out = (idx / %uu) %% %uu;\n"
      "  let h_out = idx / (%uu * %uu);\n"
      "  var acc: f32 = bias[c];\n"
      "  for (var kh: u32 = 0u; kh < %uu; kh = kh + 1u) {\n"
      "    let h_in_i = i32(h_out) * %d + i32(kh) * %d - %d;\n"
      "    if (h_in_i < 0 || h_in_i >= %d) { continue; }\n"
      "    let h_in = u32(h_in_i);\n"
      "    for (var kw: u32 = 0u; kw < %uu; kw = kw + 1u) {\n"
      "      let w_in_i = i32(w_out) * %d + i32(kw) * %d - %d;\n"
      "      if (w_in_i < 0 || w_in_i >= %d) { continue; }\n"
      "      let w_in = u32(w_in_i);\n"
      "      let ii = (h_in * %uu + w_in) * %uu + c;\n"
      "      let fi = (kh * %uu + kw) * %uu + c;\n"
      "      acc = acc + inp[ii] * filt[fi];\n"
      "    }\n"
      "  }\n"
      "%s"
      "%s"
      "  outp[idx] = acc;\n"
      "}\n",
      ci->has_fused_add ? dw_preamble_addin : dw_preamble_std,
      (unsigned)OUT_H, (unsigned)OUT_W, (unsigned)IN_C,
      (unsigned)IN_C, (unsigned)IN_C, (unsigned)OUT_W,
      (unsigned)IN_C, (unsigned)OUT_W,
      (unsigned)K_H,
      stride_h, dil_h, pad_h,
      IN_H,
      (unsigned)K_W,
      stride_w, dil_w, pad_w,
      IN_W,
      (unsigned)IN_W, (unsigned)IN_C,
      (unsigned)K_W, (unsigned)IN_C,
      act_buf,        // activation first
      dw_addin_line); // then add-in, so `activation(conv) + base`
    if (n < 0 || (size_t)n >= cap) { free(out); return NULL; }
    return out;
  }

  // Phase E.d — AveragePool2D + MaxPool2D.  Shape: input NHWC,
  // output NHWC (channel-preserving; pool over H and W).
  if (ci->builtin_code == kTfLiteBuiltinAveragePool2d ||
      ci->builtin_code == kTfLiteBuiltinMaxPool2d) {
    if (ci->input_count < 1) return NULL;
    if (ci->input_ndim[0] != 4 || ci->output_ndim != 4) return NULL;
    int IN_H = ci->input_dims[0][1];
    int IN_W = ci->input_dims[0][2];
    int C = ci->input_dims[0][3];
    int OUT_H = ci->output_dims[1];
    int OUT_W = ci->output_dims[2];
    if (ci->output_dims[3] != C) return NULL;

    int stride_h = ci->params.pool.stride_height;
    int stride_w = ci->params.pool.stride_width;
    int K_H = ci->params.pool.filter_height;
    int K_W = ci->params.pool.filter_width;
    int pad_h = 0, pad_w = 0;
    if (ci->params.pool.padding == kTfLitePaddingSame) {
      int p = ((OUT_H - 1) * stride_h + K_H - IN_H);
      pad_h = p > 0 ? p / 2 : 0;
      p = ((OUT_W - 1) * stride_w + K_W - IN_W);
      pad_w = p > 0 ? p / 2 : 0;
    }
    char act_buf[80];
    if (!activation_snippet(ci->params.pool.activation, act_buf, sizeof(act_buf))) {
      return NULL;
    }
    // Reduction body: AveragePool2D divides by count of
    // in-bounds contributions (matching TFLite semantics —
    // pad contributions are excluded from the average, not
    // counted as zeros).  MaxPool2D tracks the running max.
    // Reduction accumulator lives in `s`; the finalized
    // output value goes in `acc` (which activation_snippet
    // reads).  Keeping the names distinct avoids a WGSL
    // redefinition error when both variables are declared
    // in the same scope.
    const char* reduce_init;
    const char* reduce_body;
    const char* reduce_finalize;
    if (ci->builtin_code == kTfLiteBuiltinAveragePool2d) {
      reduce_init = "  var s: f32 = 0.0;\n  var count: f32 = 0.0;\n";
      reduce_body =
        "        s = s + inp[ii];\n"
        "        count = count + 1.0;\n";
      reduce_finalize =
        "  var acc: f32 = 0.0;\n"
        "  if (count > 0.0) { acc = s / count; }\n";
    } else {
      reduce_init = "  var s: f32 = -3.4e38;\n";  // f32 near-min
      reduce_body =
        "        if (inp[ii] > s) { s = inp[ii]; }\n";
      reduce_finalize = "  var acc: f32 = s;\n";
    }
    size_t cap = 4096;
    char* out = (char*)malloc(cap);
    if (!out) return NULL;
    int n = snprintf(out, cap,
      "@group(0) @binding(0) var<storage, read>       inp:  array<f32>;\n"
      "@group(0) @binding(1) var<storage, read_write> outp: array<f32>;\n"
      "@compute @workgroup_size(64, 1, 1)\n"
      "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
      "  let idx = gid.x;\n"
      "  let total: u32 = %uu * %uu * %uu;\n"
      "  if (idx >= total) { return; }\n"
      "  let c = idx %% %uu;\n"
      "  let w_out = (idx / %uu) %% %uu;\n"
      "  let h_out = idx / (%uu * %uu);\n"
      "%s"
      "  for (var kh: u32 = 0u; kh < %uu; kh = kh + 1u) {\n"
      "    let h_in_i = i32(h_out) * %d + i32(kh) - %d;\n"
      "    if (h_in_i < 0 || h_in_i >= %d) { continue; }\n"
      "    let h_in = u32(h_in_i);\n"
      "    for (var kw: u32 = 0u; kw < %uu; kw = kw + 1u) {\n"
      "      let w_in_i = i32(w_out) * %d + i32(kw) - %d;\n"
      "      if (w_in_i < 0 || w_in_i >= %d) { continue; }\n"
      "      let w_in = u32(w_in_i);\n"
      "      let ii = (h_in * %uu + w_in) * %uu + c;\n"
      "%s"
      "    }\n"
      "  }\n"
      "%s"
      "%s"
      "  outp[idx] = acc;\n"
      "}\n",
      (unsigned)OUT_H, (unsigned)OUT_W, (unsigned)C,
      (unsigned)C, (unsigned)C, (unsigned)OUT_W,
      (unsigned)C, (unsigned)OUT_W,
      reduce_init,
      (unsigned)K_H,
      stride_h, pad_h,
      IN_H,
      (unsigned)K_W,
      stride_w, pad_w,
      IN_W,
      (unsigned)IN_W, (unsigned)C,
      reduce_body,
      reduce_finalize,
      act_buf);
    if (n < 0 || (size_t)n >= cap) { free(out); return NULL; }
    return out;
  }

  // Phase E.d — FullyConnected.  Shape: input either
  // [N, C_in] (rank 2) or [N, 1, 1, C_in] (rank 4 after
  // MobileNetV2's global-pool output before Reshape);
  // filter [C_out, C_in]; bias [C_out]; output matching
  // input rank with last dim = C_out.  We accept both
  // rank-2 and rank-4 inputs by flattening to N × C_in.
  if (ci->builtin_code == kTfLiteBuiltinFullyConnected) {
    if (ci->input_count < 3) return NULL;
    if (ci->input_ndim[1] != 2) return NULL;
    // Filter [C_out, C_in].
    int C_out = ci->input_dims[1][0];
    int C_in = ci->input_dims[1][1];
    if (ci->input_dims[2][0] != C_out) return NULL;
    // Input flat length must be N * C_in where N > 0.
    int in_len = 1;
    for (int k = 0; k < ci->input_ndim[0]; ++k) in_len *= ci->input_dims[0][k];
    if (in_len % C_in != 0) return NULL;
    int N = in_len / C_in;
    // Output flat length must equal N * C_out.
    int out_len = 1;
    for (int k = 0; k < ci->output_ndim; ++k) out_len *= ci->output_dims[k];
    if (out_len != N * C_out) return NULL;
    char act_buf[80];
    if (!activation_snippet(ci->params.fc.activation, act_buf, sizeof(act_buf))) {
      return NULL;
    }
    size_t cap = 4096;
    char* out = (char*)malloc(cap);
    if (!out) return NULL;
    int n = snprintf(out, cap,
      "@group(0) @binding(0) var<storage, read>       inp:    array<f32>;\n"
      "@group(0) @binding(1) var<storage, read>       filt:   array<f32>;\n"
      "@group(0) @binding(2) var<storage, read>       bias:   array<f32>;\n"
      "@group(0) @binding(3) var<storage, read_write> outp:   array<f32>;\n"
      "@compute @workgroup_size(64, 1, 1)\n"
      "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
      "  let idx = gid.x;\n"
      "  let total: u32 = %uu * %uu;\n"
      "  if (idx >= total) { return; }\n"
      "  let n = idx / %uu;\n"
      "  let c_out = idx %% %uu;\n"
      "  var acc: f32 = bias[c_out];\n"
      "  for (var c_in: u32 = 0u; c_in < %uu; c_in = c_in + 1u) {\n"
      "    acc = acc + inp[n * %uu + c_in] * filt[c_out * %uu + c_in];\n"
      "  }\n"
      "%s"
      "  outp[idx] = acc;\n"
      "}\n",
      (unsigned)N, (unsigned)C_out,
      (unsigned)C_out,
      (unsigned)C_out,
      (unsigned)C_in,
      (unsigned)C_in, (unsigned)C_in,
      act_buf);
    if (n < 0 || (size_t)n >= cap) { free(out); return NULL; }
    return out;
  }

  // Phase E.d — Softmax.  TFLite softmax is applied along
  // the last dimension.  MobileNetV2 classifier output is
  // [1, 1000] so single-workgroup single-thread body is fine;
  // for larger softmax we'd want a multi-pass reduction.
  if (ci->builtin_code == kTfLiteBuiltinSoftmax) {
    if (ci->input_count < 1) return NULL;
    if (ci->input_ndim[0] < 1) return NULL;
    int last = ci->input_ndim[0] - 1;
    int N_LAST = ci->input_dims[0][last];
    int in_len = 1;
    for (int k = 0; k < ci->input_ndim[0]; ++k) in_len *= ci->input_dims[0][k];
    int N_ROWS = in_len / N_LAST;
    if (N_ROWS <= 0 || N_LAST <= 0) return NULL;
    float beta = ci->params.softmax.beta;
    size_t cap = 2048;
    char* out = (char*)malloc(cap);
    if (!out) return NULL;
    int n = snprintf(out, cap,
      "@group(0) @binding(0) var<storage, read>       inp:  array<f32>;\n"
      "@group(0) @binding(1) var<storage, read_write> outp: array<f32>;\n"
      "@compute @workgroup_size(1, 1, 1)\n"
      "fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {\n"
      "  let row = gid.x;\n"
      "  if (row >= %uu) { return; }\n"
      "  let base = row * %uu;\n"
      "  var max_val: f32 = inp[base];\n"
      "  for (var i: u32 = 1u; i < %uu; i = i + 1u) {\n"
      "    let v = inp[base + i];\n"
      "    if (v > max_val) { max_val = v; }\n"
      "  }\n"
      "  var sum: f32 = 0.0;\n"
      "  for (var i: u32 = 0u; i < %uu; i = i + 1u) {\n"
      "    sum = sum + exp((inp[base + i] - max_val) * %f);\n"
      "  }\n"
      "  for (var i: u32 = 0u; i < %uu; i = i + 1u) {\n"
      "    outp[base + i] = exp((inp[base + i] - max_val) * %f) / sum;\n"
      "  }\n"
      "}\n",
      (unsigned)N_ROWS,
      (unsigned)N_LAST,
      (unsigned)N_LAST,
      (unsigned)N_LAST,
      beta,
      (unsigned)N_LAST,
      beta);
    if (n < 0 || (size_t)n >= cap) { free(out); return NULL; }
    return out;
  }

  return NULL;
}

// Is this op eligible for the WebGPU delegate? First E.5 landing
// claimed the elementwise family only.  Phase E.b adds Conv2D
// + DepthwiseConv2D.  Phase E.d adds Pool2D + FullyConnected +
// Softmax — shape checks happen at specialized-emit time and
// unsupported shapes fall out of the claimed set via the
// CompileNodeWgsl error path.
static bool IsOpSupportedBuiltin(int builtin_code) {
  if (WebGpuDslForBuiltin(builtin_code) != NULL) return true;
  switch (builtin_code) {
    case kTfLiteBuiltinConv2d:
    case kTfLiteBuiltinDepthwiseConv2d:
    case kTfLiteBuiltinAveragePool2d:
    case kTfLiteBuiltinMaxPool2d:
    case kTfLiteBuiltinFullyConnected:
    case kTfLiteBuiltinSoftmax:
      return true;
    // Phase E.f — Reshape is a claim-and-alias no-op: the
    // input tensor's wgpu buffer is reused as the output's,
    // no pipeline or dispatch involved.  Keeps the tensor
    // on-device across a Reshape node instead of falling
    // back to CPU and paying a GPU→CPU→GPU boundary.
    case kTfLiteBuiltinReshape:
      return true;
    default:
      return false;
  }
}

static bool IsOpSupported(int builtin_code) {
  return IsOpSupportedBuiltin(builtin_code);
}

// ── Kernel-level ABI: TfLiteRegistration for the delegate kernel ─
//
// LiteRT's canonical delegate ABI is: the top-level `Prepare`
// discovers supported subsets and, for each, calls
// context->ReplaceNodeSubsetsWithDelegateKernels(context, reg,
// nodes_to_replace, delegate). LiteRT then invokes the kernel's
// own `init` → `prepare` → `invoke` per node, using the
// `TfLiteRegistration` the delegate handed it.  The kernel Prepare
// is where per-op WGSL compilation happens; kernel Invoke is where
// the wgpu compute-pass would dispatch.

// Node-level `Init` — called by LiteRT when it creates the
// delegate kernel node. The buffer holds the delegate-supplied
// params blob (a `TfLiteDelegateParams*` cast).
static void* WebGpuKernelInit(TfLiteContext* context,
                              const char* buffer,
                              size_t length) {
  (void)context;
  (void)length;
  const TfLiteDelegateParams* params = (const TfLiteDelegateParams*)buffer;
  if (params == NULL || params->delegate == NULL) {
    return NULL;
  }
  WebGpuKernelState* ks =
      (WebGpuKernelState*)calloc(1, sizeof(WebGpuKernelState));
  if (!ks) return NULL;
  ks->parent = (WebGpuDelegateState*)params->delegate->data_;
  ks->wgsl_count = 0;
  ks->wgsl_sources = NULL;
  return ks;
}

// Node-level `Free` — release everything this kernel owns.
static void WebGpuKernelFree(TfLiteContext* context, void* data) {
  (void)context;
  WebGpuKernelState* ks = (WebGpuKernelState*)data;
  if (!ks) return;
  // Compiled WGSL sources — malloc'd via strdup in CompileNodeWgsl
  // (Phase C fix, previously was litert_wgsl_free_string).
  if (ks->wgsl_sources) {
    for (int i = 0; i < ks->wgsl_count; ++i) {
      if (ks->wgsl_sources[i]) free(ks->wgsl_sources[i]);
    }
    free(ks->wgsl_sources);
  }
  // Bind groups + pipelines (per node).
  if (ks->bind_groups) {
    for (int i = 0; i < ks->wgsl_count; ++i) {
      if (ks->bind_groups[i]) litert_wgpu_drop_bind_group(ks->bind_groups[i]);
    }
    free(ks->bind_groups);
  }
  if (ks->pipelines) {
    for (int i = 0; i < ks->wgsl_count; ++i) {
      if (ks->pipelines[i]) litert_wgpu_drop_pipeline(ks->pipelines[i]);
    }
    free(ks->pipelines);
  }
  // Tensor buffers.
  if (ks->tensor_buffers) {
    for (int i = 0; i < ks->tensor_buffer_count; ++i) {
      if (ks->tensor_buffers[i]) litert_wgpu_drop_buffer(ks->tensor_buffers[i]);
    }
    free(ks->tensor_buffers);
  }
  // Per-node input/output index arrays.
  if (ks->node_inputs) {
    for (int i = 0; i < ks->wgsl_count; ++i) {
      free(ks->node_inputs[i]);
    }
    free(ks->node_inputs);
  }
  if (ks->node_outputs) {
    for (int i = 0; i < ks->wgsl_count; ++i) {
      free(ks->node_outputs[i]);
    }
    free(ks->node_outputs);
  }
  free(ks->node_input_counts);
  free(ks->node_output_counts);
  free(ks->tensor_buffer_ix);
  free(ks->noop_slots);
  free(ks->wg_x);
  free(ks->wg_y);
  free(ks->wg_z);
  free(ks);
}

// Compile the WGSL for one claimed subgraph node. Uses the
// per-op DSL bank + FfiTensorDesc surface that ffi.rs already
// exposes to feed litert_wgsl_compile_op. Stores the returned
// `char*` on the kernel state; the caller frees via
// WebGpuKernelFree.
static TfLiteStatus CompileNodeWgsl(WebGpuKernelState* ks,
                                    const CachedNodeInfo* ci,
                                    int slot_ix) {
  // Roadmap §3 Phase E.b — route shape-dependent kernels
  // through the specialized emitter first; fall back to the
  // static DSL bank for elementwise ops that don't need
  // per-node specialization.  The specialized emitter returns
  // malloc'd storage the kernel Free path releases.
  char* copy = NULL;
  if (ci) {
    copy = WebGpuSpecializedWgslForBuiltin(ci);
  }
  if (!copy) {
    // Phase C fix (2026-09-22): the DSL bank returns ready-to-
    // compile WGSL directly (see WebGpuDslForBuiltin header
    // comment for why we bypass litert-wgsl-codegen's partial
    // lowering).  Strdup and stash.
    int builtin_code = ci ? ci->builtin_code : 0;
    const char* wgsl = WebGpuDslForBuiltin(builtin_code);
    if (!wgsl) return kTfLiteError;  // filtered upstream; belt-and-braces
    size_t len = strlen(wgsl);
    copy = (char*)malloc(len + 1);
    if (!copy) return kTfLiteError;
    memcpy(copy, wgsl, len);
    copy[len] = '\0';
  }

  // Grow the sources array to hold this new entry.
  if (slot_ix >= ks->wgsl_count) {
    int new_cap = slot_ix + 1;
    char** grown = (char**)realloc(ks->wgsl_sources,
                                   new_cap * sizeof(char*));
    if (!grown) {
      free(copy);
      return kTfLiteError;
    }
    for (int i = ks->wgsl_count; i < new_cap; ++i) grown[i] = NULL;
    ks->wgsl_sources = grown;
    ks->wgsl_count = new_cap;
  }
  ks->wgsl_sources[slot_ix] = copy;
  return kTfLiteOk;
}

// Roadmap §3 Phase C helper: ensure the parent delegate has
// a live WebGPU device.  Called on the first kernel Prepare;
// subsequent kernels reuse the same device.
static WgpuDeviceHandle* WebGpuEnsureDevice(WebGpuDelegateState* state) {
  if (!state) return NULL;
  if (!state->wgpu_device) {
    state->wgpu_device = litert_wgpu_init();
  }
  return state->wgpu_device;
}

// Roadmap §3 Phase C helper: find or create a WebGPU buffer
// for a given TfLite tensor index.  Returns the position in
// ks->tensor_buffers[] on success, -1 on failure.
static int WebGpuEnsureTensorBuffer(WebGpuKernelState* ks,
                                    TfLiteContext* context,
                                    int tensor_index) {
  if (!ks || !ks->parent || !ks->parent->wgpu_device) return -1;
  if (tensor_index < 0 || tensor_index > ks->max_tensor_index) return -1;
  int existing = ks->tensor_buffer_ix[tensor_index];
  if (existing >= 0) return existing;

  TfLiteTensor* t = &context->tensors[tensor_index];
  if (!t || t->bytes == 0) return -1;
  WgpuBufferHandle* buf = litert_wgpu_create_buffer(
      ks->parent->wgpu_device,
      (uint64_t)t->bytes,
      WGPU_USAGE_ELEMENTWISE);
  if (!buf) return -1;

  int pos = ks->tensor_buffer_count++;
  ks->tensor_buffers[pos] = buf;
  ks->tensor_buffer_ix[tensor_index] = pos;
  return pos;
}

// Node-level `Prepare` — LiteRT calls this per-kernel after
// Init. Walks the delegate params' `nodes_to_replace` list,
// compiles WGSL per claimed op, then (Phase C) creates the
// WebGPU device / per-node pipelines / per-tensor buffers /
// per-node bind groups the Invoke path uses.
static TfLiteStatus WebGpuKernelPrepare(TfLiteContext* context,
                                        TfLiteNode* node) {
  WebGpuKernelState* ks = (WebGpuKernelState*)node->user_data;
  if (!ks) return kTfLiteError;
  const TfLiteDelegateParams* params =
      (const TfLiteDelegateParams*)node->builtin_data;
  if (!params || !params->nodes_to_replace) return kTfLiteError;

  int claimed = params->nodes_to_replace->size;

  // Roadmap §3 Phase C fix: helper — look up the cached node
  // info populated during WebGpuPrepare (before context
  // switched to kernel context and marked GetNodeAnd-
  // Registration forbidden).
  auto find_cache = [&](int node_ix) -> CachedNodeInfo* {
    if (!ks->parent) return NULL;
    for (int k = 0; k < ks->parent->node_cache_len; ++k) {
      if (ks->parent->node_cache[k].node_ix == node_ix) {
        return &ks->parent->node_cache[k];
      }
    }
    return NULL;
  };

  // Roadmap §3 Phase E.f — allocate the noop-slot marker
  // BEFORE any pass that keys off it (Step 1 skips WGSL
  // compile for Reshape; Step 4 handles the aliasing).
  ks->noop_slots = (int*)calloc(claimed > 0 ? claimed : 1, sizeof(int));
  if (!ks->noop_slots && claimed > 0) return kTfLiteError;
  for (int i = 0; i < claimed; ++i) {
    int node_ix = params->nodes_to_replace->data[i];
    CachedNodeInfo* ci = find_cache(node_ix);
    if (!ci) return kTfLiteError;
    if (ci->builtin_code == kTfLiteBuiltinReshape) {
      ks->noop_slots[i] = 1;
    }
    // §3 Phase E.k — fused Adds are noop slots: no WGSL,
    // no dispatch.  Their output was written by an earlier
    // Conv fused via the E.k peephole.  Unlike Reshape,
    // they don't set up a buffer alias — the fused Conv
    // already wrote directly to the Add's original output
    // tensor.
    if (ci->is_ek_fused_noop) {
      ks->noop_slots[i] = 1;
    }
  }

  // Step 1 — compile WGSL for every claimed node using the
  // cached builtin_code (no GetNodeAndRegistration needed).
  // Reshape (Phase E.f) has no WGSL and no dispatch — the
  // noop marker set above steers Step 4 to establish a
  // buffer alias instead.
  for (int i = 0; i < claimed; ++i) {
    if (ks->noop_slots[i]) continue;
    int node_ix = params->nodes_to_replace->data[i];
    CachedNodeInfo* ci = find_cache(node_ix);
    if (!ci) return kTfLiteError;
    TfLiteStatus st = CompileNodeWgsl(ks, ci, i);
    if (st != kTfLiteOk) return st;
  }

  // Step 2 — ensure the delegate has a live WebGPU device.
  // On the Phase B.1 build (dispatch-runtime OFF) this
  // returns NULL; on Phase B.2 it returns a real device.
  WgpuDeviceHandle* device = WebGpuEnsureDevice(ks->parent);
  if (!device) {
    // Delegate can't dispatch — leave the compiled WGSL as
    // proof-of-compile and return OK.  Invoke will report
    // kTfLiteError; LiteRT's CPU fallback picks up the slack
    // on models that mix supported + unsupported ops.
    // (This matches the pre-Phase-C behavior.)
    return kTfLiteOk;
  }

  // Step 3 — determine the max TfLite tensor index the
  // subgraph touches; allocate the tensor_buffer_ix array.
  // Also record per-node input/output tensor lists.
  int max_tix = 0;
  ks->node_inputs = (int**)calloc(claimed, sizeof(int*));
  ks->node_outputs = (int**)calloc(claimed, sizeof(int*));
  ks->node_input_counts = (int*)calloc(claimed, sizeof(int));
  ks->node_output_counts = (int*)calloc(claimed, sizeof(int));
  if (!ks->node_inputs || !ks->node_outputs || !ks->node_input_counts ||
      !ks->node_output_counts) return kTfLiteError;
  for (int i = 0; i < claimed; ++i) {
    int node_ix = params->nodes_to_replace->data[i];
    CachedNodeInfo* ci = find_cache(node_ix);
    if (!ci) return kTfLiteError;
    int in_count = ci->input_count;
    int out_count = ci->output_count;
    ks->node_input_counts[i] = in_count;
    ks->node_output_counts[i] = out_count;
    ks->node_inputs[i] = (int*)calloc(in_count, sizeof(int));
    ks->node_outputs[i] = (int*)calloc(out_count, sizeof(int));
    if ((in_count > 0 && !ks->node_inputs[i]) ||
        (out_count > 0 && !ks->node_outputs[i])) return kTfLiteError;
    for (int j = 0; j < in_count; ++j) {
      int t = ci->inputs[j];
      ks->node_inputs[i][j] = t;
      if (t > max_tix) max_tix = t;
    }
    for (int j = 0; j < out_count; ++j) {
      int t = ci->outputs[j];
      ks->node_outputs[i][j] = t;
      if (t > max_tix) max_tix = t;
    }
  }
  ks->max_tensor_index = max_tix;
  ks->tensor_buffer_ix = (int*)malloc((max_tix + 1) * sizeof(int));
  if (!ks->tensor_buffer_ix) return kTfLiteError;
  for (int i = 0; i <= max_tix; ++i) ks->tensor_buffer_ix[i] = -1;

  // Upper bound: every input+output creates a buffer.
  int max_buf = 0;
  for (int i = 0; i < claimed; ++i) {
    max_buf += ks->node_input_counts[i] + ks->node_output_counts[i];
  }
  ks->tensor_buffers = (WgpuBufferHandle**)calloc(max_buf, sizeof(WgpuBufferHandle*));
  if (!ks->tensor_buffers && max_buf > 0) return kTfLiteError;
  ks->tensor_buffer_count = 0;

  // Step 4 — allocate per-node pipelines + bind groups +
  // dispatch counts.
  ks->pipelines = (WgpuPipelineHandle**)calloc(claimed, sizeof(WgpuPipelineHandle*));
  ks->bind_groups = (WgpuBindGroupHandle**)calloc(claimed, sizeof(WgpuBindGroupHandle*));
  ks->wg_x = (uint32_t*)calloc(claimed, sizeof(uint32_t));
  ks->wg_y = (uint32_t*)calloc(claimed, sizeof(uint32_t));
  ks->wg_z = (uint32_t*)calloc(claimed, sizeof(uint32_t));
  if (!ks->pipelines || !ks->bind_groups || !ks->wg_x ||
      !ks->wg_y || !ks->wg_z) return kTfLiteError;

  for (int i = 0; i < claimed; ++i) {
    // Phase E.f — Reshape is a noop: alias its output tensor
    // buffer to its input's, then skip pipeline / bind-group
    // creation entirely.  The Reshape's OUTPUT has the same
    // element count and byte layout as its INPUT (only the
    // dim vector changes), so downstream nodes that read the
    // Reshape's output tensor find the input's byte-for-byte
    // buffer at the aliased position.
    if (ks->noop_slots[i]) {
      // §3 Phase E.k — fused Adds are noops with NO
      // aliasing: the fused Conv already wrote directly to
      // the Add's output tensor buffer.  Skip the buffer-
      // alias step Reshape uses; leaving pipelines/
      // bind_groups NULL is enough — the Rust FFI treats
      // NULLs as dispatch skips.
      int node_ix_i = params->nodes_to_replace->data[i];
      CachedNodeInfo* ci_noop = find_cache(node_ix_i);
      if (ci_noop && ci_noop->is_ek_fused_noop) {
        continue;
      }
      // Reshape path — alias out_t buffer to in_t's.
      if (ks->node_input_counts[i] < 1 ||
          ks->node_output_counts[i] < 1) continue;
      int in_t  = ks->node_inputs[i][0];
      int out_t = ks->node_outputs[i][0];
      int in_pos = WebGpuEnsureTensorBuffer(ks, context, in_t);
      if (in_pos < 0) continue;
      if (out_t >= 0 && out_t <= ks->max_tensor_index) {
        ks->tensor_buffer_ix[out_t] = in_pos;
      }
      // pipelines[i] / bind_groups[i] stay NULL; wg_x/y/z stay 0.
      continue;
    }
    // Compile pipeline from the WGSL string produced in
    // Step 1.  `main_function` is the entry point the
    // codegen crate emits (`@compute fn main_function`).
    ks->pipelines[i] = litert_wgpu_create_pipeline(
        device, ks->wgsl_sources[i], "main_function");
    if (!ks->pipelines[i]) continue;  // Invoke will error

    // Allocate a buffer for every input + output tensor of
    // this node (if not already allocated for a prior node).
    // Bind-group layout: inputs at slots 0..N-1, output at
    // slot N.  Matches the elementwise WGSL codegen convention
    // (src0/src1/dst for binary, src/dst for unary).
    int total_bindings = ks->node_input_counts[i] + ks->node_output_counts[i];
    if (total_bindings > 32) continue;  // WebGPU spec cap; skip
    WgpuBufferHandle* buf_slots[32] = {0};
    int slot = 0;
    bool ok = true;
    for (int j = 0; j < ks->node_input_counts[i]; ++j) {
      int t = ks->node_inputs[i][j];
      int pos = WebGpuEnsureTensorBuffer(ks, context, t);
      if (pos < 0) { ok = false; break; }
      buf_slots[slot++] = ks->tensor_buffers[pos];
      // Roadmap §3 Phase E.i — cache static-weight uploads.
      // Static tensors (allocation_type == kTfLiteMmapRo) are
      // model weights: immutable across Invokes.  Upload
      // their bytes ONCE here at Prepare and skip them in
      // the Invoke write-input loop below.  For MobileNetV2
      // that's ~14 MB of Conv/DwConv filter + bias data
      // that used to re-upload on every session.run.
      TfLiteTensor* tt = &context->tensors[t];
      if (tt && tt->allocation_type == kTfLiteMmapRo &&
          tt->data.raw && tt->bytes > 0) {
        litert_wgpu_write_buffer(
            device, ks->tensor_buffers[pos], 0,
            (const uint8_t*)tt->data.raw, (uint64_t)tt->bytes);
      }
    }
    if (!ok) continue;
    for (int j = 0; j < ks->node_output_counts[i]; ++j) {
      int t = ks->node_outputs[i][j];
      int pos = WebGpuEnsureTensorBuffer(ks, context, t);
      if (pos < 0) { ok = false; break; }
      buf_slots[slot++] = ks->tensor_buffers[pos];
    }
    if (!ok) continue;

    ks->bind_groups[i] = litert_wgpu_create_bind_group(
        device, ks->pipelines[i],
        (WgpuBufferHandle* const*)buf_slots,
        (uint32_t)slot);
    if (!ks->bind_groups[i]) continue;

    // Dispatch count from the output tensor's element count.
    // Elementwise WGSL uses @workgroup_size(64, 1, 1) →
    // workgroup_count = ceil(elem_count / 64).
    if (ks->node_output_counts[i] > 0) {
      int out_t = ks->node_outputs[i][0];
      TfLiteTensor* t = &context->tensors[out_t];
      // Element size assumed 4 bytes (f32) for the elementwise
      // family.  Phase D revisits when fp16 or int8 ops enter
      // eligibility.
      uint32_t elem_count = (uint32_t)(t->bytes / 4);
      ks->wg_x[i] = (elem_count + 63u) / 64u;
      ks->wg_y[i] = 1u;
      ks->wg_z[i] = 1u;
    } else {
      ks->wg_x[i] = 1u; ks->wg_y[i] = 1u; ks->wg_z[i] = 1u;
    }
  }

  return kTfLiteOk;
}

// Node-level `Invoke` — dispatch each claimed node's WebGPU
// compute pipeline.  Roadmap §3 Phase C makes this real:
//
// 1. Upload each input tensor's bytes to its WebGPU buffer.
// 2. Dispatch each node's pipeline in graph order.
// 3. Read every output tensor back into host memory.
static TfLiteStatus WebGpuKernelInvoke(TfLiteContext* context,
                                       TfLiteNode* node) {
  WebGpuKernelState* ks = (WebGpuKernelState*)node->user_data;
  if (!ks || !ks->parent || !ks->parent->wgpu_device) {
    return kTfLiteError;
  }
  WgpuDeviceHandle* device = ks->parent->wgpu_device;

  // Step 1 — upload dynamic input tensors at Invoke start.
  // Phase E.f: noop slots (Reshape) don't need an upload —
  // their input tensor is either an earlier node's aliased
  // output or was already written by another slot.
  // Phase E.i: static tensors (allocation_type ==
  // kTfLiteMmapRo — model weights) were already uploaded
  // ONCE at kernel Prepare time.  They're immutable across
  // Invokes so we skip them here.  For MobileNetV2 that's
  // ~14 MB of filter + bias data that no longer re-uploads
  // on every Invoke.
  const int* is_claimed_output = ks->parent ? ks->parent->is_claimed_output : NULL;
  int ico_len = ks->parent ? ks->parent->is_claimed_output_len : 0;
  for (int i = 0; i < ks->wgsl_count; ++i) {
    if (ks->noop_slots && ks->noop_slots[i]) continue;
    for (int j = 0; j < ks->node_input_counts[i]; ++j) {
      int t = ks->node_inputs[i][j];
      int pos = (t <= ks->max_tensor_index) ? ks->tensor_buffer_ix[t] : -1;
      if (pos < 0) continue;
      TfLiteTensor* tt = &context->tensors[t];
      if (!tt || !tt->data.raw || tt->bytes == 0) continue;
      // Phase E.i skip: static-weight tensors were uploaded
      // at kernel Prepare time.
      if (tt->allocation_type == kTfLiteMmapRo) continue;
      // Phase E.k fix: tensors that are outputs of another
      // claimed node in this subgraph already live on GPU —
      // an earlier dispatch wrote them.  Their CPU-side arena
      // data is stale or uninitialised.  Uploading it would
      // clobber the correct GPU value.  This scenario becomes
      // possible with E.k's Add-fusion, which lands
      // block_input (produced by an earlier claimed node)
      // as slot 3 (`add_base`) of a fused Conv.
      if (is_claimed_output && t >= 0 && t < ico_len &&
          is_claimed_output[t]) continue;
      litert_wgpu_write_buffer(
          device, ks->tensor_buffers[pos], 0,
          (const uint8_t*)tt->data.raw, (uint64_t)tt->bytes);
    }
  }

  // Step 2 — dispatch every claimed node via the batched verb.
  // Phase E.c fuse: instead of one submit + one poll per node
  // (the pattern that dominated the 197 ms warm-median at the
  // E.b landing), we accumulate all N dispatches into a single
  // command encoder + compute pass and submit + poll once.
  //
  // The Rust FFI treats null pipeline / bind_group entries as
  // skips, so a partial-failure Prepare (e.g. one node's
  // pipeline compilation failed) still lets the surviving
  // nodes dispatch — matching the legacy per-node path's
  // early-return semantics on a per-slot basis instead of the
  // whole subgraph.
  for (int i = 0; i < ks->wgsl_count; ++i) {
    if (ks->noop_slots && ks->noop_slots[i]) continue;
    if (!ks->pipelines[i] || !ks->bind_groups[i]) return kTfLiteError;
  }
  litert_wgpu_dispatch_batch(
      device,
      (const WgpuPipelineHandle* const*)ks->pipelines,
      (const WgpuBindGroupHandle* const*)ks->bind_groups,
      ks->wg_x, ks->wg_y, ks->wg_z,
      (uint32_t)ks->wgsl_count);

  // Step 3 — read output tensors back to host memory
  // ONLY when a downstream unclaimed CPU consumer needs
  // them or when they're graph outputs (Phase E.h).  This
  // saves ~N-1 out of N read-backs on a fully-delegated
  // model like MobileNetV2 where only the classifier
  // logits get read back at the end.
  //
  // Phase E.f noop slots (Reshape): still read back if
  // needs_readback[t] says so — a Reshape's output tensor's
  // data.raw is separate from its input's, and CPU
  // consumers of the reshape output expect the bytes
  // reshaped-view'd into their own buffer.  The aliased
  // GPU buffer holds byte-identical content so the copy
  // is correct.
  const int* needs_readback = ks->parent ? ks->parent->needs_readback : NULL;
  int nrb_len = ks->parent ? ks->parent->needs_readback_len : 0;
  for (int i = 0; i < ks->wgsl_count; ++i) {
    for (int j = 0; j < ks->node_output_counts[i]; ++j) {
      int t = ks->node_outputs[i][j];
      // If the needs_readback table is present, skip
      // tensors flagged as intermediate (fully consumed
      // by claimed nodes).  Missing table = read back
      // everything (fallback matching pre-E.h behavior).
      if (needs_readback && t >= 0 && t < nrb_len && !needs_readback[t]) {
        continue;
      }
      int pos = (t <= ks->max_tensor_index) ? ks->tensor_buffer_ix[t] : -1;
      if (pos < 0) continue;
      TfLiteTensor* tt = &context->tensors[t];
      if (!tt || !tt->data.raw || tt->bytes == 0) continue;
      litert_wgpu_read_buffer(
          device, ks->tensor_buffers[pos], 0,
          (uint8_t*)tt->data.raw, (uint64_t)tt->bytes);
    }
  }

  // Phase B — flush the CPU-side dispatch trace once per
  // Invoke.  No-op when LITERT_WGPU_TRACE is unset; emits
  // encode/submit/poll `BENCH:` lines to stderr when set.
  // Zero cost on the default path — `trace_enabled` is a
  // wait-free OnceLock load.
  if (litert_wgpu_trace_enabled()) {
    litert_wgpu_trace_flush();
  }

  return kTfLiteOk;
}

static TfLiteRegistration WebGpuKernelRegistration(void) {
  TfLiteRegistration reg;
  memset(&reg, 0, sizeof(reg));
  reg.init = WebGpuKernelInit;
  reg.free = WebGpuKernelFree;
  reg.prepare = WebGpuKernelPrepare;
  reg.invoke = WebGpuKernelInvoke;
  reg.builtin_code = kTfLiteBuiltinDelegate;
  reg.custom_name = "WebGpuDelegateKernel";
  reg.version = 1;
  return reg;
}

// TfLiteDelegate `Prepare` hook.  Called by LiteRT after the
// model is parsed and node types are known. Walks the execution
// plan, filters supported ops via IsOpSupported, and calls
// ReplaceNodeSubsetsWithDelegateKernels to claim them. LiteRT
// then invokes WebGpuKernel* for each claimed subset, at which
// point CompileNodeWgsl produces the WGSL through the Rust FFI.
//
// Returning `kTfLiteOk` with zero claimed nodes is a legitimate
// LiteRT delegate mode: the delegate is attached but no ops were
// supported, so LiteRT runs its own kernels for every op —
// byte-identical to a no-delegate CPU run.
static TfLiteStatus WebGpuPrepare(TfLiteContext* context,
                                  TfLiteDelegate* delegate) {
  if (context == NULL || delegate == NULL) {
    return kTfLiteError;
  }
  WebGpuDelegateState* state = (WebGpuDelegateState*)delegate->data_;
  if (state == NULL) {
    return kTfLiteError;
  }

  TfLiteIntArray* plan = NULL;
  if (context->GetExecutionPlan == NULL) {
    // Very old runtime — the C API surface is missing what
    // we need.  Refuse to attach rather than lie about
    // being registered.
    return kTfLiteDelegateError;
  }
  TfLiteStatus st = context->GetExecutionPlan(context, &plan);
  if (st != kTfLiteOk || plan == NULL) {
    return st == kTfLiteOk ? kTfLiteDelegateError : st;
  }
  state->node_count = plan->size;

  // Allocate the per-node cache upper bound (Phase C fix:
  // populate here where GetNodeAndRegistration works, so
  // kernel Prepare doesn't need to call it).
  state->node_cache = (CachedNodeInfo*)calloc(plan->size, sizeof(CachedNodeInfo));
  if (!state->node_cache && plan->size > 0) return kTfLiteDelegateError;
  state->node_cache_len = 0;

  // Roadmap §3 Phase E.e — build a per-tensor consumer count
  // table over the WHOLE plan (claimed + unclaimed nodes).
  // The Conv/Pool+ReLU peephole below fuses only when the
  // intermediate tensor's `consumer_count` is exactly 1, i.e.
  // the fused activation is the sole reader — otherwise
  // rewriting the producer's output would starve the other
  // consumers.
  int tensor_count = context->tensors_size;
  int* consumer_count = (int*)calloc(tensor_count > 0 ? tensor_count : 1,
                                     sizeof(int));
  if (!consumer_count) return kTfLiteDelegateError;
  for (int i = 0; i < plan->size; ++i) {
    int node_ix = plan->data[i];
    TfLiteNode* node = NULL;
    TfLiteRegistration* reg = NULL;
    TfLiteStatus s = context->GetNodeAndRegistration(
        context, node_ix, &node, &reg);
    if (s != kTfLiteOk || !node || !node->inputs) continue;
    for (int j = 0; j < node->inputs->size; ++j) {
      int t = node->inputs->data[j];
      if (t >= 0 && t < tensor_count) consumer_count[t]++;
    }
  }

  // Filter the plan for supported ops. Non-supported ops are
  // left to LiteRT's CPU kernels; supported ops go into
  // `supported`, which becomes the argument to
  // ReplaceNodeSubsetsWithDelegateKernels.  Simultaneously
  // cache (builtin_code, inputs, outputs) for kernel Prepare.
  TfLiteIntArray* supported = TfLiteIntArrayCreate(plan->size);
  int supported_count = 0;
  for (int i = 0; i < plan->size; ++i) {
    int node_ix = plan->data[i];
    TfLiteNode* node = NULL;
    TfLiteRegistration* reg = NULL;
    TfLiteStatus s = context->GetNodeAndRegistration(
        context, node_ix, &node, &reg);
    if (s != kTfLiteOk || reg == NULL) continue;
    if (IsOpSupported(reg->builtin_code)) {
      supported->data[supported_count++] = node_ix;
      // Cache per-node info for the kernel Prepare path.
      CachedNodeInfo* ci = &state->node_cache[state->node_cache_len++];
      ci->node_ix = node_ix;
      ci->builtin_code = reg->builtin_code;
      ci->input_count = node->inputs ? node->inputs->size : 0;
      ci->output_count = node->outputs ? node->outputs->size : 0;
      ci->inputs = (int*)calloc(ci->input_count, sizeof(int));
      ci->outputs = (int*)calloc(ci->output_count, sizeof(int));
      if ((ci->input_count > 0 && !ci->inputs) ||
          (ci->output_count > 0 && !ci->outputs)) {
        TfLiteIntArrayFree(supported);
        return kTfLiteDelegateError;
      }
      for (int j = 0; j < ci->input_count; ++j) ci->inputs[j] = node->inputs->data[j];
      for (int j = 0; j < ci->output_count; ++j) ci->outputs[j] = node->outputs->data[j];

      // Roadmap §3 Phase E.b — snapshot tensor shapes for
      // shape-dependent kernels (Conv2D + DepthwiseConv2D
      // WGSL bakes stride/pad/kernel-dim constants into the
      // shader source; the specialized WGSL emitter reads
      // these).  Elementwise ops leave them zeroed and the
      // emitter never touches them.
      int cap_ins = ci->input_count > 4 ? 4 : ci->input_count;
      for (int j = 0; j < cap_ins; ++j) {
        int t = ci->inputs[j];
        if (t < 0 || t >= context->tensors_size) continue;
        TfLiteIntArray* d = context->tensors[t].dims;
        if (!d) continue;
        int n = d->size > 4 ? 4 : d->size;
        ci->input_ndim[j] = n;
        for (int k = 0; k < n; ++k) ci->input_dims[j][k] = d->data[k];
      }
      if (ci->output_count > 0) {
        int t = ci->outputs[0];
        if (t >= 0 && t < context->tensors_size) {
          TfLiteIntArray* d = context->tensors[t].dims;
          if (d) {
            int n = d->size > 4 ? 4 : d->size;
            ci->output_ndim = n;
            for (int k = 0; k < n; ++k) ci->output_dims[k] = d->data[k];
          }
        }
      }
      // Snapshot builtin_data — MUST happen here because at
      // kernel Prepare time node->builtin_data has been
      // rewritten to the TfLiteDelegateParams blob.
      if (ci->builtin_code == kTfLiteBuiltinConv2d && node->builtin_data) {
        ci->params.conv = *(const TfLiteConvParams*)node->builtin_data;
        ci->has_params = 1;
      } else if (ci->builtin_code == kTfLiteBuiltinDepthwiseConv2d &&
                 node->builtin_data) {
        ci->params.dwconv = *(const TfLiteDepthwiseConvParams*)node->builtin_data;
        ci->has_params = 1;
      } else if ((ci->builtin_code == kTfLiteBuiltinAveragePool2d ||
                  ci->builtin_code == kTfLiteBuiltinMaxPool2d) &&
                 node->builtin_data) {
        ci->params.pool = *(const TfLitePoolParams*)node->builtin_data;
        ci->has_params = 1;
      } else if (ci->builtin_code == kTfLiteBuiltinFullyConnected &&
                 node->builtin_data) {
        ci->params.fc = *(const TfLiteFullyConnectedParams*)node->builtin_data;
        ci->has_params = 1;
      } else if (ci->builtin_code == kTfLiteBuiltinSoftmax &&
                 node->builtin_data) {
        ci->params.softmax = *(const TfLiteSoftmaxParams*)node->builtin_data;
        ci->has_params = 1;
      }
    }
  }
  supported->size = supported_count;

  // Roadmap §3 Phase E.e — Conv/DwConv/Pool + ReLU/ReLU6 fusion
  // peephole.  For every claimed activation node whose input
  // tensor has exactly one consumer AND is produced by a
  // claimed shape-carrying op with a still-None fused
  // activation, rewrite the producer to write directly to
  // the activation's output tensor and mark that activation
  // as fused-out.  A compaction pass at the end drops the
  // fused activations from both `supported` and
  // `state->node_cache`.
  //
  // Value: each fused activation removes one dispatch AND
  // one intermediate buffer, cutting through the dominant
  // remaining warm-median cost.  Zero effect if the TFLite
  // converter already fused activations into the producer
  // (MobileNetV2 typically has), but downstream models that
  // ship un-fused activations benefit.
  int* fused_out = (int*)calloc(state->node_cache_len > 0
                                    ? state->node_cache_len : 1,
                                sizeof(int));
  if (!fused_out) {
    free(consumer_count);
    TfLiteIntArrayFree(supported);
    return kTfLiteDelegateError;
  }
  auto activation_for_relu = [](int code) -> int {
    switch (code) {
      case kTfLiteBuiltinRelu:  return (int)kTfLiteActRelu;
      case kTfLiteBuiltinRelu6: return (int)kTfLiteActRelu6;
      // ReLU_N1_TO_1 isn't in the elementwise DSL bank so
      // it never appears in a claimed set; ignore.
      default:                  return -1;
    }
  };
  int fused_count = 0;
  for (int i = 0; i < state->node_cache_len; ++i) {
    CachedNodeInfo* ci = &state->node_cache[i];
    int act = activation_for_relu(ci->builtin_code);
    if (act < 0) continue;
    if (ci->input_count != 1 || ci->output_count != 1) continue;
    int in_t = ci->inputs[0];
    if (in_t < 0 || in_t >= tensor_count) continue;
    if (consumer_count[in_t] != 1) continue;  // sole consumer required
    // Find the claimed predecessor whose output_ix == in_t.
    int pre_idx = -1;
    for (int k = 0; k < state->node_cache_len; ++k) {
      if (k == i) continue;
      if (fused_out[k]) continue;
      CachedNodeInfo* cp = &state->node_cache[k];
      if (cp->output_count < 1) continue;
      if (cp->outputs[0] == in_t) { pre_idx = k; break; }
    }
    if (pre_idx < 0) continue;
    CachedNodeInfo* pre = &state->node_cache[pre_idx];
    if (!pre->has_params) continue;
    // Only fuse into ops whose activation field is currently
    // None — if the producer already has a fused activation
    // in its params, chaining a second one would over-clamp.
    TfLiteFusedActivation cur_act = kTfLiteActNone;
    switch (pre->builtin_code) {
      case kTfLiteBuiltinConv2d:          cur_act = pre->params.conv.activation; break;
      case kTfLiteBuiltinDepthwiseConv2d: cur_act = pre->params.dwconv.activation; break;
      case kTfLiteBuiltinAveragePool2d:
      case kTfLiteBuiltinMaxPool2d:       cur_act = pre->params.pool.activation; break;
      case kTfLiteBuiltinFullyConnected:  cur_act = pre->params.fc.activation; break;
      default: continue;
    }
    if (cur_act != kTfLiteActNone) continue;
    // Rewrite predecessor: its output now flows directly to
    // the activation's output tensor; the activation node
    // is fused out.  Output shape is preserved (ReLU is
    // elementwise) so output_dims stays valid — the tensor
    // INDEX changes but the shape doesn't.
    pre->outputs[0] = ci->outputs[0];
    switch (pre->builtin_code) {
      case kTfLiteBuiltinConv2d:
        pre->params.conv.activation = (TfLiteFusedActivation)act; break;
      case kTfLiteBuiltinDepthwiseConv2d:
        pre->params.dwconv.activation = (TfLiteFusedActivation)act; break;
      case kTfLiteBuiltinAveragePool2d:
      case kTfLiteBuiltinMaxPool2d:
        pre->params.pool.activation = (TfLiteFusedActivation)act; break;
      case kTfLiteBuiltinFullyConnected:
        pre->params.fc.activation = (TfLiteFusedActivation)act; break;
      default: break;
    }
    fused_out[i] = 1;
    fused_count++;
  }

  // Roadmap §3 Phase E.k — Add-into-Conv fusion peephole.
  //
  // For every claimed Add node with 2 inputs [a, b] and 1
  // output, find a claimed Conv2D/DepthwiseConv2D producer
  // whose output is `a` OR `b`, has fused_activation ==
  // None, has consumer_count == 1 on its output, and
  // matches the Add's output shape.  The OTHER Add input
  // (call it `base`) is bolted onto the Conv as a 4th
  // input.  The Conv WGSL emitter picks a with-add variant
  // that computes
  //   outp[idx] = act(acc + add_base[idx])
  //
  // The fused Add is NOT compacted out of `supported` —
  // instead, it stays as a noop slot on the kernel side
  // (see is_ek_fused_noop).  Rationale below.
  //
  // ## Two-bug fix history (2026-09-23)
  //
  // The initial landing (`5fe88f0`) tripped an argmax
  // regression (795 → 620) that turned out to be TWO
  // bugs stacked:
  //
  // 1. **Write-input clobber** — the Invoke Step 1
  //    write-input loop uploaded every non-MmapRo input
  //    tensor's CPU-arena bytes to the GPU buffer,
  //    including tensors that are outputs of an earlier
  //    claimed dispatch.  Fixed by the
  //    `is_claimed_output[]` table + Invoke-loop skip
  //    (commit cca7b8e).
  // 2. **Fused Add ran on CPU** — the original peephole
  //    compacted the fused Add out of `supported`.
  //    LiteRT saw it as unclaimed and ran it on CPU
  //    between GPU dispatches.  Its stale CPU-arena
  //    output tensor then either overwrote the GPU-
  //    computed value on the boundary, or gave CPU
  //    downstream readers wrong data.  E.e activation
  //    fusion escapes this bug because the fused-out
  //    ReLU's stale CPU output goes to a tensor no
  //    downstream CPU reader consumes.  Fixed by keeping
  //    the fused Add in `supported` and marking it as a
  //    noop slot (`is_ek_fused_noop`) on the kernel side
  //    — see is_ek_fused_noop handling in
  //    WebGpuKernelPrepare and the peephole below.
#if 1  // §3 Phase E.k — Add-into-Conv fusion.
  //
  // Value on MobileNetV2: ~10 residual Add ops per Invoke,
  // each an elementwise dispatch + intermediate buffer.
  // Fusing them cuts dispatches and lets the accumulator
  // stay in registers straight through the residual.  Same
  // shape as E.e but for element-wise binary-op absorbers.
  //
  // Preconditions checked below (all must hold — any miss
  // leaves the Add node standing):
  //   - Add is claimed and has 2 inputs + 1 output
  //   - one Add input is produced by a claimed Conv2D or
  //     DepthwiseConv2D with 3 inputs (inp, filt, bias) and
  //     activation == None
  //   - the Conv output has exactly one consumer (this Add)
  //   - the base tensor's element count matches the Conv
  //     output's element count (rules out broadcast Add)
  //   - the Conv hasn't already been fused (has_fused_add
  //     == 0 — one add-in per Conv)
  auto elem_count_of = [](const CachedNodeInfo* ci) -> int {
    if (ci->output_ndim <= 0) return 0;
    int n = 1;
    for (int d = 0; d < ci->output_ndim; ++d) n *= ci->output_dims[d];
    return n;
  };
  auto tensor_elem_count = [context](int t) -> int {
    if (t < 0 || t >= context->tensors_size) return 0;
    const TfLiteTensor* tt = &context->tensors[t];
    if (!tt || !tt->dims) return 0;
    int n = 1;
    for (int d = 0; d < tt->dims->size; ++d) n *= tt->dims->data[d];
    return n;
  };
  // Env-gated fuse cap for correctness bisect: LITERT_EK_MAX_FUSE=N
  // limits the peephole to N fusions.  Unset = unlimited.
  int ek_max_fuse = -1;
  {
    const char* cap_env = getenv("LITERT_EK_MAX_FUSE");
    if (cap_env && cap_env[0]) ek_max_fuse = atoi(cap_env);
  }
  int ek_fuse_ran = 0;
  for (int i = 0; i < state->node_cache_len; ++i) {
    if (ek_max_fuse >= 0 && ek_fuse_ran >= ek_max_fuse) break;
    if (fused_out[i]) continue;
    CachedNodeInfo* ai = &state->node_cache[i];
    if (ai->builtin_code != kTfLiteBuiltinAdd) continue;
    if (ai->input_count != 2 || ai->output_count != 1) continue;
    int in_a = ai->inputs[0];
    int in_b = ai->inputs[1];
    if (in_a < 0 || in_b < 0) continue;

    // Try each of the two Add inputs in turn as the
    // "conv-produced" side.
    int chosen_pre = -1;
    int chosen_base = -1;
    for (int try_side = 0; try_side < 2; ++try_side) {
      int conv_side = (try_side == 0) ? in_a : in_b;
      int base_side = (try_side == 0) ? in_b : in_a;
      // Locate the surviving claimed predecessor whose
      // outputs[0] == conv_side.
      int pre_idx = -1;
      for (int k = 0; k < state->node_cache_len; ++k) {
        if (fused_out[k]) continue;
        if (k == i) continue;
        CachedNodeInfo* cp = &state->node_cache[k];
        if (cp->output_count < 1) continue;
        if (cp->outputs[0] != conv_side) continue;
        pre_idx = k;
        break;
      }
      if (pre_idx < 0) continue;
      CachedNodeInfo* pre = &state->node_cache[pre_idx];
      if (pre->builtin_code != kTfLiteBuiltinConv2d &&
          pre->builtin_code != kTfLiteBuiltinDepthwiseConv2d) continue;
      if (!pre->has_params) continue;
      if (pre->input_count != 3) continue;   // already fused? skip
      if (pre->has_fused_add) continue;      // one add-in per conv
      TfLiteFusedActivation cur_act =
          (pre->builtin_code == kTfLiteBuiltinConv2d)
              ? pre->params.conv.activation
              : pre->params.dwconv.activation;
      if (cur_act != kTfLiteActNone) continue;
      // Conv output must feed only this Add (otherwise the
      // add-in would corrupt other consumers).
      if (consumer_count[conv_side] != 1) continue;
      // Element counts must match — rules out broadcast Add.
      int conv_elems = elem_count_of(pre);
      int base_elems = tensor_elem_count(base_side);
      if (conv_elems <= 0 || base_elems <= 0) continue;
      if (conv_elems != base_elems) continue;
      chosen_pre = pre_idx;
      chosen_base = base_side;
      break;
    }
    if (chosen_pre < 0) continue;

    // Extend the Conv's inputs from 3 to 4 slots, put the
    // base tensor at slot [3], record its shape metadata,
    // rewrite the output to Add's output, and set the flag.
    CachedNodeInfo* pre = &state->node_cache[chosen_pre];
    int* new_inputs = (int*)malloc(4 * sizeof(int));
    if (!new_inputs) continue;  // OOM — leave Add standing
    new_inputs[0] = pre->inputs[0];
    new_inputs[1] = pre->inputs[1];
    new_inputs[2] = pre->inputs[2];
    new_inputs[3] = chosen_base;
    free(pre->inputs);
    pre->inputs = new_inputs;
    pre->input_count = 4;
    // Shape metadata for slot 3 — the base tensor.  Used
    // by the emitter only for a shape check; the WGSL
    // itself indexes add_base by the flat output index.
    if (chosen_base >= 0 && chosen_base < context->tensors_size) {
      const TfLiteTensor* bt = &context->tensors[chosen_base];
      if (bt && bt->dims) {
        int nd = bt->dims->size;
        if (nd > 4) nd = 4;
        pre->input_ndim[3] = nd;
        for (int d = 0; d < nd; ++d) {
          pre->input_dims[3][d] = bt->dims->data[d];
        }
      }
    }
    pre->outputs[0] = ai->outputs[0];
    pre->has_fused_add = 1;
    // §3 Phase E.k fix — do NOT set fused_out[i] on the
    // Add.  If we compact the Add out of `supported`,
    // LiteRT re-runs it on CPU between our GPU dispatches
    // and its stale CPU-arena output clobbers our fused
    // Conv's GPU-side value for downstream CPU readers.
    // Instead, keep the Add in `supported` and mark it as
    // a noop slot; the kernel Prepare recognizes the flag
    // and skips WGSL compile + dispatch for it.
    ai->is_ek_fused_noop = 1;
    fused_count++;
    ek_fuse_ran++;
    // Trace which nodes we fused for diagnostic bisect.
    const char* ek_trace = getenv("LITERT_EK_TRACE");
    if (ek_trace && ek_trace[0] == '1') {
      fprintf(stderr,
              "BENCH: litert-webgpu-delegate ek-fuse "
              "seq=%d add_node=%d conv_node=%d add_out_t=%d "
              "base_t=%d elems=%d\n",
              ek_fuse_ran, ai->node_ix, pre->node_ix,
              pre->outputs[0], chosen_base,
              elem_count_of(pre));
    }
  }
#endif  // §3 Phase E.k Add-into-Conv fusion.

  // Perf sequence C scaffolding — mark MPS-eligible Conv
  // shapes on the surviving claimed set (after E.e and E.k
  // rewrites so we see the final Conv shape, not any
  // intermediate).  Metal Performance Shaders' Conv path
  // is fastest on:
  //
  //   * 1x1 pointwise: filter [C_out, 1, 1, C_in], any
  //     stride/padding, high C_in and C_out
  //   * 3x3 stride-1 SAME padding with high C_in and C_out
  //
  // For MobileNetV2 the entire Conv2D fleet is 1x1 pointwise
  // (bottleneck expansion + projection), so this flag will
  // fire on nearly every Conv.  DepthwiseConv2D is deliberately
  // NOT flagged — MPS's depthwise path is a distinct
  // primitive and empirically wins less on Apple Metal.
  //
  // Threshold constant chosen to skip trivially small convs
  // where MPS launch overhead would eat the win.  32 channels
  // is a reasonable cutoff for Apple Silicon; the first two
  // Convs of MobileNetV2 (Conv0 at 32 C_out, DwConv0 at 32
  // C_in) sit at the boundary and stay unflagged, which
  // matches the "MPS wins on the bulk of the fleet, not
  // the head" heuristic from Apple's own coreml lowering.
  const int mps_min_channels = 32;
  int mps_eligible_count = 0;
  int mps_conv_scanned = 0;
  for (int i = 0; i < state->node_cache_len; ++i) {
    if (fused_out[i]) continue;
    CachedNodeInfo* ci = &state->node_cache[i];
    if (ci->builtin_code != kTfLiteBuiltinConv2d) continue;
    mps_conv_scanned++;
    if (!ci->has_params) continue;
    // Need input NHWC + filter [C_out, K_H, K_W, C_in] +
    // output NHWC to read the shape.  Shape metadata for
    // the pre-fusion 3-input Conv is captured at Prepare
    // Step 3; the E.k Add-fusion pass doesn't touch
    // input_dims[0..2] or output_dims.
    if (ci->input_ndim[0] != 4 || ci->input_ndim[1] != 4 ||
        ci->output_ndim != 4) continue;
    int c_in  = ci->input_dims[0][3];
    int c_out = ci->input_dims[1][0];
    int k_h   = ci->input_dims[1][1];
    int k_w   = ci->input_dims[1][2];
    int stride_h = ci->params.conv.stride_height;
    int stride_w = ci->params.conv.stride_width;
    if (c_in < mps_min_channels || c_out < mps_min_channels) continue;
    // 1x1 pointwise — always eligible above the channel
    // threshold.  Any stride / padding is fine because MPS
    // handles the geometry itself.
    if (k_h == 1 && k_w == 1) {
      ci->has_mps_eligible = 1;
      mps_eligible_count++;
      continue;
    }
    // 3x3 stride-1 — the second common MPS-friendly shape.
    // Padding is SAME implicitly (TFLite MobileNetV2
    // pattern); MPS handles it via `MPSCNNConvolutionDescriptor::
    // setPaddingPolicy(MPSNNPaddingMethodSizeSame)`.
    if (k_h == 3 && k_w == 3 && stride_h == 1 && stride_w == 1) {
      ci->has_mps_eligible = 1;
      mps_eligible_count++;
      continue;
    }
  }
  // Env-gated eligibility count.  When LITERT_MPS_TRACE=1
  // is set, emit a `BENCH:` line listing how many claimed
  // Conv2D nodes we'd route through MPS if the routing
  // pass existed today.  A perf session picking up C1
  // (MPS-Conv routing) uses this to estimate the win
  // ceiling before committing 3-5 sessions of integration
  // work — if the count is small, the ceiling is small.
  {
    const char* mps_trace = getenv("LITERT_MPS_TRACE");
    if (mps_trace && (mps_trace[0] == '1' || mps_trace[0] == 'o')) {
      fprintf(stderr,
              "BENCH: litert-webgpu-delegate mps-eligibility "
              "conv2d_scanned=%d mps_eligible=%d "
              "(1x1_pointwise + 3x3_stride1, C_in/C_out>=%d)\n",
              mps_conv_scanned, mps_eligible_count,
              mps_min_channels);
    }
  }

  // Compact supported[] + state->node_cache[] by removing
  // fused-out entries.  `supported` is aligned to node_cache
  // (same length, same ordering) since both were appended
  // together above.
  if (fused_count > 0) {
    int write = 0;
    for (int i = 0; i < state->node_cache_len; ++i) {
      if (fused_out[i]) {
        free(state->node_cache[i].inputs);
        free(state->node_cache[i].outputs);
        continue;
      }
      if (write != i) {
        state->node_cache[write] = state->node_cache[i];
        supported->data[write] = supported->data[i];
      }
      write++;
    }
    state->node_cache_len = write;
    supported->size = write;
    supported_count = write;
  }

  free(fused_out);

  // Roadmap §3 Phase E.h — compute per-tensor read-back
  // necessity.  A claimed node's output tensor T can stay
  // on GPU (skip read-back) iff every consumer of T is
  // ALSO a claimed node in this delegate's subgraph.  If
  // T has an unclaimed consumer, or has zero in-plan
  // consumers (in which case it's a graph output read
  // externally), read back.
  //
  // Uses the consumer_count table already built at the
  // top of WebGpuPrepare + a fresh claimed-consumer count
  // over just the surviving supported set.
  int* claimed_consumer_count = (int*)calloc(
      tensor_count > 0 ? tensor_count : 1, sizeof(int));
  int* is_claimed = (int*)calloc(
      plan->size > 0 ? plan->size : 1, sizeof(int));
  if (claimed_consumer_count && is_claimed) {
    // Mark node indices that survived the peephole compaction.
    for (int k = 0; k < supported_count; ++k) {
      int nix = supported->data[k];
      if (nix >= 0 && nix < plan->size) is_claimed[nix] = 1;
    }
    // Second walk of the plan: for each node's inputs, if
    // the node is claimed increment claimed_consumer_count
    // of that input tensor.
    for (int i = 0; i < plan->size; ++i) {
      int nix = plan->data[i];
      if (!is_claimed[nix]) continue;
      TfLiteNode* node = NULL;
      TfLiteRegistration* reg = NULL;
      TfLiteStatus s = context->GetNodeAndRegistration(
          context, nix, &node, &reg);
      if (s != kTfLiteOk || !node || !node->inputs) continue;
      for (int j = 0; j < node->inputs->size; ++j) {
        int t = node->inputs->data[j];
        if (t >= 0 && t < tensor_count) claimed_consumer_count[t]++;
      }
    }
    state->needs_readback = (int*)calloc(
        tensor_count > 0 ? tensor_count : 1, sizeof(int));
    state->needs_readback_len = tensor_count;
    if (state->needs_readback) {
      for (int t = 0; t < tensor_count; ++t) {
        // Read back iff there's a consumer that isn't claimed
        // OR the tensor has zero in-plan consumers (possible
        // graph output).
        int rb =
            (consumer_count[t] == 0) ||
            (claimed_consumer_count[t] < consumer_count[t]);
        state->needs_readback[t] = rb ? 1 : 0;
      }
    }

    // Roadmap §3 Phase E.k fix — populate the
    // `is_claimed_output` table.  For every claimed node in
    // the (post-peephole-compaction) supported set, mark
    // its OUTPUT tensors as GPU-resident so the Invoke
    // write-input loop skips them.  Without this, E.k's
    // Add-fusion clobbers block_input's GPU-side value
    // (written by an earlier claimed dispatch) with stale
    // CPU-side bytes at the start of every Invoke.  Uses
    // the same node_cache walk the needs_readback pass
    // above uses.
    state->is_claimed_output = (int*)calloc(
        tensor_count > 0 ? tensor_count : 1, sizeof(int));
    state->is_claimed_output_len = tensor_count;
    if (state->is_claimed_output) {
      for (int k = 0; k < state->node_cache_len; ++k) {
        CachedNodeInfo* ci = &state->node_cache[k];
        for (int j = 0; j < ci->output_count; ++j) {
          int t = ci->outputs[j];
          if (t >= 0 && t < tensor_count) {
            state->is_claimed_output[t] = 1;
          }
        }
      }
    }
  }
  free(is_claimed);
  free(claimed_consumer_count);
  free(consumer_count);

  if (supported_count == 0) {
    state->claimed_node_count = 0;
    TfLiteIntArrayFree(supported);
    return kTfLiteOk;
  }

  TfLiteRegistration reg = WebGpuKernelRegistration();
  TfLiteStatus rc = context->ReplaceNodeSubsetsWithDelegateKernels(
      context, reg, supported, delegate);
  state->claimed_node_count = supported_count;
  TfLiteIntArrayFree(supported);
  return rc;
}

TfLiteDelegate* TfLiteGpuWebGpuDelegateCreate(
    const TfLiteGpuWebGpuDelegateOptions* options) {
  TfLiteGpuWebGpuDelegateOptions opts =
      options ? *options : TfLiteGpuWebGpuDelegateOptionsDefault();

  WebGpuDelegateState* state =
      (WebGpuDelegateState*)malloc(sizeof(WebGpuDelegateState));
  if (!state) {
    return NULL;
  }
  state->options = opts;
  state->node_count = 0;
  state->claimed_node_count = 0;
  state->wgpu_device = NULL;  // Roadmap §3 Phase C — lazy init in Prepare
  state->node_cache = NULL;
  state->node_cache_len = 0;
  state->needs_readback = NULL;
  state->needs_readback_len = 0;
  state->is_claimed_output = NULL;
  state->is_claimed_output_len = 0;

  TfLiteDelegate* delegate = (TfLiteDelegate*)malloc(sizeof(TfLiteDelegate));
  if (!delegate) {
    free(state);
    return NULL;
  }
  memset(delegate, 0, sizeof(TfLiteDelegate));
  delegate->data_ = state;
  delegate->Prepare = &WebGpuPrepare;
  // Node-level invoke is registered inside WebGpuPrepare via
  // ReplaceNodeSubsets — no top-level Invoke pointer on the
  // delegate itself (E.5 wiring, commit a8732f6).
  delegate->flags = kTfLiteDelegateFlagsNone;
  return delegate;
}

void TfLiteGpuWebGpuDelegateDelete(TfLiteDelegate* delegate) {
  if (!delegate) return;
  WebGpuDelegateState* state = (WebGpuDelegateState*)delegate->data_;
  if (state) {
    if (state->wgpu_device) {
      litert_wgpu_drop_device(state->wgpu_device);
    }
    // Free the per-node cache (Phase C fix — populated in
    // WebGpuPrepare, consumed by kernel Prepare).
    if (state->node_cache) {
      for (int i = 0; i < state->node_cache_len; ++i) {
        free(state->node_cache[i].inputs);
        free(state->node_cache[i].outputs);
      }
      free(state->node_cache);
    }
    free(state->needs_readback);
    free(state->is_claimed_output);
    free(state);
  }
  free(delegate);
}
