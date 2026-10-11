/**
 * @file webgpu.h
 * @brief C API for WebGPU — cognition-webgpu-c-shim edition.
 *
 * Mirrors the layouts published by the webgpu-native / webgpu-headers
 * project (https://github.com/webgpu-native/webgpu-headers) at the
 * pre-`WGPUStringView` line, with `char const * label` embedded
 * in every descriptor. This matches the shape the shim's existing
 * `wgpuFooSetLabel(handle, char const * label)` entry points already
 * expose. Upgrading to the `WGPUStringView` layout is a follow-up: it
 * would flip every label field to `{ const char * data; size_t
 * length; }`, and every C entry point signature in sync.
 *
 * ABI: every struct is `#pragma pack`-natural (fields align to their
 * natural boundary); no packing pragmas are needed and the compiler
 * default matches the official header's ABI on x86-64 / aarch64 /
 * wasm32.
 *
 * Scope: this header carries JUST the surface the shim's declared
 * `wgpu*` C entry points need, and their transitive descriptor and
 * enum types. Dawn-specific extensions (DawnTogglesDescriptor,
 * subgroup-matrix-config records, timeline synchronisation) are OUT
 * OF SCOPE — the shim does not consume them, and per policy we do
 * not invent surface that the official webgpu-native header does
 * not carry.
 *
 * License: MIT OR Apache-2.0 (matches the crate's license header).
 */

#ifndef WEBGPU_H_
#define WEBGPU_H_

#if defined(WGPU_SHARED_LIBRARY)
#    if defined(_WIN32)
#        if defined(WGPU_IMPLEMENTATION)
#            define WGPU_EXPORT __declspec(dllexport)
#        else
#            define WGPU_EXPORT __declspec(dllimport)
#        endif
#    else
#        if defined(WGPU_IMPLEMENTATION)
#            define WGPU_EXPORT __attribute__((visibility("default")))
#        else
#            define WGPU_EXPORT
#        endif
#    endif
#else
#    define WGPU_EXPORT
#endif

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ── Version tag ─────────────────────────────────────────────
 * Coarse `(major << 24) | (minor << 16) | (patch << 8) | build`.
 * `wgpuGetVersion` reports this at run time; the shim tracks
 * `browser:webgpu@0.9.0` so this evaluates to 0x0009_0000.
 */
#define WGPU_VERSION_MAJOR 0
#define WGPU_VERSION_MINOR 9
#define WGPU_VERSION_PATCH 0

/* ── Sentinels ─────────────────────────────────────────────── */
#define WGPU_ARRAY_LAYER_COUNT_UNDEFINED (0xffffffffUL)
#define WGPU_COPY_STRIDE_UNDEFINED       (0xffffffffUL)
#define WGPU_LIMIT_U32_UNDEFINED         (0xffffffffUL)
#define WGPU_LIMIT_U64_UNDEFINED         (0xffffffffffffffffULL)
#define WGPU_MIP_LEVEL_COUNT_UNDEFINED   (0xffffffffUL)
#define WGPU_WHOLE_MAP_SIZE              SIZE_MAX
#define WGPU_WHOLE_SIZE                  (0xffffffffffffffffULL)

typedef uint32_t WGPUFlags;
typedef uint32_t WGPUBool;

/* ── Opaque handle typedefs ─────────────────────────────────
 * Mirrors the `WGPU*Impl` struct declarations in the shim's
 * `src/lib.rs`; the shim boxes concrete state and hands the
 * caller `WGPUFoo` = `*mut WGPUFooImpl` = `WGPUFooImpl *` from
 * C's side. The struct bodies are intentionally undefined here
 * (caller-opaque).
 */
typedef struct WGPUAdapterImpl *             WGPUAdapter;
typedef struct WGPUBindGroupImpl *           WGPUBindGroup;
typedef struct WGPUBindGroupLayoutImpl *     WGPUBindGroupLayout;
typedef struct WGPUBufferImpl *              WGPUBuffer;
typedef struct WGPUCommandBufferImpl *       WGPUCommandBuffer;
typedef struct WGPUCommandEncoderImpl *      WGPUCommandEncoder;
typedef struct WGPUComputePassEncoderImpl *  WGPUComputePassEncoder;
typedef struct WGPUComputePipelineImpl *     WGPUComputePipeline;
typedef struct WGPUDeviceImpl *              WGPUDevice;
typedef struct WGPUInstanceImpl *            WGPUInstance;
typedef struct WGPUPipelineLayoutImpl *      WGPUPipelineLayout;
typedef struct WGPUQuerySetImpl *            WGPUQuerySet;
typedef struct WGPUQueueImpl *               WGPUQueue;
typedef struct WGPURenderPipelineImpl *      WGPURenderPipeline;
typedef struct WGPUSamplerImpl *             WGPUSampler;
typedef struct WGPUShaderModuleImpl *        WGPUShaderModule;
typedef struct WGPUSurfaceImpl *             WGPUSurface;
typedef struct WGPUTextureImpl *             WGPUTexture;
typedef struct WGPUTextureViewImpl *         WGPUTextureView;

/* ── Enum: chained-struct discriminants ────────────────────── */
typedef enum WGPUSType {
    WGPUSType_Invalid                            = 0x00000000,
    WGPUSType_ShaderModuleWGSLDescriptor         = 0x00000006,
    WGPUSType_ShaderSourceWGSL                   = 0x00000006, /* alias */
    WGPUSType_Force32                            = 0x7FFFFFFF
} WGPUSType;

/* ── Chained-struct base ────────────────────────────────────
 * The head of every `nextInChain` linked list. Descriptors
 * embed either `WGPUChainedStruct const * nextInChain` (input)
 * or `WGPUChainedStructOut * nextInChain` (output).
 */
typedef struct WGPUChainedStruct {
    struct WGPUChainedStruct const * next;
    WGPUSType                        sType;
} WGPUChainedStruct;

typedef struct WGPUChainedStructOut {
    struct WGPUChainedStructOut * next;
    WGPUSType                     sType;
} WGPUChainedStructOut;

/* ── Adapter / backend classification ──────────────────────── */
typedef enum WGPUAdapterType {
    WGPUAdapterType_DiscreteGPU   = 0x00000000,
    WGPUAdapterType_IntegratedGPU = 0x00000001,
    WGPUAdapterType_CPU           = 0x00000002,
    WGPUAdapterType_Unknown       = 0x00000003,
    WGPUAdapterType_Force32       = 0x7FFFFFFF
} WGPUAdapterType;

