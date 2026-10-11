/**
 * @file webgpu_cpp.h
 * @brief C++ RAII wrapper over the shim's C WebGPU surface.
 *
 * Purpose: `ggml-webgpu.cpp` upstream (llama.cpp) uses Dawn's
 * `<webgpu/webgpu_cpp.h>` throughout — every device, buffer,
 * pipeline, encoder is a `wgpu::Foo` C++ class. That header
 * doesn't ship in our tree (Dawn / emdawnwebgpu is the usual
 * source, both incompatible with wasm32-wasip2). This file is
 * the caller-supplied companion the `GGML_WEBGPU_HEADER_ONLY`
 * CMake branch on llama.cpp expects: it wraps our own
 * `WGPU*` opaque handles into the `wgpu::Foo` RAII types
 * ggml-webgpu.cpp reaches for.
 *
 * Scope: the surface `ggml-webgpu.cpp` actually consumes.
 * The full Dawn `webgpu_cpp.h` is thousands of lines; we
 * carry the specific subset that appears in ggml-webgpu's
 * ~4600 lines. Anything not exercised there is out of scope
 * — extend as needed when new callers land.
 *
 * Design:
 *
 *  * RAII types wrap a single `WGPU*` handle. Destructor calls
 *    `wgpu*Release`; copy ctor / assign call `wgpu*Reference`;
 *    move ctor / assign transfer without a refcount touch.
 *    `Get()` returns the raw C handle. Implicit `operator
 *    bool()` reports whether the handle is non-null.
 *  * Descriptors are POD C++ structs whose layout matches
 *    their C counterpart byte-for-byte; a `reinterpret_cast<
 *    WGPUFooDescriptor const *>(&cpp_desc)` is safe.
 *  * Enum classes match the underlying WGPU* wire values
 *    exactly — `static_cast<WGPUXxx>(cpp_enum)` round-trips.
 *  * Bitmask enums (BufferUsage, ShaderStage, MapMode, ...)
 *    get operator | / & / ~ / == / != overloads via a small
 *    template helper.
 *  * Dawn-specific descriptors that ggml-webgpu.cpp probes but
 *    the shim doesn't route through WIT (DawnTogglesDescriptor,
 *    subgroup-matrix property records) are declared as inert
 *    POD types so the compile succeeds; runtime side is a
 *    no-op per the caller's feature-detect guard.
 *
 * License: MIT OR Apache-2.0 (matches the crate).
 */

#ifndef WEBGPU_CPP_H_
#define WEBGPU_CPP_H_

#include "webgpu.h"

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <functional>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>

namespace wgpu {

// ── Bitmask helper ──────────────────────────────────────────
//
// Enum classes intended as OR-able flag sets inherit through
// a `WGPU_ENABLE_BITMASK_OPS` macro; the operators below give
// each such enum `|`, `&`, `~`, `^` plus a `bool` truthiness
// check ("any bit set").

template <typename E>
struct is_wgpu_bitmask : std::false_type {};

#define WGPU_ENABLE_BITMASK_OPS(E)                                                     \
    template <>                                                                        \
    struct is_wgpu_bitmask<E> : std::true_type {};                                     \
    inline constexpr E operator|(E a, E b) {                                            \
        using U = std::underlying_type_t<E>;                                            \
        return static_cast<E>(static_cast<U>(a) | static_cast<U>(b));                   \
    }                                                                                   \
    inline constexpr E operator&(E a, E b) {                                            \
        using U = std::underlying_type_t<E>;                                            \
        return static_cast<E>(static_cast<U>(a) & static_cast<U>(b));                   \
    }                                                                                   \
    inline constexpr E operator^(E a, E b) {                                            \
        using U = std::underlying_type_t<E>;                                            \
        return static_cast<E>(static_cast<U>(a) ^ static_cast<U>(b));                   \
    }                                                                                   \
    inline constexpr E operator~(E a) {                                                 \
        using U = std::underlying_type_t<E>;                                            \
        return static_cast<E>(~static_cast<U>(a));                                      \
    }                                                                                   \
    inline constexpr E & operator|=(E & a, E b) { return a = a | b; }                   \
    inline constexpr E & operator&=(E & a, E b) { return a = a & b; }                   \
    inline constexpr E & operator^=(E & a, E b) { return a = a ^ b; }                   \
    inline constexpr bool operator!(E a) {                                              \
        using U = std::underlying_type_t<E>;                                            \
        return static_cast<U>(a) == 0;                                                  \
    }

// ── StringView ──────────────────────────────────────────────
//
// Dawn's `wgpu::StringView` is `{ const char * data; size_t
// length; }`. Our C header still passes bare `const char *` for
// labels (the pre-StringView shape); the C++ side wraps that
// so callers reaching for `.c_str()` / `.data()` still work.

struct StringView {
    const char * data;
    size_t       length;

    StringView() : data(nullptr), length(0) {}
    StringView(const char * s) : data(s), length(s ? std::strlen(s) : 0) {}
    StringView(const char * s, size_t n) : data(s), length(n) {}
    StringView(const std::string & s) : data(s.c_str()), length(s.size()) {}
    StringView(std::string_view v) : data(v.data()), length(v.size()) {}

    const char * c_str() const { return data ? data : ""; }
    bool empty() const { return length == 0; }
    size_t size() const { return length; }

