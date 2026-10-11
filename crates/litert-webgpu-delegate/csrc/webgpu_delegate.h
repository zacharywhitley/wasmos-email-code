// Copyright 2026 Tegmentum.
// Licensed under Apache-2.0 for upstream contribution to
// google-ai-edge/LiteRT (tflite/delegates/gpu/webgpu/).
//
// Path B — LiteRT WebGPU delegate public interface.
//
// Drop this file into tflite/delegates/gpu/webgpu/ once
// upstream engagement lands.  The implementation
// (webgpu_delegate.cc) uses the Rust codegen crate
// (litert-wgsl-codegen) via C ABI declared in Rust's ffi.rs.
//
// Shape mirrors sibling delegate headers:
//   tflite/delegates/gpu/gl_delegate.h
//   tflite/delegates/gpu/cl/api.h
// Consumers create a delegate with TfLiteGpuWebGpuDelegateCreate,
// register it on the interpreter with
// TfLiteInterpreterOptionsAddDelegate, then invoke inference
// as usual.

#ifndef TENSORFLOW_LITE_DELEGATES_GPU_WEBGPU_DELEGATE_H_
#define TENSORFLOW_LITE_DELEGATES_GPU_WEBGPU_DELEGATE_H_

#include "tflite/c/common.h"

#ifdef __cplusplus
extern "C" {
#endif

// Delegate options — matches the GL/CL delegate option shapes.
typedef enum TfLiteGpuWebGpuInferencePriority {
  // Optimize for latency (default).
  kTfLiteGpuWebGpuInferencePriorityMinLatency = 0,
  // Optimize for max throughput at higher batch sizes.
  kTfLiteGpuWebGpuInferencePriorityMaxPrecision = 1,
} TfLiteGpuWebGpuInferencePriority;

typedef enum TfLiteGpuWebGpuInferenceUsage {
  // Fast single-inference (default).
  kTfLiteGpuWebGpuInferenceUsageFastSingleAnswer = 0,
  // Reuse pipelines + buffers across repeated inferences.
  kTfLiteGpuWebGpuInferenceUsageSustainedSpeed = 1,
} TfLiteGpuWebGpuInferenceUsage;

typedef enum TfLiteGpuWebGpuSubgroupStrategy {
  // Portable — no subgroup extension required.  Uses shared-
  // memory reduction where kernels need cross-lane primitives.
  kTfLiteGpuWebGpuSubgroupStrategySharedMem = 0,
  // Native WGSL subgroups — only pick when the target WebGPU
  // implementation advertises the "subgroups" feature.
  kTfLiteGpuWebGpuSubgroupStrategyNative = 1,
} TfLiteGpuWebGpuSubgroupStrategy;

typedef struct TfLiteGpuWebGpuDelegateOptions {
  // Which precision mode to compile kernels in.
  // 0 = F32 (default), 1 = F16, 2 = F32_F16 (storage half,
  //   accumulate float).
  int precision;
  TfLiteGpuWebGpuInferencePriority priority;
  TfLiteGpuWebGpuInferenceUsage usage;
  TfLiteGpuWebGpuSubgroupStrategy subgroup_strategy;
} TfLiteGpuWebGpuDelegateOptions;

// Populate `options` with default values.
TFL_CAPI_EXPORT TfLiteGpuWebGpuDelegateOptions
TfLiteGpuWebGpuDelegateOptionsDefault(void);

// Create a new delegate.  Caller owns the returned pointer
// and MUST free it with TfLiteGpuWebGpuDelegateDelete.
TFL_CAPI_EXPORT TfLiteDelegate* TfLiteGpuWebGpuDelegateCreate(
    const TfLiteGpuWebGpuDelegateOptions* options);

// Release a delegate previously created via
// TfLiteGpuWebGpuDelegateCreate.
TFL_CAPI_EXPORT void TfLiteGpuWebGpuDelegateDelete(TfLiteDelegate* delegate);

#ifdef __cplusplus
}
#endif

#endif  // TENSORFLOW_LITE_DELEGATES_GPU_WEBGPU_DELEGATE_H_