typedef enum WGPUBackendType {
    WGPUBackendType_Undefined = 0x00000000,
    WGPUBackendType_Null      = 0x00000001,
    WGPUBackendType_WebGPU    = 0x00000002,
    WGPUBackendType_D3D11     = 0x00000003,
    WGPUBackendType_D3D12     = 0x00000004,
    WGPUBackendType_Metal     = 0x00000005,
    WGPUBackendType_Vulkan    = 0x00000006,
    WGPUBackendType_OpenGL    = 0x00000007,
    WGPUBackendType_OpenGLES  = 0x00000008,
    WGPUBackendType_Force32   = 0x7FFFFFFF
} WGPUBackendType;

typedef enum WGPUPowerPreference {
    WGPUPowerPreference_Undefined       = 0x00000000,
    WGPUPowerPreference_LowPower        = 0x00000001,
    WGPUPowerPreference_HighPerformance = 0x00000002,
    WGPUPowerPreference_Force32         = 0x7FFFFFFF
} WGPUPowerPreference;

/* ── Feature name (adapter.get-features / adapter.has-feature) ── */
typedef enum WGPUFeatureName {
    WGPUFeatureName_Undefined                     = 0x00000000,
    WGPUFeatureName_DepthClipControl              = 0x00000001,
    WGPUFeatureName_Depth32FloatStencil8          = 0x00000002,
    WGPUFeatureName_TimestampQuery                = 0x00000003,
    WGPUFeatureName_TextureCompressionBC          = 0x00000004,
    WGPUFeatureName_TextureCompressionETC2        = 0x00000005,
    WGPUFeatureName_TextureCompressionASTC        = 0x00000006,
    WGPUFeatureName_IndirectFirstInstance         = 0x00000007,
    WGPUFeatureName_ShaderF16                     = 0x00000008,
    WGPUFeatureName_RG11B10UfloatRenderable       = 0x00000009,
    WGPUFeatureName_BGRA8UnormStorage             = 0x0000000A,
    WGPUFeatureName_Float32Filterable             = 0x0000000B,
    WGPUFeatureName_Force32                       = 0x7FFFFFFF
} WGPUFeatureName;

/* ── Status enums (mirror the shim's Rust-side status enums) ── */
typedef enum WGPURequestAdapterStatus {
    WGPURequestAdapterStatus_Success     = 0x00000000,
    WGPURequestAdapterStatus_Unavailable = 0x00000001,
    WGPURequestAdapterStatus_Error       = 0x00000002,
    WGPURequestAdapterStatus_Unknown     = 0x00000003,
    WGPURequestAdapterStatus_Force32     = 0x7FFFFFFF
} WGPURequestAdapterStatus;

typedef enum WGPURequestDeviceStatus {
    WGPURequestDeviceStatus_Success = 0x00000000,
    WGPURequestDeviceStatus_Error   = 0x00000001,
    WGPURequestDeviceStatus_Unknown = 0x00000002,
    WGPURequestDeviceStatus_Force32 = 0x7FFFFFFF
} WGPURequestDeviceStatus;

typedef enum WGPUBufferMapAsyncStatus {
    WGPUBufferMapAsyncStatus_Success              = 0x00000000,
    WGPUBufferMapAsyncStatus_ValidationError      = 0x00000001,
    WGPUBufferMapAsyncStatus_Unknown              = 0x00000002,
    WGPUBufferMapAsyncStatus_DeviceLost           = 0x00000003,
    WGPUBufferMapAsyncStatus_DestroyedBeforeCallback  = 0x00000004,
    WGPUBufferMapAsyncStatus_UnmappedBeforeCallback   = 0x00000005,
    WGPUBufferMapAsyncStatus_MappingAlreadyPending    = 0x00000006,
    WGPUBufferMapAsyncStatus_OffsetOutOfRange         = 0x00000007,
    WGPUBufferMapAsyncStatus_SizeOutOfRange           = 0x00000008,
    WGPUBufferMapAsyncStatus_Force32              = 0x7FFFFFFF
} WGPUBufferMapAsyncStatus;

typedef enum WGPUBufferMapState {
    WGPUBufferMapState_Unmapped = 0x00000000,
    WGPUBufferMapState_Pending  = 0x00000001,
    WGPUBufferMapState_Mapped   = 0x00000002,
    WGPUBufferMapState_Force32  = 0x7FFFFFFF
} WGPUBufferMapState;

typedef enum WGPUQueueWorkDoneStatus {
    WGPUQueueWorkDoneStatus_Success    = 0x00000000,
    WGPUQueueWorkDoneStatus_Error      = 0x00000001,
    WGPUQueueWorkDoneStatus_Unknown    = 0x00000002,
    WGPUQueueWorkDoneStatus_DeviceLost = 0x00000003,
    WGPUQueueWorkDoneStatus_Force32    = 0x7FFFFFFF
} WGPUQueueWorkDoneStatus;

typedef enum WGPUCompilationInfoRequestStatus {
    WGPUCompilationInfoRequestStatus_Success    = 0x00000000,
    WGPUCompilationInfoRequestStatus_Error      = 0x00000001,
    WGPUCompilationInfoRequestStatus_DeviceLost = 0x00000002,
    WGPUCompilationInfoRequestStatus_Unknown    = 0x00000003,
    WGPUCompilationInfoRequestStatus_Force32    = 0x7FFFFFFF
} WGPUCompilationInfoRequestStatus;

typedef enum WGPUCreatePipelineAsyncStatus {
    WGPUCreatePipelineAsyncStatus_Success          = 0x00000000,
    WGPUCreatePipelineAsyncStatus_ValidationError  = 0x00000001,
    WGPUCreatePipelineAsyncStatus_InternalError    = 0x00000002,
    WGPUCreatePipelineAsyncStatus_DeviceLost       = 0x00000003,
    WGPUCreatePipelineAsyncStatus_DeviceDestroyed  = 0x00000004,
    WGPUCreatePipelineAsyncStatus_Unknown          = 0x00000005,
    WGPUCreatePipelineAsyncStatus_Force32          = 0x7FFFFFFF
} WGPUCreatePipelineAsyncStatus;

typedef enum WGPUErrorType {
    WGPUErrorType_NoError      = 0x00000000,
    WGPUErrorType_Validation   = 0x00000001,
    WGPUErrorType_OutOfMemory  = 0x00000002,
    WGPUErrorType_Internal     = 0x00000003,
    WGPUErrorType_Unknown      = 0x00000004,
    WGPUErrorType_DeviceLost   = 0x00000005,
    WGPUErrorType_Force32      = 0x7FFFFFFF
} WGPUErrorType;