    // Conversions to std::string / std::string_view so calls like
    // `std::string s(message)` work when `message` is a StringView.
    // The `data` pointer may be null (empty label) — normalize to
    // an empty string in that case.
    operator std::string() const {
        return data ? std::string(data, length) : std::string();
    }
    operator std::string_view() const {
        return data ? std::string_view(data, length) : std::string_view();
    }
};

// ── Enums ───────────────────────────────────────────────────
//
// Every enum's wire value MUST match its WGPU* counterpart so
// static_cast is a no-op at the ABI boundary.

enum class RequestAdapterStatus : uint32_t {
    Success       = 0,
    Unavailable   = 1,
    Error         = 2,
    Unknown       = 3,
};

enum class RequestDeviceStatus : uint32_t {
    Success = 0,
    Error   = 1,
    Unknown = 2,
};

enum class MapAsyncStatus : uint32_t {
    Success           = 0,
    ValidationError   = 1,
    Unknown           = 2,
    DeviceLost        = 3,
    DestroyedBeforeCallback = 4,
    UnmappedBeforeCallback  = 5,
    MappingAlreadyPending   = 6,
    OffsetOutOfRange        = 7,
    SizeOutOfRange          = 8,
    Error                   = 9,
};

enum class QueueWorkDoneStatus : uint32_t {
    Success    = 0,
    Error      = 1,
    Unknown    = 2,
    DeviceLost = 3,
};

enum class ErrorType : uint32_t {
    NoError     = 0,
    Validation  = 1,
    OutOfMemory = 2,
    Internal    = 3,
    Unknown     = 4,
    DeviceLost  = 5,
};

enum class ErrorFilter : uint32_t {
    Validation  = 0,
    OutOfMemory = 1,
    Internal    = 2,
};

enum class DeviceLostReason : uint32_t {
    Undefined   = 0,
    Destroyed   = 1,
    Unknown     = 2,
    FailedCreation = 3,
};

enum class CallbackMode : uint32_t {
    WaitAnyOnly       = 1,
    AllowProcessEvents = 2,
    AllowSpontaneous  = 3,
};

enum class WaitStatus : uint32_t {
    Success                            = 0,
    TimedOut                           = 1,
    UnsupportedTimeout                 = 2,
    UnsupportedCount                   = 3,
    UnsupportedMixedSources            = 4,
    Unknown                            = 5,
    Error                              = 6,
};

enum class FeatureName : uint32_t {
    Undefined                            = 0,
    DepthClipControl                     = 1,
    Depth32FloatStencil8                 = 2,
    TimestampQuery                       = 3,
    TextureCompressionBC                 = 4,
    TextureCompressionETC2               = 5,
    TextureCompressionASTC               = 6,
    IndirectFirstInstance                = 7,
    ShaderF16                            = 8,
    RG11B10UfloatRenderable              = 9,
    BGRA8UnormStorage                    = 10,
    Float32Filterable                    = 11,
    Subgroups                            = 12,
    ImplicitDeviceSynchronization        = 13,
    ChromiumExperimentalSubgroupMatrix   = 14,
};

enum class InstanceFeatureName : uint32_t {
    Undefined     = 0,
    TimedWaitAny  = 1,
};

enum class WGSLLanguageFeatureName : uint32_t {
    Undefined                       = 0,
    Packed4x8IntegerDotProduct      = 1,
    UnrestrictedPointerParameters   = 2,
    PointerCompositeAccess          = 3,
    ReadonlyAndReadwriteStorageTextures = 4,
    SizedBindingArray               = 5,
    ChromiumTestingUnimplemented    = 6,
};

enum class BufferUsage : uint32_t {
    None         = 0x00000000,
    MapRead      = 0x00000001,
    MapWrite     = 0x00000002,
    CopySrc      = 0x00000004,
    CopyDst      = 0x00000008,
    Index        = 0x00000010,
    Vertex       = 0x00000020,
    Uniform      = 0x00000040,
    Storage      = 0x00000080,
    Indirect     = 0x00000100,
    QueryResolve = 0x00000200,
};
WGPU_ENABLE_BITMASK_OPS(BufferUsage)

enum class MapMode : uint32_t {
    None  = 0x00000000,
    Read  = 0x00000001,
    Write = 0x00000002,
};
WGPU_ENABLE_BITMASK_OPS(MapMode)

enum class ShaderStage : uint32_t {
    None     = 0x00000000,
    Vertex   = 0x00000001,
    Fragment = 0x00000002,
    Compute  = 0x00000004,
};
WGPU_ENABLE_BITMASK_OPS(ShaderStage)

enum class QueryType : uint32_t {
    Occlusion = 0,
    Timestamp = 1,
};

enum class BackendType : uint32_t {
    Undefined = 0,
    Null      = 1,
    WebGPU    = 2,
    D3D11     = 3,
    D3D12     = 4,
    Metal     = 5,
    Vulkan    = 6,
    OpenGL    = 7,
    OpenGLES  = 8,
};

enum class AdapterType : uint32_t {
    DiscreteGPU   = 0,
    IntegratedGPU = 1,
    CPU           = 2,
    Unknown       = 3,
};

enum class PowerPreference : uint32_t {
    Undefined      = 0,
    LowPower       = 1,
    HighPerformance = 2,
};

enum class BufferBindingType : uint32_t {
    Undefined       = 0,
    Uniform         = 1,
    Storage         = 2,
    ReadOnlyStorage = 3,
};

enum class SubgroupMatrixComponentType : uint32_t {
    F32 = 0,
    F16 = 1,
    U32 = 2,
    I32 = 3,
    U8  = 4,
    I8  = 5,
};

// ── SType ───────────────────────────────────────────────────

enum class SType : uint32_t {
    Invalid                   = 0,
    ShaderModuleWGSLDescriptor = 6,
    ShaderSourceWGSL          = 6,
};

// Chained struct — appears in every descriptor's nextInChain
// list. Layout matches WGPUChainedStruct byte for byte.
struct ChainedStruct {
    const ChainedStruct * next    = nullptr;
    SType                 sType   = SType::Invalid;
};

// ── Future / async completion (minimal) ─────────────────────
//
// WebGPU v0.9 introduced a Future-based async API. Dawn's C++
// wrapper wraps every async C entry point in a template method
// that takes a `CallbackMode` plus a caller-supplied callable
// (a lambda, typically capturing local state) and returns a
// `Future` the caller pairs with an `Instance::WaitAny(future,
// timeout)` block-until-complete.
//
// Our shim's C API today fires its async callbacks
// SYNCHRONOUSLY through the JSPI-sync-shape trampoline — the C
// entry point returns only after the browser side has
// answered.  So the wrapper's flow is:
//
//   1. Heap-allocate a trampoline holding a copy of the
//      caller's callable.
//   2. Hand a plain function pointer + the trampoline pointer
//      to the C entry point.
//   3. The C entry point synchronously invokes the trampoline
//      (which invokes the caller's callable) before returning.
//   4. The trampoline deletes itself.
//   5. We return a fresh Future{1}; WaitAny below is a no-op
//      because the callback already fired.
//
// When wit-bindgen 0.44 JSPI lands upstream, the sync-shape
// flip becomes real-async and the trampoline stays live until
// WaitAny wakes it.

struct Future {
    uint64_t id = 0;
    constexpr bool operator==(const Future & other) const { return id == other.id; }
};

struct FutureWaitInfo {
    Future future;
    bool   completed = false;
};

// Legacy C-shape callback type aliases.  Kept for callers that
// hand-write a `WGPU*Callback` function pointer instead of a
// lambda (rare — Dawn's ecosystem is all-lambdas post-v0.9).
using DeviceLostCallback      =
    void (*)(DeviceLostReason, const char *, void *);
using UncapturedErrorCallback =
    void (*)(ErrorType, const char *, void *);

// ── Limits ──────────────────────────────────────────────────
//
// Layout mirrors WGPULimits exactly. `Get()` on Adapter/Device
// fills into a caller-owned Limits by reinterpret_cast.

struct Limits {
    uint32_t maxTextureDimension1D                     = 0;
    uint32_t maxTextureDimension2D                     = 0;
    uint32_t maxTextureDimension3D                     = 0;
    uint32_t maxTextureArrayLayers                     = 0;
    uint32_t maxBindGroups                             = 0;
    uint32_t maxBindGroupsPlusVertexBuffers            = 0;
    uint32_t maxBindingsPerBindGroup                   = 0;
    uint32_t maxDynamicUniformBuffersPerPipelineLayout = 0;
    uint32_t maxDynamicStorageBuffersPerPipelineLayout = 0;
    uint32_t maxSampledTexturesPerShaderStage          = 0;
    uint32_t maxSamplersPerShaderStage                 = 0;
    uint32_t maxStorageBuffersPerShaderStage           = 0;
    uint32_t maxStorageTexturesPerShaderStage          = 0;
    uint32_t maxUniformBuffersPerShaderStage           = 0;
    uint64_t maxUniformBufferBindingSize               = 0;
    uint64_t maxStorageBufferBindingSize               = 0;
    uint32_t minUniformBufferOffsetAlignment           = 0;
    uint32_t minStorageBufferOffsetAlignment           = 0;
    uint32_t maxVertexBuffers                          = 0;
    uint64_t maxBufferSize                             = 0;
    uint32_t maxVertexAttributes                       = 0;
    uint32_t maxVertexBufferArrayStride                = 0;
    // WIT dropped maxInterStageShaderComponents at v0.9; see the
    // matching comment on WGPULimits in webgpu.h.  Field order
    // must exactly match the WIT record.
    uint32_t maxInterStageShaderVariables              = 0;
    uint32_t maxColorAttachments                       = 0;
    uint32_t maxColorAttachmentBytesPerSample          = 0;
    uint32_t maxComputeWorkgroupStorageSize            = 0;
    uint32_t maxComputeInvocationsPerWorkgroup         = 0;
    uint32_t maxComputeWorkgroupSizeX                  = 0;
    uint32_t maxComputeWorkgroupSizeY                  = 0;
    uint32_t maxComputeWorkgroupSizeZ                  = 0;
    uint32_t maxComputeWorkgroupsPerDimension          = 0;
    uint32_t maxImmediateSize                          = 0;
};
static_assert(sizeof(Limits) == sizeof(WGPULimits),
              "wgpu::Limits must match WGPULimits byte-for-byte");

struct RequiredLimits {
    const ChainedStruct * nextInChain = nullptr;
    Limits                limits{};
};

struct AdapterInfo {
    ChainedStruct * nextInChain     = nullptr;
    const char *    vendor          = nullptr;
    const char *    architecture    = nullptr;
    const char *    device          = nullptr;
    const char *    description     = nullptr;
    BackendType     backendType     = BackendType::Undefined;
    AdapterType     adapterType     = AdapterType::Unknown;
    uint32_t        vendorID        = 0;
    uint32_t        deviceID        = 0;
    // Dawn/emdawnwebgpu extension carriers used by ggml-webgpu
    // for subgroup planning.  Widened 2026-09-28: the shim's
    // wgpuAdapterGetInfo now populates these via
    // `browser:webgpu-ext/adapter-info-decomposed@0.10.0#has-info`'s
    // two additional u32 out-slots (subgroup-min-size-out,
    // subgroup-max-size-out).  Layout matches the widened C
    // WGPUAdapterInfo struct at include/webgpu/webgpu.h so
    // reinterpret_cast<WGPUAdapterInfo*>(cpp_info) writes fill
    // these fields.
    uint32_t        subgroupMinSize = 0;
    uint32_t        subgroupMaxSize = 0;
};

// ── Handle-wrapping RAII base ───────────────────────────────
//
// Every resource class is a wrapper around a single WGPU*
// opaque pointer. The template below factors out the shared
// refcount plumbing so each concrete wrapper only supplies
// the reference/release C entry points.

template <typename Handle,
          void (*ReferenceFn)(Handle),
          void (*ReleaseFn)(Handle)>
class Object {
protected:
    Handle handle_ = nullptr;

public:
    Object() = default;
    explicit Object(Handle h) : handle_(h) {}