typedef enum WGPUErrorFilter {
    WGPUErrorFilter_Validation  = 0x00000000,
    WGPUErrorFilter_OutOfMemory = 0x00000001,
    WGPUErrorFilter_Internal    = 0x00000002,
    WGPUErrorFilter_Force32     = 0x7FFFFFFF
} WGPUErrorFilter;

/* ── Binding / resource enums ─────────────────────────────── */
typedef enum WGPUBufferBindingType {
    WGPUBufferBindingType_Undefined       = 0x00000000,
    WGPUBufferBindingType_Uniform         = 0x00000001,
    WGPUBufferBindingType_Storage         = 0x00000002,
    WGPUBufferBindingType_ReadOnlyStorage = 0x00000003,
    WGPUBufferBindingType_Force32         = 0x7FFFFFFF
} WGPUBufferBindingType;

typedef enum WGPUSamplerBindingType {
    WGPUSamplerBindingType_Undefined    = 0x00000000,
    WGPUSamplerBindingType_Filtering    = 0x00000001,
    WGPUSamplerBindingType_NonFiltering = 0x00000002,
    WGPUSamplerBindingType_Comparison   = 0x00000003,
    WGPUSamplerBindingType_Force32      = 0x7FFFFFFF
} WGPUSamplerBindingType;

typedef enum WGPUTextureSampleType {
    WGPUTextureSampleType_Undefined         = 0x00000000,
    WGPUTextureSampleType_Float             = 0x00000001,
    WGPUTextureSampleType_UnfilterableFloat = 0x00000002,
    WGPUTextureSampleType_Depth             = 0x00000003,
    WGPUTextureSampleType_Sint              = 0x00000004,
    WGPUTextureSampleType_Uint              = 0x00000005,
    WGPUTextureSampleType_Force32           = 0x7FFFFFFF
} WGPUTextureSampleType;

typedef enum WGPUTextureViewDimension {
    WGPUTextureViewDimension_Undefined = 0x00000000,
    WGPUTextureViewDimension_1D        = 0x00000001,
    WGPUTextureViewDimension_2D        = 0x00000002,
    WGPUTextureViewDimension_2DArray   = 0x00000003,
    WGPUTextureViewDimension_Cube      = 0x00000004,
    WGPUTextureViewDimension_CubeArray = 0x00000005,
    WGPUTextureViewDimension_3D        = 0x00000006,
    WGPUTextureViewDimension_Force32   = 0x7FFFFFFF
} WGPUTextureViewDimension;

typedef enum WGPUStorageTextureAccess {
    WGPUStorageTextureAccess_Undefined = 0x00000000,
    WGPUStorageTextureAccess_WriteOnly = 0x00000001,
    WGPUStorageTextureAccess_ReadOnly  = 0x00000002,
    WGPUStorageTextureAccess_ReadWrite = 0x00000003,
    WGPUStorageTextureAccess_Force32   = 0x7FFFFFFF
} WGPUStorageTextureAccess;

typedef enum WGPUTextureFormat {
    /* Minimal subset — the shim's descriptor-consumers pass this
     * enum through unaltered, and the browser side does the
     * validation. Only Undefined is guaranteed to be zero. */
    WGPUTextureFormat_Undefined                = 0x00000000,
    WGPUTextureFormat_R8Unorm                  = 0x00000001,
    WGPUTextureFormat_R8Snorm                  = 0x00000002,
    WGPUTextureFormat_R8Uint                   = 0x00000003,
    WGPUTextureFormat_R8Sint                   = 0x00000004,
    WGPUTextureFormat_R16Uint                  = 0x00000005,
    WGPUTextureFormat_R16Sint                  = 0x00000006,
    WGPUTextureFormat_R16Float                 = 0x00000007,
    WGPUTextureFormat_RG8Unorm                 = 0x00000008,
    WGPUTextureFormat_RG8Snorm                 = 0x00000009,
    WGPUTextureFormat_RG8Uint                  = 0x0000000A,
    WGPUTextureFormat_RG8Sint                  = 0x0000000B,
    WGPUTextureFormat_R32Float                 = 0x0000000C,
    WGPUTextureFormat_R32Uint                  = 0x0000000D,
    WGPUTextureFormat_R32Sint                  = 0x0000000E,
    WGPUTextureFormat_RG16Uint                 = 0x0000000F,
    WGPUTextureFormat_RG16Sint                 = 0x00000010,
    WGPUTextureFormat_RG16Float                = 0x00000011,
    WGPUTextureFormat_RGBA8Unorm               = 0x00000012,
    WGPUTextureFormat_RGBA8UnormSrgb           = 0x00000013,
    WGPUTextureFormat_RGBA8Snorm               = 0x00000014,
    WGPUTextureFormat_RGBA8Uint                = 0x00000015,
    WGPUTextureFormat_RGBA8Sint                = 0x00000016,
    WGPUTextureFormat_BGRA8Unorm               = 0x00000017,
    WGPUTextureFormat_BGRA8UnormSrgb           = 0x00000018,
    WGPUTextureFormat_RGB10A2Uint              = 0x00000019,
    WGPUTextureFormat_RGB10A2Unorm             = 0x0000001A,
    WGPUTextureFormat_RG11B10Ufloat            = 0x0000001B,
    WGPUTextureFormat_RGB9E5Ufloat             = 0x0000001C,
    WGPUTextureFormat_RG32Float                = 0x0000001D,
    WGPUTextureFormat_RG32Uint                 = 0x0000001E,
    WGPUTextureFormat_RG32Sint                 = 0x0000001F,
    WGPUTextureFormat_RGBA16Uint               = 0x00000020,
    WGPUTextureFormat_RGBA16Sint               = 0x00000021,
    WGPUTextureFormat_RGBA16Float              = 0x00000022,
    WGPUTextureFormat_RGBA32Float              = 0x00000023,
    WGPUTextureFormat_RGBA32Uint               = 0x00000024,
    WGPUTextureFormat_RGBA32Sint               = 0x00000025,
    WGPUTextureFormat_Stencil8                 = 0x00000026,
    WGPUTextureFormat_Depth16Unorm             = 0x00000027,
    WGPUTextureFormat_Depth24Plus              = 0x00000028,
    WGPUTextureFormat_Depth24PlusStencil8      = 0x00000029,
    WGPUTextureFormat_Depth32Float             = 0x0000002A,
    WGPUTextureFormat_Depth32FloatStencil8     = 0x0000002B,
    WGPUTextureFormat_Force32                  = 0x7FFFFFFF
} WGPUTextureFormat;

typedef enum WGPUTextureDimension {
    WGPUTextureDimension_1D      = 0x00000000,
    WGPUTextureDimension_2D      = 0x00000001,
    WGPUTextureDimension_3D      = 0x00000002,
    WGPUTextureDimension_Force32 = 0x7FFFFFFF
} WGPUTextureDimension;

typedef enum WGPUAddressMode {
    WGPUAddressMode_Repeat       = 0x00000000,
    WGPUAddressMode_MirrorRepeat = 0x00000001,
    WGPUAddressMode_ClampToEdge  = 0x00000002,
    WGPUAddressMode_Force32      = 0x7FFFFFFF
} WGPUAddressMode;

typedef enum WGPUFilterMode {
    WGPUFilterMode_Nearest = 0x00000000,
    WGPUFilterMode_Linear  = 0x00000001,
    WGPUFilterMode_Force32 = 0x7FFFFFFF
} WGPUFilterMode;

typedef enum WGPUMipmapFilterMode {
    WGPUMipmapFilterMode_Nearest = 0x00000000,
    WGPUMipmapFilterMode_Linear  = 0x00000001,
    WGPUMipmapFilterMode_Force32 = 0x7FFFFFFF
} WGPUMipmapFilterMode;

typedef enum WGPUCompareFunction {
    WGPUCompareFunction_Undefined    = 0x00000000,
    WGPUCompareFunction_Never        = 0x00000001,
    WGPUCompareFunction_Less         = 0x00000002,
    WGPUCompareFunction_LessEqual    = 0x00000003,
    WGPUCompareFunction_Greater      = 0x00000004,
    WGPUCompareFunction_GreaterEqual = 0x00000005,
    WGPUCompareFunction_Equal        = 0x00000006,
    WGPUCompareFunction_NotEqual     = 0x00000007,
    WGPUCompareFunction_Always       = 0x00000008,
    WGPUCompareFunction_Force32      = 0x7FFFFFFF
} WGPUCompareFunction;

/* ── Flag enums (bit-set values combine with |) ─────────────
 * Every flag type is `WGPUFlags` (uint32_t) on the wire. The
 * `WGPUFooFlags` typedef aliases uint32_t; the `WGPUFoo` enum
 * defines the bit values.
 */
typedef enum WGPUBufferUsage {
    WGPUBufferUsage_None         = 0x00000000,
    WGPUBufferUsage_MapRead      = 0x00000001,
    WGPUBufferUsage_MapWrite     = 0x00000002,
    WGPUBufferUsage_CopySrc      = 0x00000004,
    WGPUBufferUsage_CopyDst      = 0x00000008,
    WGPUBufferUsage_Index        = 0x00000010,
    WGPUBufferUsage_Vertex       = 0x00000020,
    WGPUBufferUsage_Uniform      = 0x00000040,
    WGPUBufferUsage_Storage      = 0x00000080,
    WGPUBufferUsage_Indirect     = 0x00000100,
    WGPUBufferUsage_QueryResolve = 0x00000200,
    WGPUBufferUsage_Force32      = 0x7FFFFFFF
} WGPUBufferUsage;
typedef WGPUFlags WGPUBufferUsageFlags;

typedef enum WGPUMapMode {
    WGPUMapMode_None    = 0x00000000,
    WGPUMapMode_Read    = 0x00000001,
    WGPUMapMode_Write   = 0x00000002,
    WGPUMapMode_Force32 = 0x7FFFFFFF
} WGPUMapMode;
typedef WGPUFlags WGPUMapModeFlags;

typedef enum WGPUShaderStage {
    WGPUShaderStage_None     = 0x00000000,
    WGPUShaderStage_Vertex   = 0x00000001,
    WGPUShaderStage_Fragment = 0x00000002,
    WGPUShaderStage_Compute  = 0x00000004,
    WGPUShaderStage_Force32  = 0x7FFFFFFF
} WGPUShaderStage;
typedef WGPUFlags WGPUShaderStageFlags;

typedef enum WGPUTextureUsage {
    WGPUTextureUsage_None             = 0x00000000,
    WGPUTextureUsage_CopySrc          = 0x00000001,
    WGPUTextureUsage_CopyDst          = 0x00000002,
    WGPUTextureUsage_TextureBinding   = 0x00000004,
    WGPUTextureUsage_StorageBinding   = 0x00000008,
    WGPUTextureUsage_RenderAttachment = 0x00000010,
    WGPUTextureUsage_Force32          = 0x7FFFFFFF
} WGPUTextureUsage;
typedef WGPUFlags WGPUTextureUsageFlags;

/* ── Extent / origin ──────────────────────────────────────── */
typedef struct WGPUExtent3D {
    uint32_t width;
    uint32_t height;
    uint32_t depthOrArrayLayers;
} WGPUExtent3D;

typedef struct WGPUOrigin3D {
    uint32_t x;
    uint32_t y;
    uint32_t z;
} WGPUOrigin3D;

/* ── Adapter info (v0.9 8-field widened record) ────────────
 * `wgpuAdapterGetInfo` writes into a caller-owned struct of
 * this shape. The shim allocates owned copies of the four
 * `char const *` string fields via the cabi_realloc-returned
 * strings from the WIT record.
 */
typedef struct WGPUAdapterInfo {
    WGPUChainedStructOut *   nextInChain;
    char const *             vendor;
    char const *             architecture;
    char const *             device;
    char const *             description;
    WGPUBackendType          backendType;
    WGPUAdapterType          adapterType;
    uint32_t                 vendorID;
    uint32_t                 deviceID;
    /* Dawn-extension subgroup-size fields.  Extends the canonical
     * WebGPU AdapterInfo record so `reinterpret_cast<WGPUAdapterInfo*>(
     * cpp_info)` writes into these fields when the shim's
     * wgpuAdapterGetInfo populates them.  ggml-webgpu reads
     * `info.subgroupMinSize` / `info.subgroupMaxSize` and passes them
     * into `capabilities.min/max_subgroup_size`; a zero here trips
     * `integer divide by zero` in downstream kernel init.
     */
    uint32_t                 subgroupMinSize;
    uint32_t                 subgroupMaxSize;
} WGPUAdapterInfo;

/* ── Limits (v0.9 32-field record) ─────────────────────────
 * Written by `wgpuAdapterGetLimits` / `wgpuDeviceGetLimits`.
 * Field order matches the browser:webgpu@0.9.0 WIT `limits`
 * record. Every field is a natural boundary; the struct's
 * total sizeof is 128 bytes on a target where uint64_t aligns
 * to 8.
 */