    ~Object() { if (handle_) ReleaseFn(handle_); }

    Object(const Object & other) : handle_(other.handle_) {
        if (handle_) ReferenceFn(handle_);
    }
    Object & operator=(const Object & other) {
        if (this != &other) {
            if (other.handle_) ReferenceFn(other.handle_);
            if (handle_)       ReleaseFn(handle_);
            handle_ = other.handle_;
        }
        return *this;
    }

    Object(Object && other) noexcept : handle_(other.handle_) {
        other.handle_ = nullptr;
    }
    Object & operator=(Object && other) noexcept {
        if (this != &other) {
            if (handle_) ReleaseFn(handle_);
            handle_ = other.handle_;
            other.handle_ = nullptr;
        }
        return *this;
    }

    // `foo = nullptr;` — release the current handle and go to
    // the empty state. Dawn's canonical webgpu_cpp.h supports
    // this; ggml-webgpu.cpp uses it to explicitly drop resources
    // early (before the destructor runs).
    Object & operator=(std::nullptr_t) noexcept {
        if (handle_) ReleaseFn(handle_);
        handle_ = nullptr;
        return *this;
    }

    Handle Get() const { return handle_; }
    // Implicit conversion to the raw C handle. Lets descriptor
    // fields declared as `WGPUBuffer` (etc.) accept a
    // `wgpu::Buffer` on the RHS. The returned handle is
    // borrow-shaped (no refcount bump); the caller's Object
    // still owns its ref, so the C-side view is safe as long
    // as the wrapper outlives the descriptor's use.
    operator Handle() const { return handle_; }
    explicit operator bool() const { return handle_ != nullptr; }