typedef struct WGPULimits {
    uint32_t maxTextureDimension1D;
    uint32_t maxTextureDimension2D;
    uint32_t maxTextureDimension3D;
    uint32_t maxTextureArrayLayers;
    uint32_t maxBindGroups;
    uint32_t maxBindGroupsPlusVertexBuffers;
    uint32_t maxBindingsPerBindGroup;
    uint32_t maxDynamicUniformBuffersPerPipelineLayout;
    uint32_t maxDynamicStorageBuffersPerPipelineLayout;
    uint32_t maxSampledTexturesPerShaderStage;
    uint32_t maxSamplersPerShaderStage;
    uint32_t maxStorageBuffersPerShaderStage;
    uint32_t maxStorageTexturesPerShaderStage;
    uint32_t maxUniformBuffersPerShaderStage;
    uint64_t maxUniformBufferBindingSize;
    uint64_t maxStorageBufferBindingSize;
    uint32_t minUniformBufferOffsetAlignment;
    uint32_t minStorageBufferOffsetAlignment;
    uint32_t maxVertexBuffers;
    uint64_t maxBufferSize;
    uint32_t maxVertexAttributes;
    uint32_t maxVertexBufferArrayStride;
    /* WIT record `limits` at browser:webgpu@0.9.0 dropped the
     * now-deprecated `maxInterStageShaderComponents` field and
     * kept only `maxInterStageShaderVariables`.  Field order
     * here must match the WIT byte-for-byte because the shim's
     * adapter_get_limits_impl transmutes wit-bindgen's Limits
     * into this struct via reinterpret_cast on the C++ side.
     * A stray `Components` field between `Stride` and
     * `Variables` shifts every subsequent field by one u32,
     * silently miscasting `maxComputeWorkgroupsPerDimension`
     * -> reading the WIT's `maxImmediateSize` (0 on Metal) and
     * tripping `integer divide by zero` in ggml-webgpu's kernel
     * init.
     */
    uint32_t maxInterStageShaderVariables;
    uint32_t maxColorAttachments;
    uint32_t maxColorAttachmentBytesPerSample;
    uint32_t maxComputeWorkgroupStorageSize;
    uint32_t maxComputeInvocationsPerWorkgroup;
    uint32_t maxComputeWorkgroupSizeX;
    uint32_t maxComputeWorkgroupSizeY;
    uint32_t maxComputeWorkgroupSizeZ;
    uint32_t maxComputeWorkgroupsPerDimension;
    /* v0.9-added final u32: largest supported push-constant /
     * immediate byte block.  Zero on adapters that don't
     * support it (Metal / current wgpu-rs); non-zero on Vulkan
     * / DX12 when wgpu wires the query.
     */
    uint32_t maxImmediateSize;
} WGPULimits;

typedef struct WGPURequiredLimits {
    WGPUChainedStruct const * nextInChain;
    WGPULimits                limits;
} WGPURequiredLimits;

typedef struct WGPUSupportedLimits {
    WGPUChainedStructOut * nextInChain;
    WGPULimits             limits;
} WGPUSupportedLimits;

/* ── Descriptor: RequestAdapter / RequestDevice ─────────── */
typedef struct WGPURequestAdapterOptions {
    WGPUChainedStruct const * nextInChain;
    WGPUSurface               compatibleSurface;
    WGPUPowerPreference       powerPreference;
    WGPUBackendType           backendType;
    WGPUBool                  forceFallbackAdapter;
} WGPURequestAdapterOptions;

typedef struct WGPUQueueDescriptor {
    WGPUChainedStruct const * nextInChain;
    char const *              label;
} WGPUQueueDescriptor;

typedef struct WGPUDeviceDescriptor {
    WGPUChainedStruct const *      nextInChain;
    char const *                   label;
    size_t                         requiredFeatureCount;
    WGPUFeatureName const *        requiredFeatures;
    WGPURequiredLimits const *     requiredLimits;
    WGPUQueueDescriptor            defaultQueue;
} WGPUDeviceDescriptor;

/* ── Descriptor: Buffer ─────────────────────────────────── */
typedef struct WGPUBufferDescriptor {
    WGPUChainedStruct const * nextInChain;
    char const *              label;
    WGPUBufferUsageFlags      usage;
    uint64_t                  size;
    WGPUBool                  mappedAtCreation;
} WGPUBufferDescriptor;

/* ── Descriptor: Shader module + chained WGSL source ───── */
typedef struct WGPUShaderModuleWGSLDescriptor {
    WGPUChainedStruct chain;  /* sType = WGPUSType_ShaderSourceWGSL */
    char const *      code;
} WGPUShaderModuleWGSLDescriptor;

/* Modern alias name used by wgpu::ShaderSourceWGSL / Dawn. */
typedef WGPUShaderModuleWGSLDescriptor WGPUShaderSourceWGSL;

typedef struct WGPUShaderModuleDescriptor {
    WGPUChainedStruct const * nextInChain;
    char const *              label;
    /* SPIR-V and GLSL source variants have been removed from
     * the spec; only WGSL is supported. Reach that source
     * via the `nextInChain` link (WGPUShaderModuleWGSLDescriptor
     * or WGPUShaderSourceWGSL). */
} WGPUShaderModuleDescriptor;

/* ── Descriptor: Programmable stage + constants ─────────── */
typedef struct WGPUConstantEntry {
    WGPUChainedStruct const * nextInChain;
    char const *              key;
    double                    value;
} WGPUConstantEntry;

typedef struct WGPUProgrammableStageDescriptor {
    WGPUChainedStruct const * nextInChain;
    WGPUShaderModule          module;
    char const *              entryPoint;
    size_t                    constantCount;
    WGPUConstantEntry const * constants;
} WGPUProgrammableStageDescriptor;

typedef struct WGPUComputePipelineDescriptor {
    WGPUChainedStruct const *        nextInChain;
    char const *                     label;
    WGPUPipelineLayout               layout;  /* NULL = auto */
    WGPUProgrammableStageDescriptor  compute;
} WGPUComputePipelineDescriptor;

/* ── Descriptor: Bind-group + entries ───────────────────── */
typedef struct WGPUBindGroupEntry {
    WGPUChainedStruct const * nextInChain;
    uint32_t                  binding;
    WGPUBuffer                buffer;   /* one of {buffer, sampler, textureView} */
    uint64_t                  offset;
    uint64_t                  size;
    WGPUSampler               sampler;
    WGPUTextureView           textureView;
} WGPUBindGroupEntry;

typedef struct WGPUBindGroupDescriptor {
    WGPUChainedStruct const *  nextInChain;
    char const *               label;
    WGPUBindGroupLayout        layout;
    size_t                     entryCount;
    WGPUBindGroupEntry const * entries;
} WGPUBindGroupDescriptor;

/* ── Descriptor: Bind-group-layout + entries + kind ─────── */
typedef struct WGPUBufferBindingLayout {
    WGPUChainedStruct const * nextInChain;
    WGPUBufferBindingType     type;
    WGPUBool                  hasDynamicOffset;
    uint64_t                  minBindingSize;
} WGPUBufferBindingLayout;

typedef struct WGPUSamplerBindingLayout {
    WGPUChainedStruct const * nextInChain;
    WGPUSamplerBindingType    type;
} WGPUSamplerBindingLayout;

typedef struct WGPUTextureBindingLayout {
    WGPUChainedStruct const * nextInChain;
    WGPUTextureSampleType     sampleType;
    WGPUTextureViewDimension  viewDimension;
    WGPUBool                  multisampled;
} WGPUTextureBindingLayout;

typedef struct WGPUStorageTextureBindingLayout {
    WGPUChainedStruct const * nextInChain;
    WGPUStorageTextureAccess  access;
    WGPUTextureFormat         format;
    WGPUTextureViewDimension  viewDimension;
} WGPUStorageTextureBindingLayout;

typedef struct WGPUBindGroupLayoutEntry {
    WGPUChainedStruct const *       nextInChain;
    uint32_t                        binding;
    WGPUShaderStageFlags            visibility;
    WGPUBufferBindingLayout         buffer;
    WGPUSamplerBindingLayout        sampler;
    WGPUTextureBindingLayout        texture;
    WGPUStorageTextureBindingLayout storageTexture;
} WGPUBindGroupLayoutEntry;

typedef struct WGPUBindGroupLayoutDescriptor {
    WGPUChainedStruct const *        nextInChain;
    char const *                     label;
    size_t                           entryCount;
    WGPUBindGroupLayoutEntry const * entries;
} WGPUBindGroupLayoutDescriptor;

/* ── Descriptor: Pipeline-layout ────────────────────────── */
typedef struct WGPUPipelineLayoutDescriptor {
    WGPUChainedStruct const *   nextInChain;
    char const *                label;
    size_t                      bindGroupLayoutCount;
    WGPUBindGroupLayout const * bindGroupLayouts;
} WGPUPipelineLayoutDescriptor;

/* ── Descriptor: Command encoder / buffer / compute pass ── */
typedef struct WGPUCommandEncoderDescriptor {
    WGPUChainedStruct const * nextInChain;
    char const *              label;
} WGPUCommandEncoderDescriptor;

typedef struct WGPUCommandBufferDescriptor {
    WGPUChainedStruct const * nextInChain;
    char const *              label;
} WGPUCommandBufferDescriptor;

typedef struct WGPUComputePassTimestampWrites {
    WGPUQuerySet querySet;
    uint32_t     beginningOfPassWriteIndex;
    uint32_t     endOfPassWriteIndex;
} WGPUComputePassTimestampWrites;

typedef struct WGPUComputePassDescriptor {
    WGPUChainedStruct const *              nextInChain;
    char const *                           label;
    WGPUComputePassTimestampWrites const * timestampWrites;
} WGPUComputePassDescriptor;

/* ── Descriptor: Sampler / Texture / TextureView ────────── */
typedef struct WGPUSamplerDescriptor {
    WGPUChainedStruct const * nextInChain;
    char const *              label;
    WGPUAddressMode           addressModeU;
    WGPUAddressMode           addressModeV;
    WGPUAddressMode           addressModeW;
    WGPUFilterMode            magFilter;
    WGPUFilterMode            minFilter;
    WGPUMipmapFilterMode      mipmapFilter;
    float                     lodMinClamp;
    float                     lodMaxClamp;
    WGPUCompareFunction       compare;
    uint16_t                  maxAnisotropy;
} WGPUSamplerDescriptor;

typedef struct WGPUTextureDescriptor {
    WGPUChainedStruct const * nextInChain;
    char const *              label;
    WGPUTextureUsageFlags     usage;
    WGPUTextureDimension      dimension;
    WGPUExtent3D              size;
    WGPUTextureFormat         format;
    uint32_t                  mipLevelCount;
    uint32_t                  sampleCount;
    size_t                    viewFormatCount;
    WGPUTextureFormat const * viewFormats;
} WGPUTextureDescriptor;

typedef struct WGPUTextureViewDescriptor {
    WGPUChainedStruct const * nextInChain;
    char const *              label;
    WGPUTextureFormat         format;
    WGPUTextureViewDimension  dimension;
    uint32_t                  baseMipLevel;
    uint32_t                  mipLevelCount;
    uint32_t                  baseArrayLayer;
    uint32_t                  arrayLayerCount;
    WGPUTextureUsageFlags     aspect;
} WGPUTextureViewDescriptor;

/* ── Callback typedefs (asynchronous entry points) ──────── */
typedef void (*WGPURequestAdapterCallback)(
    WGPURequestAdapterStatus status,
    WGPUAdapter              adapter,
    char const *             message,
    void *                   userdata);

typedef void (*WGPURequestDeviceCallback)(
    WGPURequestDeviceStatus status,
    WGPUDevice              device,
    char const *            message,
    void *                  userdata);

typedef void (*WGPUBufferMapAsyncCallback)(
    WGPUBufferMapAsyncStatus status,
    void *                   userdata);

typedef void (*WGPUQueueWorkDoneCallback)(
    WGPUQueueWorkDoneStatus status,
    void *                  userdata);

typedef void (*WGPUCreateComputePipelineAsyncCallback)(
    WGPUCreatePipelineAsyncStatus status,
    WGPUComputePipeline           pipeline,
    char const *                  message,
    void *                        userdata);

typedef void (*WGPUErrorCallback)(
    WGPUErrorType type,
    char const *  message,
    void *        userdata);

typedef void (*WGPUPopErrorScopeCallback)(
    WGPUErrorType status,
    WGPUErrorType type,
    char const *  message,
    void *        userdata);

/* ── Function prototypes ─────────────────────────────────── */

WGPU_EXPORT uint32_t wgpuGetVersion(void);

WGPU_EXPORT WGPUInstance wgpuCreateInstance(WGPUChainedStruct const * descriptor);
WGPU_EXPORT void wgpuInstanceReference(WGPUInstance instance);
WGPU_EXPORT void wgpuInstanceRelease(WGPUInstance instance);
WGPU_EXPORT void wgpuInstanceRequestAdapter(
    WGPUInstance                       instance,
    WGPURequestAdapterOptions const *  options,
    WGPURequestAdapterCallback         callback,
    void *                             userdata);

WGPU_EXPORT void wgpuAdapterReference(WGPUAdapter adapter);
WGPU_EXPORT void wgpuAdapterRelease(WGPUAdapter adapter);
WGPU_EXPORT void wgpuAdapterRequestDevice(
    WGPUAdapter                      adapter,
    WGPUDeviceDescriptor const *     descriptor,
    WGPURequestDeviceCallback        callback,
    void *                           userdata);