    // Called by e.g. `pipeline = device.CreateComputePipeline(...)` —
    // assign a fresh C handle without a refcount bump (the C
    // constructor already delivered a +1 ref).
    void Acquire(Handle h) {
        if (handle_) ReleaseFn(handle_);
        handle_ = h;
    }

    Handle Release() {
        Handle out = handle_;
        handle_ = nullptr;
        return out;
    }
};

// ── Forward declarations ────────────────────────────────────

class Adapter;
class BindGroup;
class BindGroupLayout;
class Buffer;
class CommandBuffer;
class CommandEncoder;
class ComputePassEncoder;
class ComputePipeline;
class Device;
class Instance;
class PipelineLayout;
class QuerySet;
class Queue;
class Sampler;
class ShaderModule;
class Texture;
class TextureView;

// ── Descriptors ─────────────────────────────────────────────
//
// Every C++ descriptor is layout-compatible with its
// WGPU* counterpart. A `const Foo *` cast to
// `WGPUFooDescriptor const *` is legal and used pervasively.

struct InstanceDescriptor {
    const ChainedStruct * nextInChain = nullptr;
    // Modern Dawn / emdawnwebgpu shape: caller advertises which
    // instance-scoped features they want (TimedWaitAny etc.) by
    // passing a list of `InstanceFeatureName`.  Left empty on
    // the shim path — the browser side owns feature negotiation
    // for us — but declared so ggml-webgpu.cpp's field sets
    // compile.
    size_t                requiredFeatureCount = 0;
    const InstanceFeatureName * requiredFeatures = nullptr;
};

struct RequestAdapterOptions {
    const ChainedStruct * nextInChain          = nullptr;
    WGPUSurface           compatibleSurface    = nullptr;
    PowerPreference       powerPreference      = PowerPreference::Undefined;
    BackendType           backendType          = BackendType::Undefined;
    uint32_t              forceFallbackAdapter = 0;
};

struct QueueDescriptor {
    const ChainedStruct * nextInChain = nullptr;
    const char *          label       = nullptr;
};

struct DeviceDescriptor {
    const ChainedStruct * nextInChain          = nullptr;
    const char *          label                = nullptr;
    size_t                requiredFeatureCount = 0;
    const FeatureName *   requiredFeatures     = nullptr;
    // Modern Dawn shape: pointer to a bare `Limits` record
    // (not a wrapping RequiredLimits) so a caller can just
    // pass `&some_limits_variable`.
    const Limits *        requiredLimits       = nullptr;
    QueueDescriptor       defaultQueue{};

    // Dawn fluent-setter methods for device-lost and
    // uncaptured-error callbacks.  ggml-webgpu.cpp calls
    // `dev_desc.SetDeviceLostCallback(mode, lambda)` /
    // `dev_desc.SetUncapturedErrorCallback(lambda)` to install
    // developer-error surfacing; the lambdas capture logging /
    // abort context.  Our shim ignores the callbacks at runtime
    // (the browser side owns device-lost detection; the
    // uncaptured-error surface flows through the mainline
    // gpu-error return arm on every fallible method), so the
    // setters are template no-ops that swallow whatever
    // callable + mode the caller hands over.  Kept as methods
    // (not fields) so the descriptor's C-facing layout — the
    // 6 fields above `defaultQueue` — stays byte-identical to
    // WGPUDeviceDescriptor.
    template <typename F>
    void SetDeviceLostCallback(CallbackMode /*mode*/, F && /*cb*/) const {}
    template <typename F>
    void SetUncapturedErrorCallback(F && /*cb*/) const {}
};

struct BufferDescriptor {
    const ChainedStruct * nextInChain      = nullptr;
    const char *          label            = nullptr;
    BufferUsage           usage            = BufferUsage::None;
    uint64_t              size             = 0;
    uint32_t              mappedAtCreation = 0;
};

// Inherits from ChainedStruct so `&shader_source` implicitly
// converts to `const ChainedStruct *` — that's how Dawn's
// canonical webgpu_cpp.h models chained-struct extensions, and
// how ggml-webgpu.cpp writes them (`shader_desc.nextInChain =
// &shader_source`). The layout still matches
// WGPUShaderModuleWGSLDescriptor: first field is a
// WGPUChainedStruct followed by the `code` pointer.
struct ShaderSourceWGSL : ChainedStruct {
    const char * code = nullptr;
    ShaderSourceWGSL() {
        sType = SType::ShaderSourceWGSL;
    }
};

struct ShaderModuleDescriptor {
    const ChainedStruct * nextInChain = nullptr;
    const char *          label       = nullptr;
};

struct ConstantEntry {
    const ChainedStruct * nextInChain = nullptr;
    const char *          key         = nullptr;
    double                value       = 0.0;
};

struct ProgrammableStageDescriptor {
    const ChainedStruct *   nextInChain = nullptr;
    WGPUShaderModule        module      = nullptr;
    const char *            entryPoint  = nullptr;
    size_t                  constantCount = 0;
    const ConstantEntry *   constants   = nullptr;
};

struct ComputePipelineDescriptor {
    const ChainedStruct *       nextInChain = nullptr;
    const char *                label       = nullptr;
    WGPUPipelineLayout          layout      = nullptr;
    ProgrammableStageDescriptor compute{};
};

struct BindGroupEntry {
    const ChainedStruct * nextInChain = nullptr;
    uint32_t              binding     = 0;
    WGPUBuffer            buffer      = nullptr;
    uint64_t              offset      = 0;
    uint64_t              size        = 0;
    WGPUSampler           sampler     = nullptr;
    WGPUTextureView       textureView = nullptr;
};

struct BindGroupDescriptor {
    const ChainedStruct *   nextInChain = nullptr;
    const char *            label       = nullptr;
    WGPUBindGroupLayout     layout      = nullptr;
    size_t                  entryCount  = 0;
    const BindGroupEntry *  entries     = nullptr;
};

struct CommandEncoderDescriptor {
    const ChainedStruct * nextInChain = nullptr;
    const char *          label       = nullptr;
};

struct CommandBufferDescriptor {
    const ChainedStruct * nextInChain = nullptr;
    const char *          label       = nullptr;
};

struct QuerySetDescriptor {
    const ChainedStruct * nextInChain = nullptr;
    const char *          label       = nullptr;
    QueryType             type        = QueryType::Occlusion;
    uint32_t              count       = 0;
};

struct PassTimestampWrites {
    WGPUQuerySet querySet             = nullptr;
    uint32_t     beginningOfPassWriteIndex = 0xffffffff;
    uint32_t     endOfPassWriteIndex       = 0xffffffff;
};

struct ComputePassDescriptor {
    const ChainedStruct *       nextInChain     = nullptr;
    const char *                label           = nullptr;
    const PassTimestampWrites * timestampWrites = nullptr;
};

// ── Dawn-specific stubs ────────────────────────────────────
//
// ggml-webgpu.cpp probes a handful of Dawn extensions that the
// shim doesn't route through WIT — subgroup-matrix property
// records, `DawnTogglesDescriptor` on instance/device create.
// The caller guards their use behind feature-detect (`Adapter::
// HasFeature(...)`); when the underlying feature is off (as it
// always is through our shim), the fields are set but never
// consumed. We declare the types so the compile succeeds, and
// derive them from ChainedStruct so `&desc` converts to
// `ChainedStruct *` implicitly — that's how ggml-webgpu.cpp
// chains them onto `options.nextInChain` / `info.nextInChain`.

struct DawnTogglesDescriptor : ChainedStruct {
    size_t enabledToggleCount  = 0;
    const char * const * enabledToggles  = nullptr;
    size_t disabledToggleCount = 0;
    const char * const * disabledToggles = nullptr;
};

struct SubgroupMatrixConfig {
    SubgroupMatrixComponentType componentType       = SubgroupMatrixComponentType::F32;
    SubgroupMatrixComponentType resultComponentType = SubgroupMatrixComponentType::F32;
    uint32_t M = 0;
    uint32_t N = 0;
    uint32_t K = 0;
};

struct AdapterPropertiesSubgroupMatrixConfigs : ChainedStruct {
    size_t configCount = 0;
    const SubgroupMatrixConfig * configs = nullptr;
};

// ── Resource wrappers ───────────────────────────────────────

class Buffer : public Object<WGPUBuffer, wgpuBufferReference, wgpuBufferRelease> {
public:
    using Object::Object;
    using Object::operator=;

    uint64_t GetSize() const { return wgpuBufferGetSize(handle_); }
    BufferUsage GetUsage() const { return static_cast<BufferUsage>(wgpuBufferGetUsage(handle_)); }