WGPU_EXPORT void wgpuAdapterGetInfo(WGPUAdapter adapter, WGPUAdapterInfo * info);
WGPU_EXPORT WGPUBool wgpuAdapterGetLimits(WGPUAdapter adapter, WGPUSupportedLimits * limits);
WGPU_EXPORT WGPUBool wgpuAdapterHasFeature(WGPUAdapter adapter, WGPUFeatureName feature);

WGPU_EXPORT void wgpuDeviceReference(WGPUDevice device);
WGPU_EXPORT void wgpuDeviceRelease(WGPUDevice device);
WGPU_EXPORT WGPUQueue wgpuDeviceGetQueue(WGPUDevice device);
WGPU_EXPORT WGPUBool wgpuDeviceGetLimits(WGPUDevice device, WGPUSupportedLimits * limits);
WGPU_EXPORT WGPUBool wgpuDeviceHasFeature(WGPUDevice device, WGPUFeatureName feature);
WGPU_EXPORT WGPUBool wgpuDevicePoll(
    WGPUDevice   device,
    WGPUBool     wait,
    void const * wrappedSubmissionIndex);
WGPU_EXPORT WGPUBuffer wgpuDeviceCreateBuffer(WGPUDevice device, WGPUBufferDescriptor const * descriptor);
WGPU_EXPORT WGPUShaderModule wgpuDeviceCreateShaderModule(
    WGPUDevice                          device,
    WGPUShaderModuleDescriptor const *  descriptor);
WGPU_EXPORT WGPUComputePipeline wgpuDeviceCreateComputePipeline(
    WGPUDevice                            device,
    WGPUComputePipelineDescriptor const * descriptor);
WGPU_EXPORT void wgpuDeviceCreateComputePipelineAsync(
    WGPUDevice                              device,
    WGPUComputePipelineDescriptor const *   descriptor,
    WGPUCreateComputePipelineAsyncCallback  callback,
    void *                                  userdata);
WGPU_EXPORT WGPUBindGroup wgpuDeviceCreateBindGroup(
    WGPUDevice                        device,
    WGPUBindGroupDescriptor const *   descriptor);
WGPU_EXPORT WGPUBindGroupLayout wgpuDeviceCreateBindGroupLayout(
    WGPUDevice                              device,
    WGPUBindGroupLayoutDescriptor const *   descriptor);
WGPU_EXPORT WGPUPipelineLayout wgpuDeviceCreatePipelineLayout(
    WGPUDevice                             device,
    WGPUPipelineLayoutDescriptor const *   descriptor);
WGPU_EXPORT WGPUCommandEncoder wgpuDeviceCreateCommandEncoder(
    WGPUDevice                             device,
    WGPUCommandEncoderDescriptor const *   descriptor);
WGPU_EXPORT void wgpuDeviceSetLabel(WGPUDevice device, char const * label);
WGPU_EXPORT void wgpuDeviceSetUncapturedErrorCallback(
    WGPUDevice        device,
    WGPUErrorCallback callback,
    void *            userdata);
WGPU_EXPORT void wgpuDevicePushErrorScope(WGPUDevice device, WGPUErrorFilter filter);
WGPU_EXPORT void wgpuDevicePopErrorScope(
    WGPUDevice                device,
    WGPUPopErrorScopeCallback callback,
    void *                    userdata);

WGPU_EXPORT void wgpuQueueReference(WGPUQueue queue);
WGPU_EXPORT void wgpuQueueRelease(WGPUQueue queue);
WGPU_EXPORT void wgpuQueueSubmit(WGPUQueue queue, size_t commandCount, WGPUCommandBuffer const * commands);
WGPU_EXPORT void wgpuQueueWriteBuffer(
    WGPUQueue    queue,
    WGPUBuffer   buffer,
    uint64_t     bufferOffset,
    void const * data,
    size_t       size);
WGPU_EXPORT void wgpuQueueOnSubmittedWorkDone(
    WGPUQueue                 queue,
    WGPUQueueWorkDoneCallback callback,
    void *                    userdata);
WGPU_EXPORT void wgpuQueueSetLabel(WGPUQueue queue, char const * label);

WGPU_EXPORT void wgpuBufferReference(WGPUBuffer buffer);
WGPU_EXPORT void wgpuBufferRelease(WGPUBuffer buffer);
WGPU_EXPORT uint64_t wgpuBufferGetSize(WGPUBuffer buffer);
WGPU_EXPORT uint32_t wgpuBufferGetUsage(WGPUBuffer buffer);
WGPU_EXPORT WGPUBufferMapState wgpuBufferGetMapState(WGPUBuffer buffer);
WGPU_EXPORT void wgpuBufferMapAsync(
    WGPUBuffer                 buffer,
    WGPUMapModeFlags           mode,
    size_t                     offset,
    size_t                     size,
    WGPUBufferMapAsyncCallback callback,
    void *                     userdata);
WGPU_EXPORT void * wgpuBufferGetMappedRange(WGPUBuffer buffer, size_t offset, size_t size);
WGPU_EXPORT void const * wgpuBufferGetConstMappedRange(WGPUBuffer buffer, size_t offset, size_t size);
WGPU_EXPORT void wgpuBufferUnmap(WGPUBuffer buffer);
WGPU_EXPORT void wgpuBufferDestroy(WGPUBuffer buffer);
WGPU_EXPORT void wgpuBufferSetLabel(WGPUBuffer buffer, char const * label);

WGPU_EXPORT void wgpuCommandEncoderReference(WGPUCommandEncoder encoder);
WGPU_EXPORT void wgpuCommandEncoderRelease(WGPUCommandEncoder encoder);
WGPU_EXPORT WGPUComputePassEncoder wgpuCommandEncoderBeginComputePass(
    WGPUCommandEncoder                    encoder,
    WGPUComputePassDescriptor const *     descriptor);
WGPU_EXPORT void wgpuCommandEncoderCopyBufferToBuffer(
    WGPUCommandEncoder encoder,
    WGPUBuffer         source,
    uint64_t           sourceOffset,
    WGPUBuffer         destination,
    uint64_t           destinationOffset,
    uint64_t           size);
WGPU_EXPORT WGPUCommandBuffer wgpuCommandEncoderFinish(
    WGPUCommandEncoder                    encoder,
    WGPUCommandBufferDescriptor const *   descriptor);