    // Template-callable form: `buf.MapAsync(mode, off, size,
    // CallbackMode::AllowSpontaneous, [](MapAsyncStatus, StringView){...})`.
    // Trampolines the caller's callable through the C API's
    // plain-void-userdata shape.
    template <typename F>
    Future MapAsync(MapMode mode, size_t offset, size_t size,
                    CallbackMode /*cb_mode*/, F && cb) const {
        auto * trampoline = new std::function<void(MapAsyncStatus, StringView)>(
            std::forward<F>(cb));
        wgpuBufferMapAsync(
            handle_,
            static_cast<uint32_t>(mode),
            offset,
            size,
            +[](WGPUBufferMapAsyncStatus st, void * ud) {
                auto * f = static_cast<std::function<void(MapAsyncStatus, StringView)>*>(ud);
                (*f)(static_cast<MapAsyncStatus>(st), StringView{});
                delete f;
            },
            trampoline);
        return Future{ 1 };
    }

    void * GetMappedRange(size_t offset, size_t size) const {
        return wgpuBufferGetMappedRange(handle_, offset, size);
    }
    const void * GetConstMappedRange(size_t offset, size_t size) const {
        return wgpuBufferGetConstMappedRange(handle_, offset, size);
    }
    void Unmap() const { wgpuBufferUnmap(handle_); }
    void Destroy() const { wgpuBufferDestroy(handle_); }
    void SetLabel(const char * label) const { wgpuBufferSetLabel(handle_, label); }
};

class ShaderModule : public Object<WGPUShaderModule,
                                   wgpuShaderModuleReference,
                                   wgpuShaderModuleRelease> {
public:
    using Object::Object;
    using Object::operator=;
    void SetLabel(const char * label) const { wgpuShaderModuleSetLabel(handle_, label); }
};

class BindGroupLayout : public Object<WGPUBindGroupLayout,
                                      wgpuBindGroupLayoutReference,
                                      wgpuBindGroupLayoutRelease> {
public:
    using Object::Object;
    using Object::operator=;
};

class BindGroup : public Object<WGPUBindGroup,
                                wgpuBindGroupReference,
                                wgpuBindGroupRelease> {
public:
    using Object::Object;
    using Object::operator=;
};

class PipelineLayout : public Object<WGPUPipelineLayout,
                                     wgpuPipelineLayoutReference,
                                     wgpuPipelineLayoutRelease> {
public:
    using Object::Object;
    using Object::operator=;
};

class Sampler : public Object<WGPUSampler,
                              wgpuSamplerReference,
                              wgpuSamplerRelease> {
public:
    using Object::Object;
    using Object::operator=;
};

class Texture : public Object<WGPUTexture,
                              wgpuTextureReference,
                              wgpuTextureRelease> {
public:
    using Object::Object;
    using Object::operator=;
    void Destroy() const { wgpuTextureDestroy(handle_); }
};

class TextureView : public Object<WGPUTextureView,
                                  wgpuTextureViewReference,
                                  wgpuTextureViewRelease> {
public:
    using Object::Object;
    using Object::operator=;
};

class QuerySet : public Object<WGPUQuerySet,
                               wgpuQuerySetReference,
                               wgpuQuerySetRelease> {
public:
    using Object::Object;
    using Object::operator=;
    uint32_t GetCount() const { return wgpuQuerySetGetCount(handle_); }
};

class ComputePipeline : public Object<WGPUComputePipeline,
                                       wgpuComputePipelineReference,
                                       wgpuComputePipelineRelease> {
public:
    using Object::Object;
    using Object::operator=;
    BindGroupLayout GetBindGroupLayout(uint32_t index) const {
        return BindGroupLayout(wgpuComputePipelineGetBindGroupLayout(handle_, index));
    }
    void SetLabel(const char * label) const { wgpuComputePipelineSetLabel(handle_, label); }
};

class CommandBuffer : public Object<WGPUCommandBuffer,
                                    wgpuCommandBufferReference,
                                    wgpuCommandBufferRelease> {
public:
    using Object::Object;
    using Object::operator=;
};

class ComputePassEncoder : public Object<WGPUComputePassEncoder,
                                          wgpuComputePassEncoderReference,
                                          wgpuComputePassEncoderRelease> {
public:
    using Object::Object;
    using Object::operator=;
    void SetPipeline(const ComputePipeline & p) const {
        wgpuComputePassEncoderSetPipeline(handle_, p.Get());
    }
    void SetBindGroup(uint32_t groupIndex,
                      const BindGroup & bg,
                      size_t dynamicOffsetCount = 0,
                      const uint32_t * dynamicOffsets = nullptr) const {
        wgpuComputePassEncoderSetBindGroup(
            handle_, groupIndex, bg.Get(),
            dynamicOffsetCount, dynamicOffsets);
    }
    void DispatchWorkgroups(uint32_t x, uint32_t y = 1, uint32_t z = 1) const {
        wgpuComputePassEncoderDispatchWorkgroups(handle_, x, y, z);
    }
    void End() const { wgpuComputePassEncoderEnd(handle_); }
    void PushDebugGroup(const char * label) const {
        wgpuComputePassEncoderPushDebugGroup(handle_, label);
    }
    void PopDebugGroup() const {
        wgpuComputePassEncoderPopDebugGroup(handle_);
    }
    void WriteTimestamp(const QuerySet & qs, uint32_t index) const {
        wgpuComputePassEncoderWriteTimestamp(handle_, qs.Get(), index);
    }
};

class CommandEncoder : public Object<WGPUCommandEncoder,
                                      wgpuCommandEncoderReference,
                                      wgpuCommandEncoderRelease> {
public:
    using Object::Object;
    using Object::operator=;

    ComputePassEncoder BeginComputePass(const ComputePassDescriptor * d = nullptr) const {
        // C API expects a WGPUComputePassDescriptor const *; our
        // ComputePassDescriptor is layout-compat, so the cast is
        // safe.
        return ComputePassEncoder(wgpuCommandEncoderBeginComputePass(
            handle_,
            reinterpret_cast<const WGPUComputePassDescriptor *>(d)));
    }

    void CopyBufferToBuffer(const Buffer & src, uint64_t srcOffset,
                            const Buffer & dst, uint64_t dstOffset,
                            uint64_t size) const {
        wgpuCommandEncoderCopyBufferToBuffer(
            handle_, src.Get(), srcOffset, dst.Get(), dstOffset, size);
    }

    void ResolveQuerySet(const QuerySet & qs, uint32_t firstQuery,
                         uint32_t queryCount,
                         const Buffer & destination,
                         uint64_t destinationOffset) const {
        wgpuCommandEncoderResolveQuerySet(
            handle_, qs.Get(), firstQuery, queryCount,
            destination.Get(), destinationOffset);
    }

    CommandBuffer Finish(const CommandBufferDescriptor * d = nullptr) const {
        return CommandBuffer(wgpuCommandEncoderFinish(
            handle_,
            reinterpret_cast<const WGPUCommandBufferDescriptor *>(d)));
    }

    void PushDebugGroup(const char * label) const {
        wgpuCommandEncoderPushDebugGroup(handle_, label);
    }
    void PopDebugGroup() const {
        wgpuCommandEncoderPopDebugGroup(handle_);
    }
    void SetLabel(const char * label) const {
        wgpuCommandEncoderSetLabel(handle_, label);
    }
};

class Queue : public Object<WGPUQueue, wgpuQueueReference, wgpuQueueRelease> {
public:
    using Object::Object;
    using Object::operator=;

    void Submit(size_t count, const CommandBuffer * commands) const {
        // Materialize the C handle array — CommandBuffer holds a
        // single WGPUCommandBuffer per instance so we walk .Get().
        // Small stack-allocated bounded scratch keeps this cheap
        // for the typical count = 1..4 case.
        constexpr size_t kInline = 8;
        WGPUCommandBuffer inline_buf[kInline];
        WGPUCommandBuffer * arr = inline_buf;
        WGPUCommandBuffer * heap = nullptr;
        if (count > kInline) {
            heap = new WGPUCommandBuffer[count];
            arr  = heap;
        }
        for (size_t i = 0; i < count; ++i) {
            arr[i] = commands[i].Get();
        }
        wgpuQueueSubmit(handle_, count, arr);
        delete[] heap;
    }

    void WriteBuffer(const Buffer & buffer, uint64_t bufferOffset,
                     const void * data, size_t size) const {
        wgpuQueueWriteBuffer(handle_, buffer.Get(), bufferOffset, data, size);
    }

    // Template-callable form.  Trampolines the caller's callable
    // through the C API's plain-void-userdata shape; the callback
    // fires synchronously from `wgpuQueueOnSubmittedWorkDone`
    // (JSPI-sync-shape on the shim side).
    template <typename F>
    Future OnSubmittedWorkDone(CallbackMode /*mode*/, F && cb) const {
        auto * tramp = new std::function<void(QueueWorkDoneStatus, StringView)>(
            std::forward<F>(cb));
        wgpuQueueOnSubmittedWorkDone(
            handle_,
            +[](WGPUQueueWorkDoneStatus st, void * ud) {
                auto * f = static_cast<std::function<void(QueueWorkDoneStatus, StringView)>*>(ud);
                (*f)(static_cast<QueueWorkDoneStatus>(st), StringView{});
                delete f;
            },
            tramp);
        return Future{ 1 };
    }

    void SetLabel(const char * label) const {
        wgpuQueueSetLabel(handle_, label);
    }
};

class Device : public Object<WGPUDevice, wgpuDeviceReference, wgpuDeviceRelease> {
public:
    using Object::Object;
    using Object::operator=;

    Buffer CreateBuffer(const BufferDescriptor * d) const {
        return Buffer(wgpuDeviceCreateBuffer(
            handle_, reinterpret_cast<const WGPUBufferDescriptor *>(d)));
    }
    ShaderModule CreateShaderModule(const ShaderModuleDescriptor * d) const {
        return ShaderModule(wgpuDeviceCreateShaderModule(
            handle_, reinterpret_cast<const WGPUShaderModuleDescriptor *>(d)));
    }
    ComputePipeline CreateComputePipeline(const ComputePipelineDescriptor * d) const {
        return ComputePipeline(wgpuDeviceCreateComputePipeline(
            handle_, reinterpret_cast<const WGPUComputePipelineDescriptor *>(d)));
    }
    BindGroup CreateBindGroup(const BindGroupDescriptor * d) const {
        return BindGroup(wgpuDeviceCreateBindGroup(
            handle_, reinterpret_cast<const WGPUBindGroupDescriptor *>(d)));
    }
    CommandEncoder CreateCommandEncoder(const CommandEncoderDescriptor * d = nullptr) const {
        return CommandEncoder(wgpuDeviceCreateCommandEncoder(
            handle_, reinterpret_cast<const WGPUCommandEncoderDescriptor *>(d)));
    }
    QuerySet CreateQuerySet(const QuerySetDescriptor * d) const {
        return QuerySet(wgpuDeviceCreateQuerySet(
            handle_, reinterpret_cast<const WGPUQuerySetDescriptor *>(d)));
    }

    Queue GetQueue() const { return Queue(wgpuDeviceGetQueue(handle_)); }

    void GetLimits(Limits * limits) const {
        WGPUSupportedLimits sl{};
        wgpuDeviceGetLimits(handle_, &sl);
        *limits = *reinterpret_cast<Limits *>(&sl.limits);
    }