WGPU_EXPORT void wgpuCommandEncoderPushDebugGroup(WGPUCommandEncoder encoder, char const * groupLabel);
WGPU_EXPORT void wgpuCommandEncoderPopDebugGroup(WGPUCommandEncoder encoder);
WGPU_EXPORT void wgpuCommandEncoderSetLabel(WGPUCommandEncoder encoder, char const * label);

WGPU_EXPORT void wgpuCommandBufferReference(WGPUCommandBuffer cmdbuf);
WGPU_EXPORT void wgpuCommandBufferRelease(WGPUCommandBuffer cmdbuf);
WGPU_EXPORT void wgpuCommandBufferSetLabel(WGPUCommandBuffer cmdbuf, char const * label);

WGPU_EXPORT void wgpuComputePassEncoderReference(WGPUComputePassEncoder pass);
WGPU_EXPORT void wgpuComputePassEncoderRelease(WGPUComputePassEncoder pass);
WGPU_EXPORT void wgpuComputePassEncoderSetPipeline(
    WGPUComputePassEncoder pass,
    WGPUComputePipeline    pipeline);
WGPU_EXPORT void wgpuComputePassEncoderSetBindGroup(
    WGPUComputePassEncoder pass,
    uint32_t               groupIndex,
    WGPUBindGroup          group,
    size_t                 dynamicOffsetCount,
    uint32_t const *       dynamicOffsets);
WGPU_EXPORT void wgpuComputePassEncoderDispatchWorkgroups(
    WGPUComputePassEncoder pass,
    uint32_t               x,
    uint32_t               y,
    uint32_t               z);
WGPU_EXPORT void wgpuComputePassEncoderDispatchWorkgroupsIndirect(
    WGPUComputePassEncoder pass,
    WGPUBuffer             indirectBuffer,
    uint64_t               indirectOffset);
WGPU_EXPORT void wgpuComputePassEncoderEnd(WGPUComputePassEncoder pass);
WGPU_EXPORT void wgpuComputePassEncoderPushDebugGroup(
    WGPUComputePassEncoder pass,
    char const *           label);
WGPU_EXPORT void wgpuComputePassEncoderPopDebugGroup(WGPUComputePassEncoder pass);
WGPU_EXPORT void wgpuComputePassEncoderWriteTimestamp(
    WGPUComputePassEncoder pass,
    WGPUQuerySet           querySet,
    uint32_t               queryIndex);

WGPU_EXPORT void wgpuShaderModuleReference(WGPUShaderModule module);
WGPU_EXPORT void wgpuShaderModuleRelease(WGPUShaderModule module);
WGPU_EXPORT void wgpuShaderModuleSetLabel(WGPUShaderModule module, char const * label);
WGPU_EXPORT void wgpuShaderModuleGetCompilationInfo(
    WGPUShaderModule module,
    void const *     callback,
    void *           userdata);

WGPU_EXPORT void wgpuComputePipelineReference(WGPUComputePipeline pipeline);
WGPU_EXPORT void wgpuComputePipelineRelease(WGPUComputePipeline pipeline);
WGPU_EXPORT WGPUBindGroupLayout wgpuComputePipelineGetBindGroupLayout(
    WGPUComputePipeline pipeline,
    uint32_t            groupIndex);
WGPU_EXPORT void wgpuComputePipelineSetLabel(
    WGPUComputePipeline pipeline,
    char const *        label);

WGPU_EXPORT void wgpuBindGroupReference(WGPUBindGroup bg);
WGPU_EXPORT void wgpuBindGroupRelease(WGPUBindGroup bg);
WGPU_EXPORT void wgpuBindGroupSetLabel(WGPUBindGroup bg, char const * label);

WGPU_EXPORT void wgpuBindGroupLayoutReference(WGPUBindGroupLayout bgl);
WGPU_EXPORT void wgpuBindGroupLayoutRelease(WGPUBindGroupLayout bgl);
WGPU_EXPORT void wgpuBindGroupLayoutSetLabel(WGPUBindGroupLayout bgl, char const * label);

WGPU_EXPORT void wgpuPipelineLayoutReference(WGPUPipelineLayout pl);
WGPU_EXPORT void wgpuPipelineLayoutRelease(WGPUPipelineLayout pl);
WGPU_EXPORT void wgpuPipelineLayoutSetLabel(WGPUPipelineLayout pl, char const * label);

WGPU_EXPORT void wgpuSamplerReference(WGPUSampler sampler);
WGPU_EXPORT void wgpuSamplerRelease(WGPUSampler sampler);

WGPU_EXPORT void wgpuTextureReference(WGPUTexture texture);
WGPU_EXPORT void wgpuTextureRelease(WGPUTexture texture);
WGPU_EXPORT void wgpuTextureDestroy(WGPUTexture texture);

WGPU_EXPORT void wgpuTextureViewReference(WGPUTextureView view);
WGPU_EXPORT void wgpuTextureViewRelease(WGPUTextureView view);

/* ── QuerySet (browser:webgpu-ext/timestamp-queries) ────── */

typedef struct WGPUQuerySetDescriptor {
    WGPUChainedStruct const * nextInChain;
    char const *              label;
    uint32_t                  type;   /* WGPUQueryType wire form */
    uint32_t                  count;
} WGPUQuerySetDescriptor;

WGPU_EXPORT void wgpuQuerySetReference(WGPUQuerySet qset);
WGPU_EXPORT void wgpuQuerySetRelease(WGPUQuerySet qset);
WGPU_EXPORT uint32_t wgpuQuerySetGetCount(WGPUQuerySet qset);

WGPU_EXPORT WGPUQuerySet wgpuDeviceCreateQuerySet(
    WGPUDevice                       device,
    WGPUQuerySetDescriptor const *   descriptor);

WGPU_EXPORT void wgpuCommandEncoderResolveQuerySet(
    WGPUCommandEncoder encoder,
    WGPUQuerySet       querySet,
    uint32_t           firstQuery,
    uint32_t           queryCount,
    WGPUBuffer         destination,
    uint64_t           destinationOffset);

/* Instance-descriptor typedef — the mainline wire form takes
 * a `WGPUChainedStruct const *`, but Dawn's C++ wrapper carries
 * a full record with `nextInChain` + capabilities bits. The
 * shim treats them as ABI-compatible: the caller casts a
 * `WGPUInstanceDescriptor const *` down to
 * `WGPUChainedStruct const *` (the first field IS the chained
 * pointer) and `wgpuCreateInstance` reads only that field. */
typedef struct WGPUInstanceDescriptor {
    WGPUChainedStruct const * nextInChain;
    /* Dawn extensions (feature bitmap, wait-any config, ...)
     * chain in through `nextInChain`; no first-class fields yet. */
} WGPUInstanceDescriptor;

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* WEBGPU_H_ */