    bool HasFeature(FeatureName f) const {
        return wgpuDeviceHasFeature(handle_, static_cast<WGPUFeatureName>(f)) != 0;
    }

    void SetLabel(const char * label) const { wgpuDeviceSetLabel(handle_, label); }

    // C-callback shape kept for callers that hand-write a raw
    // WGPUErrorCallback function pointer.
    void SetUncapturedErrorCallback(UncapturedErrorCallback callback, void * userdata) const {
        wgpuDeviceSetUncapturedErrorCallback(
            handle_,
            reinterpret_cast<WGPUErrorCallback>(callback),
            userdata);
    }

    void PushErrorScope(ErrorFilter filter) const {
        wgpuDevicePushErrorScope(handle_, static_cast<WGPUErrorFilter>(filter));
    }
    // ggml-webgpu.cpp doesn't call PopErrorScope directly; it
    // wraps around C-callback shape which the shim already exposes.
};

class Adapter : public Object<WGPUAdapter,
                              wgpuAdapterReference,
                              wgpuAdapterRelease> {
public:
    using Object::Object;
    using Object::operator=;

    // Template-callable RequestDevice.  Trampolines the caller's
    // callable through the C API's plain-pointer-userdata shape.
    // The caller's lambda receives a fresh `Device` handle
    // (owning the +1 ref delivered by the C API) plus a
    // `StringView` message.
    template <typename F>
    Future RequestDevice(const DeviceDescriptor * d,
                         CallbackMode /*mode*/, F && cb) const {
        auto * tramp = new std::function<void(RequestDeviceStatus, Device, StringView)>(
            std::forward<F>(cb));
        wgpuAdapterRequestDevice(
            handle_,
            reinterpret_cast<const WGPUDeviceDescriptor *>(d),
            +[](WGPURequestDeviceStatus st, WGPUDevice dev, const char * msg, void * ud) {
                auto * f = static_cast<std::function<void(RequestDeviceStatus, Device, StringView)>*>(ud);
                (*f)(static_cast<RequestDeviceStatus>(st), Device(dev), StringView(msg));
                delete f;
            },
            tramp);
        return Future{ 1 };
    }

    void GetInfo(AdapterInfo * out) const {
        // Layout of AdapterInfo mirrors WGPUAdapterInfo.
        wgpuAdapterGetInfo(handle_,
            reinterpret_cast<WGPUAdapterInfo *>(out));
    }

    void GetLimits(Limits * limits) const {
        WGPUSupportedLimits sl{};
        wgpuAdapterGetLimits(handle_, &sl);
        *limits = *reinterpret_cast<Limits *>(&sl.limits);
    }

    bool HasFeature(FeatureName f) const {
        return wgpuAdapterHasFeature(handle_, static_cast<WGPUFeatureName>(f)) != 0;
    }
};

class Instance : public Object<WGPUInstance,
                                wgpuInstanceReference,
                                wgpuInstanceRelease> {
public:
    using Object::Object;
    using Object::operator=;

    // Template-callable RequestAdapter.  Same trampoline shape
    // as `Adapter::RequestDevice`; the caller's lambda receives
    // a fresh `Adapter` handle plus the C-native `const char*`
    // message that some callers still take verbatim.  Callers
    // whose lambda takes a `StringView` message pick up the
    // `StringView(const char*)` implicit-ctor path automatically.
    template <typename F>
    Future RequestAdapter(const RequestAdapterOptions * options,
                          CallbackMode /*mode*/, F && cb) const {
        auto * tramp = new std::function<void(RequestAdapterStatus, Adapter, const char *)>(
            std::forward<F>(cb));
        wgpuInstanceRequestAdapter(
            handle_,
            reinterpret_cast<const WGPURequestAdapterOptions *>(options),
            +[](WGPURequestAdapterStatus st, WGPUAdapter a, const char * msg, void * ud) {
                auto * f = static_cast<std::function<void(RequestAdapterStatus, Adapter, const char *)>*>(ud);
                (*f)(static_cast<RequestAdapterStatus>(st), Adapter(a), msg);
                delete f;
            },
            tramp);
        return Future{ 1 };
    }

    // Multi-future WaitAny.  Every Future produced by this
    // header is already-complete on return (JSPI-sync-shape),
    // so we mark them all done and answer Success.
    WaitStatus WaitAny(size_t count, FutureWaitInfo * infos, uint64_t /*timeoutNs*/) const {
        for (size_t i = 0; i < count; ++i) {
            infos[i].completed = true;
        }
        return WaitStatus::Success;
    }

    // Single-future WaitAny — the common shape ggml-webgpu.cpp
    // uses when it chains one async op with an immediate wait.
    WaitStatus WaitAny(Future /*future*/, uint64_t /*timeoutNs*/) const {
        return WaitStatus::Success;
    }

    bool HasWGSLLanguageFeature(WGSLLanguageFeatureName /*feature*/) const {
        // Shim doesn't yet expose the feature-probe surface; the
        // safe default is "not supported" and ggml-webgpu.cpp
        // falls back to the WGSL 1.0 fallback path.
        return false;
    }
};

// ── Free functions ─────────────────────────────────────────

inline Instance CreateInstance(const InstanceDescriptor * d = nullptr) {
    // The C entry point takes a bare `WGPUChainedStruct const *`
    // (the descriptor's first field IS the chained pointer);
    // reinterpret through that shape.
    return Instance(wgpuCreateInstance(
        d ? reinterpret_cast<const WGPUChainedStruct *>(d->nextInChain) : nullptr));
}

}  // namespace wgpu

#endif  // WEBGPU_CPP_H_
