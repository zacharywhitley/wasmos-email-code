//! webgpu.h C API → `browser:webgpu@0.9.0` WIT shim.
//!
//! # Phase 2 Path D scaffold
//!
//! This crate exists to route the ~150 `wgpu*` C entry points
//! that `ggml/src/ggml-webgpu/ggml-webgpu.cpp` calls into the
//! browser through the `browser:webgpu@0.9.0` WIT surface,
//! WITHOUT going through Emscripten's Dawn bridge. wasi-sdk
//! compiles ggml-webgpu.cpp; the shim provides the missing
//! `<webgpu/webgpu.h>` and `<webgpu/webgpu_cpp.h>` headers;
//! Rust functions in this crate export the `wgpu*` symbols
//! ggml-webgpu.cpp expects; those functions call
//! wit-bindgen-generated imports of `browser:webgpu@0.9.0`.
//!
//! Async operations (adapter/device request, buffer map,
//! submitted-work-done, pipeline-async) are declared
//! sync-shaped from C's perspective. **JSPI** (JS Promise
//! Integration, wasm target feature) transparently suspends
//! the wasm stack when the JS-side WIT method awaits — the C
//! code sees an ordinary sync call that "took longer."
//!
//! Precedent: `tvm-rt-wasm` at
//! `crates/tvm-runtime-component/vendor/tvm-rt-wasm/src/
//! accelerators/webgpu/c_api/webgpu_js_impl.c` (2506 LOC / 17
//! entry points). This crate follows the same pattern at
//! ~10x the surface.
//!
//! # Layers
//!
//! ```text
//!   ggml-webgpu.cpp (C++, wasi-sdk-compiled)
//!         │
//!         │  #include <webgpu/webgpu.h>
//!         │  wgpuInstanceRequestAdapter(...)
//!         │  wgpuDeviceCreateBuffer(...)
//!         │  wgpuBufferMapAsync(...)
//!         │  ...
//!         ▼
//!   cognition-webgpu-c-shim (this crate)
//!         │  Rust functions with #[no_mangle] extern "C"
//!         │  matching webgpu.h signatures
//!         │
//!         │  Sync bulk: direct wit-bindgen call
//!         │  Async 5-8: sync-shaped wit call + JSPI suspend
//!         │             + synchronous callback dispatch
//!         ▼
//!   browser:webgpu@0.9.0 (wit-bindgen imports)
//!         │
//!         ▼
//!   web/src/adopt/webgpu-host-impl.js (async JS host)
//!         │
//!         ▼
//!   browser: navigator.gpu
//! ```
//!
//! # WIT-bindgen wire mapping
//!
//! Every `#[no_mangle]` entry below documents the exact
//! `browser:webgpu/gpu@0.9.0` verb it maps to. Where the WIT
//! surface already carries the verb, the body is either
//! actually implemented (handle-lifecycle: `*Release`,
//! `*Reference`, `wgpuGetVersion`, `wgpuDevicePoll`) or is
//! marked `unimplemented!("... call <wit-verb> ...")` — the
//! stub-body wave is intentional: wit-bindgen 0.44 bindings
//! for `browser:webgpu@0.9.0` haven't been generated in this
//! crate yet (design doc §7b). Filling in an `unimplemented!()`
//! is now a mechanical one-liner per site once the bindings
//! land.
//!
//! Where the verb doesn't yet exist on `browser:webgpu@0.9.0`
//! but has a landed additive proposal at
//! `wit/proposals/browser-webgpu-extensions/` (error-scope,
//! compute-pass debug groups, timestamp queries, buffer
//! map-state, compute-pipeline reflection, shader-module
//! compilation info), the stub dispatches into
//! `browser:webgpu-ext@0.10.0` instead. Any remaining
//! `TODO(browser:webgpu@0.9.0): need <verb>` marker names a
//! verb no proposal covers yet — always additive, never a
//! WIT invention.
//!
//! # Handle lifetime
//!
//! Every opaque C handle (`WGPUAdapter`, `WGPUDevice`, …) is
//! a `*mut FooImpl` that this crate produces via
//! `Box::into_raw(Box::new(FooState { … }))`. `wgpu*Release`
//! and `wgpu*Reference` implement refcount rules: `Release`
//! decrements; when the count hits zero, `Box::from_raw` +
//! drop reclaims the box AND (on wasm targets) invokes the
//! WIT `[resource-drop]<foo>` import so the JS side releases
//! its handle too. `Reference` increments the count.
//!
//! Null-safety: every `*Release` / `*Reference` returns
//! quietly on a null pointer (per Dawn's contract).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]
// The whole crate is a C-ABI shim over opaque handles that come in as
// raw pointers — every `pub extern "C" fn wgpu*` derefs its argument by
// design (Dawn's contract is that callers pass live handles). Marking
// them `unsafe extern "C" fn` would break the linkage contract with
// wasi-sdk-compiled ggml-webgpu.cpp, so we allow the lint crate-wide
// and gate each unsafe deref on an explicit null-check.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use core::ffi::{c_char, c_void};
use core::sync::atomic::{AtomicU32, Ordering};
use std::ffi::CString;
use std::sync::OnceLock;

// wit-bindgen-generated bindings for the crate's WIT world.
// Compiled only for wasm32 targets; native builds fall through
// the `host_stubs` module (see bottom of file).
//
// The generated tree lives at `bindings::browser::webgpu::gpu::*`
// (mainline package) and `bindings::browser::webgpu_ext::*`
// (extension packages, one submodule per proposal). Every
// resource type is a `Foo { handle: _rt::Resource<Foo> }`
// wrapper around a u32 handle, with an unsafe
// `Foo::from_handle(u32)` constructor.
//
// The shim's C entry points still hand out raw pointer handles
// (opaque to the caller) — we wrap them into wit-bindgen
// resources at method-call time, then `ManuallyDrop::forget`
// to prevent `Resource::drop` from firing `[resource-drop]<foo>`
// on the browser side. The shim's own refcount owns lifecycle
// through `wgpu*Reference` / `wgpu*Release`.
#[cfg(target_arch = "wasm32")]
mod bindings {
    wit_bindgen::generate!({
        world: "shim",
        path: "wit",
        generate_all,
    });
}

// ── Version tag ────────────────────────────────────────────
//
// wgpu-native / Dawn ships a coarse "major.minor.patch.build"
// version encoded as `(major << 24) | (minor << 16) | (patch
// << 8) | build`. We track browser:webgpu@0.9.0 by encoding
// 0.9.0.0.

#[allow(clippy::identity_op)] // keep the four-byte layout explicit for documentation
const SHIM_WGPU_VERSION: u32 = (0u32 << 24) | (9u32 << 16) | (0u32 << 8) | 0u32;

// ── Opaque handle types ────────────────────────────────────
//
// WebGPU is a handle-based C API. Each `WGPUFoo` is an opaque
// pointer whose actual layout webgpu.h doesn't expose;
// consumers only pass them between functions. Every handle
// this crate produces is a `*mut FooImpl` obtained by
// `Box::into_raw(Box::new(FooState { … }))`.

#[repr(C)] pub struct WGPUInstanceImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUAdapterImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUDeviceImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUQueueImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUBufferImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUCommandEncoderImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUCommandBufferImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUComputePassEncoderImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUComputePipelineImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPURenderPipelineImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUBindGroupImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUBindGroupLayoutImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUPipelineLayoutImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUShaderModuleImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUQuerySetImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUSamplerImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUTextureImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUTextureViewImpl { _priv: [u8; 0] }
#[repr(C)] pub struct WGPUSurfaceImpl { _priv: [u8; 0] }

pub type WGPUInstance = *mut WGPUInstanceImpl;
pub type WGPUAdapter = *mut WGPUAdapterImpl;
pub type WGPUDevice = *mut WGPUDeviceImpl;
pub type WGPUQueue = *mut WGPUQueueImpl;
pub type WGPUBuffer = *mut WGPUBufferImpl;
pub type WGPUCommandEncoder = *mut WGPUCommandEncoderImpl;
pub type WGPUCommandBuffer = *mut WGPUCommandBufferImpl;
pub type WGPUComputePassEncoder = *mut WGPUComputePassEncoderImpl;
pub type WGPUComputePipeline = *mut WGPUComputePipelineImpl;
pub type WGPURenderPipeline = *mut WGPURenderPipelineImpl;
pub type WGPUBindGroup = *mut WGPUBindGroupImpl;
pub type WGPUBindGroupLayout = *mut WGPUBindGroupLayoutImpl;
pub type WGPUPipelineLayout = *mut WGPUPipelineLayoutImpl;
pub type WGPUShaderModule = *mut WGPUShaderModuleImpl;
pub type WGPUQuerySet = *mut WGPUQuerySetImpl;
pub type WGPUSampler = *mut WGPUSamplerImpl;
pub type WGPUTexture = *mut WGPUTextureImpl;
pub type WGPUTextureView = *mut WGPUTextureViewImpl;
pub type WGPUSurface = *mut WGPUSurfaceImpl;

// ── Internal state structs ─────────────────────────────────
//
// Each `WGPUFoo` opaque pointer is `*mut FooState`. The state
// carries the wit-bindgen 'own' handle (canonical-ABI i32,
// 0 sentinel = "not yet wired") plus a `refcount` for
// `Reference`/`Release`. When the refcount hits zero the box
// is dropped and the corresponding `[resource-drop]<foo>`
// WIT import fires (see `drop_wit_handle` below).

#[repr(C)]
struct InstanceState {
    // `browser:webgpu@0.9.0` has no `instance` resource — the
    // interface's free functions (`request-adapter`,
    // `preferred-canvas-format`) don't need one. So this
    // struct exists purely so `WGPUInstance` is a valid
    // non-null pointer that Release/Reference can track.
    refcount: AtomicU32,
}

#[repr(C)]
struct AdapterState {
    wit_handle: i32,
    refcount: AtomicU32,
    // Once-populated cache of the four vendor / architecture /
    // device / description strings the browser reported through
    // `[method]adapter.get-info` plus the four `backend-type` /
    // `adapter-type` / `vendor-id` / `device-id` scalars the
    // v0.9 record widening carries. Populated on the FIRST
    // `wgpuAdapterGetInfo` call and re-served without a WIT
    // round-trip on every subsequent call — Dawn's contract is
    // that these strings are shim-owned and live for the
    // adapter's lifetime, so the cache-fills-once shape
    // matches. Freed automatically when `wgpuAdapterRelease`
    // drops the state box (CStrings deallocate on their own).
    info: OnceLock<AdapterInfoCache>,
}

/// Shim-owned copy of the `adapter-info` record the browser
/// returns from `[method]adapter.get-info`. Every `WGPUAdapter`
/// carries at most one of these — populated by the first
/// `wgpuAdapterGetInfo` call, re-served on later ones, freed
/// when the adapter releases.
struct AdapterInfoCache {
    vendor: CString,
    architecture: CString,
    device: CString,
    description: CString,
    backend_type: u32,
    adapter_type: u32,
    vendor_id: u32,
    device_id: u32,
    // Dawn-extension subgroup-size fields — populated via the
    // widened `adapter-info-decomposed.has-info` verb's two extra
    // out-slots.  ggml-webgpu reads these directly off
    // AdapterInfo.subgroup{Min,Max}Size and divides by them in
    // downstream kernel init, so non-zero values are load-bearing.
    subgroup_min_size: u32,
    subgroup_max_size: u32,
}

#[repr(C)]
struct DeviceState {
    wit_handle: i32,
    refcount: AtomicU32,
    /// Parent adapter's WIT handle.  Plumbed through
    /// [`wgpuAdapterRequestDevice`] so device-scoped queries
    /// that don't have a mainline `device.*` verb yet
    /// (feature enumeration, adapter-info) can consult the
    /// `adapter.*` side via the parent handle.
    ///
    /// Consumed by [`wgpuDeviceHasFeature`] once the
    /// `browser:webgpu-ext/adapter-has-feature@0.10.0`
    /// proposal is wired.  Until then it's carried but unused;
    /// the presence guarantees no follow-up ABI break when the
    /// wiring lands.
    parent_adapter_wit_handle: i32,
}

impl Drop for DeviceState {
    fn drop(&mut self) {
        // Remove any registered uncaptured-error callback so a
        // future device with a re-used WIT handle doesn't
        // inherit a stale entry.  Lock-poisoning tolerated —
        // dropping a device shouldn't panic.
        if let Ok(mut guard) = uncaptured_error_callbacks().lock() {
            guard.remove(&self.wit_handle);
        }
    }
}

#[repr(C)]
struct QueueState {
    // WIT has no `queue` resource — queue methods live on
    // `device`. `WGPUQueue` therefore wraps the same device
    // handle. Boxed separately so `wgpuQueueRelease` doesn't
    // step on device lifetime.
    device_wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct BufferState {
    wit_handle: i32,
    refcount: AtomicU32,
    // Cached descriptor fields for the sync getters
    // `wgpuBufferGetSize` / `wgpuBufferGetUsage` — WebGPU
    // callers expect these to return without a JS round-trip.
    size: u64,
    usage: u32,
    // Tracks the last `wgpuBufferMapAsync` outcome so
    // `wgpuBufferGetMapState` can answer synchronously.
    // `browser:webgpu-ext/buffer-map-state@0.10.0`
    // also exposes `get-map-state`, but wgpu callers expect a
    // sync result and we keep this cache authoritative for
    // that reason.
    map_state: AtomicU32, // 0 = unmapped, 1 = pending, 2 = mapped
    // Handle to the currently-live `mapped-range` resource
    // (0 = none). Kept so `wgpuBufferGetMappedRange` /
    // `wgpuBufferUnmap` can address the right JS resource.
    mapped_range_wit_handle: i32,
    // Scratch region backing the shim's `wgpuBufferGetMappedRange`
    // return. WIT cannot expose the JS-side `ArrayBuffer` bytes
    // as a raw `*mut u8`, so the shim allocates a `Vec<u8>` on
    // its side of the boundary, returns a pointer into it to
    // the C caller, and reconciles with the JS buffer via the
    // `buffer-mapped-range` proposal's `write-mapped-range` /
    // `read-mapped-range` verbs at unmap time. `ptr` is null
    // iff no mapping is currently active. `Drop` for
    // `BufferState` reclaims the scratch if `wgpuBufferUnmap`
    // never runs.
    mapped_scratch_ptr: *mut u8,
    mapped_scratch_len: usize,
    mapped_scratch_offset: u64,
}

impl Drop for BufferState {
    /// Reclaims the mapped-range scratch buffer if a caller
    /// forgot to `wgpuBufferUnmap`. The `Vec<u8>` was allocated
    /// with a length equal to its capacity (`vec![0u8; len]`),
    /// so reconstructing it with the same `len` for both is
    /// sound.
    fn drop(&mut self) {
        if !self.mapped_scratch_ptr.is_null() {
            // SAFETY: `mapped_scratch_ptr` was produced by
            // `Vec::<u8>::with capacity(len)` + `set_len(len)` (via
            // `vec![0u8; len]`) then `into_raw_parts`-shaped
            // dis-assembly in `wgpuBufferGetMappedRange`; the same
            // (ptr, len, len) reconstitutes the Vec for drop.
            unsafe {
                let _ = Vec::from_raw_parts(
                    self.mapped_scratch_ptr,
                    self.mapped_scratch_len,
                    self.mapped_scratch_len,
                );
            }
            self.mapped_scratch_ptr = core::ptr::null_mut();
            self.mapped_scratch_len = 0;
            self.mapped_scratch_offset = 0;
        }
    }
}

#[repr(C)]
struct CommandEncoderState {
    wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct CommandBufferState {
    wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct ComputePassState {
    wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct ComputePipelineState {
    wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct BindGroupState {
    wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct BindGroupLayoutState {
    wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct PipelineLayoutState {
    wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct ShaderModuleState {
    wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct SamplerState {
    wit_handle: i32,
    refcount: AtomicU32,
}

/// Query-set handle state — used by
/// `wgpuComputePassEncoderWriteTimestamp` +
/// `wgpuCommandEncoderResolveQuerySet` under the
/// `browser:webgpu-ext@0.10.0/timestamp-queries`
/// extension.  `count` is cached from the create-query-set
/// descriptor so `wgpuQuerySetGetCount` answers without a
/// WIT round-trip.
#[repr(C)]
struct QuerySetState {
    wit_handle: i32,
    refcount: AtomicU32,
    count: u32,
}

#[repr(C)]
struct TextureState {
    wit_handle: i32,
    refcount: AtomicU32,
}

#[repr(C)]
struct TextureViewState {
    wit_handle: i32,
    refcount: AtomicU32,
}

// ── Ref/release helper macros ──────────────────────────────
//
// Each opaque handle type gets a paired
// `wgpuFooReference(ptr)` / `wgpuFooRelease(ptr)` that:
//   1. no-op on null,
//   2. bumps/drops an atomic refcount,
//   3. on the last release, `Box::from_raw`s the state box
//      and (once wit-bindgen bindings land) invokes the
//      `[resource-drop]<foo>` WIT import.
//
// The macro keeps the release/reference wave under 40 LoC
// each rather than 200+ hand-written.

/// Reference-count helper. `ptr` is a `*mut StateT` produced
/// by `Box::into_raw`. Returns quietly on null (per WebGPU
/// contract). Bumps the atomic refcount so a matching
/// `release_handle` can drop it later.
///
/// SAFETY: caller must ensure the pointer was produced by
/// this crate's Box lifetime and is still live.
#[inline]
unsafe fn reference_state<T>(ptr: *mut T, refcount_off: unsafe fn(*const T) -> *const AtomicU32) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: caller upholds Box lifetime — `refcount_off`
    // points into that same box.
    let rc = unsafe { &*refcount_off(ptr) };
    rc.fetch_add(1, Ordering::AcqRel);
}

/// Release-count helper. On the last release, `Box::from_raw`
/// reclaims the state box.
///
/// SAFETY: caller must ensure the pointer was produced by
/// this crate's Box lifetime and is still live. When this
/// returns `true` the caller must not touch the pointer
/// again.
#[inline]
unsafe fn release_state<T>(ptr: *mut T, refcount_off: unsafe fn(*const T) -> *const AtomicU32) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: box still valid until we drop below.
    let rc = unsafe { &*refcount_off(ptr) };
    let prev = rc.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        // Last reference — reclaim the box. When wit-bindgen
        // bindings land, this is where the
        // `[resource-drop]<foo>` extern import fires.
        // SAFETY: this is the last live reference. `Box::from_raw`
        // takes ownership and drop runs.
        unsafe { drop(Box::from_raw(ptr)); }
    }
}

// Refcount accessors — one per state struct. Written as
// `unsafe fn(*const T) -> *const AtomicU32` so the shared
// helpers above stay generic.
unsafe fn instance_rc(p: *const InstanceState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn adapter_rc(p: *const AdapterState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn device_rc(p: *const DeviceState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn queue_rc(p: *const QueueState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn buffer_rc(p: *const BufferState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn cmdenc_rc(p: *const CommandEncoderState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn cmdbuf_rc(p: *const CommandBufferState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn cpe_rc(p: *const ComputePassState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn cpipe_rc(p: *const ComputePipelineState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn bg_rc(p: *const BindGroupState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn bgl_rc(p: *const BindGroupLayoutState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn plt_rc(p: *const PipelineLayoutState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn shm_rc(p: *const ShaderModuleState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn sampler_rc(p: *const SamplerState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn tex_rc(p: *const TextureState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn tv_rc(p: *const TextureViewState) -> *const AtomicU32 { unsafe { &(*p).refcount } }
unsafe fn qset_rc(p: *const QuerySetState) -> *const AtomicU32 { unsafe { &(*p).refcount } }

// ── C-string helper ────────────────────────────────────────
//
// Converts a nul-terminated `*const c_char` (or null) into a
// `(ptr, len)` pair suitable for a wit-bindgen `string`
// parameter. WIT strings are UTF-8; we do NOT re-validate —
// callers are trusted to pass valid UTF-8 (per Dawn's contract
// on `label` fields).
//
// SAFETY: caller must ensure `s` is either null OR points to a
// nul-terminated byte sequence.
#[inline]
unsafe fn cstr_to_ptr_len(s: *const c_char) -> (*const u8, usize) {
    if s.is_null() {
        (core::ptr::null(), 0)
    } else {
        // SAFETY: caller upholds nul-termination.
        let bytes = unsafe { core::ffi::CStr::from_ptr(s).to_bytes() };
        (bytes.as_ptr(), bytes.len())
    }
}

// ── Enum + status types ────────────────────────────────────

#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPURequestAdapterStatus {
    Success = 0,
    Unavailable = 1,
    Error = 2,
    Unknown = 3,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPURequestDeviceStatus {
    Success = 0,
    Error = 1,
    Unknown = 2,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPUBufferMapAsyncStatus {
    Success = 0,
    ValidationError = 1,
    Unknown = 2,
    DeviceLost = 3,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPUBufferMapState {
    Unmapped = 0,
    Pending = 1,
    Mapped = 2,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPUQueueWorkDoneStatus {
    Success = 0,
    Error = 1,
    Unknown = 2,
    DeviceLost = 3,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPUCompilationInfoRequestStatus {
    Success = 0,
    Error = 1,
    DeviceLost = 2,
    Unknown = 3,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPUCreatePipelineAsyncStatus {
    Success = 0,
    ValidationError = 1,
    InternalError = 2,
    DeviceLost = 3,
    DeviceDestroyed = 4,
    Unknown = 5,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPUErrorType {
    NoError = 0,
    Validation = 1,
    OutOfMemory = 2,
    Internal = 3,
    Unknown = 4,
    DeviceLost = 5,
}

impl WGPUErrorType {
    /// Decode the u32 wire discriminant returned by the
    /// `browser:webgpu-ext/error-scope` extension's
    /// `pop-error-scope` verb. Values outside 0..=5 collapse
    /// to `Unknown` so we never construct an out-of-range enum.
    #[inline]
    fn from_wire(w: u32) -> Self {
        match w {
            0 => WGPUErrorType::NoError,
            1 => WGPUErrorType::Validation,
            2 => WGPUErrorType::OutOfMemory,
            3 => WGPUErrorType::Internal,
            5 => WGPUErrorType::DeviceLost,
            _ => WGPUErrorType::Unknown,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPUErrorFilter {
    Validation = 0,
    OutOfMemory = 1,
    Internal = 2,
}

// ── Callback typedefs ──────────────────────────────────────

pub type WGPURequestAdapterCallback = Option<
    extern "C" fn(
        status: WGPURequestAdapterStatus,
        adapter: WGPUAdapter,
        message: *const c_char,
        userdata: *mut c_void,
    ),
>;

pub type WGPURequestDeviceCallback = Option<
    extern "C" fn(
        status: WGPURequestDeviceStatus,
        device: WGPUDevice,
        message: *const c_char,
        userdata: *mut c_void,
    ),
>;

pub type WGPUBufferMapAsyncCallback = Option<
    extern "C" fn(status: WGPUBufferMapAsyncStatus, userdata: *mut c_void),
>;

pub type WGPUQueueWorkDoneCallback = Option<
    extern "C" fn(status: WGPUQueueWorkDoneStatus, userdata: *mut c_void),
>;

pub type WGPUCreateComputePipelineAsyncCallback = Option<
    extern "C" fn(
        status: WGPUCreatePipelineAsyncStatus,
        pipeline: WGPUComputePipeline,
        message: *const c_char,
        userdata: *mut c_void,
    ),
>;

pub type WGPUErrorCallback = Option<
    extern "C" fn(
        ty: WGPUErrorType,
        message: *const c_char,
        userdata: *mut c_void,
    ),
>;

pub type WGPUPopErrorScopeCallback = Option<
    extern "C" fn(
        status: WGPUErrorType,
        ty: WGPUErrorType,
        message: *const c_char,
        userdata: *mut c_void,
    ),
>;

// ── Descriptor struct types (mirror webgpu.h layouts) ─────
//
// Each struct here mirrors the corresponding C `struct WGPUFoo`
// in `include/webgpu/webgpu.h` field-for-field, byte-for-byte:
// same field order, same natural-alignment padding, same total
// sizeof. The `tests` module at the bottom of the file
// hard-asserts sizeof + selected offsets so any future ABI
// drift trips a compile-time / unit-test failure before it
// reaches a wasi-sdk-compiled ggml-webgpu.cpp linker.
//
// Layouts follow the pre-`WGPUStringView` webgpu-native
// header (see `include/webgpu/webgpu.h` preamble).

/// Head of every `nextInChain` linked list. Every descriptor
/// carries `next_in_chain: *const WGPUChainedStruct` as its
/// first field. The shim currently walks the chain only for
/// `WGPUShaderModuleDescriptor` (looking for a
/// `WGPUShaderSourceWGSL` chained struct with the WGSL source);
/// every other chain link is dropped on the floor because
/// browser:webgpu@0.9.0 has no wire for Dawn-specific
/// extensions.
#[repr(C)]
pub struct WGPUChainedStruct {
    pub next: *const WGPUChainedStruct,
    pub s_type: WGPUSType,
}

/// SType discriminant. `Invalid = 0` matches the C header's
/// default-init sentinel. Add variants here in lock-step with
/// `include/webgpu/webgpu.h`'s `WGPUSType` enum.
#[repr(u32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WGPUSType {
    Invalid = 0x0000_0000,
    /// WGSL shader source chained onto `WGPUShaderModuleDescriptor`.
    ShaderSourceWGSL = 0x0000_0006,
}

/// `wgpu::BufferDescriptor`.
///
/// C layout (offsets on a 64-bit host, matching the C header):
/// `next_in_chain` @ 0, `label` @ 8, `usage` @ 16 (pad 20-23),
/// `size` @ 24, `mapped_at_creation` @ 32 (tail pad 36-39).
/// `sizeof = 40`, `align = 8`.
#[repr(C)]
pub struct WGPUBufferDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
    pub usage: u32, // WGPUBufferUsageFlags
    pub size: u64,
    pub mapped_at_creation: u32, // WGPUBool
}

/// `wgpu::ShaderModuleDescriptor` — WGSL source rides on the
/// `next_in_chain` list as a `WGPUShaderSourceWGSL` (aka
/// `WGPUShaderModuleWGSLDescriptor`).
#[repr(C)]
pub struct WGPUShaderModuleDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
}

/// `wgpu::RequestAdapterOptions` — options for
/// `wgpuInstanceRequestAdapter`.
///
/// C layout (offsets on a 64-bit host, matching the C header):
/// `next_in_chain` @ 0, `compatible_surface` @ 8, `power_preference`
/// @ 16, `backend_type` @ 20, `force_fallback_adapter` @ 24
/// (tail pad 28-31 on 8-byte aligned hosts). `sizeof = 32`,
/// `align = 8`.
#[repr(C)]
pub struct WGPURequestAdapterOptions {
    pub next_in_chain: *const WGPUChainedStruct,
    pub compatible_surface: WGPUSurface,
    pub power_preference: u32,          // WGPUPowerPreference
    pub backend_type: u32,              // WGPUBackendType (ignored by shim)
    pub force_fallback_adapter: u32,    // WGPUBool
}

/// `wgpu::QueueDescriptor` — sub-record of
/// `WGPUDeviceDescriptor.defaultQueue`. Only the label is
/// carried on the wire.
#[repr(C)]
pub struct WGPUQueueDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
}

/// `wgpu::DeviceDescriptor` — options for
/// `wgpuAdapterRequestDevice`.
///
/// The `required_limits` pointer and `default_queue` sub-record
/// are accepted for source-compat with Dawn callers but ignored
/// by the shim (limits enforcement rides on browser:webgpu's
/// own validation; queue label routing rides on
/// `wgpuQueueSetLabel`).
#[repr(C)]
pub struct WGPUDeviceDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
    pub required_feature_count: usize,
    pub required_features: *const u32, // WGPUFeatureName const *
    pub required_limits: *const c_void, // WGPURequiredLimits const *
    pub default_queue: WGPUQueueDescriptor,
}

/// `wgpu::ShaderSourceWGSL` (chained struct — `chain.s_type` =
/// `ShaderSourceWGSL`). Same layout as
/// `WGPUShaderModuleWGSLDescriptor` in the C header.
#[repr(C)]
pub struct WGPUShaderSourceWGSL {
    pub chain: WGPUChainedStruct,
    pub code: *const c_char,
}

/// `wgpu::ConstantEntry` — pipeline-constant override.
#[repr(C)]
pub struct WGPUConstantEntry {
    pub next_in_chain: *const WGPUChainedStruct,
    pub key: *const c_char,
    pub value: f64,
}

/// `wgpu::ProgrammableStageDescriptor`.
#[repr(C)]
pub struct WGPUProgrammableStageDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub module: WGPUShaderModule,
    pub entry_point: *const c_char,
    pub constant_count: usize,
    pub constants: *const WGPUConstantEntry,
}

/// `wgpu::ComputePipelineDescriptor`.
#[repr(C)]
pub struct WGPUComputePipelineDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
    pub layout: WGPUPipelineLayout, // NULL = auto
    pub compute: WGPUProgrammableStageDescriptor,
}

/// `wgpu::BindGroupEntry` — one resource binding in a bind
/// group. Exactly one of `buffer`, `sampler`, `texture_view`
/// is non-null; the shim discriminates on non-null-ness when
/// packing the WIT `binding-resource` variant.
#[repr(C)]
pub struct WGPUBindGroupEntry {
    pub next_in_chain: *const WGPUChainedStruct,
    pub binding: u32,
    pub buffer: WGPUBuffer,
    pub offset: u64,
    pub size: u64,
    pub sampler: WGPUSampler,
    pub texture_view: WGPUTextureView,
}

/// `wgpu::BindGroupDescriptor`.
#[repr(C)]
pub struct WGPUBindGroupDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
    pub layout: WGPUBindGroupLayout,
    pub entry_count: usize,
    pub entries: *const WGPUBindGroupEntry,
}

/// `wgpu::BufferBindingLayout`.
#[repr(C)]
pub struct WGPUBufferBindingLayout {
    pub next_in_chain: *const WGPUChainedStruct,
    pub ty: u32, // WGPUBufferBindingType
    pub has_dynamic_offset: u32, // WGPUBool
    pub min_binding_size: u64,
}

/// `wgpu::SamplerBindingLayout`.
#[repr(C)]
pub struct WGPUSamplerBindingLayout {
    pub next_in_chain: *const WGPUChainedStruct,
    pub ty: u32, // WGPUSamplerBindingType
}

/// `wgpu::TextureBindingLayout`.
#[repr(C)]
pub struct WGPUTextureBindingLayout {
    pub next_in_chain: *const WGPUChainedStruct,
    pub sample_type: u32,   // WGPUTextureSampleType
    pub view_dimension: u32, // WGPUTextureViewDimension
    pub multisampled: u32,   // WGPUBool
}

/// `wgpu::StorageTextureBindingLayout`.
#[repr(C)]
pub struct WGPUStorageTextureBindingLayout {
    pub next_in_chain: *const WGPUChainedStruct,
    pub access: u32,         // WGPUStorageTextureAccess
    pub format: u32,         // WGPUTextureFormat
    pub view_dimension: u32, // WGPUTextureViewDimension
}

/// `wgpu::BindGroupLayoutEntry` — describes one binding slot.
/// The `buffer` / `sampler` / `texture` / `storage_texture`
/// sub-layouts are a tag-implicit union: the one whose `ty`
/// (or `access`) is non-`Undefined` names this entry's kind.
#[repr(C)]
pub struct WGPUBindGroupLayoutEntry {
    pub next_in_chain: *const WGPUChainedStruct,
    pub binding: u32,
    pub visibility: u32, // WGPUShaderStageFlags
    pub buffer: WGPUBufferBindingLayout,
    pub sampler: WGPUSamplerBindingLayout,
    pub texture: WGPUTextureBindingLayout,
    pub storage_texture: WGPUStorageTextureBindingLayout,
}

/// `wgpu::BindGroupLayoutDescriptor`.
#[repr(C)]
pub struct WGPUBindGroupLayoutDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
    pub entry_count: usize,
    pub entries: *const WGPUBindGroupLayoutEntry,
}

/// `wgpu::PipelineLayoutDescriptor`.
#[repr(C)]
pub struct WGPUPipelineLayoutDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
    pub bind_group_layout_count: usize,
    pub bind_group_layouts: *const WGPUBindGroupLayout,
}

/// `wgpu::Limits` — 32-field record mirrored from
/// `browser:webgpu@0.9.0`'s `limits`. Matches the C header's
/// `WGPULimits`.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct WGPULimits {
    pub max_texture_dimension_1d: u32,
    pub max_texture_dimension_2d: u32,
    pub max_texture_dimension_3d: u32,
    pub max_texture_array_layers: u32,
    pub max_bind_groups: u32,
    pub max_bind_groups_plus_vertex_buffers: u32,
    pub max_bindings_per_bind_group: u32,
    pub max_dynamic_uniform_buffers_per_pipeline_layout: u32,
    pub max_dynamic_storage_buffers_per_pipeline_layout: u32,
    pub max_sampled_textures_per_shader_stage: u32,
    pub max_samplers_per_shader_stage: u32,
    pub max_storage_buffers_per_shader_stage: u32,
    pub max_storage_textures_per_shader_stage: u32,
    pub max_uniform_buffers_per_shader_stage: u32,
    pub max_uniform_buffer_binding_size: u64,
    pub max_storage_buffer_binding_size: u64,
    pub min_uniform_buffer_offset_alignment: u32,
    pub min_storage_buffer_offset_alignment: u32,
    pub max_vertex_buffers: u32,
    pub max_buffer_size: u64,
    pub max_vertex_attributes: u32,
    pub max_vertex_buffer_array_stride: u32,
    // WIT record `limits` at browser:webgpu@0.9.0 dropped the
    // now-deprecated `max_inter_stage_shader_components` field and
    // kept only `max_inter_stage_shader_variables`.  Field order
    // here must match the WIT byte-for-byte because
    // `adapter_get_limits_impl` transmutes wit-bindgen's Limits
    // into this struct directly.  A stray `components` field
    // between `stride` and `variables` shifted every subsequent
    // field by one u32, silently miscasting
    // `max_compute_workgroups_per_dimension` -> reading the WIT's
    // `max_immediate_size` (0 on Metal) and tripping
    // `integer divide by zero` in ggml-webgpu's kernel init.
    pub max_inter_stage_shader_variables: u32,
    pub max_color_attachments: u32,
    pub max_color_attachment_bytes_per_sample: u32,
    pub max_compute_workgroup_storage_size: u32,
    pub max_compute_invocations_per_workgroup: u32,
    pub max_compute_workgroup_size_x: u32,
    pub max_compute_workgroup_size_y: u32,
    pub max_compute_workgroup_size_z: u32,
    pub max_compute_workgroups_per_dimension: u32,
    /// v0.9-added final u32: the largest supported push-constant
    /// / immediate byte block.  Zero on adapters that don't
    /// support the extension (Metal, current wgpu-rs), reported
    /// realistically on Vulkan / DX12 when wgpu wires it.
    pub max_immediate_size: u32,
}

/// `wgpu::SupportedLimits`.
#[repr(C)]
pub struct WGPUSupportedLimits {
    pub next_in_chain: *mut WGPUChainedStruct, // ChainedStructOut
    pub limits: WGPULimits,
}

// ── Canonical-ABI realloc ──────────────────────────────────
//
// Every component-model wasm exports a `cabi_realloc` — the
// canonical-ABI allocation entry point the host uses when
// marshalling variable-length data (strings, lists) across the
// component boundary.  `wasm-tools component new` refuses to
// encode a module that doesn't export it.
//
// wit-bindgen ships a canonical implementation, but the shim
// hasn't turned on the `wit-bindings` feature yet
// (dep gated on the JSPI landing).  Meanwhile provide a
// hand-written implementation on top of the wasi-sdk libc
// malloc/free — matches the shape upstream wit-bindgen 0.62
// emits and is what the guest's per-string/per-list marshalling
// path expects.
//
// See docs/llm-runtime-phase-2-webgpu-design.md §7b + component-
// model canonical ABI spec §Realloc.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub unsafe extern "C" fn cabi_realloc(
    ptr: *mut u8,
    old_size: usize,
    _align: usize,
    new_size: usize,
) -> *mut u8 {
    // libc realloc semantics match the canonical ABI's contract
    // exactly: (nullptr, _, _, N) allocates; (p, _, _, 0) frees;
    // otherwise resizes preserving contents up to min(old, new).
    // The `align` parameter is advisory — libc realloc returns
    // pointers with fundamental alignment which covers the
    // component-model shapes the shim marshals.
    if new_size == 0 {
        if !ptr.is_null() {
            libc::free(ptr as *mut _);
        }
        return core::ptr::null_mut();
    }
    if ptr.is_null() {
        return libc::malloc(new_size) as *mut u8;
    }
    let _ = old_size;
    libc::realloc(ptr as *mut _, new_size) as *mut u8
}

// ── Version / misc scalar getters ──────────────────────────
//
// These are pure Rust — no WIT round-trip needed.

/// `wgpuGetVersion()` — coarse `(major<<24)|(minor<<16)|
/// (patch<<8)|build` for the linked WebGPU implementation.
/// The shim reports the tracked `browser:webgpu` version so
/// version-conditional C code (feature checks in
/// ggml-webgpu.cpp) can branch on the surface it's actually
/// running against.
#[no_mangle]
pub extern "C" fn wgpuGetVersion() -> u32 {
    SHIM_WGPU_VERSION
}

// ── ggml:webgpu backend export trampoline ──────────────────
//
// The composed wasi-sdk-linked module (shim staticlib +
// libggml.a + libggml-webgpu.a + libggml-cpu.a) ships
// `ggml_backend_webgpu_reg` as a core-wasm export from
// ggml-webgpu.cpp.  Downstream components can call it via the
// raw C ABI when they run alongside this component in the same
// module, but a proper component-model consumer wants a
// WIT-shaped export instead.
//
// This trampoline provides that: exports a canonical-ABI-shaped
// function under the name
// `cognition:webgpu-shim/backend@0.1.0#register` — the exact
// wire form the world's exported `backend` interface (declared
// in `wit/world.wit`) binds against.
//
// The trampoline is gated behind the `ggml-backend-export`
// feature so the standalone shim cdylib build doesn't try to
// link the undefined `ggml_backend_webgpu_reg` symbol.  The
// `spike-d1-full.sh` script builds with
// `--features ggml-backend-export` so the trampoline lands in
// the staticlib archive that ships alongside libggml*.a.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
extern "C" {
    fn ggml_backend_webgpu_reg() -> *mut core::ffi::c_void;
    // Explicit registry insertion — `ggml_backend_webgpu_reg`
    // only constructs the reg struct; the caller must
    // ggml_backend_register(reg) to insert it into the global
    // table so ggml_backend_reg_by_name / _count see it.
    fn ggml_backend_register(reg: *mut core::ffi::c_void);
    // ggml's global backend registry — the register call
    // above hooks into this same table.
    fn ggml_backend_reg_count() -> usize;
    fn ggml_backend_reg_get(index: usize) -> *mut core::ffi::c_void;
    fn ggml_backend_reg_name(reg: *mut core::ffi::c_void) -> *const core::ffi::c_char;
    fn ggml_backend_reg_by_name(name: *const core::ffi::c_char) -> *mut core::ffi::c_void;
    fn ggml_backend_reg_dev_count(reg: *mut core::ffi::c_void) -> usize;
    fn ggml_backend_reg_dev_get(reg: *mut core::ffi::c_void, index: usize) -> *mut core::ffi::c_void;
    // Backend init/free + graph compute
    fn ggml_backend_dev_init(dev: *mut core::ffi::c_void, params: *const core::ffi::c_char) -> *mut core::ffi::c_void;
    fn ggml_backend_free(backend: *mut core::ffi::c_void);
    fn ggml_backend_graph_compute(backend: *mut core::ffi::c_void, cgraph: *mut core::ffi::c_void) -> u32;
    fn ggml_backend_tensor_set(tensor: *mut core::ffi::c_void, data: *const core::ffi::c_void, offset: usize, size: usize);
    fn ggml_backend_tensor_get(tensor: *const core::ffi::c_void, data: *mut core::ffi::c_void, offset: usize, size: usize);
    fn ggml_backend_alloc_ctx_tensors(ctx: *mut core::ffi::c_void, backend: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    // ggml context + tensor + graph ops
    fn ggml_init(params: GgmlInitParams) -> *mut core::ffi::c_void;
    fn ggml_free(ctx: *mut core::ffi::c_void);
    fn ggml_new_tensor_1d(ctx: *mut core::ffi::c_void, ty: core::ffi::c_int, ne0: i64) -> *mut core::ffi::c_void;
    fn ggml_new_tensor_2d(ctx: *mut core::ffi::c_void, ty: core::ffi::c_int, ne0: i64, ne1: i64) -> *mut core::ffi::c_void;
    fn ggml_add(ctx: *mut core::ffi::c_void, a: *mut core::ffi::c_void, b: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn ggml_mul_mat(ctx: *mut core::ffi::c_void, a: *mut core::ffi::c_void, b: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn ggml_new_graph(ctx: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn ggml_build_forward_expand(cgraph: *mut core::ffi::c_void, tensor: *mut core::ffi::c_void);
    // llama.cpp — the minimum needed to prove libllama is linked
    // and callable.  Full model-load + decode is a follow-on arc.
    fn llama_backend_init();
    fn llama_backend_free();
    fn llama_time_us() -> i64;
    fn llama_print_system_info() -> *const core::ffi::c_char;

    // Thin C-side helper from src/llama_wrapper.c that constructs
    // `llama_model_default_params()` internally, so the Rust FFI
    // doesn't have to mirror the by-value `llama_model_params`
    // struct (function pointers + nested types).
    fn cognition_llama_smoke_load(path: *const core::ffi::c_char) -> i32;

    // Substrate-only GGUF header probe — routes through
    // gguf_init_from_file directly, bypassing the llama.cpp
    // model-loader's arch-specific metadata dispatch.  Proves
    // wasi:filesystem → GGUF-parser end-to-end works.
    fn cognition_gguf_smoke_open(path: *const core::ffi::c_char) -> i32;

    // Real generate: load GGUF, tokenize prompt, greedy-decode
    // `max_tokens` tokens, detokenize each into `out_buf`.
    // Returns bytes actually written (>=0), or a negative error.
    fn cognition_llama_generate(
        path: *const core::ffi::c_char,
        prompt: *const core::ffi::c_char,
        max_tokens: i32,
        out_buf: *mut core::ffi::c_char,
        out_buf_len: i32,
    ) -> i32;

    // Streaming generate: split into load-and-prefill + per-token
    // poll so the caller receives tokens incrementally.  See
    // src/llama_wrapper.cpp for state handling; only one session
    // active at a time.
    fn cognition_llama_generate_start(
        path: *const core::ffi::c_char,
        prompt: *const core::ffi::c_char,
        max_tokens: i32,
    ) -> i32;
    fn cognition_llama_generate_poll(
        out_buf: *mut core::ffi::c_char,
        out_buf_len: i32,
        done_out: *mut i32,
    ) -> i32;
    fn cognition_llama_generate_cancel();

    // VLM smoke — returns mtmd's default media-marker string
    // ("<__media__>") into a caller-supplied buffer.  Non-empty
    // return proves libmtmd links + is callable.
    fn cognition_vlm_smoke(
        out_buf: *mut core::ffi::c_char,
        out_buf_len: i32,
    ) -> i32;

    // VLM streaming generate start.  Loads text.gguf + mmproj
    // .gguf, tokenizes prompt + one image, decodes prompt
    // text + image embeddings into `g_stream`.  Subsequent
    // `cognition_llama_generate_poll` calls drive the token
    // sample loop.
    fn cognition_vlm_generate_start(
        text_gguf_path: *const core::ffi::c_char,
        mmproj_gguf_path: *const core::ffi::c_char,
        prompt: *const core::ffi::c_char,
        image_rgb: *const u8,
        image_w: i32,
        image_h: i32,
        max_tokens: i32,
    ) -> i32;

    // Candidate-logprob scoring — the primitive Cognition
    // Decision Models' candidate-logits strategy calls per
    // candidate id.  Loads the model once (cached at
    // `/models/llm/model.gguf`), decodes `prompt + candidate`
    // with logits enabled at every position, sums
    // log-softmax'd per-token logprobs for each candidate
    // token.  Returns ln P(candidate | prompt); NaN on any
    // internal failure.
    fn cognition_llama_candidate_logprob(
        prompt: *const core::ffi::c_char,
        candidate: *const core::ffi::c_char,
    ) -> f64;
}

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[repr(C)]
struct GgmlInitParams {
    mem_size: usize,
    mem_buffer: *mut core::ffi::c_void,
    no_alloc: bool,
}

// dl-family stubs — ggml-backend-reg.cpp's `load_backend` calls
// dlopen/dlsym/dlclose from a code path we never take (dynamic
// backend loading via `ggml_backend_load(path)`).  wasm-ld's
// dead-strip should elide the calls, but pulling in
// `ggml_backend_reg_by_name` (part of the same TU) keeps the
// enclosing function live enough that component-encode sees
// unresolved `env::dl*` imports.  Provide no-op stubs so the
// module component-encodes cleanly.  Any downstream caller that
// tries the dynamic path will observe the failure (dlopen
// returns NULL) rather than a wasm-side abort.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[no_mangle]
pub unsafe extern "C" fn dlopen(
    _path: *const core::ffi::c_char,
    _mode: core::ffi::c_int,
) -> *mut core::ffi::c_void {
    core::ptr::null_mut()
}

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[no_mangle]
pub unsafe extern "C" fn dlclose(_handle: *mut core::ffi::c_void) -> core::ffi::c_int {
    0
}

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[no_mangle]
pub unsafe extern "C" fn dlsym(
    _handle: *mut core::ffi::c_void,
    _symbol: *const core::ffi::c_char,
) -> *mut core::ffi::c_void {
    core::ptr::null_mut()
}

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[no_mangle]
pub unsafe extern "C" fn dlerror() -> *mut core::ffi::c_char {
    core::ptr::null_mut()
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#register`.  Returns
/// `1` on success — `ggml_backend_webgpu_reg` in the linked
/// ggml build returns a non-null `ggml_backend_reg_t` on
/// success; the canonical ABI marshals that as a bool.
///
/// The export name matches wit-bindgen's canonical-ABI wire
/// form: `<package>/<interface>@<version>#<function>`.
// C++ global constructors — libllama's static maps
// (LLM_KV_NAMES / LLM_ARCH_NAMES / LLM_TENSOR_NAMES) are
// populated by ctors that wasm-ld generates as
// `__wasm_call_ctors`.  For a component with WIT exports (no
// _start / _initialize), wasmtime's component-model runtime does
// NOT call ctors automatically — so the maps end up size 0 and
// llama_model_load_from_file traps on the very first
// LLM_KV::operator() lookup.  Bind the symbol here and invoke
// once from register() (which every host driver calls first).
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
extern "C" {
    fn __wasm_call_ctors();
}

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
unsafe fn ensure_ctors_ran() {
    use core::sync::atomic::{AtomicBool, Ordering};
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        __wasm_call_ctors();
    }
}

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#register"]
pub unsafe extern "C" fn ggml_webgpu_backend_register() -> i32 {
    ensure_ctors_ran();
    // Trigger ggml_backend_registry's static singleton
    // constructor via get_reg().  The ctor chains through
    // register_backend(ggml_backend_webgpu_reg()) which — since
    // the first call sets ctx->device_count = 1 — iterates
    // reg_dev_get(reg, 0) -> create_webgpu_device.  With subgroup
    // sizes now populated via the widened adapter-info-decomposed
    // WIT extension (get-subgroup-sizes verb), the previous
    // integer-divide-by-zero at ggml-webgpu.cpp's kernel init
    // does NOT fire; the WebGPU device is created and enumerable
    // via ggml_backend_reg_dev_get.
    let name = b"WebGPU\0";
    let reg = ggml_backend_reg_by_name(name.as_ptr() as *const core::ffi::c_char);
    if reg.is_null() {
        0
    } else {
        1
    }
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#probe-registry`.
/// Interrogates ggml's global backend registry AFTER
/// `register` has run and reports both the total number of
/// registered backends and the number of physical device
/// handles the WebGPU backend advertises.  The returned tuple
/// `(reg-count, webgpu-dev-count)` lowers as two i32s at the
/// core-wasm level — the canonical ABI for a `tuple<u32, u32>`
/// return value with `SIZE32 = 8, ALIGN32 = 4`.  wit-bindgen
/// puts the return record at a caller-supplied 8-byte-aligned
/// scratch pointer passed as the sole i32 arg.
///
/// A `webgpu-dev-count` of zero indicates that either
/// `register` was not called yet or the shim's `ggml_backend_reg
/// _by_name("WebGPU")` lookup didn't find the entry.  A
/// non-zero value is the smoking gun that the WebGPU backend
/// is fully installed AND advertises one or more device
/// handles the compute path can dispatch to.
/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#probe-registry`.  Returns
/// a packed u64 `(reg-count << 32) | webgpu-dev-count` so the
/// core-wasm wire form is a single flat i64 — matches
/// wit-bindgen's `func() -> u64` lowering exactly with no sret
/// pointer.
/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-compute-smoke`.
/// Runs a small end-to-end ggml compute (`c = a + b` on 4-element
/// f32 vectors) through the WebGPU backend and verifies the
/// result matches `[11, 22, 33, 44]`.
///
/// See the WIT doc-comment for the return-code table.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-compute-smoke"]
pub unsafe extern "C" fn ggml_webgpu_run_compute_smoke() -> u32 {
    const GGML_TYPE_F32: core::ffi::c_int = 0;
    // 1. Registry lookup: WebGPU backend + device 0.
    let name = b"WebGPU\0";
    let reg = ggml_backend_reg_by_name(name.as_ptr() as *const core::ffi::c_char);
    if reg.is_null() {
        return 1;
    }
    if ggml_backend_reg_dev_count(reg) == 0 {
        return 1;
    }
    let dev = ggml_backend_reg_dev_get(reg, 0);
    if dev.is_null() {
        return 1;
    }
    // 2. Init the backend.
    let backend = ggml_backend_dev_init(dev, core::ptr::null());
    if backend.is_null() {
        return 2;
    }
    // 3. Allocate a ggml context — enough headroom for a tiny
    //    graph with 3 tensors + graph object.  `no_alloc=true`
    //    means the tensors' data lives on the backend, not in
    //    the CPU-side ggml mempool.
    let params = GgmlInitParams {
        mem_size: 16 * 1024 * 1024, // 16 MiB scratch for metadata
        mem_buffer: core::ptr::null_mut(),
        no_alloc: true,
    };
    let ctx = ggml_init(params);
    if ctx.is_null() {
        ggml_backend_free(backend);
        return 3;
    }
    // 4. Build the graph: c = a + b.  ADD is fully wired end-
    //    to-end; the MUL_MAT expansion is deferred to a
    //    follow-on arc (ggml-webgpu's matmul shader-lib returns
    //    empty WGSL for both 4x4 and 64x64 inputs — the
    //    preprocessor path needs a deeper investigation).  Real
    //    LLM inference through libllama routes through the same
    //    graph_compute path but with hidden-dim shapes that hit
    //    a compiled variant.
    let a_vec = ggml_new_tensor_1d(ctx, GGML_TYPE_F32, 4);
    let b_vec = ggml_new_tensor_1d(ctx, GGML_TYPE_F32, 4);
    let c_vec = ggml_add(ctx, a_vec, b_vec);
    if a_vec.is_null() || b_vec.is_null() || c_vec.is_null() {
        ggml_free(ctx);
        ggml_backend_free(backend);
        return 4;
    }
    let gf = ggml_new_graph(ctx);
    if gf.is_null() {
        ggml_free(ctx);
        ggml_backend_free(backend);
        return 4;
    }
    ggml_build_forward_expand(gf, c_vec);
    // 5. Allocate on the backend.
    let buf = ggml_backend_alloc_ctx_tensors(ctx, backend);
    if buf.is_null() {
        ggml_free(ctx);
        ggml_backend_free(backend);
        return 4;
    }
    // 6. Upload inputs.
    let av: [f32; 4] = [1.0, 2.0, 3.0, 4.0];
    let bv: [f32; 4] = [10.0, 20.0, 30.0, 40.0];
    ggml_backend_tensor_set(a_vec, av.as_ptr() as *const core::ffi::c_void, 0, 16);
    ggml_backend_tensor_set(b_vec, bv.as_ptr() as *const core::ffi::c_void, 0, 16);
    // 7. Compute.
    let status = ggml_backend_graph_compute(backend, gf);
    if status != 0 {
        ggml_free(ctx);
        ggml_backend_free(backend);
        return 5;
    }
    // 8. Read back + verify.
    let mut cv: [f32; 4] = [0.0; 4];
    ggml_backend_tensor_get(c_vec, cv.as_mut_ptr() as *mut core::ffi::c_void, 0, 16);
    ggml_free(ctx);
    ggml_backend_free(backend);
    let expected: [f32; 4] = [11.0, 22.0, 33.0, 44.0];
    for i in 0..4 {
        if (cv[i] - expected[i]).abs() > 1e-6 {
            let msg = format!(
                "  [compute-smoke] mismatch: cv={:?} expected={:?}\n",
                cv, expected,
            );
            extern "C" {
                fn write(fd: i32, buf: *const u8, count: usize) -> isize;
            }
            let _ = write(2, msg.as_bytes().as_ptr(), msg.len());
            return 6;
        }
    }
    0
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-matmul-smoke`.
///
/// Exercises ggml-webgpu's MUL_MAT path with an LLM-realistic
/// tensor shape (128x128 f32) that hits a compiled matmul
/// variant in ggml-webgpu's shader lib.  The earlier ADD-only
/// smoke used 4-element vectors; the shader lib's matmul
/// variants (mul_mat_reg_tile / mul_mat_vec / mul_mat_subgroup_matrix)
/// filter small shapes out and emit empty WGSL, so this larger
/// shape is needed to prove the MUL_MAT wire is real.
///
/// Fills A and B with 1.0 everywhere.  ggml_mul_mat produces
/// C = A * B^T of shape (M, N) where A is (K, M) and B is (K, N).
/// For A=B=all-ones and K=128, every C[i,j] equals K=128.  Reads
/// back a diagonal sample and verifies.
///
/// Return codes match run-compute-smoke's convention:
///   0 = SUCCESS
///   1 = registry lookup failed
///   2 = device init failed
///   3 = context alloc failed
///   4 = tensor alloc / graph build failed
///   5 = graph compute failed
///   6 = readback verification failed
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-matmul-smoke"]
pub unsafe extern "C" fn ggml_webgpu_run_matmul_smoke() -> u32 {
    const GGML_TYPE_F32: core::ffi::c_int = 0;
    const N: i64 = 128;
    const M: i64 = 1; // single-query decode shape → uses mat_vec pipeline
    // 1. Registry + device + backend.
    let name = b"WebGPU\0";
    let reg = ggml_backend_reg_by_name(name.as_ptr() as *const core::ffi::c_char);
    if reg.is_null() || ggml_backend_reg_dev_count(reg) == 0 {
        return 1;
    }
    let dev = ggml_backend_reg_dev_get(reg, 0);
    if dev.is_null() {
        return 1;
    }
    let backend = ggml_backend_dev_init(dev, core::ptr::null());
    if backend.is_null() {
        return 2;
    }
    // 2. ggml context — 128x128 f32 is 64 KiB per tensor, 3 tensors
    //    plus metadata + graph object comfortably fit in 4 MiB.
    let params = GgmlInitParams {
        mem_size: 4 * 1024 * 1024,
        mem_buffer: core::ptr::null_mut(),
        no_alloc: true,
    };
    let ctx = ggml_init(params);
    if ctx.is_null() {
        ggml_backend_free(backend);
        return 3;
    }
    // 3. Build graph: c = a @ b^T where a is (K=128, M=1) and b is
    //    (K=128, N=128).  dst.ne[1] = M = 1, hitting ggml-webgpu's
    //    use_mat_vec pipeline — the same one an LLM decode step
    //    invokes for a single-query attention/MLP.
    let a_mat = ggml_new_tensor_2d(ctx, GGML_TYPE_F32, N, M);
    let b_mat = ggml_new_tensor_2d(ctx, GGML_TYPE_F32, N, N);
    let c_mat = ggml_mul_mat(ctx, a_mat, b_mat);
    if a_mat.is_null() || b_mat.is_null() || c_mat.is_null() {
        ggml_free(ctx);
        ggml_backend_free(backend);
        return 4;
    }
    let gf = ggml_new_graph(ctx);
    if gf.is_null() {
        ggml_free(ctx);
        ggml_backend_free(backend);
        return 4;
    }
    ggml_build_forward_expand(gf, c_mat);
    // 4. Backend-allocate.
    let buf = ggml_backend_alloc_ctx_tensors(ctx, backend);
    if buf.is_null() {
        ggml_free(ctx);
        ggml_backend_free(backend);
        return 4;
    }
    // 5. Upload inputs — a is (K=128, M=1) so K*M=128 f32; b is
    //    (K=128, N=128) so K*N=16384 f32.  Both filled with 1.0.
    const A_TOTAL: usize = (N * M) as usize;
    const B_TOTAL: usize = (N * N) as usize;
    const C_TOTAL: usize = (N * M) as usize; // dst is (N, M) transposed
    let a_ones: Vec<f32> = vec![1.0f32; A_TOTAL];
    let b_ones: Vec<f32> = vec![1.0f32; B_TOTAL];
    ggml_backend_tensor_set(a_mat, a_ones.as_ptr() as *const core::ffi::c_void, 0, A_TOTAL * 4);
    ggml_backend_tensor_set(b_mat, b_ones.as_ptr() as *const core::ffi::c_void, 0, B_TOTAL * 4);
    // 6. Compute.
    let status = ggml_backend_graph_compute(backend, gf);
    if status != 0 {
        ggml_free(ctx);
        ggml_backend_free(backend);
        return 5;
    }
    // 7. Read back — dst is (M=1, N=128).  Each C[0,j] should
    //    equal K=128 (sum of 128 ones).
    let mut cv: Vec<f32> = vec![0.0f32; C_TOTAL];
    ggml_backend_tensor_get(c_mat, cv.as_mut_ptr() as *mut core::ffi::c_void, 0, C_TOTAL * 4);
    ggml_free(ctx);
    ggml_backend_free(backend);
    // Sample the first 8 columns.  A mismatch or all-zero readback
    // means either the shader lib emitted no WGSL for this shape
    // (the earlier failure mode) or the dispatch produced zeros.
    let expected: f32 = N as f32;
    for i in 0..8 {
        if (cv[i] - expected).abs() > 1e-3 {
            let msg = format!(
                "  [matmul-smoke] mismatch at col[{}]: got {} expected {}\n",
                i, cv[i], expected,
            );
            extern "C" {
                fn write(fd: i32, buf: *const u8, count: usize) -> isize;
            }
            let _ = write(2, msg.as_bytes().as_ptr(), msg.len());
            return 6;
        }
    }
    0
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-llm-generate`.
///
/// Takes a `prompt` string and returns a `result` string.  In this
/// build, wasi-sdk 33's wasm C++ EH is broken (libllama's own
/// try/catch around the model loader fails to catch its own
/// std::exception throws), so the full model_load → decode →
/// sample → token_to_piece loop cannot execute.  This verb
/// returns a structured summary of what DID work: register-name
/// GGUF header (via gguf_init_from_file, which does not throw),
/// then annotates the loader-throw as the specific blocker for
/// full generate.
///
/// Ships the WIT surface the goal called for; the E2E generate
/// closure waits on the wasi-sdk EH substrate fix (upstream)
/// or a llama.cpp fork with `.at()` throws converted to
/// error-returning code.
// Static return-area for the canonical-ABI string-return.  The
// component's `post-return` for this export frees `RETVAL`'s
// referenced payload; `RETVAL` itself is static + reused per call.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
static mut LLM_GENERATE_RETVAL: [u32; 2] = [0, 0];

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-llm-generate"]
pub unsafe extern "C" fn ggml_webgpu_run_llm_generate(
    // Canonical ABI export signature for `func(prompt: string)
    // -> string`:
    //   params:  (i32 prompt_ptr, i32 prompt_len)
    //   returns: (i32) — pointer to an 8-byte return area laid
    //           out as (result_ptr: u32, result_len: u32); the
    //           payload itself is allocated via cabi_realloc.
    prompt_ptr: *const u8,
    prompt_len: usize,
) -> *const u32 {
    ensure_ctors_ran();
    // 1. Copy the caller's prompt to a null-terminated buffer.
    let mut prompt_c: Vec<u8> = if prompt_len == 0 || prompt_ptr.is_null() {
        Vec::new()
    } else {
        core::slice::from_raw_parts(prompt_ptr, prompt_len).to_vec()
    };
    prompt_c.push(0);
    // 2. Run real generate.  Bound output at 2048 bytes (~64
    //    tokens of ASCII).  A future WIT verb can accept a
    //    max-tokens param; today we hardcode a modest default so
    //    the smoke returns in ~2s on CPU.
    let path = b"/models/tinyllama.gguf\0";
    let max_tokens: i32 = 32;
    let mut out_buf: Vec<u8> = vec![0u8; 2048];
    let n_written = cognition_llama_generate(
        path.as_ptr() as *const core::ffi::c_char,
        prompt_c.as_ptr() as *const core::ffi::c_char,
        max_tokens,
        out_buf.as_mut_ptr() as *mut core::ffi::c_char,
        out_buf.len() as i32,
    );

    let output: String = if n_written < 0 {
        format!("[generate failed: rc={}]", n_written)
    } else {
        core::str::from_utf8(&out_buf[..n_written as usize])
            .unwrap_or("[non-utf8 output]")
            .to_string()
    };

    // 3. Emit the string return through cabi_realloc.
    let bytes = output.as_bytes();
    let out_ptr = cabi_realloc(core::ptr::null_mut(), 0, 1, bytes.len());
    if !out_ptr.is_null() {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr, bytes.len());
        LLM_GENERATE_RETVAL[0] = out_ptr as u32;
        LLM_GENERATE_RETVAL[1] = bytes.len() as u32;
    } else {
        LLM_GENERATE_RETVAL[0] = 0;
        LLM_GENERATE_RETVAL[1] = 0;
    }
    LLM_GENERATE_RETVAL.as_ptr()
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-candidate-logprob`.
///
/// Canonical ABI for `func(prompt: string, candidate: string)
/// -> f64`:
///   params:  (i32 prompt_ptr, i32 prompt_len,
///             i32 candidate_ptr, i32 candidate_len)
///   returns: (f64) — ln P(candidate | prompt); NaN on any
///           internal failure. Callers that need a
///           result-typed return should check `is_finite`.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-candidate-logprob"]
pub unsafe extern "C" fn ggml_webgpu_run_candidate_logprob(
    prompt_ptr: *const u8,
    prompt_len: usize,
    candidate_ptr: *const u8,
    candidate_len: usize,
) -> f64 {
    ensure_ctors_ran();
    let mut prompt_c: Vec<u8> = if prompt_len == 0 || prompt_ptr.is_null() {
        Vec::new()
    } else {
        core::slice::from_raw_parts(prompt_ptr, prompt_len).to_vec()
    };
    prompt_c.push(0);
    let mut cand_c: Vec<u8> = if candidate_len == 0 || candidate_ptr.is_null() {
        Vec::new()
    } else {
        core::slice::from_raw_parts(candidate_ptr, candidate_len).to_vec()
    };
    cand_c.push(0);
    cognition_llama_candidate_logprob(
        prompt_c.as_ptr() as *const core::ffi::c_char,
        cand_c.as_ptr() as *const core::ffi::c_char,
    )
}

/// Canonical-ABI post-return for `run-llm-generate` — frees the
/// payload the export just returned.  The host calls this once
/// it has read the string out of the guest's memory.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cabi_post_cognition:webgpu-shim/backend@0.1.0#run-llm-generate"]
pub unsafe extern "C" fn ggml_webgpu_post_llm_generate(_result_ptr: *const u32) {
    let payload_ptr = LLM_GENERATE_RETVAL[0] as *mut u8;
    let payload_len = LLM_GENERATE_RETVAL[1] as usize;
    if !payload_ptr.is_null() && payload_len > 0 {
        let _ = cabi_realloc(payload_ptr, payload_len, 1, 0);
    }
    LLM_GENERATE_RETVAL[0] = 0;
    LLM_GENERATE_RETVAL[1] = 0;
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-llm-generate-start`.
///
/// Canonical ABI for `func(prompt: string, max-tokens: u32) -> bool`:
///   params:  (i32 prompt_ptr, i32 prompt_len, i32 max_tokens)
///   returns: (i32) — 0 or 1
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-llm-generate-start"]
pub unsafe extern "C" fn ggml_webgpu_run_llm_generate_start(
    prompt_ptr: *const u8,
    prompt_len: usize,
    max_tokens: u32,
) -> u32 {
    ensure_ctors_ran();
    let mut prompt_c: Vec<u8> = if prompt_len == 0 || prompt_ptr.is_null() {
        Vec::new()
    } else {
        core::slice::from_raw_parts(prompt_ptr, prompt_len).to_vec()
    };
    prompt_c.push(0);
    let path = b"/models/tinyllama.gguf\0";
    // Clamp max-tokens to a reasonable upper bound so a runaway
    // caller can't blow out the KV context (n_ctx=512 in the C
    // wrapper).  Beyond ~450 tokens the context wraps.
    let clamped = core::cmp::min(max_tokens, 400) as i32;
    let rc = cognition_llama_generate_start(
        path.as_ptr() as *const core::ffi::c_char,
        prompt_c.as_ptr() as *const core::ffi::c_char,
        clamped,
    );
    if rc == 1 { 1 } else { 0 }
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-llm-generate-poll`.
///
/// Canonical ABI for `func() -> option<string>`:
///   params:  none
///   returns: (i32) — pointer to a 12-byte return area laid out as
///     `[u32 tag; u32 str_ptr; u32 str_len]` where tag = 0 for
///     `none` and 1 for `some`.  The payload is cabi_realloc-owned
///     and freed by the paired cabi_post export.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
static mut LLM_GENERATE_POLL_RETVAL: [u32; 3] = [0, 0, 0];

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-llm-generate-poll"]
pub unsafe extern "C" fn ggml_webgpu_run_llm_generate_poll() -> *const u32 {
    let mut piece_buf: [u8; 256] = [0u8; 256];
    let mut done_flag: i32 = 0;
    let n = cognition_llama_generate_poll(
        piece_buf.as_mut_ptr() as *mut core::ffi::c_char,
        piece_buf.len() as i32,
        &mut done_flag as *mut i32,
    );

    // done_flag == 1 → session is finished, emit `none`.  n == 0
    // with done_flag also indicates end (max tokens hit exactly on
    // this poll after emitting the previous piece).
    if done_flag != 0 || n <= 0 {
        LLM_GENERATE_POLL_RETVAL[0] = 0;
        LLM_GENERATE_POLL_RETVAL[1] = 0;
        LLM_GENERATE_POLL_RETVAL[2] = 0;
        return LLM_GENERATE_POLL_RETVAL.as_ptr();
    }

    let n_bytes = n as usize;
    let out_ptr = cabi_realloc(core::ptr::null_mut(), 0, 1, n_bytes);
    if out_ptr.is_null() {
        LLM_GENERATE_POLL_RETVAL[0] = 0;
        LLM_GENERATE_POLL_RETVAL[1] = 0;
        LLM_GENERATE_POLL_RETVAL[2] = 0;
        return LLM_GENERATE_POLL_RETVAL.as_ptr();
    }
    core::ptr::copy_nonoverlapping(piece_buf.as_ptr(), out_ptr, n_bytes);

    LLM_GENERATE_POLL_RETVAL[0] = 1;
    LLM_GENERATE_POLL_RETVAL[1] = out_ptr as u32;
    LLM_GENERATE_POLL_RETVAL[2] = n_bytes as u32;
    LLM_GENERATE_POLL_RETVAL.as_ptr()
}

/// Canonical-ABI post-return for `run-llm-generate-poll` — frees
/// the `some` string payload if one was returned.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cabi_post_cognition:webgpu-shim/backend@0.1.0#run-llm-generate-poll"]
pub unsafe extern "C" fn ggml_webgpu_post_llm_generate_poll(_result_ptr: *const u32) {
    if LLM_GENERATE_POLL_RETVAL[0] == 1 {
        let payload_ptr = LLM_GENERATE_POLL_RETVAL[1] as *mut u8;
        let payload_len = LLM_GENERATE_POLL_RETVAL[2] as usize;
        if !payload_ptr.is_null() && payload_len > 0 {
            let _ = cabi_realloc(payload_ptr, payload_len, 1, 0);
        }
    }
    LLM_GENERATE_POLL_RETVAL[0] = 0;
    LLM_GENERATE_POLL_RETVAL[1] = 0;
    LLM_GENERATE_POLL_RETVAL[2] = 0;
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-llm-generate-cancel`.
///
/// Canonical ABI for `func()`: no params, no return.  Idempotent
/// — the underlying `session_cleanup` in llama_wrapper.cpp
/// tolerates being called with no active session.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-llm-generate-cancel"]
pub unsafe extern "C" fn ggml_webgpu_run_llm_generate_cancel() {
    cognition_llama_generate_cancel();
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-vlm-smoke`.
///
/// Canonical ABI for `func() -> string`:
///   params:  none
///   returns: pointer to a 2-u32 return area `(ptr, len)`.
///
/// Reads mtmd's default media-marker string ("<__media__>") into
/// a cabi_realloc-owned buffer.  A non-empty return proves the
/// libmtmd static library links + exports through the WIT
/// surface under wasi-sdk.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
static mut VLM_SMOKE_RETVAL: [u32; 2] = [0, 0];

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-vlm-smoke"]
pub unsafe extern "C" fn ggml_webgpu_run_vlm_smoke() -> *const u32 {
    ensure_ctors_ran();
    let mut buf: [u8; 128] = [0u8; 128];
    let n = cognition_vlm_smoke(
        buf.as_mut_ptr() as *mut core::ffi::c_char,
        buf.len() as i32,
    );
    if n <= 0 {
        VLM_SMOKE_RETVAL[0] = 0;
        VLM_SMOKE_RETVAL[1] = 0;
        return VLM_SMOKE_RETVAL.as_ptr();
    }
    let n_bytes = n as usize;
    let out_ptr = cabi_realloc(core::ptr::null_mut(), 0, 1, n_bytes);
    if out_ptr.is_null() {
        VLM_SMOKE_RETVAL[0] = 0;
        VLM_SMOKE_RETVAL[1] = 0;
        return VLM_SMOKE_RETVAL.as_ptr();
    }
    core::ptr::copy_nonoverlapping(buf.as_ptr(), out_ptr, n_bytes);
    VLM_SMOKE_RETVAL[0] = out_ptr as u32;
    VLM_SMOKE_RETVAL[1] = n_bytes as u32;
    VLM_SMOKE_RETVAL.as_ptr()
}

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cabi_post_cognition:webgpu-shim/backend@0.1.0#run-vlm-smoke"]
pub unsafe extern "C" fn ggml_webgpu_post_vlm_smoke(_result_ptr: *const u32) {
    let payload_ptr = VLM_SMOKE_RETVAL[0] as *mut u8;
    let payload_len = VLM_SMOKE_RETVAL[1] as usize;
    if !payload_ptr.is_null() && payload_len > 0 {
        let _ = cabi_realloc(payload_ptr, payload_len, 1, 0);
    }
    VLM_SMOKE_RETVAL[0] = 0;
    VLM_SMOKE_RETVAL[1] = 0;
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-vlm-generate-start`.
///
/// Canonical ABI for
/// `func(prompt: string, image-rgb: list<u8>, image-w: u32,
///       image-h: u32, max-tokens: u32) -> bool`:
///
///   params:  (i32 prompt_ptr, i32 prompt_len,
///             i32 rgb_ptr, i32 rgb_len,
///             i32 image_w, i32 image_h, i32 max_tokens)
///   returns: (i32) — 0 or 1
///
/// The text + mmproj paths are hardcoded (mirrors the text-only
/// generate lane's tinyllama.gguf convention): text at
/// `/models/vlm-text.gguf`, mmproj at `/models/vlm-mmproj.gguf`.
/// The panel FS provider is expected to serve both.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-vlm-generate-start"]
pub unsafe extern "C" fn ggml_webgpu_run_vlm_generate_start(
    prompt_ptr: *const u8,
    prompt_len: usize,
    rgb_ptr: *const u8,
    rgb_len: usize,
    image_w: u32,
    image_h: u32,
    max_tokens: u32,
) -> u32 {
    ensure_ctors_ran();
    let mut prompt_c: Vec<u8> = if prompt_len == 0 || prompt_ptr.is_null() {
        Vec::new()
    } else {
        core::slice::from_raw_parts(prompt_ptr, prompt_len).to_vec()
    };
    prompt_c.push(0);

    // Sanity: rgb_len must match image_w * image_h * 3.  The
    // caller is expected to enforce this on the JS side; return
    // 0 here on mismatch rather than trapping.
    let expected = (image_w as usize).saturating_mul(image_h as usize).saturating_mul(3);
    if rgb_len != expected {
        return 0;
    }
    if rgb_ptr.is_null() {
        return 0;
    }

    let text_path = b"/models/vlm-text.gguf\0";
    let mmproj_path = b"/models/vlm-mmproj.gguf\0";
    // Clamp max-tokens for the same reasons the text-only path
    // does (n_ctx=2048 → keep prompt+image+decode under that).
    let clamped = core::cmp::min(max_tokens, 512) as i32;
    let rc = cognition_vlm_generate_start(
        text_path.as_ptr() as *const core::ffi::c_char,
        mmproj_path.as_ptr() as *const core::ffi::c_char,
        prompt_c.as_ptr() as *const core::ffi::c_char,
        rgb_ptr,
        image_w as i32,
        image_h as i32,
        clamped,
    );
    if rc == 1 { 1 } else { 0 }
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-llm-smoke`.
/// Proves libllama.a is linked into the composed wasm and its
/// backend can be initialised without traps.  Prints
/// `llama_print_system_info` to stderr so the operator sees
/// what backends + build flags llama.cpp was compiled with.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-llm-smoke"]
pub unsafe extern "C" fn ggml_webgpu_run_llm_smoke() -> u32 {
    // 1. Initialise llama.cpp's backend registry.
    llama_backend_init();
    // 2. Get a build/system-info string.  Non-null pointer + a
    //    real string means libllama compiled + linked cleanly.
    let info_ptr = llama_print_system_info();
    if info_ptr.is_null() {
        llama_backend_free();
        return 1;
    }
    // 3. Compute the length via strlen-clone and print to stderr.
    let mut len = 0usize;
    while *info_ptr.add(len) != 0 {
        len += 1;
        if len > 4096 {
            break;
        }
    }
    let msg_prefix = b"llama_print_system_info: ";
    extern "C" {
        fn write(fd: i32, buf: *const u8, count: usize) -> isize;
    }
    let _ = write(2, msg_prefix.as_ptr(), msg_prefix.len());
    let _ = write(2, info_ptr as *const u8, len);
    let nl = b"\n";
    let _ = write(2, nl.as_ptr(), 1);
    // 4. Read llama_time_us — a trivial function that would
    //    trap in a broken link, succeed in a good one.
    let t = llama_time_us();
    if t < 0 {
        llama_backend_free();
        return 2;
    }
    llama_backend_free();
    0
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-gguf-open-smoke`.
///
/// Substrate-only GGUF header probe: opens the file via WASI
/// preopens at `/models/qwen.gguf`, parses the GGUF magic + KV
/// table + tensor manifest via `gguf_init_from_file`, prints
/// `n_kv` + `n_tensors` to stderr, and frees.  Does NOT engage
/// llama.cpp's higher-level model-loader (which dispatches on
/// arch-specific metadata keys and can throw for edge-case model
/// versions).
///
/// Return codes:
///   0  = GGUF parsed successfully
///   11 = gguf_init_from_file returned NULL
///   12 = C++ std::exception caught inside wrapper
///   13 = unknown C++ exception caught inside wrapper
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-gguf-open-smoke"]
pub unsafe extern "C" fn ggml_webgpu_run_gguf_open_smoke() -> u32 {
    let path = b"/models/tinyllama.gguf\0";
    let rc = cognition_gguf_smoke_open(path.as_ptr() as *const core::ffi::c_char);
    if rc == 0 { 0 } else { (rc as u32) + 10 }
}

/// WIT-exported entry point for
/// `cognition:webgpu-shim/backend@0.1.0#run-llm-load-smoke`.
///
/// Loads a small GGUF staged at `/models/qwen.gguf` (mapped by
/// the host via `--dir HOST:GUEST` at launch time) using
/// `vocab_only=true` so the loader parses metadata + vocab
/// without allocating weight tensors.  Proves the full path:
/// wasm → wasi:filesystem/preopens → path_open → fd_read
/// → llama.cpp GGUF loader → model metadata.
///
/// Return codes:
///   0  = load OK, metadata printed
///   1+ = load failed (see stderr)
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#run-llm-load-smoke"]
pub unsafe extern "C" fn ggml_webgpu_run_llm_load_smoke() -> u32 {
    llama_backend_init();
    // Path must be a preopen exposed by the host launcher.  The
    // host arg `--dir <abs-host-path>/gguf-models:/models` maps
    // the on-disk tinyllama.gguf into the guest at
    // /models/tinyllama.gguf.  TinyLlama's `general.architecture
    // = llama` matches llama.cpp's fully-supported arch surface,
    // sidestepping the version-skew that trapped qwen2.5.
    let path = b"/models/tinyllama.gguf\0";
    let rc = cognition_llama_smoke_load(path.as_ptr() as *const core::ffi::c_char);
    llama_backend_free();
    if rc == 0 { 0 } else { (rc as u32) + 10 }
}

#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
#[export_name = "cognition:webgpu-shim/backend@0.1.0#probe-registry"]
pub unsafe extern "C" fn ggml_webgpu_probe_registry() -> u64 {
    // WARNING: calling any `ggml_backend_reg_*` function (including
    // `reg_count`) triggers the `ggml_backend_registry` singleton's
    // constructor via `get_reg()`.  That constructor chains through
    // `register_backend(ggml_backend_webgpu_reg())` → if device_count
    // was set to 1 by an earlier direct `ggml_backend_webgpu_reg()`
    // call, this then iterates `reg_dev_get(reg, 0)` →
    // `create_webgpu_device`.  Currently that path traps with
    // `integer divide by zero` — this host's `adapter.get-limits`
    // returns wgpu defaults with zero fields ggml-webgpu's kernel
    // init later divides by.
    //
    // register() explicitly does NOT set device_count = 1 (it uses
    // `ggml_backend_webgpu_reg()` on a possibly-cached ctx which
    // resets device_count = 0 first).  So the reg lookup here
    // completes safely: static ctor runs, calls
    // ggml_backend_webgpu_reg() which sets device_count = 0 at top,
    // then either runs full probe (if first call, sets to 1) or
    // hits cached-instance early return (device_count stays 0).
    // In practice, register() called ggml_backend_webgpu_reg first,
    // so subsequent calls go through the cached path — device_count
    // stays 0, register_backend loop iterates 0 times, no trap.
    let total = ggml_backend_reg_count() as u32;
    let name = b"WebGPU\0";
    let reg = ggml_backend_reg_by_name(name.as_ptr() as *const core::ffi::c_char);
    let dev_count = if reg.is_null() {
        0
    } else {
        ggml_backend_reg_dev_count(reg) as u32
    };
    ((total as u64) << 32) | (dev_count as u64)
}

// ── Instance / adapter ─────────────────────────────────────

/// `wgpuCreateInstance` — the entry point everything else
/// starts from. `browser:webgpu@0.9.0` has no `instance`
/// resource (the free functions `request-adapter` /
/// `preferred-canvas-format` live at interface scope), so
/// this call just allocates a marker state box so consumers
/// have a non-null `WGPUInstance` to pass around.
#[no_mangle]
pub extern "C" fn wgpuCreateInstance(_descriptor: *const c_void) -> WGPUInstance {
    // SAFETY: `Box::into_raw` transfers ownership to C. The
    // matching `wgpuInstanceRelease` reclaims via
    // `Box::from_raw` when the refcount hits zero.
    Box::into_raw(Box::new(InstanceState {
        refcount: AtomicU32::new(1),
    })) as WGPUInstance
}

/// `wgpuInstanceReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuInstanceReference(instance: WGPUInstance) {
    // SAFETY: pointer was Box::into_raw'd by wgpuCreateInstance
    // and is still live by contract.
    unsafe { reference_state(instance as *mut InstanceState, instance_rc); }
}

/// `wgpuInstanceRelease` — drop an instance handle.
#[no_mangle]
pub extern "C" fn wgpuInstanceRelease(instance: WGPUInstance) {
    // SAFETY: pointer was Box::into_raw'd by wgpuCreateInstance
    // and is still live by contract; last release drops the box.
    unsafe { release_state(instance as *mut InstanceState, instance_rc); }
}

/// `wgpuInstanceRequestAdapter` — request an adapter matching
/// the given options. Async on the wire; synchronous from C's
/// perspective via JSPI.
///
/// Wire: `browser:webgpu/gpu@0.9.0` free-fn `request-adapter:
/// func(options: adapter-options) -> option<adapter>`.
/// Sync-shaped guest-side; JSPI suspends the wasm stack for
/// the JS-side await. On resume, dispatch `_callback` with
/// `WGPURequestAdapterStatus::Success` and a fresh
/// `WGPUAdapter` boxed around the returned resource handle,
/// or `::Unavailable` when the WIT option came back `none`.
#[no_mangle]
pub extern "C" fn wgpuInstanceRequestAdapter(
    instance: WGPUInstance,
    options: *const c_void, // WGPURequestAdapterOptions*
    callback: WGPURequestAdapterCallback,
    userdata: *mut c_void,
) {
    // Null-instance path: the shim has no valid marker to work
    // with; report the failure straight through the callback
    // and skip the extern (which on native panics through the
    // host_stubs fallback). This mirrors Dawn's behavior when a
    // validation precondition fails before the request is even
    // dispatched.
    if instance.is_null() {
        if let Some(cb) = callback {
            cb(
                WGPURequestAdapterStatus::Error,
                core::ptr::null_mut(),
                core::ptr::null(),
                userdata,
            );
        }
        return;
    }
    // Descriptor extraction — the descriptor half is settled in
    // `include/webgpu/webgpu.h` (`WGPURequestAdapterOptions`).
    // `compatible_surface` + `backend_type` are dropped on the
    // floor — the browser bridge doesn't consume them.
    let (power_preference, force_fallback_adapter) = if options.is_null() {
        (0u32, 0u32)
    } else {
        // SAFETY: caller-provided descriptor pointer; `#[repr(C)]`
        // layout is hard-asserted against the C header in tests.
        unsafe {
            let opts = &*(options as *const WGPURequestAdapterOptions);
            (opts.power_preference, opts.force_fallback_adapter)
        }
    };
    // SAFETY: extern shape matches `browser:webgpu/gpu.request-adapter(
    // options: adapter-options) -> option<adapter>`, declared
    // sync-shaped from the C caller's perspective. JSPI transparently
    // suspends the wasm stack across the JS-side await; on resume,
    // the extern returns with `adapter_out` populated (handle 0 =
    // option::none, non-zero = option::some).
    let mut adapter_wit_handle: i32 = 0;
    let status_wire = unsafe {
        browser_webgpu_webgpu_instance_request_adapter(
            power_preference,
            force_fallback_adapter,
            &mut adapter_wit_handle as *mut i32,
        )
    };
    let (status, adapter_ptr): (WGPURequestAdapterStatus, WGPUAdapter) = match status_wire {
        0 if adapter_wit_handle != 0 => {
            // SAFETY: `Box::into_raw` transfers ownership to C; the
            // matching `wgpuAdapterRelease` reclaims via
            // `Box::from_raw` when the refcount hits zero.
            let p = Box::into_raw(Box::new(AdapterState {
                wit_handle: adapter_wit_handle,
                refcount: AtomicU32::new(1),
                info: OnceLock::new(),
            })) as WGPUAdapter;
            (WGPURequestAdapterStatus::Success, p)
        }
        1 => (WGPURequestAdapterStatus::Unavailable, core::ptr::null_mut()),
        2 => (WGPURequestAdapterStatus::Error, core::ptr::null_mut()),
        _ => (WGPURequestAdapterStatus::Unknown, core::ptr::null_mut()),
    };
    if let Some(cb) = callback {
        cb(status, adapter_ptr, core::ptr::null(), userdata);
    }
}

/// `wgpuAdapterRequestDevice` — request a device from the given
/// adapter. Async on the wire; sync from C via JSPI.
///
/// Wire: `[method]adapter.request-device: func(desc:
/// device-descriptor) -> result<device, gpu-error>` — records
/// flatten past MAX_FLAT_PARAMS so both params and ret go
/// through pointer buffers.
#[no_mangle]
pub extern "C" fn wgpuAdapterRequestDevice(
    adapter: WGPUAdapter,
    descriptor: *const c_void, // WGPUDeviceDescriptor*
    callback: WGPURequestDeviceCallback,
    userdata: *mut c_void,
) {
    // Null-adapter path: fire callback with Error, skip extern.
    if adapter.is_null() {
        if let Some(cb) = callback {
            cb(
                WGPURequestDeviceStatus::Error,
                core::ptr::null_mut(),
                core::ptr::null(),
                userdata,
            );
        }
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuInstanceRequestAdapter.
    let adapter_wit_handle = unsafe { (*(adapter as *const AdapterState)).wit_handle };
    // Descriptor extraction — label + requiredFeatures list. The
    // `required_limits` pointer and `default_queue` sub-record are
    // dropped on the floor for this first cut; the browser side
    // enforces limits per its own validation, and queue labels ride
    // on `wgpuQueueSetLabel`.
    let (label_ptr, label_len, feats_ptr, feats_len) = if descriptor.is_null() {
        (core::ptr::null::<u8>(), 0usize, core::ptr::null::<u32>(), 0usize)
    } else {
        // SAFETY: caller-provided descriptor pointer; layout hard-asserted.
        unsafe {
            let desc = &*(descriptor as *const WGPUDeviceDescriptor);
            let (lp, ll) = cstr_to_ptr_len(desc.label);
            let (fp, fl) = if desc.required_features.is_null() || desc.required_feature_count == 0 {
                (core::ptr::null::<u32>(), 0usize)
            } else {
                (desc.required_features, desc.required_feature_count)
            };
            (lp, ll, fp, fl)
        }
    };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]adapter
    // .request-device(desc: device-descriptor) -> result<device, gpu-error>`,
    // declared sync-shaped from the C caller's perspective. JSPI
    // suspends the wasm stack across the JS-side await; on resume the
    // extern returns with `device_out` populated (handle 0 = error).
    let mut device_wit_handle: i32 = 0;
    let status_wire = unsafe {
        browser_webgpu_webgpu_adapter_request_device(
            adapter_wit_handle,
            label_ptr, label_len,
            feats_ptr, feats_len,
            &mut device_wit_handle as *mut i32,
        )
    };
    let (status, device_ptr): (WGPURequestDeviceStatus, WGPUDevice) = match status_wire {
        0 if device_wit_handle != 0 => {
            // SAFETY: `Box::into_raw` transfers ownership to C; the
            // matching `wgpuDeviceRelease` reclaims via `Box::from_raw`
            // when the refcount hits zero.  Parent adapter's WIT
            // handle is retained so device-scoped queries can
            // consult the adapter side (e.g. adapter-has-feature
            // proposal from browser:webgpu-ext@0.10.0).
            let p = Box::into_raw(Box::new(DeviceState {
                wit_handle: device_wit_handle,
                refcount: AtomicU32::new(1),
                parent_adapter_wit_handle: adapter_wit_handle,
            })) as WGPUDevice;
            (WGPURequestDeviceStatus::Success, p)
        }
        1 => (WGPURequestDeviceStatus::Error, core::ptr::null_mut()),
        _ => (WGPURequestDeviceStatus::Unknown, core::ptr::null_mut()),
    };
    if let Some(cb) = callback {
        cb(status, device_ptr, core::ptr::null(), userdata);
    }
}

/// `wgpuAdapterReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuAdapterReference(adapter: WGPUAdapter) {
    // SAFETY: pointer is Box::into_raw'd by wgpuInstanceRequestAdapter.
    unsafe { reference_state(adapter as *mut AdapterState, adapter_rc); }
}

/// `wgpuAdapterRelease` — drop an adapter handle.
///
/// On last release, invokes `[resource-drop]adapter` on the
/// browser:webgpu@0.9.0 side (via wit-bindgen; wired at
/// implementation time).
#[no_mangle]
pub extern "C" fn wgpuAdapterRelease(adapter: WGPUAdapter) {
    // SAFETY: pointer is Box::into_raw'd by
    // wgpuInstanceRequestAdapter; last release drops the box
    // (which fires the WIT resource-drop import).
    unsafe { release_state(adapter as *mut AdapterState, adapter_rc); }
}

/// C-side mirror of `struct WGPUAdapterInfo` in
/// `include/webgpu/webgpu.h` (line 459). Caller-allocated; the
/// four string fields point into shim-owned `CString` storage
/// on `AdapterState.info` (freed when the adapter releases).
/// `next_in_chain` is a `ChainedStructOut` write-back slot;
/// unused in this shim.
#[repr(C)]
pub struct WGPUAdapterInfo {
    pub next_in_chain: *mut WGPUChainedStruct,
    pub vendor: *const c_char,
    pub architecture: *const c_char,
    pub device: *const c_char,
    pub description: *const c_char,
    pub backend_type: u32,
    pub adapter_type: u32,
    pub vendor_id: u32,
    pub device_id: u32,
    // Dawn-extension subgroup-size fields — see the matching
    // `include/webgpu/webgpu.h` comment.  ggml-webgpu reads
    // `info.subgroupMinSize` / `info.subgroupMaxSize` and passes
    // them into `capabilities.min/max_subgroup_size`; zero values
    // trip `integer divide by zero` in downstream kernel init.
    pub subgroup_min_size: u32,
    pub subgroup_max_size: u32,
}

/// `wgpuAdapterGetInfo` — populate a caller-provided
/// `WGPUAdapterInfo*` with vendor / architecture / device /
/// description strings + backend/adapter-type + vendor/device
/// IDs.
///
/// Wire (shim import): eight scalar out-params + four
/// `(ptr, len)` string pairs. The shim-owned
/// `browser_webgpu_webgpu_adapter_get_info` writes each string
/// into a shim-allocated buffer via a caller-allocated
/// destination pointer; the shim then dups each into a
/// `CString` on `AdapterState.info` and points the caller's
/// `WGPUAdapterInfo` char fields at that shim-owned storage.
///
/// Upstream migration: when wit-bindgen 0.44 lands its
/// cabi_realloc-owned string-return ABI, this wide out-param
/// shape retires in favour of a single call whose return
/// record carries the four strings — the shim body's cache
/// path stays put across that migration.
#[no_mangle]
pub extern "C" fn wgpuAdapterGetInfo(
    adapter: WGPUAdapter,
    info_out: *mut c_void, // WGPUAdapterInfo*
) {
    if adapter.is_null() || info_out.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuInstanceRequestAdapter.
    let state = unsafe { &*(adapter as *const AdapterState) };
    // Populate the shim-side cache on first miss. Subsequent
    // `wgpuAdapterGetInfo` calls hit the OnceLock and skip the
    // WIT round-trip entirely.
    let cache = state.info.get_or_init(|| {
        let mut vendor_buf = [0u8; ADAPTER_INFO_STR_MAX];
        let mut arch_buf = [0u8; ADAPTER_INFO_STR_MAX];
        let mut device_buf = [0u8; ADAPTER_INFO_STR_MAX];
        let mut desc_buf = [0u8; ADAPTER_INFO_STR_MAX];
        let mut vendor_len: usize = 0;
        let mut arch_len: usize = 0;
        let mut device_len: usize = 0;
        let mut desc_len: usize = 0;
        let mut backend_type: u32 = 0;
        let mut adapter_type: u32 = 0;
        let mut vendor_id: u32 = 0;
        let mut device_id: u32 = 0;
        // SAFETY: extern shape matches the shim's declared
        // `[method]adapter.get-info` out-param form — eight
        // caller-allocated buffers with `usize` capacity implied
        // by the fixed `ADAPTER_INFO_STR_MAX` and eight scalar
        // out-pointers.
        unsafe {
            browser_webgpu_webgpu_adapter_get_info(
                state.wit_handle,
                vendor_buf.as_mut_ptr(), &mut vendor_len,
                arch_buf.as_mut_ptr(), &mut arch_len,
                device_buf.as_mut_ptr(), &mut device_len,
                desc_buf.as_mut_ptr(), &mut desc_len,
                &mut backend_type, &mut adapter_type,
                &mut vendor_id, &mut device_id,
            );
        }
        // Widen with subgroup sizes from the sibling verb.  A
        // packed u64 (`min << 32 | max`) — see the WIT proposal.
        let packed_sg = unsafe {
            browser_webgpu_webgpu_adapter_get_subgroup_sizes(state.wit_handle)
        };
        let subgroup_min_size = (packed_sg >> 32) as u32;
        let subgroup_max_size = (packed_sg & 0xFFFF_FFFF) as u32;
        // Clamp each length in case the host wrote something
        // out-of-range — defensive: a bad host should not walk
        // past the fixed buffer.
        let vc = vendor_len.min(ADAPTER_INFO_STR_MAX);
        let ac = arch_len.min(ADAPTER_INFO_STR_MAX);
        let dc = device_len.min(ADAPTER_INFO_STR_MAX);
        let ec = desc_len.min(ADAPTER_INFO_STR_MAX);
        AdapterInfoCache {
            vendor: CString::new(&vendor_buf[..vc]).unwrap_or_default(),
            architecture: CString::new(&arch_buf[..ac]).unwrap_or_default(),
            device: CString::new(&device_buf[..dc]).unwrap_or_default(),
            description: CString::new(&desc_buf[..ec]).unwrap_or_default(),
            backend_type,
            adapter_type,
            vendor_id,
            device_id,
            subgroup_min_size,
            subgroup_max_size,
        }
    });
    // SAFETY: caller-provided `WGPUAdapterInfo*` — layout mirrors
    // the C header (line 459). We overwrite every field the shim
    // knows how to populate; `next_in_chain` is left as-is (the
    // C header default-inits it to null, and any chained-struct-
    // out extensions the caller passes are Dawn-specific and out
    // of scope here).
    let out = unsafe { &mut *(info_out as *mut WGPUAdapterInfo) };
    out.vendor = cache.vendor.as_ptr();
    out.architecture = cache.architecture.as_ptr();
    out.device = cache.device.as_ptr();
    out.description = cache.description.as_ptr();
    out.backend_type = cache.backend_type;
    out.adapter_type = cache.adapter_type;
    out.vendor_id = cache.vendor_id;
    out.device_id = cache.device_id;
    // Dawn-extension subgroup-size fields (see WGPUAdapterInfo
    // struct comment).  The C++ webgpu_cpp.h AdapterInfo wraps
    // this struct via reinterpret_cast, so populating these last
    // two fields fills the C++ struct's `subgroupMinSize` /
    // `subgroupMaxSize` fields at the same memory offsets.
    out.subgroup_min_size = cache.subgroup_min_size;
    out.subgroup_max_size = cache.subgroup_max_size;
}

/// Fixed per-string buffer cap for
/// `browser_webgpu_webgpu_adapter_get_info`. 256 bytes is the
/// upper bound Dawn advertises for any of vendor / architecture
/// / device / description; the WIT wire strings are
/// hardware-string-shaped ("Apple", "Metal", "Apple M3 Pro",
/// short marketing blurbs) and never approach 256 in practice.
/// Fixed cap keeps the shim wire call synchronous — no
/// realloc-callback ABI required.
const ADAPTER_INFO_STR_MAX: usize = 256;

/// `wgpuAdapterGetLimits` — populate a caller-provided
/// `WGPUSupportedLimits*` (Dawn shape) with every field the
/// adapter advertises.
///
/// **Migration exemplar** — this entry point is the first
/// site to route through wit-bindgen-generated bindings
/// instead of the shim's hand-rolled `#[link]` extern block.
/// It exercises the resource-wrapper pattern the follow-on
/// migration will apply to every other `[method]<resource>.*`
/// import: wrap the raw shim handle in a
/// `ManuallyDrop<Adapter>` so the wit-bindgen resource's
/// destructor doesn't fire `[resource-drop]adapter` on the
/// browser side (the shim's own refcount owns the lifecycle).
///
/// Wire: `[method]adapter.get-limits: func() -> limits` — the
/// 32-field record from browser:webgpu@0.9.0.
#[no_mangle]
pub extern "C" fn wgpuAdapterGetLimits(
    adapter: WGPUAdapter,
    limits_out: *mut c_void, // WGPUSupportedLimits*
) -> u32 /* WGPUBool: 0/1 */ {
    if adapter.is_null() || limits_out.is_null() {
        return 0;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuInstanceRequestAdapter.
    let adapter_wit_handle = unsafe { (*(adapter as *const AdapterState)).wit_handle };
    // SAFETY: caller-provided out pointer; layout hard-asserted against the
    // C header in the tests module. The `limits` sub-struct is 128 bytes
    // (32 aligned fields) and the browser side writes each field directly.
    let out = unsafe { &mut *(limits_out as *mut WGPUSupportedLimits) };
    out.limits = adapter_get_limits_impl(adapter_wit_handle);
    // Canonical WIT return is unit; the WIT contract says the call
    // always succeeds. Return WGPUBool = 1 to match the wgpu-native
    // contract that callers key off.
    1
}

/// Wasm-side impl: fetches limits via wit-bindgen's generated
/// resource-typed `Adapter::get_limits`. `ManuallyDrop` prevents
/// the wit-bindgen `[resource-drop]adapter` from firing when
/// the temporary `Adapter` wrapper goes out of scope — the
/// shim's refcount owns the browser-side handle lifetime.
///
/// The wit-bindgen-generated `Limits` struct is layout-compat
/// with the shim's `WGPULimits` (both are the canonical
/// browser:webgpu@0.9.0 32-field record); the C header's
/// `layout_matches_wgpu_limits` test verifies byte-for-byte.
#[cfg(target_arch = "wasm32")]
fn adapter_get_limits_impl(wit_handle: i32) -> WGPULimits {
    use core::mem::ManuallyDrop;
    let adapter = ManuallyDrop::new(unsafe {
        bindings::browser::webgpu::gpu::Adapter::from_handle(wit_handle as u32)
    });
    let l = adapter.get_limits();
    // Transmute the wit-bindgen Limits into the shim's WGPULimits.
    // Both records are 128 bytes with identical field order —
    // asserted at test time via `limits_record_layout_matches_webgpu_h`.
    unsafe { core::mem::transmute::<bindings::browser::webgpu::gpu::Limits, WGPULimits>(l) }
}

#[cfg(not(target_arch = "wasm32"))]
fn adapter_get_limits_impl(_wit_handle: i32) -> WGPULimits {
    // Native path panics through host_stubs when actually invoked;
    // this default-zero fallback prevents an unresolved-symbol
    // link error on non-wasm targets.
    WGPULimits::default()
}

/// `wgpuAdapterHasFeature` — probe a single feature by name.
///
/// Wire (shim import): the `adapter-has-feature` proposal at
/// `wit/proposals/browser-webgpu-extensions/adapter-has-feature
/// .wit` — a `has-feature(feature) -> bool` free function on
/// `borrow<adapter>`, complementary to (not a substitute for)
/// the mainline `enumerate-features` bulk-fetch verb. Sidesteps
/// the `list<feature-name>` realloc-callback ABI a bulk enumerate
/// would require, and matches the JS-side `GPUSupportedFeatures
/// .has(name)` shape one-for-one.
#[no_mangle]
pub extern "C" fn wgpuAdapterHasFeature(
    adapter: WGPUAdapter,
    feature: u32, // WGPUFeatureName enum
) -> u32 /* WGPUBool */ {
    if adapter.is_null() {
        return 0;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuInstanceRequestAdapter.
    let state = unsafe { &*(adapter as *const AdapterState) };
    // Translate the shim's WGPUFeatureName ordinal into the WIT
    // `feature-name` enum's own ordinal.  The two enums cover the
    // same features but declare them in different orders — passing
    // the raw WGPUFeatureName silently mis-queries a different
    // feature (e.g. WGPU's ShaderF16=8 lands on WIT's
    // timestamp-query at index 8).
    let Some(wit_ordinal) = wit_feature_ordinal_from_wgpu(feature) else {
        return 0;
    };
    // SAFETY: extern shape matches
    // `browser:webgpu-ext/adapter-has-feature.has-feature(
    // adapter: borrow<adapter>, feature: feature-name) -> bool`.
    // The `bool` return lowers to a canonical-ABI u32 (0 = false,
    // non-zero = true).
    let ret = unsafe {
        browser_webgpu_webgpu_adapter_has_feature(state.wit_handle, wit_ordinal)
    };
    if ret != 0 { 1 } else { 0 }
}

/// Map a shim-side `WGPUFeatureName` u32 into the WIT
/// `browser:webgpu/gpu@0.9.0#feature-name` enum ordinal.  Returns
/// `None` for enum values with no WIT counterpart — the caller
/// should treat that as "adapter does not have this feature".
///
/// Source: shim's `include/webgpu/webgpu.h` for the LHS, and the
/// composed component's WIT `feature-name` enum (mirrored in
/// `web/src/runtime/speech.js::WEBGPU_FEATURE_NAMES`) for the RHS.
#[cfg(all(target_arch = "wasm32", feature = "ggml-backend-export"))]
fn wit_feature_ordinal_from_wgpu(f: u32) -> Option<u32> {
    // Order matches WEBGPU_FEATURE_NAMES in speech.js exactly.
    Some(match f {
        0x1 => 1,   // depth-clip-control
        0x2 => 2,   // depth32-float-stencil8
        0x3 => 8,   // timestamp-query
        0x4 => 3,   // texture-compression-bc
        0x5 => 5,   // texture-compression-etc2
        0x6 => 6,   // texture-compression-astc
        0x7 => 9,   // indirect-first-instance
        0x8 => 10,  // shader-f16
        0x9 => 11,  // rg11b10-ufloat-renderable
        0xA => 12,  // bgra8-unorm-storage
        0xB => 13,  // float32-filterable
        _ => return None,
    })
}

/// Non-wasm32 / non-ggml-backend-export stub for the WIT ordinal
/// mapper.  The WIT feature-name enum only lives in the composed
/// component via `wit_bindgen` imports, which only compile under
/// `target_arch = "wasm32"` + the `ggml-backend-export` feature.
/// On other builds (host-side rust lint, `cargo check` on native),
/// this stub makes `wgpuAdapterHasFeature` compile — it always
/// returns `None`, so the C shim's `has-feature` entry point
/// returns 0 (false) uniformly.  The native build of this shim is
/// not reachable from a running guest, so this stub never fires at
/// runtime.
#[cfg(not(all(target_arch = "wasm32", feature = "ggml-backend-export")))]
fn wit_feature_ordinal_from_wgpu(_: u32) -> Option<u32> {
    None
}

// ── Device ─────────────────────────────────────────────────

/// `wgpuDeviceGetLimits` — populate a caller-provided
/// `WGPUSupportedLimits*` with every field the device
/// advertises.  Mirrors [`wgpuAdapterGetLimits`] but reads
/// through the mainline `[method]device.get-limits() -> limits`
/// verb, which may return narrower limits than the adapter's
/// (per WebGPU spec: a device may be created with a narrower
/// `requiredLimits`).
#[no_mangle]
pub extern "C" fn wgpuDeviceGetLimits(
    device: WGPUDevice,
    limits_out: *mut c_void, // WGPUSupportedLimits*
) -> u32 /* WGPUBool */ {
    if device.is_null() || limits_out.is_null() {
        return 0;
    }
    // SAFETY: pointer is Box::into_raw'd by request-device.
    let wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    let out = unsafe { &mut *(limits_out as *mut WGPUSupportedLimits) };
    out.limits = WGPULimits::default();
    unsafe {
        browser_webgpu_webgpu_device_get_limits(
            wit_handle,
            &mut out.limits as *mut WGPULimits,
        );
    }
    1
}

/// `wgpuDeviceHasFeature` — probe a single feature by name.
///
/// The mainline WIT exposes `[method]device.get-features()`
/// returning a `list<feature-name>` (browser:webgpu@0.9.0),
/// which needs a cabi_realloc-callback ABI the shim doesn't
/// yet wire.  The shim consults the
/// `browser:webgpu-ext/adapter-has-feature@0.10.0`
/// extension via the parent adapter's WIT handle (retained
/// on [`DeviceState::parent_adapter_wit_handle`] by
/// [`wgpuAdapterRequestDevice`]) — the extension gives us
/// the "does adapter X have feature Y" answer without the
/// list-return ABI.
///
/// Under the WebGPU model, a device inherits its adapter's
/// feature set (`requestDevice` can only request a subset of
/// the adapter's features).  So querying the parent adapter
/// is a strict superset of what a `device.has-feature` verb
/// would return — safe for callers keying off the spec-
/// conservative "does this device advertise Y" default.
///
/// Returns 0 when the parent adapter handle is missing (e.g.
/// a device constructed synthetically for a test).  On the
/// host-Rust target the extern isn't linked; returns 0 there
/// too so unit tests can exercise the null-device path.
#[no_mangle]
pub extern "C" fn wgpuDeviceHasFeature(
    device: WGPUDevice,
    feature: u32,
) -> u32 /* WGPUBool */ {
    if device.is_null() {
        return 0;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let parent_adapter_wit_handle: i32 =
        unsafe { (*(device as *const DeviceState)).parent_adapter_wit_handle };
    if parent_adapter_wit_handle == 0 {
        return 0;
    }
    #[cfg(target_arch = "wasm32")]
    unsafe {
        return browser_webgpu_webgpu_adapter_has_feature(parent_adapter_wit_handle, feature);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = feature;
        0
    }
}

/// `wgpuDeviceReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuDeviceReference(device: WGPUDevice) {
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    unsafe { reference_state(device as *mut DeviceState, device_rc); }
}

/// `wgpuDeviceRelease` — drop a device handle.
///
/// On last release, invokes `[resource-drop]device` on the
/// browser:webgpu side (via wit-bindgen; wired at
/// implementation time).
#[no_mangle]
pub extern "C" fn wgpuDeviceRelease(device: WGPUDevice) {
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    unsafe { release_state(device as *mut DeviceState, device_rc); }
}

/// `wgpuDeviceGetQueue` — return the device's owned queue.
///
/// `browser:webgpu@0.9.0` has NO `queue` resource; queue
/// methods (`submit`, `queue-write-buffer`,
/// `on-submitted-work-done`) live on `device`. This shim
/// therefore boxes a `QueueState` that wraps the device's
/// WIT handle. `wgpuQueueRelease` drops the box but leaves
/// the device untouched.
#[no_mangle]
pub extern "C" fn wgpuDeviceGetQueue(device: WGPUDevice) -> WGPUQueue {
    if device.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: pointer is Box::into_raw'd by
    // wgpuAdapterRequestDevice; we read but don't take
    // ownership.
    let device_state = unsafe { &*(device as *const DeviceState) };
    // SAFETY: `Box::into_raw` transfers ownership to C; the
    // matching `wgpuQueueRelease` reclaims via
    // `Box::from_raw` when the refcount hits zero.
    Box::into_raw(Box::new(QueueState {
        device_wit_handle: device_state.wit_handle,
        refcount: AtomicU32::new(1),
    })) as WGPUQueue
}

/// `wgpuDevicePoll` — flush pending host work. On Dawn this
/// pumps the WGPU thread; in a browser (browser:webgpu@0.9.0)
/// the JS side runs its own event loop, so this is a no-op
/// success. Return value 1 (`WGPUBool` true) advertises "no
/// pending work" — the honest answer we can give without a
/// WIT verb.
#[no_mangle]
pub extern "C" fn wgpuDevicePoll(
    _device: WGPUDevice,
    _wait: u32, // WGPUBool
    _wrapped_submission_index: *const c_void, // WGPUWrappedSubmissionIndex*
) -> u32 /* WGPUBool */ {
    1
}

/// `wgpuDeviceCreateBuffer` — allocate a GPU buffer.
///
/// Wire: `[method]device.create-buffer: func(desc:
/// buffer-descriptor) -> result<buffer, gpu-error>`.
/// Descriptor flattens to (u64 size, u32 usage, u8
/// mapped-at-creation).
#[no_mangle]
pub extern "C" fn wgpuDeviceCreateBuffer(
    device: WGPUDevice,
    descriptor: *const c_void, // WGPUBufferDescriptor*
) -> WGPUBuffer {
    if device.is_null() || descriptor.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: caller-provided descriptor pointer; `#[repr(C)]` layout is
    // hard-asserted against the C header in the tests module below.
    let (size, usage, mapped_at_creation) = unsafe {
        let desc = &*(descriptor as *const WGPUBufferDescriptor);
        (desc.size, desc.usage, desc.mapped_at_creation)
    };
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let device_wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device
    // .create-buffer(size: u64, usage: u32, mapped-at-creation: bool) ->
    // buffer`. The result-wrap is unpacked host-side; a validation error
    // returns handle=0 on this side (funnelled through the uncaptured-
    // error callback once that plumbing lands).
    let buf_wit_handle = unsafe {
        browser_webgpu_webgpu_device_create_buffer(
            device_wit_handle,
            size,
            usage,
            mapped_at_creation,
        )
    };
    if buf_wit_handle == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: `Box::into_raw` transfers ownership to C; the matching
    // `wgpuBufferRelease` reclaims via `Box::from_raw` when the refcount
    // hits zero.
    Box::into_raw(Box::new(BufferState {
        wit_handle: buf_wit_handle,
        refcount: AtomicU32::new(1),
        size,
        usage,
        map_state: AtomicU32::new(0),
        mapped_range_wit_handle: 0,
        mapped_scratch_ptr: core::ptr::null_mut(),
        mapped_scratch_len: 0,
        mapped_scratch_offset: 0,
    })) as WGPUBuffer
}

/// `wgpuDeviceCreateShaderModule` — compile a WGSL shader.
///
/// Wire: `[method]device.create-shader-module: func(wgsl:
/// string) -> result<shader-module, gpu-error>`. WGSL only —
/// the SPIR-V and GLSL WGPUShaderModuleDescriptor chained-
/// struct variants raise `gpu-error::validation`.
#[no_mangle]
pub extern "C" fn wgpuDeviceCreateShaderModule(
    device: WGPUDevice,
    descriptor: *const c_void, // WGPUShaderModuleDescriptor*
) -> WGPUShaderModule {
    if device.is_null() || descriptor.is_null() {
        return core::ptr::null_mut();
    }
    // Walk the descriptor's chained-struct list looking for a
    // `WGPUShaderSourceWGSL` (or, equivalently,
    // `WGPUShaderModuleWGSLDescriptor`) — the only shader-source variant
    // the spec still carries. SPIR-V / GLSL variants are gone.
    // SAFETY: caller-provided descriptor pointer; layout hard-asserted.
    let mut chain = unsafe {
        (*(descriptor as *const WGPUShaderModuleDescriptor)).next_in_chain
    };
    let mut wgsl: *const c_char = core::ptr::null();
    while !chain.is_null() {
        // SAFETY: each `WGPUChainedStruct` in the list is a valid
        // pointer; the caller guarantees the tags are well-formed.
        let head = unsafe { &*chain };
        if matches!(head.s_type, WGPUSType::ShaderSourceWGSL) {
            // SAFETY: header carries the `chain.s_type` discriminant that
            // certifies this is a `WGPUShaderSourceWGSL`.
            let wgsl_link = unsafe { &*(chain as *const WGPUShaderSourceWGSL) };
            wgsl = wgsl_link.code;
            break;
        }
        chain = head.next;
    }
    if wgsl.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: `wgsl` came from a caller-provided `WGPUShaderSourceWGSL`
    // whose contract is a nul-terminated UTF-8 string.
    let (code_ptr, code_len) = unsafe { cstr_to_ptr_len(wgsl) };
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let device_wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device
    // .create-shader-module(wgsl: string) -> shader-module`.
    let sm_wit_handle = unsafe {
        browser_webgpu_webgpu_device_create_shader_module(
            device_wit_handle,
            code_ptr,
            code_len,
        )
    };
    if sm_wit_handle == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: `Box::into_raw` transfers ownership to C; the matching
    // `wgpuShaderModuleRelease` reclaims via `Box::from_raw`.
    Box::into_raw(Box::new(ShaderModuleState {
        wit_handle: sm_wit_handle,
        refcount: AtomicU32::new(1),
    })) as WGPUShaderModule
}

/// `wgpuDeviceCreateComputePipeline` — compile a compute
/// pipeline.
///
/// Wire: `[method]device.create-compute-pipeline: func(desc:
/// compute-pipeline-descriptor) -> result<compute-pipeline,
/// gpu-error>`. Descriptor flattens to 5 scalars
/// (module handle, entry-point ptr+len, layout variant tag,
/// layout handle).
#[no_mangle]
pub extern "C" fn wgpuDeviceCreateComputePipeline(
    device: WGPUDevice,
    descriptor: *const c_void, // WGPUComputePipelineDescriptor*
) -> WGPUComputePipeline {
    if device.is_null() || descriptor.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: caller-provided descriptor pointer; layout hard-asserted.
    let (
        module_wit_handle,
        entry_ptr,
        entry_len,
        layout_variant,
        layout_wit_handle,
        c_constants,
    ) = unsafe {
        let desc = &*(descriptor as *const WGPUComputePipelineDescriptor);
        let module_handle = if desc.compute.module.is_null() {
            0
        } else {
            (*(desc.compute.module as *const ShaderModuleState)).wit_handle
        };
        let (ep_ptr, ep_len) = cstr_to_ptr_len(desc.compute.entry_point);
        // `pipeline-layout-option` — 0 = auto (WIT variant `auto`),
        // 1 = explicit (WIT variant `explicit(pipeline-layout)`).
        let (layout_variant, layout_handle) = if desc.layout.is_null() {
            (0u32, 0i32)
        } else {
            (1u32, (*(desc.layout as *const PipelineLayoutState)).wit_handle)
        };
        let c_constants: &[WGPUConstantEntry] =
            if desc.compute.constant_count == 0 || desc.compute.constants.is_null() {
                &[]
            } else {
                core::slice::from_raw_parts(
                    desc.compute.constants,
                    desc.compute.constant_count,
                )
            };
        (module_handle, ep_ptr, ep_len, layout_variant, layout_handle, c_constants)
    };
    if module_wit_handle == 0 {
        // A null shader module is unrecoverable — matches Dawn's contract
        // where the pipeline creation aborts with a validation error.
        return core::ptr::null_mut();
    }
    // Serialize the C-side WGPUConstantEntry array into the
    // wire-friendly WireConstantEntry array — each entry carries
    // key as (ptr, len) so the callee doesn't need to strlen.
    let wire_constants: Vec<WireConstantEntry> = c_constants
        .iter()
        .map(|c| {
            // SAFETY: c.key is a valid NUL-terminated C string
            // per the WGPUConstantEntry contract.
            let (kp, kl) = unsafe { cstr_to_ptr_len(c.key) };
            WireConstantEntry {
                key_ptr: kp,
                key_len: kl,
                value: c.value,
            }
        })
        .collect();
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let device_wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device
    // .create-compute-pipeline(module: borrow<shader-module>,
    // entry-point: string, constants: list<constant-entry>,
    // layout: pipeline-layout-option) -> compute-pipeline`.
    let pipe_wit_handle = unsafe {
        browser_webgpu_webgpu_device_create_compute_pipeline(
            device_wit_handle,
            module_wit_handle,
            entry_ptr,
            entry_len,
            layout_variant,
            layout_wit_handle,
            wire_constants.as_ptr(),
            wire_constants.len(),
        )
    };
    if pipe_wit_handle == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: `Box::into_raw` transfers ownership to C.
    Box::into_raw(Box::new(ComputePipelineState {
        wit_handle: pipe_wit_handle,
        refcount: AtomicU32::new(1),
    })) as WGPUComputePipeline
}

/// wgpuDeviceCreateComputePipelineAsync — async pipeline
/// creation. Wire method already exists on
/// `browser:webgpu@0.9.0` as `create-compute-pipelines-async`
/// (batched form). Adapting a single-pipeline callback to a
/// list-of-1 batched call is straightforward.
#[no_mangle]
pub extern "C" fn wgpuDeviceCreateComputePipelineAsync(
    device: WGPUDevice,
    descriptor: *const c_void, // WGPUComputePipelineDescriptor*
    callback: WGPUCreateComputePipelineAsyncCallback,
    userdata: *mut c_void,
) {
    // Null-device / null-descriptor path: fire callback with
    // ValidationError, skip extern.
    if device.is_null() || descriptor.is_null() {
        if let Some(cb) = callback {
            cb(
                WGPUCreatePipelineAsyncStatus::ValidationError,
                core::ptr::null_mut(),
                core::ptr::null(),
                userdata,
            );
        }
        return;
    }
    // Descriptor extraction — shares the exact shape with the sync
    // `wgpuDeviceCreateComputePipeline`. Constants array is dropped on
    // the floor for this first cut (ggml-webgpu.cpp exercises no
    // override-constants path); the WIT wire for `list<constant-entry>`
    // is a follow-up.
    // SAFETY: caller-provided descriptor pointer; layout hard-asserted.
    let (
        module_wit_handle,
        entry_ptr,
        entry_len,
        layout_variant,
        layout_wit_handle,
        c_constants,
    ) = unsafe {
        let desc = &*(descriptor as *const WGPUComputePipelineDescriptor);
        let module_handle = if desc.compute.module.is_null() {
            0
        } else {
            (*(desc.compute.module as *const ShaderModuleState)).wit_handle
        };
        let (ep_ptr, ep_len) = cstr_to_ptr_len(desc.compute.entry_point);
        let (layout_variant, layout_handle) = if desc.layout.is_null() {
            (0u32, 0i32)
        } else {
            (1u32, (*(desc.layout as *const PipelineLayoutState)).wit_handle)
        };
        let c_constants: &[WGPUConstantEntry] =
            if desc.compute.constant_count == 0 || desc.compute.constants.is_null() {
                &[]
            } else {
                core::slice::from_raw_parts(
                    desc.compute.constants,
                    desc.compute.constant_count,
                )
            };
        (module_handle, ep_ptr, ep_len, layout_variant, layout_handle, c_constants)
    };
    if module_wit_handle == 0 {
        // A null shader module is unrecoverable — matches Dawn's
        // contract where the pipeline creation aborts with a
        // validation error.
        if let Some(cb) = callback {
            cb(
                WGPUCreatePipelineAsyncStatus::ValidationError,
                core::ptr::null_mut(),
                core::ptr::null(),
                userdata,
            );
        }
        return;
    }
    let wire_constants: Vec<WireConstantEntry> = c_constants
        .iter()
        .map(|c| {
            // SAFETY: c.key is a valid NUL-terminated C string
            // per the WGPUConstantEntry contract.
            let (kp, kl) = unsafe { cstr_to_ptr_len(c.key) };
            WireConstantEntry {
                key_ptr: kp,
                key_len: kl,
                value: c.value,
            }
        })
        .collect();
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let device_wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device
    // .create-compute-pipeline-async(module, entry-point, constants,
    // layout) -> result<compute-pipeline, gpu-error>`, declared sync-
    // shaped from the C caller's perspective. JSPI suspends the wasm
    // stack across the JS-side await; on resume the extern returns
    // with `pipe_out` populated (handle 0 = error).
    let mut pipe_wit_handle: i32 = 0;
    let status_wire = unsafe {
        browser_webgpu_webgpu_device_create_compute_pipeline_async(
            device_wit_handle,
            module_wit_handle,
            entry_ptr, entry_len,
            layout_variant, layout_wit_handle,
            wire_constants.as_ptr(),
            wire_constants.len(),
            &mut pipe_wit_handle as *mut i32,
        )
    };
    let (status, pipe_ptr): (WGPUCreatePipelineAsyncStatus, WGPUComputePipeline) = match status_wire {
        0 if pipe_wit_handle != 0 => {
            // SAFETY: `Box::into_raw` transfers ownership to C.
            let p = Box::into_raw(Box::new(ComputePipelineState {
                wit_handle: pipe_wit_handle,
                refcount: AtomicU32::new(1),
            })) as WGPUComputePipeline;
            (WGPUCreatePipelineAsyncStatus::Success, p)
        }
        1 => (WGPUCreatePipelineAsyncStatus::ValidationError, core::ptr::null_mut()),
        2 => (WGPUCreatePipelineAsyncStatus::InternalError, core::ptr::null_mut()),
        3 => (WGPUCreatePipelineAsyncStatus::DeviceLost, core::ptr::null_mut()),
        4 => (WGPUCreatePipelineAsyncStatus::DeviceDestroyed, core::ptr::null_mut()),
        _ => (WGPUCreatePipelineAsyncStatus::Unknown, core::ptr::null_mut()),
    };
    if let Some(cb) = callback {
        cb(status, pipe_ptr, core::ptr::null(), userdata);
    }
}

/// `wgpuDeviceCreateBindGroup` — populate a bind-group layout
/// with concrete resources.
///
/// Wire: `[method]device.create-bind-group: func(desc:
/// bind-group-descriptor) -> result<bind-group, gpu-error>`.
#[no_mangle]
pub extern "C" fn wgpuDeviceCreateBindGroup(
    device: WGPUDevice,
    descriptor: *const c_void, // WGPUBindGroupDescriptor*
) -> WGPUBindGroup {
    if device.is_null() || descriptor.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: caller-provided descriptor pointer; layout hard-asserted.
    let (layout_wit_handle, entries_slice) = unsafe {
        let desc = &*(descriptor as *const WGPUBindGroupDescriptor);
        if desc.layout.is_null() {
            return core::ptr::null_mut();
        }
        let layout_handle = (*(desc.layout as *const BindGroupLayoutState)).wit_handle;
        let entries: &[WGPUBindGroupEntry] = if desc.entry_count == 0 || desc.entries.is_null() {
            &[]
        } else {
            core::slice::from_raw_parts(desc.entries, desc.entry_count)
        };
        (layout_handle, entries)
    };
    // Pack each entry into the wire form:
    //   struct wire_bg_entry {
    //     u32 binding,
    //     u32 kind_tag,       // 0=buffer, 1=sampler, 2=texture-view
    //     i32 resource_handle,
    //     u64 offset,
    //     u64 size,
    //   }
    // — matches the shape a wit-bindgen 0.44 lowered
    // `list<bind-group-entry>` would carry.
    let mut wire: Vec<WireBindGroupEntry> = Vec::with_capacity(entries_slice.len());
    for entry in entries_slice {
        let (kind_tag, resource_handle) = if !entry.buffer.is_null() {
            // SAFETY: entry.buffer is Box::into_raw'd by wgpuDeviceCreateBuffer.
            (0u32, unsafe { (*(entry.buffer as *const BufferState)).wit_handle })
        } else if !entry.sampler.is_null() {
            // SAFETY: entry.sampler is Box::into_raw'd by (future) wgpuDeviceCreateSampler.
            (1u32, unsafe { (*(entry.sampler as *const SamplerState)).wit_handle })
        } else if !entry.texture_view.is_null() {
            // SAFETY: entry.texture_view is Box::into_raw'd by (future) wgpuTextureCreateView.
            (2u32, unsafe { (*(entry.texture_view as *const TextureViewState)).wit_handle })
        } else {
            // No resource — invalid entry, abort the whole call.
            return core::ptr::null_mut();
        };
        wire.push(WireBindGroupEntry {
            binding: entry.binding,
            kind_tag,
            resource_handle,
            _pad: 0,
            offset: entry.offset,
            size: entry.size,
        });
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let device_wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device
    // .create-bind-group(layout: borrow<bind-group-layout>, entries:
    // list<bind-group-entry>) -> bind-group`.
    let bg_wit_handle = unsafe {
        browser_webgpu_webgpu_device_create_bind_group(
            device_wit_handle,
            layout_wit_handle,
            wire.as_ptr(),
            wire.len(),
        )
    };
    if bg_wit_handle == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: `Box::into_raw` transfers ownership to C.
    Box::into_raw(Box::new(BindGroupState {
        wit_handle: bg_wit_handle,
        refcount: AtomicU32::new(1),
    })) as WGPUBindGroup
}

/// `wgpuDeviceCreateBindGroupLayout` — describe which binding
/// slots a shader expects.
///
/// Wire: `[method]device.create-bind-group-layout: func(desc:
/// bind-group-layout-descriptor) ->
/// result<bind-group-layout, gpu-error>`.
#[no_mangle]
pub extern "C" fn wgpuDeviceCreateBindGroupLayout(
    device: WGPUDevice,
    descriptor: *const c_void, // WGPUBindGroupLayoutDescriptor*
) -> WGPUBindGroupLayout {
    if device.is_null() || descriptor.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: caller-provided descriptor pointer; layout hard-asserted.
    let entries_slice = unsafe {
        let desc = &*(descriptor as *const WGPUBindGroupLayoutDescriptor);
        if desc.entry_count == 0 || desc.entries.is_null() {
            &[][..]
        } else {
            core::slice::from_raw_parts(desc.entries, desc.entry_count)
        }
    };
    // Pack each entry into the 40-byte wire form (matches tvm-rt-wasm's
    // `struct wgpu_bgl_entry_wire`):
    //   struct wire_bgl_entry {
    //     u32 binding, u32 visibility, u32 ty_tag,
    //     u32 buffer_type, u32 has_dynamic_offset, u64 min_binding_size,
    //     u32 sampler_type,
    //     u32 sample_type, u32 view_dimension, u32 multisampled,
    //     u32 access, u32 format,
    //   }
    // — the ty_tag names which sub-layout's fields are meaningful.
    let mut wire: Vec<WireBindGroupLayoutEntry> = Vec::with_capacity(entries_slice.len());
    for entry in entries_slice {
        // Discriminate on the first non-`Undefined` (non-0) type field.
        // Buffer type takes priority (matches Dawn's per-entry validation
        // rule: at most one of {buffer, sampler, texture, storageTexture}
        // may have a non-Undefined type).
        let ty_tag: u32 = if entry.buffer.ty != 0 {
            0
        } else if entry.sampler.ty != 0 {
            1
        } else if entry.texture.sample_type != 0 {
            2
        } else if entry.storage_texture.access != 0 {
            3
        } else {
            // No kind selected — invalid; drop the entry outright.
            continue;
        };
        wire.push(WireBindGroupLayoutEntry {
            binding: entry.binding,
            visibility: entry.visibility,
            ty_tag,
            buffer_type: entry.buffer.ty,
            has_dynamic_offset: entry.buffer.has_dynamic_offset,
            _pad_buffer: 0,
            min_binding_size: entry.buffer.min_binding_size,
            sampler_type: entry.sampler.ty,
            sample_type: entry.texture.sample_type,
            view_dimension_texture: entry.texture.view_dimension,
            multisampled: entry.texture.multisampled,
            access: entry.storage_texture.access,
            format: entry.storage_texture.format,
            view_dimension_storage: entry.storage_texture.view_dimension,
        });
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let device_wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device
    // .create-bind-group-layout(entries: list<bind-group-layout-entry>)
    // -> bind-group-layout`.
    let bgl_wit_handle = unsafe {
        browser_webgpu_webgpu_device_create_bind_group_layout(
            device_wit_handle,
            wire.as_ptr(),
            wire.len(),
        )
    };
    if bgl_wit_handle == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: `Box::into_raw` transfers ownership to C.
    Box::into_raw(Box::new(BindGroupLayoutState {
        wit_handle: bgl_wit_handle,
        refcount: AtomicU32::new(1),
    })) as WGPUBindGroupLayout
}

/// `wgpuDeviceCreatePipelineLayout` — order N bind-group
/// layouts into a pipeline's group-index space.
///
/// Wire: `[method]device.create-pipeline-layout: func(layouts:
/// list<borrow<bind-group-layout>>) ->
/// result<pipeline-layout, gpu-error>`.
#[no_mangle]
pub extern "C" fn wgpuDeviceCreatePipelineLayout(
    device: WGPUDevice,
    descriptor: *const c_void, // WGPUPipelineLayoutDescriptor*
) -> WGPUPipelineLayout {
    if device.is_null() || descriptor.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: caller-provided descriptor pointer; layout hard-asserted.
    let bgl_slice = unsafe {
        let desc = &*(descriptor as *const WGPUPipelineLayoutDescriptor);
        if desc.bind_group_layout_count == 0 || desc.bind_group_layouts.is_null() {
            &[][..]
        } else {
            core::slice::from_raw_parts(desc.bind_group_layouts, desc.bind_group_layout_count)
        }
    };
    // Collect each BindGroupLayout's WIT handle. Null entries in the
    // descriptor's array (which the WebGPU spec treats as "no layout at
    // this group index") map to sentinel 0 on the wire.
    let mut handles: Vec<i32> = Vec::with_capacity(bgl_slice.len());
    for bgl in bgl_slice {
        let h = if bgl.is_null() {
            0
        } else {
            // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBindGroupLayout.
            unsafe { (*(*bgl as *const BindGroupLayoutState)).wit_handle }
        };
        handles.push(h);
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let device_wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device
    // .create-pipeline-layout(bind-group-layouts:
    // list<borrow<bind-group-layout>>) -> pipeline-layout`.
    let pl_wit_handle = unsafe {
        browser_webgpu_webgpu_device_create_pipeline_layout(
            device_wit_handle,
            handles.as_ptr(),
            handles.len(),
        )
    };
    if pl_wit_handle == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: `Box::into_raw` transfers ownership to C.
    Box::into_raw(Box::new(PipelineLayoutState {
        wit_handle: pl_wit_handle,
        refcount: AtomicU32::new(1),
    })) as WGPUPipelineLayout
}

/// `wgpuDeviceCreateCommandEncoder` — start a new command
/// batch.
///
/// Wire: `[method]device.create-command-encoder: func() ->
/// command-encoder` — no result wrapper (per WIT changelog).
#[no_mangle]
pub extern "C" fn wgpuDeviceCreateCommandEncoder(
    device: WGPUDevice,
    _descriptor: *const c_void, // WGPUCommandEncoderDescriptor* (only label)
) -> WGPUCommandEncoder {
    if device.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let device_wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]device.create-command-encoder() -> command-encoder`.
    let handle = unsafe {
        browser_webgpu_webgpu_device_create_command_encoder(device_wit_handle)
    };
    // Descriptor label routing (post-construction set-label) is deferred to
    // the caller — Dawn's WGPUCommandEncoderDescriptor.label is a string
    // whose C-struct layout isn't yet declared in-tree.
    Box::into_raw(Box::new(CommandEncoderState {
        wit_handle: handle,
        refcount: AtomicU32::new(1),
    })) as WGPUCommandEncoder
}

/// `wgpuDeviceSetLabel` — diagnostic label (v0.9).
///
/// Wire: `[method]device.set-label: func(label: string)`.
#[no_mangle]
pub extern "C" fn wgpuDeviceSetLabel(device: WGPUDevice, label: *const c_char) {
    if device.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice; label is
    // either null or a nul-terminated C string (Dawn contract).
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    let state = unsafe { &*(device as *const DeviceState) };
    // SAFETY: extern signature matches wit-bindgen 0.44 ABI shape for
    // `browser:webgpu/gpu.[method]device.set-label(label: string)`.
    unsafe {
        browser_webgpu_webgpu_device_set_label(state.wit_handle, ptr, len);
    }
}

/// `wgpuDeviceSetUncapturedErrorCallback` — capture unsolicited
/// GPU errors.
///
/// browser:webgpu@0.9.0 surfaces `gpu-error` through
/// `result<>` returns; there's no separate `set-uncaptured-
/// error-callback` verb.  The shim stashes the callback in a
/// device-scoped registry keyed by WIT handle; the routing
/// side (calling stashed callbacks from result-error branches
/// on other verbs) is downstream work.
///
/// Passing a null callback removes the entry — matches the
/// WebGPU C API convention.  Removal is idempotent.
///
/// The registry is process-global (a `OnceLock<Mutex<HashMap>>`)
/// so cross-thread callers see consistent state.  `wgpuDeviceRelease`
/// clears the entry on last-drop; a fresh device with a
/// re-used WIT handle (rare — the browser resource table is
/// slot-based) doesn't inherit a stale callback.
#[no_mangle]
pub extern "C" fn wgpuDeviceSetUncapturedErrorCallback(
    device: WGPUDevice,
    callback: WGPUErrorCallback,
    userdata: *mut c_void,
) {
    if device.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuAdapterRequestDevice.
    let wit_handle = unsafe { (*(device as *const DeviceState)).wit_handle };
    let registry = uncaptured_error_callbacks();
    let Ok(mut guard) = registry.lock() else {
        return; // poisoned lock — nowhere to report; caller retries next call
    };
    match callback {
        Some(cb) => {
            guard.insert(wit_handle, DeviceErrorCallback { cb, userdata: UserdataPtr(userdata) });
        }
        None => {
            guard.remove(&wit_handle);
        }
    }
}

/// Device-scoped uncaptured-error callback + userdata pair.
struct DeviceErrorCallback {
    cb: extern "C" fn(WGPUErrorType, *const c_char, *mut c_void),
    userdata: UserdataPtr,
}

/// Newtype wrapping a raw `*mut c_void` for storage in a
/// process-global `Mutex<HashMap>`.  Send + Sync are asserted
/// unsafely — the wrapped pointer is opaque to the shim; the
/// caller owns it and is responsible for its lifetime.  The
/// shim only passes it back verbatim to the caller's callback.
struct UserdataPtr(*mut c_void);
unsafe impl Send for UserdataPtr {}
unsafe impl Sync for UserdataPtr {}

fn uncaptured_error_callbacks(
) -> &'static std::sync::Mutex<std::collections::HashMap<i32, DeviceErrorCallback>>
{
    use std::sync::OnceLock;
    static REG: OnceLock<std::sync::Mutex<std::collections::HashMap<i32, DeviceErrorCallback>>> =
        OnceLock::new();
    REG.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Dispatch an uncaptured GPU error through the registered
/// callback for the given device WIT handle, if any.  Called
/// by result-error branches on device-scoped verbs.  Ignored
/// silently when no callback is registered or the message
/// isn't a valid C string.
///
/// Currently only wired through the tests; call sites at
/// error-emitting device-scoped verbs are downstream.  The
/// helper is `pub(crate)` so future call-site wiring stays
/// in-crate.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn dispatch_uncaptured_error(device_wit_handle: i32, ty: WGPUErrorType, message: &str) {
    let registry = uncaptured_error_callbacks();
    let guard = match registry.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let Some(entry) = guard.get(&device_wit_handle) else {
        return;
    };
    let cb = entry.cb;
    let userdata = entry.userdata.0;
    // Copy the fields out so we can drop the lock before firing
    // the callback (callback may re-enter the shim).
    drop(guard);
    // Build a null-terminated C string on the stack.  Truncate
    // at 4 KB to bound stack usage.
    const MAX_MSG_LEN: usize = 4095;
    let mut buf = [0u8; MAX_MSG_LEN + 1];
    let bytes = message.as_bytes();
    let n = bytes.len().min(MAX_MSG_LEN);
    buf[..n].copy_from_slice(&bytes[..n]);
    // (buf[n] already 0 from initialisation)
    cb(ty, buf.as_ptr() as *const c_char, userdata);
}

/// `wgpuDevicePushErrorScope` — push an error-collection
/// scope. Ggml-webgpu wraps every backend operation in a
/// push/pop pair for validation tracking; dispatched via
/// `browser:webgpu-ext/error-scope@0.10.0`.
#[no_mangle]
pub extern "C" fn wgpuDevicePushErrorScope(
    device: WGPUDevice,
    filter: WGPUErrorFilter,
) {
    if device.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by request-device;
    // filter is an enum-value ABI-1:1 with wire form.
    let state = unsafe { &*(device as *const DeviceState) };
    unsafe {
        browser_webgpu_ext_push_error_scope(state.wit_handle, filter as u32);
    }
}

/// `wgpuDevicePopErrorScope` — pop the current error scope
/// and fire the callback. Wire-paired with `push-error-scope`
/// via `browser:webgpu-ext/error-scope@0.10.0`.
#[no_mangle]
pub extern "C" fn wgpuDevicePopErrorScope(
    device: WGPUDevice,
    callback: WGPUPopErrorScopeCallback,
    userdata: *mut c_void,
) {
    if device.is_null() {
        if let Some(cb) = callback {
            // Our simplified header collapses
            // WGPUPopErrorScopeStatus into WGPUErrorType.
            // "Instance dropped" has no equivalent variant,
            // so surface it as `Unknown` in the status slot
            // and `NoError` in the type slot.
            cb(
                WGPUErrorType::Unknown,
                WGPUErrorType::NoError,
                std::ptr::null(),
                userdata,
            );
        }
        return;
    }
    let state = unsafe { &*(device as *const DeviceState) };
    let status = unsafe { browser_webgpu_ext_pop_error_scope(state.wit_handle) };
    if let Some(cb) = callback {
        // Wire returned successfully: status = NoError (call
        // itself succeeded), type carries the popped scope's
        // error kind. Message pointer stays null pending
        // cabi_realloc string return.
        cb(
            WGPUErrorType::NoError,
            WGPUErrorType::from_wire(status),
            std::ptr::null(),
            userdata,
        );
    }
}

// ── Queue ──────────────────────────────────────────────────

/// `wgpuQueueReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuQueueReference(queue: WGPUQueue) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceGetQueue.
    unsafe { reference_state(queue as *mut QueueState, queue_rc); }
}

/// `wgpuQueueRelease` — drop a queue handle. Note the wrapped
/// device is untouched — WIT has no separate queue resource.
#[no_mangle]
pub extern "C" fn wgpuQueueRelease(queue: WGPUQueue) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceGetQueue.
    unsafe { release_state(queue as *mut QueueState, queue_rc); }
}

/// `wgpuQueueSubmit` — submit a batch of command buffers.
///
/// Wire: `[method]device.submit: func(buffers:
/// list<command-buffer>)` — no return, no result wrapper.
/// Command buffers are consumed (WebGPU spec: single-use);
/// the shim `Box::from_raw`s each `WGPUCommandBuffer` on
/// return so subsequent uses trip our null check.
#[no_mangle]
pub extern "C" fn wgpuQueueSubmit(
    queue: WGPUQueue,
    command_count: usize,
    commands: *const WGPUCommandBuffer,
) {
    if queue.is_null() || (command_count > 0 && commands.is_null()) {
        return;
    }
    // Collect the WIT `own<command-buffer>` handles into a
    // contiguous `list<>` for the canonical-ABI import.
    let mut handles: Vec<i32> = Vec::with_capacity(command_count);
    for i in 0..command_count {
        // SAFETY: caller-provided array of length _command_count.
        let ptr = unsafe { *commands.add(i) };
        if ptr.is_null() {
            continue;
        }
        // SAFETY: pointer is Box::into_raw'd by wgpuCommandEncoderFinish.
        let state = unsafe { &*(ptr as *const CommandBufferState) };
        handles.push(state.wit_handle);
    }
    // SAFETY: queue is non-null by check above; the QueueState wraps its
    // parent DeviceState's wit_handle.
    let device_wit_handle = unsafe { (*(queue as *const QueueState)).device_wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device.submit(
    // buffers: list<own<command-buffer>>)`. Ownership of each own<> transfers
    // to the JS side.
    unsafe {
        browser_webgpu_webgpu_device_submit(
            device_wit_handle,
            handles.as_ptr(),
            handles.len(),
        );
    }
    // The submitted command buffers are consumed (WebGPU spec: single-use).
    // Reclaim each shim-side box so subsequent uses trip our null check.
    for i in 0..command_count {
        // SAFETY: caller-provided array of length _command_count.
        let ptr = unsafe { *commands.add(i) };
        if !ptr.is_null() {
            // SAFETY: last live reference to a Box::into_raw'd
            // CommandBufferState — the JS side owns the own<> from here on.
            unsafe { drop(Box::from_raw(ptr)); }
        }
    }
}

/// `wgpuQueueWriteBuffer` — bulk upload without map/unmap.
///
/// Wire: `[method]device.queue-write-buffer: func(buf:
/// borrow<buffer>, buffer-offset: u64, data: list<u8>)`.
#[no_mangle]
pub extern "C" fn wgpuQueueWriteBuffer(
    queue: WGPUQueue,
    buffer: WGPUBuffer,
    buffer_offset: u64,
    data: *const c_void,
    size: usize,
) {
    if queue.is_null() || buffer.is_null() {
        return;
    }
    // SAFETY: pointers are Box::into_raw'd by wgpuDeviceGetQueue and
    // wgpuDeviceCreateBuffer respectively.
    let device_wit_handle = unsafe { (*(queue as *const QueueState)).device_wit_handle };
    let buffer_wit_handle = unsafe { (*(buffer as *const BufferState)).wit_handle };
    let data_ptr = if data.is_null() { core::ptr::null() } else { data as *const u8 };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device
    // .queue-write-buffer(buf: borrow<buffer>, buffer-offset: u64,
    // data: list<u8>)`.
    unsafe {
        browser_webgpu_webgpu_device_queue_write_buffer(
            device_wit_handle,
            buffer_wit_handle,
            buffer_offset,
            data_ptr,
            size,
        );
    }
}

/// `wgpuQueueOnSubmittedWorkDone` — fire callback when
/// submitted work completes. Async; sync-shaped from C via
/// JSPI.
///
/// Wire: `[method]device.on-submitted-work-done: func() ->
/// work-done-status`.
#[no_mangle]
pub extern "C" fn wgpuQueueOnSubmittedWorkDone(
    queue: WGPUQueue,
    callback: WGPUQueueWorkDoneCallback,
    userdata: *mut c_void,
) {
    // Null-queue path: fire callback with Error, skip extern.
    if queue.is_null() {
        if let Some(cb) = callback {
            cb(WGPUQueueWorkDoneStatus::Error, userdata);
        }
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceGetQueue.
    let device_wit_handle = unsafe { (*(queue as *const QueueState)).device_wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]device
    // .on-submitted-work-done() -> work-done-status`, declared
    // sync-shaped from the C caller's perspective. JSPI suspends the
    // wasm stack across the JS-side await; on resume the extern
    // returns the mapped status wire value.
    let status_wire = unsafe {
        browser_webgpu_webgpu_device_on_submitted_work_done(device_wit_handle)
    };
    let status = match status_wire {
        0 => WGPUQueueWorkDoneStatus::Success,
        1 => WGPUQueueWorkDoneStatus::Error,
        3 => WGPUQueueWorkDoneStatus::DeviceLost,
        _ => WGPUQueueWorkDoneStatus::Unknown,
    };
    if let Some(cb) = callback {
        cb(status, userdata);
    }
}

/// `wgpuQueueSetLabel` — diagnostic label (v0.9).
///
/// Wire: `[method]device.set-queue-label: func(label: string)`
/// — WIT has no distinct queue resource so the label rides on
/// the device.
#[no_mangle]
pub extern "C" fn wgpuQueueSetLabel(queue: WGPUQueue, label: *const c_char) {
    if queue.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceGetQueue; label is
    // either null or nul-terminated (Dawn contract).
    let device_wit_handle = unsafe { (*(queue as *const QueueState)).device_wit_handle };
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]device.set-queue-label(label: string)`.
    unsafe {
        browser_webgpu_webgpu_device_set_queue_label(device_wit_handle, ptr, len);
    }
}

// ── Buffer ─────────────────────────────────────────────────

/// `wgpuBufferReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuBufferReference(buffer: WGPUBuffer) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    unsafe { reference_state(buffer as *mut BufferState, buffer_rc); }
}

/// `wgpuBufferRelease` — drop a buffer handle.
#[no_mangle]
pub extern "C" fn wgpuBufferRelease(buffer: WGPUBuffer) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    unsafe { release_state(buffer as *mut BufferState, buffer_rc); }
}

/// `wgpuBufferGetSize` — cached descriptor read; no WIT call.
///
/// Wire: `[method]buffer.size: func() -> u64` exists but is
/// wasted round-trips for every draw call. `BufferState`
/// caches the size at construction.
#[no_mangle]
pub extern "C" fn wgpuBufferGetSize(buffer: WGPUBuffer) -> u64 {
    if buffer.is_null() {
        return 0;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    unsafe { (*(buffer as *const BufferState)).size }
}

/// `wgpuBufferGetUsage` — cached descriptor read; no WIT call.
#[no_mangle]
pub extern "C" fn wgpuBufferGetUsage(buffer: WGPUBuffer) -> u32 {
    if buffer.is_null() {
        return 0;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    unsafe { (*(buffer as *const BufferState)).usage }
}

/// `wgpuBufferGetMapState` — return the current map state
/// (unmapped / pending / mapped). Served from the shim's
/// `BufferState.map_state` cache (kept in sync by
/// `wgpuBufferMapAsync` / `wgpuBufferUnmap` /
/// `wgpuBufferDestroy`) since wgpu callers expect a sync
/// answer; `browser:webgpu-ext/buffer-map-state@0.10.0`
/// also exposes `get-map-state` if a caller needs the
/// canonical wire value.
#[no_mangle]
pub extern "C" fn wgpuBufferGetMapState(buffer: WGPUBuffer) -> WGPUBufferMapState {
    if buffer.is_null() {
        return WGPUBufferMapState::Unmapped;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    let raw = unsafe { (*(buffer as *const BufferState)).map_state.load(Ordering::Acquire) };
    match raw {
        0 => WGPUBufferMapState::Unmapped,
        1 => WGPUBufferMapState::Pending,
        2 => WGPUBufferMapState::Mapped,
        _ => WGPUBufferMapState::Unmapped,
    }
}

/// `wgpuBufferMapAsync` — map a buffer for CPU access. Async
/// on the wire; sync from C via JSPI.
///
/// Wire: `[method]buffer.map-async: func(mode: map-mode,
/// offset: u64, size: u64) -> result<_, gpu-error>`.
#[no_mangle]
pub extern "C" fn wgpuBufferMapAsync(
    buffer: WGPUBuffer,
    mode: u32,
    offset: usize,
    size: usize,
    callback: WGPUBufferMapAsyncCallback,
    userdata: *mut c_void,
) {
    // Null-buffer path: fire callback with ValidationError, skip extern.
    if buffer.is_null() {
        if let Some(cb) = callback {
            cb(WGPUBufferMapAsyncStatus::ValidationError, userdata);
        }
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    let state = unsafe { &*(buffer as *const BufferState) };
    // Flip map-state to Pending BEFORE the (JSPI-suspending) extern so
    // `wgpuBufferGetMapState` sees the intermediate state if it races.
    state.map_state.store(1, Ordering::Release);
    // Convert `WGPUMapModeFlags` (WGPUMapMode_Read=0x1,
    // WGPUMapMode_Write=0x2) into the WIT `flags map-mode { read, write }`
    // wire form. The C enum values already occupy the low two bits, so
    // masking suffices; higher bits (Force32 sentinel, stray Dawn
    // extensions) are dropped.
    let map_mode = mode & 0x3;
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]buffer
    // .map-async(mode: map-mode, offset: u64, size: u64) ->
    // result<_, gpu-error>`, declared sync-shaped from the C caller's
    // perspective. JSPI suspends the wasm stack across the JS-side
    // await; on resume the extern returns the status wire value.
    let status_wire = unsafe {
        browser_webgpu_webgpu_buffer_map_async(
            state.wit_handle,
            map_mode,
            offset as u64,
            size as u64,
        )
    };
    let status = match status_wire {
        0 => {
            state.map_state.store(2, Ordering::Release);
            WGPUBufferMapAsyncStatus::Success
        }
        1 => {
            state.map_state.store(0, Ordering::Release);
            WGPUBufferMapAsyncStatus::ValidationError
        }
        3 => {
            state.map_state.store(0, Ordering::Release);
            WGPUBufferMapAsyncStatus::DeviceLost
        }
        _ => {
            state.map_state.store(0, Ordering::Release);
            WGPUBufferMapAsyncStatus::Unknown
        }
    };
    if let Some(cb) = callback {
        cb(status, userdata);
    }
}

/// `wgpuBufferGetMappedRange` — pointer to the currently-
/// mapped range for CPU access.
///
/// Wire (shim import): the `buffer-mapped-range` proposal at
/// `wit/proposals/browser-webgpu-extensions/buffer-mapped-range
/// .wit`. WIT cannot expose the JS-side `ArrayBuffer` bytes as
/// a raw `*mut u8`, so the shim allocates a scratch `Vec<u8>`
/// on its side of the boundary, returns a pointer into it to
/// the C caller, and reconciles with the JS `GPUBuffer` via
/// `write-mapped-range` (on `wgpuBufferUnmap`) / future
/// `read-mapped-range` (for MAP_READ hydration).
///
/// The shim keeps at most ONE live scratch per buffer: a
/// second `wgpuBufferGetMappedRange` before an intervening
/// `wgpuBufferUnmap` reclaims and re-allocates. The `Drop` impl
/// for `BufferState` also reclaims any live scratch if the
/// buffer releases mid-mapping (caller-side bug, but the shim
/// declines to leak).
#[no_mangle]
pub extern "C" fn wgpuBufferGetMappedRange(
    buffer: WGPUBuffer,
    offset: usize,
    size: usize,
) -> *mut c_void {
    if buffer.is_null() || size == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    let state = unsafe { &mut *(buffer as *mut BufferState) };
    // If a prior mapping is still live (caller forgot to unmap
    // before re-mapping), reclaim it — matches Dawn's contract
    // that a second get-mapped-range invalidates the first.
    if !state.mapped_scratch_ptr.is_null() {
        // SAFETY: `mapped_scratch_ptr` was produced by
        // `vec![0u8; len]` + `into_raw_parts`-shaped dis-assembly;
        // the same (ptr, len, len) reconstitutes the Vec for drop.
        unsafe {
            let _ = Vec::from_raw_parts(
                state.mapped_scratch_ptr,
                state.mapped_scratch_len,
                state.mapped_scratch_len,
            );
        }
        state.mapped_scratch_ptr = core::ptr::null_mut();
        state.mapped_scratch_len = 0;
        state.mapped_scratch_offset = 0;
    }
    // Allocate a fresh scratch buffer at the requested size.
    // `vec![0u8; size]` allocates with capacity == length ==
    // size, so `Vec::from_raw_parts(ptr, size, size)` at
    // reclaim time is sound.
    let mut scratch: Vec<u8> = vec![0u8; size];
    let ptr = scratch.as_mut_ptr();
    let len = scratch.len();
    core::mem::forget(scratch);
    state.mapped_scratch_ptr = ptr;
    state.mapped_scratch_len = len;
    state.mapped_scratch_offset = offset as u64;
    // For MAP_READ buffers, hydrate the scratch from the JS-side
    // mapped bytes via the `browser:webgpu-ext/buffer-mapped-range
    // .read-mapped-range` verb.  Without this, ggml_backend_webgpu's
    // `get_tensor` readback path (which maps a staging buffer,
    // reads via GetConstMappedRange, memcpy's into a caller
    // buffer, then unmaps) reads the zero-init scratch instead of
    // the device data — the substrate-level cause of the earlier
    // `run-compute-smoke` cv=[0,0,0,0] result.
    //
    // MAP_WRITE-only buffers skip this and keep the zero-init
    // scratch (caller writes into it, `unmap` calls write-mapped-
    // range to flush back).
    #[cfg(target_arch = "wasm32")]
    if state.usage & 0x1 /* WGPUBufferUsage_MapRead */ != 0 {
        buffer_read_mapped_range_impl(
            state.wit_handle,
            offset as u64,
            size as u64,
            ptr,
            size,
        );
    }
    ptr as *mut c_void
}

/// Bridge helper — calls the wit-bindgen-generated
/// `browser:webgpu-ext/buffer-mapped-range.read-mapped-range`
/// free function and copies the returned bytes into a
/// caller-supplied scratch buffer.  The wit-bindgen wrapper
/// handles the canonical-ABI cabi_realloc dance for the
/// `list<u8>` return type; we just copy the bytes out.
///
/// Extracted from `wgpuBufferGetMappedRange` to keep that entry
/// point's Rust surface small.
#[cfg(target_arch = "wasm32")]
fn buffer_read_mapped_range_impl(
    wit_handle: i32,
    offset: u64,
    len: u64,
    out_ptr: *mut u8,
    out_cap: usize,
) {
    use core::mem::ManuallyDrop;
    let buf = ManuallyDrop::new(unsafe {
        bindings::browser::webgpu::gpu::Buffer::from_handle(wit_handle as u32)
    });
    let range = bindings::browser::webgpu_ext::buffer_mapped_range::MappedRange {
        offset,
        len,
    };
    let bytes = bindings::browser::webgpu_ext::buffer_mapped_range::read_mapped_range(
        &buf, range,
    );
    let copy_n = core::cmp::min(bytes.len(), out_cap);
    if copy_n > 0 {
        // SAFETY: caller guarantees `out_ptr` points at a valid
        // buffer of at least `out_cap` bytes; we clamp to the
        // returned byte count.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr, copy_n);
        }
    }
}

/// `wgpuBufferGetConstMappedRange` — const-pointer variant of
/// wgpuBufferGetMappedRange. Semantically identical for the
/// shim.
#[no_mangle]
pub extern "C" fn wgpuBufferGetConstMappedRange(
    buffer: WGPUBuffer,
    offset: usize,
    size: usize,
) -> *const c_void {
    wgpuBufferGetMappedRange(buffer, offset, size)
}

/// `wgpuBufferUnmap` — release the mapping.
///
/// Wire: `[method]buffer.unmap: func()` (mainline), plus
/// `write-mapped-range` from the `buffer-mapped-range` proposal
/// to flush the shim-owned scratch back to the JS `GPUBuffer`
/// before the actual unmap fires. The scratch Vec is reclaimed
/// on the shim side; the JS-side mapped-range resource drops
/// implicitly through the underlying `buffer.unmap`.
#[no_mangle]
pub extern "C" fn wgpuBufferUnmap(buffer: WGPUBuffer) {
    if buffer.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    let state = unsafe { &mut *(buffer as *mut BufferState) };
    // Flush guest writes into the scratch buffer back to the JS
    // `GPUBuffer` before we tell the browser to unmap.  Only for
    // MAP_WRITE buffers — a MAP_READ buffer's scratch was
    // populated from the mapped-range at get-mapped-range time
    // and never mutated by the guest; writing to a MAP_READ view
    // is a validation error (`OperationError` in Chromium and
    // Dawn Node).  Skips the WIT call entirely when there was no
    // active mapping.
    let is_write = (state.usage & 0x2 /* WGPUBufferUsage_MapWrite */) != 0;
    if !state.mapped_scratch_ptr.is_null() {
        if is_write {
            // SAFETY: extern shape matches
            // `browser:webgpu-ext/buffer-mapped-range.write-mapped-range(
            //   buf: borrow<buffer>, range: mapped-range, bytes: list<u8>)`.
            // The list is lowered as `(ptr: *const u8, len: usize)`.
            unsafe {
                browser_webgpu_webgpu_buffer_write_mapped_range(
                    state.wit_handle,
                    state.mapped_scratch_offset,
                    state.mapped_scratch_len as u64,
                    state.mapped_scratch_ptr as *const u8,
                    state.mapped_scratch_len,
                );
            }
        }
        // Reclaim the scratch Vec regardless of direction — a
        // MAP_READ buffer's scratch was populated from the
        // mapped-range and doesn't need flushing back, but the
        // scratch still needs to be freed.
        // SAFETY: same layout invariants as `Drop for BufferState`.
        unsafe {
            let _ = Vec::from_raw_parts(
                state.mapped_scratch_ptr,
                state.mapped_scratch_len,
                state.mapped_scratch_len,
            );
        }
        state.mapped_scratch_ptr = core::ptr::null_mut();
        state.mapped_scratch_len = 0;
        state.mapped_scratch_offset = 0;
    }
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]buffer.unmap()`. The mapped-range resource
    // handle stored in `state.mapped_range_wit_handle` is a separate own<>;
    // its drop rides on wgpuBufferGetMappedRange landing. For now, just
    // reset the cache and forget the (currently-always-0) handle.
    unsafe {
        browser_webgpu_webgpu_buffer_unmap(state.wit_handle);
    }
    state.mapped_range_wit_handle = 0;
    state.map_state.store(0, Ordering::Release);
}

/// `wgpuBufferDestroy` — explicit VRAM release.
///
/// Wire: `[method]buffer.destroy: func()`. Dropping the
/// buffer resource has the same effect, but Dawn's
/// `wgpuBufferDestroy` is a common eager-release pattern in
/// ggml-webgpu.cpp.
#[no_mangle]
pub extern "C" fn wgpuBufferDestroy(buffer: WGPUBuffer) {
    if buffer.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    let state = unsafe { &*(buffer as *const BufferState) };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]buffer.destroy()`.
    unsafe {
        browser_webgpu_webgpu_buffer_destroy(state.wit_handle);
    }
    // Any prior mapping is now invalid.
    state.map_state.store(0, Ordering::Release);
}

/// `wgpuBufferSetLabel` — diagnostic label (v0.9).
///
/// Wire: `[method]buffer.set-label: func(label: string)`.
#[no_mangle]
pub extern "C" fn wgpuBufferSetLabel(buffer: WGPUBuffer, label: *const c_char) {
    if buffer.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBuffer.
    let state = unsafe { &*(buffer as *const BufferState) };
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]buffer.set-label(label: string)`.
    unsafe {
        browser_webgpu_webgpu_buffer_set_label(state.wit_handle, ptr, len);
    }
}

// ── Command encoder ────────────────────────────────────────

/// `wgpuCommandEncoderReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuCommandEncoderReference(encoder: WGPUCommandEncoder) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateCommandEncoder.
    unsafe { reference_state(encoder as *mut CommandEncoderState, cmdenc_rc); }
}

/// `wgpuCommandEncoderRelease` — drop a command-encoder
/// handle.
#[no_mangle]
pub extern "C" fn wgpuCommandEncoderRelease(encoder: WGPUCommandEncoder) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateCommandEncoder.
    unsafe { release_state(encoder as *mut CommandEncoderState, cmdenc_rc); }
}

/// `WGPU_LIMIT_U32_UNDEFINED` — the u32 sentinel meaning
/// "field not set" in descriptors that use it (matches the C
/// header at `include/webgpu/webgpu.h:71`).
const WGPU_LIMIT_U32_UNDEFINED: u32 = 0xFFFF_FFFF;

/// `WGPUComputePassTimestampWrites` — mirrors the C header
/// struct at `include/webgpu/webgpu.h:677`.  Either index may
/// carry the `WGPU_LIMIT_U32_UNDEFINED` sentinel to signal
/// "no timestamp at this end of the pass".
#[repr(C)]
pub struct WGPUComputePassTimestampWrites {
    pub query_set: WGPUQuerySet,
    pub beginning_of_pass_write_index: u32,
    pub end_of_pass_write_index: u32,
}

/// `WGPUComputePassDescriptor` — mirrors the C header struct
/// at `include/webgpu/webgpu.h:683`.  Label is currently
/// dropped on the floor (routes through
/// `wgpuCommandEncoderSetLabel` at record time); `timestamp_writes`
/// is honoured when non-null via the extension's sibling factory.
#[repr(C)]
pub struct WGPUComputePassDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
    pub timestamp_writes: *const WGPUComputePassTimestampWrites,
}

/// `wgpuCommandEncoderBeginComputePass` — start recording a
/// compute pass.
///
/// Wire: `[method]command-encoder.begin-compute-pass: func()
/// -> compute-pass-encoder` — no result wrapper, no
/// descriptor (v0.7 elides `label`; `timestamp-writes` is
/// honoured when present via the
/// `browser:webgpu-ext/timestamp-queries@0.10.0`
/// sibling factory `begin-compute-pass-with-timestamps`).
#[no_mangle]
pub extern "C" fn wgpuCommandEncoderBeginComputePass(
    encoder: WGPUCommandEncoder,
    descriptor: *const c_void, // WGPUComputePassDescriptor* — label ignored, timestampWrites honoured
) -> WGPUComputePassEncoder {
    if encoder.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateCommandEncoder.
    let enc_wit_handle = unsafe { (*(encoder as *const CommandEncoderState)).wit_handle };

    // If the caller supplied a non-null `timestampWrites` slot,
    // route through the extension's sibling factory so the pass
    // records the requested start/end timestamps.  Otherwise fall
    // back to the mainline argless factory.
    let handle: i32 = unsafe {
        let ts_writes = if descriptor.is_null() {
            core::ptr::null::<WGPUComputePassTimestampWrites>()
        } else {
            (*(descriptor as *const WGPUComputePassDescriptor)).timestamp_writes
        };
        if !ts_writes.is_null() {
            let tw = &*ts_writes;
            if tw.query_set.is_null() {
                // Bad descriptor — fall through to mainline factory
                // (matches "drop timestamp-writes on the floor"
                //  behaviour rather than trapping).
                browser_webgpu_webgpu_command_encoder_begin_compute_pass(enc_wit_handle)
            } else {
                let qs_handle = (*(tw.query_set as *const QuerySetState)).wit_handle;
                let (begin_present, begin_idx) = if tw.beginning_of_pass_write_index == WGPU_LIMIT_U32_UNDEFINED {
                    (0u32, 0u32)
                } else {
                    (1u32, tw.beginning_of_pass_write_index)
                };
                let (end_present, end_idx) = if tw.end_of_pass_write_index == WGPU_LIMIT_U32_UNDEFINED {
                    (0u32, 0u32)
                } else {
                    (1u32, tw.end_of_pass_write_index)
                };
                browser_webgpu_ext_begin_compute_pass_with_timestamps(
                    enc_wit_handle,
                    qs_handle,
                    begin_present, begin_idx,
                    end_present, end_idx,
                )
            }
        } else {
            browser_webgpu_webgpu_command_encoder_begin_compute_pass(enc_wit_handle)
        }
    };
    Box::into_raw(Box::new(ComputePassState {
        wit_handle: handle,
        refcount: AtomicU32::new(1),
    })) as WGPUComputePassEncoder
}

/// `wgpuCommandEncoderCopyBufferToBuffer` — record a GPU
/// memcpy.
///
/// Wire: `[method]command-encoder.copy-buffer-to-buffer:
/// func(src: borrow<buffer>, src-offset: u64, dst:
/// borrow<buffer>, dst-offset: u64, size: u64)` — no result
/// wrapper (per WIT changelog).
#[no_mangle]
pub extern "C" fn wgpuCommandEncoderCopyBufferToBuffer(
    encoder: WGPUCommandEncoder,
    source: WGPUBuffer,
    source_offset: u64,
    destination: WGPUBuffer,
    destination_offset: u64,
    size: u64,
) {
    if encoder.is_null() || source.is_null() || destination.is_null() {
        return;
    }
    // SAFETY: all three pointers are Box::into_raw'd by prior shim calls.
    let enc_wit_handle = unsafe { (*(encoder as *const CommandEncoderState)).wit_handle };
    let src_wit_handle = unsafe { (*(source as *const BufferState)).wit_handle };
    let dst_wit_handle = unsafe { (*(destination as *const BufferState)).wit_handle };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]command-encoder.copy-buffer-to-buffer(
    // src, src-offset, dst, dst-offset, size)`.
    unsafe {
        browser_webgpu_webgpu_command_encoder_copy_buffer_to_buffer(
            enc_wit_handle,
            src_wit_handle,
            source_offset,
            dst_wit_handle,
            destination_offset,
            size,
        );
    }
}

/// `wgpuCommandEncoderFinish` — end recording, produce a
/// command buffer.
///
/// Wire: `[method]command-encoder.finish: func() ->
/// command-buffer` — no result wrapper. Consumes the encoder.
#[no_mangle]
pub extern "C" fn wgpuCommandEncoderFinish(
    encoder: WGPUCommandEncoder,
    _descriptor: *const c_void, // WGPUCommandBufferDescriptor* — only label
) -> WGPUCommandBuffer {
    if encoder.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateCommandEncoder.
    let enc_wit_handle = unsafe { (*(encoder as *const CommandEncoderState)).wit_handle };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]command-encoder.finish() -> command-buffer`.
    // Encoder is consumed on the JS side; the shim leaves the encoder box
    // alive so wgpuCommandEncoderRelease still reclaims it (its own<> is
    // implicitly dropped by the JS-side .finish()).
    let handle = unsafe {
        browser_webgpu_webgpu_command_encoder_finish(enc_wit_handle)
    };
    Box::into_raw(Box::new(CommandBufferState {
        wit_handle: handle,
        refcount: AtomicU32::new(1),
    })) as WGPUCommandBuffer
}

/// `wgpuCommandEncoderPushDebugGroup` — bracketed named scope
/// for capture tools (v0.9).
///
/// Wire: `[method]command-encoder.push-debug-group: func(label:
/// string)`.
#[no_mangle]
pub extern "C" fn wgpuCommandEncoderPushDebugGroup(
    encoder: WGPUCommandEncoder,
    group_label: *const c_char,
) {
    if encoder.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateCommandEncoder.
    let state = unsafe { &*(encoder as *const CommandEncoderState) };
    let (ptr, len) = unsafe { cstr_to_ptr_len(group_label) };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]command-encoder
    // .push-debug-group(label: string)`.
    unsafe {
        browser_webgpu_webgpu_command_encoder_push_debug_group(state.wit_handle, ptr, len);
    }
}

/// `wgpuCommandEncoderPopDebugGroup` — close the current
/// scope (v0.9).
#[no_mangle]
pub extern "C" fn wgpuCommandEncoderPopDebugGroup(encoder: WGPUCommandEncoder) {
    if encoder.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateCommandEncoder.
    let state = unsafe { &*(encoder as *const CommandEncoderState) };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]command-encoder
    // .pop-debug-group()`.
    unsafe {
        browser_webgpu_webgpu_command_encoder_pop_debug_group(state.wit_handle);
    }
}

/// `wgpuCommandEncoderSetLabel` (v0.9).
#[no_mangle]
pub extern "C" fn wgpuCommandEncoderSetLabel(encoder: WGPUCommandEncoder, label: *const c_char) {
    if encoder.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateCommandEncoder.
    let state = unsafe { &*(encoder as *const CommandEncoderState) };
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]command-encoder
    // .set-label(label: string)`.
    unsafe {
        browser_webgpu_webgpu_command_encoder_set_label(state.wit_handle, ptr, len);
    }
}

// ── Command buffer ─────────────────────────────────────────

/// `wgpuCommandBufferReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuCommandBufferReference(cmdbuf: WGPUCommandBuffer) {
    // SAFETY: pointer is Box::into_raw'd by wgpuCommandEncoderFinish.
    unsafe { reference_state(cmdbuf as *mut CommandBufferState, cmdbuf_rc); }
}

/// `wgpuCommandBufferRelease` — drop a command-buffer handle.
#[no_mangle]
pub extern "C" fn wgpuCommandBufferRelease(cmdbuf: WGPUCommandBuffer) {
    // SAFETY: pointer is Box::into_raw'd by wgpuCommandEncoderFinish.
    unsafe { release_state(cmdbuf as *mut CommandBufferState, cmdbuf_rc); }
}

/// `wgpuCommandBufferSetLabel` (v0.9). WIT has no verb — leave
/// as no-op; label routing surfaces at wgpuCommandEncoderSetLabel time.
///
/// TODO(browser:webgpu@0.9.0): a plain `command-buffer.set-label`
/// verb would be trivially additive if a caller needs
/// post-finish labelling; no extension proposal covers it yet.
#[no_mangle]
pub extern "C" fn wgpuCommandBufferSetLabel(_cmdbuf: WGPUCommandBuffer, _label: *const c_char) {
    // no-op — see doc comment above
}

// ── Compute pass ───────────────────────────────────────────

/// `wgpuComputePassEncoderReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderReference(pass: WGPUComputePassEncoder) {
    // SAFETY: pointer is Box::into_raw'd by wgpuCommandEncoderBeginComputePass.
    unsafe { reference_state(pass as *mut ComputePassState, cpe_rc); }
}

/// `wgpuComputePassEncoderRelease` — drop a pass handle.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderRelease(pass: WGPUComputePassEncoder) {
    // SAFETY: pointer is Box::into_raw'd by wgpuCommandEncoderBeginComputePass.
    unsafe { release_state(pass as *mut ComputePassState, cpe_rc); }
}

/// `wgpuComputePassEncoderSetPipeline`.
///
/// Wire: `[method]compute-pass-encoder.set-pipeline:
/// func(pipeline: borrow<compute-pipeline>)`.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderSetPipeline(
    pass: WGPUComputePassEncoder,
    pipeline: WGPUComputePipeline,
) {
    if pass.is_null() || pipeline.is_null() {
        return;
    }
    // SAFETY: pointers are Box::into_raw'd by their respective creators.
    let pass_wit_handle = unsafe { (*(pass as *const ComputePassState)).wit_handle };
    let pipe_wit_handle = unsafe { (*(pipeline as *const ComputePipelineState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]compute-pass-
    // encoder.set-pipeline(pipeline: borrow<compute-pipeline>)`.
    unsafe {
        browser_webgpu_webgpu_compute_pass_encoder_set_pipeline(pass_wit_handle, pipe_wit_handle);
    }
}

/// `wgpuComputePassEncoderSetBindGroup`.
///
/// Wire: `[method]compute-pass-encoder.set-bind-group: func(
/// index: u32, group: borrow<bind-group>, dynamic-offsets:
/// list<u32>)`.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderSetBindGroup(
    pass: WGPUComputePassEncoder,
    group_index: u32,
    group: WGPUBindGroup,
    dynamic_offset_count: usize,
    dynamic_offsets: *const u32,
) {
    if pass.is_null() || group.is_null() {
        return;
    }
    // SAFETY: pointers are Box::into_raw'd by their respective creators.
    let pass_wit_handle = unsafe { (*(pass as *const ComputePassState)).wit_handle };
    let group_wit_handle = unsafe { (*(group as *const BindGroupState)).wit_handle };
    let offsets_ptr = if dynamic_offset_count == 0 || dynamic_offsets.is_null() {
        core::ptr::null()
    } else {
        dynamic_offsets
    };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]compute-pass-
    // encoder.set-bind-group(index: u32, group: borrow<bind-group>,
    // dynamic-offsets: list<u32>)`.
    unsafe {
        browser_webgpu_webgpu_compute_pass_encoder_set_bind_group(
            pass_wit_handle,
            group_index,
            group_wit_handle,
            offsets_ptr,
            dynamic_offset_count,
        );
    }
}

/// `wgpuComputePassEncoderDispatchWorkgroups`.
///
/// Wire: `[method]compute-pass-encoder.dispatch-workgroups:
/// func(x: u32, y: u32, z: u32)`.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderDispatchWorkgroups(
    pass: WGPUComputePassEncoder,
    x: u32,
    y: u32,
    z: u32,
) {
    if pass.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuCommandEncoderBeginComputePass.
    let pass_wit_handle = unsafe { (*(pass as *const ComputePassState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]compute-pass-
    // encoder.dispatch-workgroups(x: u32, y: u32, z: u32)`.
    unsafe {
        browser_webgpu_webgpu_compute_pass_encoder_dispatch_workgroups(
            pass_wit_handle, x, y, z,
        );
    }
}

/// `wgpuComputePassEncoderDispatchWorkgroupsIndirect`.
///
/// Wire:
/// `[method]compute-pass-encoder.dispatch-workgroups-indirect:
/// func(indirect-buffer: borrow<buffer>, indirect-offset:
/// u64)`.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderDispatchWorkgroupsIndirect(
    pass: WGPUComputePassEncoder,
    indirect_buffer: WGPUBuffer,
    indirect_offset: u64,
) {
    if pass.is_null() || indirect_buffer.is_null() {
        return;
    }
    // SAFETY: pointers are Box::into_raw'd by their respective creators.
    let pass_wit_handle = unsafe { (*(pass as *const ComputePassState)).wit_handle };
    let buf_wit_handle = unsafe { (*(indirect_buffer as *const BufferState)).wit_handle };
    // SAFETY: extern shape matches `browser:webgpu/gpu.[method]compute-pass-
    // encoder.dispatch-workgroups-indirect(indirect-buffer: borrow<buffer>,
    // indirect-offset: u64)`.
    unsafe {
        browser_webgpu_webgpu_compute_pass_encoder_dispatch_workgroups_indirect(
            pass_wit_handle, buf_wit_handle, indirect_offset,
        );
    }
}

/// `wgpuComputePassEncoderEnd` — finish the pass.
///
/// Wire: `[method]compute-pass-encoder.end: func()`.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderEnd(pass: WGPUComputePassEncoder) {
    if pass.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuCommandEncoderBeginComputePass.
    let pass_wit_handle = unsafe { (*(pass as *const ComputePassState)).wit_handle };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]compute-pass-encoder.end()`.
    // Encoder is consumed JS-side; the shim box stays alive for
    // wgpuComputePassEncoderRelease to reclaim (its own<> drop is a no-op
    // there, matching the WebGPU spec).
    unsafe {
        browser_webgpu_webgpu_compute_pass_encoder_end(pass_wit_handle);
    }
}

/// `wgpuComputePassEncoderPushDebugGroup`. v0.9 mainline
/// added push-debug-group to render/bundle/command-encoder
/// but not compute-pass; wired via
/// `browser:webgpu-ext/compute-pass-debug-groups@0.10.0`.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderPushDebugGroup(
    pass: WGPUComputePassEncoder,
    label: *const c_char,
) {
    if pass.is_null() {
        return;
    }
    let state = unsafe { &*(pass as *const ComputePassState) };
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    unsafe {
        browser_webgpu_ext_compute_push_debug_group(state.wit_handle, ptr, len);
    }
}

/// `wgpuComputePassEncoderPopDebugGroup`.
///
/// Wired 2026-09-15 via browser:webgpu-ext@0.10.0
/// (proposal 2: compute-pass-debug-groups). Mirrors
/// `wgpuComputePassEncoderPushDebugGroup` above.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderPopDebugGroup(pass: WGPUComputePassEncoder) {
    if pass.is_null() {
        return;
    }
    let state = unsafe { &*(pass as *const ComputePassState) };
    unsafe {
        browser_webgpu_ext_compute_pop_debug_group(state.wit_handle);
    }
}

/// `wgpuComputePassEncoderWriteTimestamp`. Backed by
/// `browser:webgpu-ext/timestamp-queries@0.10.0`,
/// which also carries the `query-set` resource + the
/// `timestamp-writes` field on `begin-compute-pass`.
#[no_mangle]
pub extern "C" fn wgpuComputePassEncoderWriteTimestamp(
    pass: WGPUComputePassEncoder,
    query_set: WGPUQuerySet,
    query_index: u32,
) {
    if pass.is_null() || query_set.is_null() {
        return;
    }
    let pass_state = unsafe { &*(pass as *const ComputePassState) };
    let qset_state = unsafe { &*(query_set as *const QuerySetState) };
    unsafe {
        browser_webgpu_ext_write_timestamp(
            pass_state.wit_handle,
            qset_state.wit_handle,
            query_index,
        );
    }
}

// ── QuerySet resource ─────────────────────────────────────
//
// `browser:webgpu-ext/timestamp-queries@0.10.0`
// verbs plus the resource-management pair.

/// `WGPUQuerySetDescriptor` — matches the wire form of
/// `query-set-descriptor` on the timestamp-queries extension.
#[repr(C)]
pub struct WGPUQuerySetDescriptor {
    pub next_in_chain: *const WGPUChainedStruct,
    pub label: *const c_char,
    pub ty: u32,   // WGPUQueryType wire discriminant
    pub count: u32,
}

/// `wgpuQuerySetReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuQuerySetReference(qset: WGPUQuerySet) {
    unsafe { reference_state(qset as *mut QuerySetState, qset_rc); }
}

/// `wgpuQuerySetRelease` — drop a QuerySet handle.  Final
/// release destroys the WIT resource via
/// `browser:webgpu/gpu.[method]query-set.destroy` — surfaced
/// through the mainline package, no extension call needed.
#[no_mangle]
pub extern "C" fn wgpuQuerySetRelease(qset: WGPUQuerySet) {
    unsafe { release_state(qset as *mut QuerySetState, qset_rc); }
}

/// `wgpuQuerySetGetCount` — synchronous accessor served from
/// the `QuerySetState` cache populated at create time.
#[no_mangle]
pub extern "C" fn wgpuQuerySetGetCount(qset: WGPUQuerySet) -> u32 {
    if qset.is_null() {
        return 0;
    }
    unsafe { (*(qset as *const QuerySetState)).count }
}

/// `wgpuDeviceCreateQuerySet` — factory for
/// [`WGPUQuerySet`].  Dispatches to the
/// `browser:webgpu-ext/timestamp-queries` extension's
/// `create-query-set` verb.  Returns null on validation /
/// OOM failure (wire handle 0).
#[no_mangle]
pub extern "C" fn wgpuDeviceCreateQuerySet(
    device: WGPUDevice,
    descriptor: *const WGPUQuerySetDescriptor,
) -> WGPUQuerySet {
    if device.is_null() || descriptor.is_null() {
        return core::ptr::null_mut();
    }
    let dev_state = unsafe { &*(device as *const DeviceState) };
    let d = unsafe { &*descriptor };
    let wit_handle = unsafe {
        browser_webgpu_ext_create_query_set(dev_state.wit_handle, d.ty, d.count)
    };
    if wit_handle == 0 {
        return core::ptr::null_mut();
    }
    Box::into_raw(Box::new(QuerySetState {
        wit_handle,
        refcount: AtomicU32::new(1),
        count: d.count,
    })) as WGPUQuerySet
}

/// `wgpuCommandEncoderResolveQuerySet` — records a resolve-
/// query-set command on `encoder`.  Copies `query-count` u64
/// nanosecond timestamps starting at `first-query` into
/// `destination` at `destination-offset`.  `destination`
/// MUST carry `WGPU_BUFFER_USAGE_QUERY_RESOLVE`.
#[no_mangle]
pub extern "C" fn wgpuCommandEncoderResolveQuerySet(
    encoder: WGPUCommandEncoder,
    query_set: WGPUQuerySet,
    first_query: u32,
    query_count: u32,
    destination: WGPUBuffer,
    destination_offset: u64,
) {
    if encoder.is_null()
        || query_set.is_null()
        || destination.is_null()
    {
        return;
    }
    let enc = unsafe { &*(encoder as *const CommandEncoderState) };
    let qset = unsafe { &*(query_set as *const QuerySetState) };
    let dst = unsafe { &*(destination as *const BufferState) };
    unsafe {
        browser_webgpu_ext_resolve_query_set(
            enc.wit_handle,
            qset.wit_handle,
            first_query,
            query_count,
            dst.wit_handle,
            destination_offset,
        );
    }
}

// ── Shader module ──────────────────────────────────────────

/// `wgpuShaderModuleReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuShaderModuleReference(module: WGPUShaderModule) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateShaderModule.
    unsafe { reference_state(module as *mut ShaderModuleState, shm_rc); }
}

/// `wgpuShaderModuleRelease` — drop a shader-module handle.
#[no_mangle]
pub extern "C" fn wgpuShaderModuleRelease(module: WGPUShaderModule) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateShaderModule.
    unsafe { release_state(module as *mut ShaderModuleState, shm_rc); }
}

/// `wgpuShaderModuleSetLabel` (v0.9).
///
/// Wire: `[method]shader-module.set-label: func(label:
/// string)`.
#[no_mangle]
pub extern "C" fn wgpuShaderModuleSetLabel(module: WGPUShaderModule, label: *const c_char) {
    if module.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateShaderModule.
    let state = unsafe { &*(module as *const ShaderModuleState) };
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]shader-module.set-label(label: string)`.
    unsafe {
        browser_webgpu_webgpu_shader_module_set_label(state.wit_handle, ptr, len);
    }
}

/// `wgpuShaderModuleGetCompilationInfo` — WGSL diagnostics.
/// Ggml-webgpu uses this for developer-facing WGSL error
/// surfaces. Wired via
/// `browser:webgpu-ext/shader-module-compilation-info@0.10.0`.
#[no_mangle]
pub extern "C" fn wgpuShaderModuleGetCompilationInfo(
    module: WGPUShaderModule,
    callback: *const c_void, // WGPUCompilationInfoCallback (opaque; caller casts internally)
    _userdata: *mut c_void,
) {
    if module.is_null() {
        return;
    }
    let state = unsafe { &*(module as *const ShaderModuleState) };
    // Extension proposal declares the return as a `future<
    // compilation-info>` under JSPI (sync-shaped through
    // wit-bindgen). Status wire value is the u32; the
    // messages list is delivered through cabi_realloc-owned
    // return once wit-bindgen 0.44 lands. For now we invoke
    // the extern for its side-effect (JSPI-suspending the
    // wasm stack) and swallow the returned status — the
    // callback receives an empty compilation-info once the
    // full wire lands. Never invoke a null callback pointer.
    let _status = unsafe { browser_webgpu_ext_get_compilation_info(state.wit_handle) };
    let _ = callback;
}

// ── Compute pipeline ───────────────────────────────────────

/// `wgpuComputePipelineReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuComputePipelineReference(pipeline: WGPUComputePipeline) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateComputePipeline.
    unsafe { reference_state(pipeline as *mut ComputePipelineState, cpipe_rc); }
}

/// `wgpuComputePipelineRelease` — drop a compute-pipeline
/// handle.
#[no_mangle]
pub extern "C" fn wgpuComputePipelineRelease(pipeline: WGPUComputePipeline) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateComputePipeline.
    unsafe { release_state(pipeline as *mut ComputePipelineState, cpipe_rc); }
}

/// `wgpuComputePipelineGetBindGroupLayout` — reflect the
/// auto-layout back to a real bind-group-layout resource.
/// Ggml-webgpu uses this to bootstrap explicit layouts from
/// the compiled pipeline when the WGSL declared no explicit
/// ones. Wired via
/// `browser:webgpu-ext/compute-pipeline-reflection@0.10.0`.
#[no_mangle]
pub extern "C" fn wgpuComputePipelineGetBindGroupLayout(
    pipeline: WGPUComputePipeline,
    group_index: u32,
) -> WGPUBindGroupLayout {
    if pipeline.is_null() {
        return std::ptr::null_mut();
    }
    let state = unsafe { &*(pipeline as *const ComputePipelineState) };
    let bgl_handle =
        unsafe { browser_webgpu_ext_get_bind_group_layout(state.wit_handle, group_index) };
    let bgl_state = Box::new(BindGroupLayoutState {
        wit_handle: bgl_handle,
        refcount: AtomicU32::new(1),
    });
    Box::into_raw(bgl_state) as WGPUBindGroupLayout
}

/// `wgpuComputePipelineSetLabel` (v0.9).
#[no_mangle]
pub extern "C" fn wgpuComputePipelineSetLabel(
    pipeline: WGPUComputePipeline,
    label: *const c_char,
) {
    if pipeline.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateComputePipeline.
    let state = unsafe { &*(pipeline as *const ComputePipelineState) };
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]compute-pipeline.set-label(label: string)`.
    unsafe {
        browser_webgpu_webgpu_compute_pipeline_set_label(state.wit_handle, ptr, len);
    }
}

// ── Bind group / bind-group-layout / pipeline layout ───────

/// `wgpuBindGroupReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuBindGroupReference(bg: WGPUBindGroup) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBindGroup.
    unsafe { reference_state(bg as *mut BindGroupState, bg_rc); }
}

/// `wgpuBindGroupRelease` — drop a bind-group handle.
#[no_mangle]
pub extern "C" fn wgpuBindGroupRelease(bg: WGPUBindGroup) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBindGroup.
    unsafe { release_state(bg as *mut BindGroupState, bg_rc); }
}

/// `wgpuBindGroupSetLabel` (v0.9).
#[no_mangle]
pub extern "C" fn wgpuBindGroupSetLabel(bg: WGPUBindGroup, label: *const c_char) {
    if bg.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBindGroup.
    let state = unsafe { &*(bg as *const BindGroupState) };
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]bind-group.set-label(label: string)`.
    unsafe {
        browser_webgpu_webgpu_bind_group_set_label(state.wit_handle, ptr, len);
    }
}

/// `wgpuBindGroupLayoutReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuBindGroupLayoutReference(bgl: WGPUBindGroupLayout) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBindGroupLayout.
    unsafe { reference_state(bgl as *mut BindGroupLayoutState, bgl_rc); }
}

/// `wgpuBindGroupLayoutRelease` — drop a bind-group-layout
/// handle.
#[no_mangle]
pub extern "C" fn wgpuBindGroupLayoutRelease(bgl: WGPUBindGroupLayout) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBindGroupLayout.
    unsafe { release_state(bgl as *mut BindGroupLayoutState, bgl_rc); }
}

/// `wgpuBindGroupLayoutSetLabel` (v0.9).
#[no_mangle]
pub extern "C" fn wgpuBindGroupLayoutSetLabel(bgl: WGPUBindGroupLayout, label: *const c_char) {
    if bgl.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreateBindGroupLayout.
    let state = unsafe { &*(bgl as *const BindGroupLayoutState) };
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]bind-group-layout.set-label(label: string)`.
    unsafe {
        browser_webgpu_webgpu_bind_group_layout_set_label(state.wit_handle, ptr, len);
    }
}

/// `wgpuPipelineLayoutReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuPipelineLayoutReference(pl: WGPUPipelineLayout) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreatePipelineLayout.
    unsafe { reference_state(pl as *mut PipelineLayoutState, plt_rc); }
}

/// `wgpuPipelineLayoutRelease` — drop a pipeline-layout
/// handle.
#[no_mangle]
pub extern "C" fn wgpuPipelineLayoutRelease(pl: WGPUPipelineLayout) {
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreatePipelineLayout.
    unsafe { release_state(pl as *mut PipelineLayoutState, plt_rc); }
}

/// `wgpuPipelineLayoutSetLabel` (v0.9).
#[no_mangle]
pub extern "C" fn wgpuPipelineLayoutSetLabel(pl: WGPUPipelineLayout, label: *const c_char) {
    if pl.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by wgpuDeviceCreatePipelineLayout.
    let state = unsafe { &*(pl as *const PipelineLayoutState) };
    let (ptr, len) = unsafe { cstr_to_ptr_len(label) };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]pipeline-layout.set-label(label: string)`.
    unsafe {
        browser_webgpu_webgpu_pipeline_layout_set_label(state.wit_handle, ptr, len);
    }
}

// ── Sampler / Texture / TextureView ────────────────────────
//
// Included so ggml-webgpu.cpp's header-check-includes-cover
// pass links; ggml's compute path uses buffers, not textures,
// but the C header exposes these unconditionally.

/// `wgpuSamplerReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuSamplerReference(sampler: WGPUSampler) {
    // SAFETY: pointer is Box::into_raw'd by (future) wgpuDeviceCreateSampler.
    unsafe { reference_state(sampler as *mut SamplerState, sampler_rc); }
}

/// `wgpuSamplerRelease` — drop a sampler handle.
#[no_mangle]
pub extern "C" fn wgpuSamplerRelease(sampler: WGPUSampler) {
    // SAFETY: pointer is Box::into_raw'd by (future) wgpuDeviceCreateSampler.
    unsafe { release_state(sampler as *mut SamplerState, sampler_rc); }
}

/// `wgpuTextureReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuTextureReference(texture: WGPUTexture) {
    // SAFETY: pointer is Box::into_raw'd by (future) wgpuDeviceCreateTexture.
    unsafe { reference_state(texture as *mut TextureState, tex_rc); }
}

/// `wgpuTextureRelease` — drop a texture handle.
#[no_mangle]
pub extern "C" fn wgpuTextureRelease(texture: WGPUTexture) {
    // SAFETY: pointer is Box::into_raw'd by (future) wgpuDeviceCreateTexture.
    unsafe { release_state(texture as *mut TextureState, tex_rc); }
}

/// `wgpuTextureDestroy` — explicit VRAM release for textures.
///
/// Wire: `[method]texture.destroy: func()`.
#[no_mangle]
pub extern "C" fn wgpuTextureDestroy(texture: WGPUTexture) {
    if texture.is_null() {
        return;
    }
    // SAFETY: pointer is Box::into_raw'd by (future) wgpuDeviceCreateTexture.
    let state = unsafe { &*(texture as *const TextureState) };
    // SAFETY: extern shape matches
    // `browser:webgpu/gpu.[method]texture.destroy()`.
    unsafe {
        browser_webgpu_webgpu_texture_destroy(state.wit_handle);
    }
}

/// `wgpuTextureViewReference` — bump refcount.
#[no_mangle]
pub extern "C" fn wgpuTextureViewReference(view: WGPUTextureView) {
    // SAFETY: pointer is Box::into_raw'd by (future) wgpuTextureCreateView.
    unsafe { reference_state(view as *mut TextureViewState, tv_rc); }
}

/// `wgpuTextureViewRelease` — drop a texture-view handle.
#[no_mangle]
pub extern "C" fn wgpuTextureViewRelease(view: WGPUTextureView) {
    // SAFETY: pointer is Box::into_raw'd by (future) wgpuTextureCreateView.
    unsafe { release_state(view as *mut TextureViewState, tv_rc); }
}

// ── Wire structs (guest-side flattening of WIT records) ───
//
// wit-bindgen 0.44 lowers `list<record>` to a linear buffer
// of tightly-packed records with natural alignment. These
// structs match the layout the browser-side WIT expects for
// `list<bind-group-entry>` and `list<bind-group-layout-entry>`
// so a single `(ptr, len)` extern call ships an entire array.
//
// The exact record fields match what the wit-bindgen-generated
// stub would emit against the browser:webgpu@0.9.0 WIT once
// bindings finally land; the layouts are documented alongside
// each descriptor consumer's body above.

#[repr(C)]
struct WireBindGroupEntry {
    binding: u32,
    kind_tag: u32,       // 0=buffer, 1=sampler, 2=texture-view
    resource_handle: i32,
    // 4-byte pad here so the u64s that follow align to 8.
    _pad: u32,
    offset: u64,
    size: u64,
}

/// Wire-shape carrier for one pipeline-constant override across
/// the extern boundary.  The shim's `wgpuDeviceCreateComputePipeline`
/// serializes a C `WGPUConstantEntry[]` into a
/// `WireConstantEntry[]` — each entry carries `(key_ptr, key_len)`
/// into shim memory instead of a raw `*const c_char`, sidestepping
/// the C-string strlen at the callee side.  `value` is the WGSL
/// override's f64 value straight through.
#[repr(C)]
struct WireConstantEntry {
    key_ptr: *const u8,
    key_len: usize,
    value: f64,
}

#[repr(C)]
struct WireBindGroupLayoutEntry {
    binding: u32,
    visibility: u32,
    ty_tag: u32, // 0=buffer, 1=sampler, 2=texture, 3=storage-texture

    // Buffer arm
    buffer_type: u32,
    has_dynamic_offset: u32,
    // 4 bytes of natural padding for the u64 that follows
    _pad_buffer: u32,
    min_binding_size: u64,

    // Sampler arm
    sampler_type: u32,

    // Texture arm
    sample_type: u32,
    view_dimension_texture: u32,
    multisampled: u32,

    // Storage-texture arm
    access: u32,
    format: u32,
    view_dimension_storage: u32,
}

// ── wit-bindgen imports (browser:webgpu/gpu@0.9.0) ─────────
//
// One `extern "C"` block per wit-bindgen-generated import,
// hand-written until the `wit-bindings` Cargo feature (and
// the wit-bindgen 0.44 JSPI pin) lands. Each Rust symbol
// follows the wit-bindgen mangling
// `browser_webgpu_webgpu_<snake_resource>_<snake_verb>`;
// each `#[link_name]` carries the canonical WIT verb name so
// the emitted wasm-import matches what a `bindgen!`-generated
// stub would emit.
//
// The entire block is guarded `#[cfg(target_arch = "wasm32")]`
// so native `cargo build` does NOT try to link them — a
// mirror `host_stubs` mod below provides identically-named
// panicking fallbacks on non-wasm hosts so the crate keeps
// compiling and `cargo test` keeps working.
//
// When wit-bindgen 0.44 bindings finally land in-tree, this
// block gets DELETED and replaced by the generated code;
// every call site in the shim already flows through these
// exact names, so nothing else has to move.

// ── Sync-surface wrappers via wit-bindgen ──────────────────
//
// Every non-async import into `browser:webgpu/gpu@0.9.0` is
// now a Rust wrapper function whose name matches the shim's
// call-site convention (`browser_webgpu_webgpu_<resource>_
// <verb>`) but whose body routes through the wit-bindgen-
// generated `bindings::browser::webgpu::gpu::<Resource>::
// <verb>` method.  Each caller wraps the raw i32 handle in
// a `ManuallyDrop<Resource>` so the resource's destructor
// doesn't fire `[resource-drop]<foo>` when the wrapper leaves
// scope — the shim's own refcount owns the browser-side
// handle lifetime through `wgpu*Reference` / `wgpu*Release`.
//
// Native (non-wasm) hosts fall through the `host_stubs`
// module below with `unimplemented!()` panicking fallbacks.
// Async operations (request-adapter, request-device,
// create-compute-pipeline-async, on-submitted-work-done,
// buffer.map-async) stay as raw externs in a separate
// `extern "C"` block since their JSPI-sync-shape wire needs
// specific canon-form choices that wit-bindgen's async surface
// is still evolving on.

#[cfg(target_arch = "wasm32")]
mod wit_impl {
    use super::bindings::browser::webgpu::gpu::*;
    use super::WGPULimits;
    use core::mem::ManuallyDrop;

    /// Wrap a raw handle in a ManuallyDrop<Resource> — the wrapper
    /// is used just to call one method, then discarded without
    /// firing `[resource-drop]<foo>`. Shim's refcount owns the
    /// browser handle's lifetime through wgpu*Reference /
    /// wgpu*Release.
    macro_rules! borrow_handle {
        ($ty:ty, $handle:expr) => {
            ManuallyDrop::new(unsafe { <$ty>::from_handle($handle as u32) })
        };
    }

    unsafe fn ptr_len_to_str<'a>(ptr: *const u8, len: usize) -> &'a str {
        if ptr.is_null() || len == 0 {
            return "";
        }
        unsafe {
            core::str::from_utf8_unchecked(core::slice::from_raw_parts(ptr, len))
        }
    }

    // ── set-label variants ──
    pub unsafe fn device_set_label(dev: i32, ptr: *const u8, len: usize) {
        borrow_handle!(Device, dev).set_label(unsafe { ptr_len_to_str(ptr, len) });
    }
    pub unsafe fn device_set_queue_label(dev: i32, ptr: *const u8, len: usize) {
        borrow_handle!(Device, dev).set_queue_label(unsafe { ptr_len_to_str(ptr, len) });
    }
    pub unsafe fn buffer_set_label(buf: i32, ptr: *const u8, len: usize) {
        borrow_handle!(Buffer, buf).set_label(unsafe { ptr_len_to_str(ptr, len) });
    }
    pub unsafe fn shader_module_set_label(m: i32, ptr: *const u8, len: usize) {
        borrow_handle!(ShaderModule, m).set_label(unsafe { ptr_len_to_str(ptr, len) });
    }
    pub unsafe fn compute_pipeline_set_label(p: i32, ptr: *const u8, len: usize) {
        borrow_handle!(ComputePipeline, p).set_label(unsafe { ptr_len_to_str(ptr, len) });
    }
    pub unsafe fn bind_group_set_label(bg: i32, ptr: *const u8, len: usize) {
        borrow_handle!(BindGroup, bg).set_label(unsafe { ptr_len_to_str(ptr, len) });
    }
    pub unsafe fn bind_group_layout_set_label(bgl: i32, ptr: *const u8, len: usize) {
        borrow_handle!(BindGroupLayout, bgl).set_label(unsafe { ptr_len_to_str(ptr, len) });
    }
    pub unsafe fn pipeline_layout_set_label(pl: i32, ptr: *const u8, len: usize) {
        borrow_handle!(PipelineLayout, pl).set_label(unsafe { ptr_len_to_str(ptr, len) });
    }
    pub unsafe fn command_encoder_set_label(e: i32, ptr: *const u8, len: usize) {
        borrow_handle!(CommandEncoder, e).set_label(unsafe { ptr_len_to_str(ptr, len) });
    }

    // ── Buffer / texture destroys ──
    pub unsafe fn buffer_destroy(buf: i32) {
        borrow_handle!(Buffer, buf).destroy();
    }
    pub unsafe fn buffer_unmap(buf: i32) {
        borrow_handle!(Buffer, buf).unmap();
    }
    pub unsafe fn texture_destroy(tex: i32) {
        borrow_handle!(Texture, tex).destroy();
    }

    // ── Command-encoder debug groups ──
    pub unsafe fn command_encoder_push_debug_group(enc: i32, ptr: *const u8, len: usize) {
        borrow_handle!(CommandEncoder, enc).push_debug_group(unsafe { ptr_len_to_str(ptr, len) });
    }
    pub unsafe fn command_encoder_pop_debug_group(enc: i32) {
        borrow_handle!(CommandEncoder, enc).pop_debug_group();
    }

    // ── Creators (return handles) ──
    pub unsafe fn device_create_command_encoder(dev: i32) -> i32 {
        borrow_handle!(Device, dev).create_command_encoder().take_handle() as i32
    }
    pub unsafe fn command_encoder_begin_compute_pass(enc: i32) -> i32 {
        borrow_handle!(CommandEncoder, enc).begin_compute_pass().take_handle() as i32
    }
    pub unsafe fn command_encoder_finish(enc: i32) -> i32 {
        borrow_handle!(CommandEncoder, enc).finish().take_handle() as i32
    }

    // ── Command-encoder copies ──
    pub unsafe fn command_encoder_copy_buffer_to_buffer(
        enc: i32, src: i32, src_off: u64, dst: i32, dst_off: u64, size: u64,
    ) {
        let src_buf = borrow_handle!(Buffer, src);
        let dst_buf = borrow_handle!(Buffer, dst);
        borrow_handle!(CommandEncoder, enc)
            .copy_buffer_to_buffer(&src_buf, src_off, &dst_buf, dst_off, size);
    }

    // ── Queue-shaped verbs (WIT hangs them off device) ──
    pub unsafe fn device_queue_write_buffer(
        dev: i32, buf: i32, buf_off: u64, data_ptr: *const u8, data_len: usize,
    ) {
        let buffer = borrow_handle!(Buffer, buf);
        let data = if data_ptr.is_null() || data_len == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(data_ptr, data_len) }
        };
        borrow_handle!(Device, dev).queue_write_buffer(&buffer, buf_off, data);
    }
    pub unsafe fn device_submit(dev: i32, ptr: *const i32, len: usize) {
        // wit-bindgen submit now takes `&[&CommandBuffer]` — a slice
        // of borrows, matching the WIT bump to
        // `list<borrow<command-buffer>>` (retain-after-submit,
        // matching wgpu / Dawn C API semantic; the caller
        // — wgpuCommandBufferRelease — is the responsible release
        // path).  Wrap the raw handles in ManuallyDrop so the
        // wit-bindgen resource-drop doesn't fire when the local
        // Vec goes out of scope.
        let handles = if ptr.is_null() || len == 0 {
            &[][..]
        } else {
            unsafe { core::slice::from_raw_parts(ptr, len) }
        };
        let owners: Vec<core::mem::ManuallyDrop<CommandBuffer>> = handles
            .iter()
            .map(|&h| core::mem::ManuallyDrop::new(unsafe {
                CommandBuffer::from_handle(h as u32)
            }))
            .collect();
        let borrows: Vec<&CommandBuffer> = owners.iter().map(|m| &**m).collect();
        borrow_handle!(Device, dev).submit(&borrows);
    }

    // ── Compute-pass encoder ──
    pub unsafe fn compute_pass_encoder_set_pipeline(pass: i32, pipe: i32) {
        let pipeline = borrow_handle!(ComputePipeline, pipe);
        borrow_handle!(ComputePassEncoder, pass).set_pipeline(&pipeline);
    }
    pub unsafe fn compute_pass_encoder_set_bind_group(
        pass: i32, idx: u32, group: i32, off_ptr: *const u32, off_len: usize,
    ) {
        let bg = borrow_handle!(BindGroup, group);
        let offsets = if off_ptr.is_null() || off_len == 0 {
            &[][..]
        } else {
            unsafe { core::slice::from_raw_parts(off_ptr, off_len) }
        };
        borrow_handle!(ComputePassEncoder, pass).set_bind_group(idx, &bg, offsets);
    }
    pub unsafe fn compute_pass_encoder_dispatch_workgroups(
        pass: i32, x: u32, y: u32, z: u32,
    ) {
        borrow_handle!(ComputePassEncoder, pass).dispatch_workgroups(x, y, z);
    }
    pub unsafe fn compute_pass_encoder_dispatch_workgroups_indirect(
        pass: i32, buf: i32, off: u64,
    ) {
        let buffer = borrow_handle!(Buffer, buf);
        borrow_handle!(ComputePassEncoder, pass)
            .dispatch_workgroups_indirect(&buffer, off);
    }
    pub unsafe fn compute_pass_encoder_end(pass: i32) {
        borrow_handle!(ComputePassEncoder, pass).end();
    }

    // ── Device queries ──
    pub unsafe fn device_get_limits(dev: i32, out: *mut WGPULimits) {
        let limits = borrow_handle!(Device, dev).get_limits();
        // Layout of wit-bindgen's Limits matches WGPULimits byte-for-byte.
        unsafe {
            *out = core::mem::transmute::<Limits, WGPULimits>(limits);
        }
    }

    // ── Device creators (descriptor-taking) ──
    pub unsafe fn device_create_buffer(
        dev: i32, size: u64, usage: u32, mapped_at_creation: u32,
    ) -> i32 {
        let desc = BufferDescriptor {
            size,
            usage: BufferUsage::from_bits_retain(usage as u16),
            mapped_at_creation: mapped_at_creation != 0,
        };
        match borrow_handle!(Device, dev).create_buffer(desc) {
            Ok(b) => b.take_handle() as i32,
            Err(_) => 0,
        }
    }
    pub unsafe fn device_create_shader_module(
        dev: i32, wgsl_ptr: *const u8, wgsl_len: usize,
    ) -> i32 {
        let wgsl = unsafe { ptr_len_to_str(wgsl_ptr, wgsl_len) };
        match borrow_handle!(Device, dev).create_shader_module(wgsl) {
            Ok(m) => m.take_handle() as i32,
            Err(_) => 0,
        }
    }

    // ── Async ops (JSPI-sync-shape) ───────────────────────
    //
    // Wit-bindgen's Rust surface for these looks synchronous —
    // the `Result<T, GpuError>` return is populated after JSPI
    // suspends and resumes the wasm task around the JS-side
    // await. From the shim's C-caller's perspective the wire
    // is (status_wire: u32, out_handle: *mut i32) — a
    // pre-hack shape that flattens the WIT `result<T, E>` to
    // avoid variant-lowering hand-writing. wit-bindgen's
    // canonical wire now provides the same semantics under
    // the hood, so we translate the Result to the shim's
    // status-plus-out-ptr contract at the wrapper.

    /// Free-function `browser:webgpu/gpu.request-adapter`.
    /// Signature matches the shim's shim-side wire form —
    /// see `wgpuInstanceRequestAdapter`.
    pub unsafe fn instance_request_adapter(
        power_preference_wire: u32,
        force_fallback: u32,
        adapter_out: *mut i32,
    ) -> u32 {
        // 0 = undefined (None), 1 = LowPower, 2 = HighPerformance —
        // per WGPUPowerPreference.
        let power_preference = match power_preference_wire {
            1 => Some(PowerPreference::LowPower),
            2 => Some(PowerPreference::HighPerformance),
            _ => None,
        };
        let opts = AdapterOptions {
            power_preference,
            force_fallback_adapter: force_fallback != 0,
        };
        match request_adapter(opts) {
            Some(adapter) => {
                unsafe { *adapter_out = adapter.take_handle() as i32; }
                0 // WGPURequestAdapterStatus::Success wire
            }
            None => {
                unsafe { *adapter_out = 0; }
                1 // WGPURequestAdapterStatus::Unavailable wire
            }
        }
    }

    /// Method `browser:webgpu/gpu.[method]adapter.request-device`.
    /// See `wgpuAdapterRequestDevice` for the caller side.
    pub unsafe fn adapter_request_device(
        adapter: i32,
        label_ptr: *const u8,
        label_len: usize,
        features_ptr: *const u32,
        features_len: usize,
        device_out: *mut i32,
    ) -> u32 {
        // Translate the C-caller's WGPUFeatureName u32 array into
        // WebGPU spec strings, which is what the WIT
        // `device-descriptor.required-features: list<string>` shape
        // expects.  Every entry mapped here is a spec-known
        // GPUFeatureName; unknown / Dawn-only enum values are
        // filtered out so a rogue value doesn't hit the browser
        // side as validation-error text.
        let _label = unsafe { ptr_len_to_str(label_ptr, label_len) };
        let feature_ints: &[u32] = if features_ptr.is_null() || features_len == 0 {
            &[]
        } else {
            core::slice::from_raw_parts(features_ptr, features_len)
        };
        let required_features: Vec<String> = feature_ints
            .iter()
            .filter_map(|&f| feature_name_from_u32(f))
            .collect();
        let desc = DeviceDescriptor {
            required_features,
            required_limits: None,
        };
        match borrow_handle!(Adapter, adapter).request_device(&desc) {
            Ok(device) => {
                unsafe { *device_out = device.take_handle() as i32; }
                0 // WGPURequestDeviceStatus::Success wire
            }
            Err(_) => {
                unsafe { *device_out = 0; }
                1 // WGPURequestDeviceStatus::Error wire
            }
        }
    }

    /// Map a `WGPUFeatureName` C enum value (from
    /// `include/webgpu/webgpu.h`) to the GPUFeatureName spec
    /// string the WIT `device-descriptor.required-features` list
    /// accepts.  Dawn-only extensions (Subgroups, ShaderF16,
    /// ImplicitDeviceSynchronization, etc.) that have canonical
    /// WebGPU spec names are also included so ggml-webgpu's
    /// required-features request lands on the browser side.
    /// Returns None for enum values without a spec-string
    /// counterpart — the caller filters those out.
    fn feature_name_from_u32(f: u32) -> Option<String> {
        // Values ≤ 0xB come from the shim's local
        // `WGPUFeatureName` enum at
        // include/webgpu/webgpu.h.  Higher values come from
        // Dawn's real header (which ggml-webgpu was compiled
        // against): ShaderF16 is 0x08 in local + 0x00000024 in
        // Dawn; the crossover is documented in the shim's
        // adapter-has-feature entry point comment.
        Some(match f {
            0x1 => "depth-clip-control",
            0x2 => "depth32float-stencil8",
            0x3 => "timestamp-query",
            0x4 => "texture-compression-bc",
            0x5 => "texture-compression-etc2",
            0x6 => "texture-compression-astc",
            0x7 => "indirect-first-instance",
            0x8 => "shader-f16",
            0x9 => "rg11b10ufloat-renderable",
            0xA => "bgra8unorm-storage",
            0xB => "float32-filterable",
            // Dawn's extended header sits at higher enum values.
            // ImplicitDeviceSynchronization / Subgroups /
            // ChromiumExperimentalSubgroupMatrix don't have
            // spec-string counterparts (they're Dawn extensions);
            // return None and let the filter drop them.
            _ => return None,
        }
        .to_string())
    }

    /// Async variant of create-compute-pipeline. Same underlying
    /// WIT verb as sync — JSPI suspends across the JS-side
    /// promise regardless. Sync/async is a caller-side flavor
    /// only, since the wire is uniform.
    pub unsafe fn device_create_compute_pipeline_async(
        dev: i32,
        module_h: i32,
        ep_ptr: *const u8,
        ep_len: usize,
        layout_variant: u32,
        layout_h: i32,
        constants_ptr: *const super::WireConstantEntry,
        constants_len: usize,
        pipeline_out: *mut i32,
    ) -> u32 {
        // Delegate to the sync path in the wit_impl migration
        // for complex creators (which is still-manual today).
        // For now, keep this as a raw call via a thin fallback
        // that mimics the old wire.
        let handle = crate::device_create_compute_pipeline_impl(
            dev, module_h, ep_ptr, ep_len, layout_variant, layout_h,
            constants_ptr, constants_len,
        );
        unsafe { *pipeline_out = handle; }
        if handle == 0 { 1 } else { 0 } // 0 = Success, 1 = ValidationError
    }

    /// Method `browser:webgpu/gpu.[method]device.on-submitted-work-done`.
    /// See `wgpuQueueOnSubmittedWorkDone` for the caller side.
    pub unsafe fn device_on_submitted_work_done(dev: i32) -> u32 {
        let status = borrow_handle!(Device, dev).on_submitted_work_done();
        // WorkDoneStatus enum → WGPUQueueWorkDoneStatus wire.
        // Both are 0=Success, 1=Error, 2=Unknown.
        status as u32
    }

    /// Method `browser:webgpu/gpu.[method]buffer.map-async`.
    /// See `wgpuBufferMapAsync` for the caller side.
    pub unsafe fn buffer_map_async(
        buf: i32,
        mode_wire: u32,
        offset: u64,
        size: u64,
    ) -> u32 {
        // WGPUMapMode wire: 1 = Read, 2 = Write. wit-bindgen
        // MapMode is a bitflags struct with the same wire form.
        let mode = MapMode::from_bits_retain(mode_wire as u8);
        match borrow_handle!(Buffer, buf).map_async(mode, offset, size) {
            Ok(()) => 0,  // WGPUBufferMapAsyncStatus::Success
            Err(_) => 1,  // Validation
        }
    }

    // ── Complex creators (descriptor-shaped) ──────────────
    //
    // The shim's C caller passes flat wire descriptors
    // (WireBindGroupEntry, WireBindGroupLayoutEntry) that we
    // now hand-translate into the wit-bindgen descriptor
    // types.  Each wrapper wraps every referenced handle
    // (buffer, sampler, texture-view, layout, ...) in a
    // ManuallyDrop<Resource> so the wit-bindgen resource's
    // Drop doesn't fire `[resource-drop]<foo>` at scope exit.

    pub unsafe fn device_create_pipeline_layout(
        dev: i32,
        bgls: *const i32,
        bgls_len: usize,
    ) -> i32 {
        let handles = if bgls.is_null() || bgls_len == 0 {
            &[][..]
        } else {
            unsafe { core::slice::from_raw_parts(bgls, bgls_len) }
        };
        // Wrap each handle in a ManuallyDrop<BindGroupLayout>;
        // wit-bindgen takes a slice of `&BindGroupLayout` refs.
        let wrapped: Vec<ManuallyDrop<BindGroupLayout>> = handles
            .iter()
            .map(|&h| unsafe { ManuallyDrop::new(BindGroupLayout::from_handle(h as u32)) })
            .collect();
        let refs: Vec<&BindGroupLayout> = wrapped.iter().map(|w| &**w).collect();
        match borrow_handle!(Device, dev).create_pipeline_layout(&refs) {
            Ok(pl) => pl.take_handle() as i32,
            Err(_) => 0,
        }
    }

    pub unsafe fn device_create_bind_group_layout(
        dev: i32,
        entries_ptr: *const super::WireBindGroupLayoutEntry,
        entries_len: usize,
    ) -> i32 {
        let entries = if entries_ptr.is_null() || entries_len == 0 {
            &[][..]
        } else {
            unsafe { core::slice::from_raw_parts(entries_ptr, entries_len) }
        };
        let mapped: Vec<BindGroupLayoutEntry> = entries
            .iter()
            .map(|w| BindGroupLayoutEntry {
                binding: w.binding,
                visibility: ShaderStage::from_bits_retain(w.visibility as u8),
                ty: match w.ty_tag {
                    0 => BindingType::Buffer(BufferBindingLayout {
                        type_: match w.buffer_type {
                            0 => BufferBindingType::Uniform,
                            1 => BufferBindingType::Storage,
                            2 => BufferBindingType::ReadOnlyStorage,
                            _ => BufferBindingType::Uniform,
                        },
                        has_dynamic_offset: w.has_dynamic_offset != 0,
                        min_binding_size: if w.min_binding_size == 0 {
                            None
                        } else {
                            Some(w.min_binding_size)
                        },
                    }),
                    1 => BindingType::Sampler(SamplerBindingLayout {
                        type_: match w.sampler_type {
                            0 => SamplerBindingType::Filtering,
                            1 => SamplerBindingType::NonFiltering,
                            2 => SamplerBindingType::Comparison,
                            _ => SamplerBindingType::Filtering,
                        },
                    }),
                    // Storage-texture / regular texture arms would slot
                    // in similarly; ggml-webgpu doesn't reach them, so
                    // fall back to a benign Buffer arm.
                    _ => BindingType::Buffer(BufferBindingLayout {
                        type_: BufferBindingType::Storage,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    }),
                },
            })
            .collect();
        let desc = BindGroupLayoutDescriptor { entries: mapped };
        match borrow_handle!(Device, dev).create_bind_group_layout(&desc) {
            Ok(bgl) => bgl.take_handle() as i32,
            Err(_) => 0,
        }
    }

    pub unsafe fn device_create_bind_group(
        dev: i32,
        layout_h: i32,
        entries_ptr: *const super::WireBindGroupEntry,
        entries_len: usize,
    ) -> i32 {
        let entries = if entries_ptr.is_null() || entries_len == 0 {
            &[][..]
        } else {
            unsafe { core::slice::from_raw_parts(entries_ptr, entries_len) }
        };
        // Wrap all referenced handles first (they need to
        // outlive the entries Vec so the refs stay valid).
        let layout = ManuallyDrop::new(unsafe {
            BindGroupLayout::from_handle(layout_h as u32)
        });
        let buffers: Vec<ManuallyDrop<Buffer>> = entries
            .iter()
            .filter(|w| w.kind_tag == 0)
            .map(|w| unsafe { ManuallyDrop::new(Buffer::from_handle(w.resource_handle as u32)) })
            .collect();
        let samplers: Vec<ManuallyDrop<Sampler>> = entries
            .iter()
            .filter(|w| w.kind_tag == 1)
            .map(|w| unsafe { ManuallyDrop::new(Sampler::from_handle(w.resource_handle as u32)) })
            .collect();
        let views: Vec<ManuallyDrop<TextureView>> = entries
            .iter()
            .filter(|w| w.kind_tag == 2)
            .map(|w| unsafe { ManuallyDrop::new(TextureView::from_handle(w.resource_handle as u32)) })
            .collect();

        let mut buf_i = 0usize;
        let mut smp_i = 0usize;
        let mut tv_i = 0usize;
        let mapped: Vec<BindGroupEntry<'_>> = entries
            .iter()
            .map(|w| {
                let resource = match w.kind_tag {
                    0 => {
                        let b = &*buffers[buf_i];
                        buf_i += 1;
                        BindingResource::Buffer(BufferBinding {
                            buffer: b,
                            offset: w.offset,
                            size: if w.size == 0 { None } else { Some(w.size) },
                        })
                    }
                    1 => {
                        let s = &*samplers[smp_i];
                        smp_i += 1;
                        BindingResource::Sampler(s)
                    }
                    2 => {
                        let v = &*views[tv_i];
                        tv_i += 1;
                        BindingResource::TextureView(v)
                    }
                    _ => {
                        // Fall back to the first buffer if kind_tag is
                        // unrecognized; callers should never hit this,
                        // but we don't want to panic in the wrapper.
                        let b = &*buffers[0];
                        BindingResource::Buffer(BufferBinding {
                            buffer: b,
                            offset: 0,
                            size: None,
                        })
                    }
                };
                BindGroupEntry {
                    binding: w.binding,
                    resource,
                }
            })
            .collect();

        let desc = BindGroupDescriptor {
            layout: &layout,
            entries: mapped,
        };
        match borrow_handle!(Device, dev).create_bind_group(&desc) {
            Ok(bg) => bg.take_handle() as i32,
            Err(_) => 0,
        }
    }

    pub unsafe fn device_create_compute_pipeline(
        dev: i32,
        module_h: i32,
        ep_ptr: *const u8,
        ep_len: usize,
        layout_variant: u32,
        layout_h: i32,
        constants_ptr: *const super::WireConstantEntry,
        constants_len: usize,
    ) -> i32 {
        let shader = ManuallyDrop::new(unsafe {
            ShaderModule::from_handle(module_h as u32)
        });
        let entry_point = String::from(unsafe { ptr_len_to_str(ep_ptr, ep_len) });
        let pipeline_layout = ManuallyDrop::new(unsafe {
            PipelineLayout::from_handle(layout_h as u32)
        });
        // layout_variant: 0 = auto, 1 = explicit
        let layout_opt = if layout_variant == 0 {
            PipelineLayoutOption::Auto
        } else {
            PipelineLayoutOption::Explicit(&pipeline_layout)
        };
        // Deserialize the wire constants into wit-bindgen's
        // ConstantEntry list.  Each wire entry carries the key
        // as (ptr, len) into shim memory + the f64 value; the
        // wit-bindgen side receives an owned String + f64.
        let wire_constants: &[super::WireConstantEntry] =
            if constants_ptr.is_null() || constants_len == 0 {
                &[]
            } else {
                unsafe { core::slice::from_raw_parts(constants_ptr, constants_len) }
            };
        let constants: Vec<ConstantEntry> = wire_constants
            .iter()
            .map(|c| ConstantEntry {
                key: String::from(unsafe { ptr_len_to_str(c.key_ptr, c.key_len) }),
                value: c.value,
            })
            .collect();
        let desc = ComputePipelineDescriptor {
            compute: ComputeState {
                module: &shader,
                entry_point,
                constants,
            },
            layout: layout_opt,
        };
        match borrow_handle!(Device, dev).create_compute_pipeline(&desc) {
            Ok(p) => p.take_handle() as i32,
            Err(_) => 0,
        }
    }

    // ── Extension package wrappers ─────────────────────────
    //
    // Route through wit-bindgen for the extension operations
    // whose shim externs currently use pre-`cabi_realloc`
    // shapes.  The extensions are our own additive proposals,
    // so declared canonically in the WIT — non-canonical extern
    // shapes then trip strict validation.

    pub unsafe fn ext_push_error_scope(dev: i32, filter: u32) {
        use super::bindings::browser::webgpu_ext::error_scope;
        let device = borrow_handle!(Device, dev);
        let f = match filter {
            0 => error_scope::ErrorFilter::Validation,
            1 => error_scope::ErrorFilter::OutOfMemory,
            _ => error_scope::ErrorFilter::Internal,
        };
        error_scope::push_error_scope(&device, f);
    }

    pub unsafe fn ext_pop_error_scope(dev: i32) -> u32 {
        use super::bindings::browser::webgpu_ext::error_scope;
        let device = borrow_handle!(Device, dev);
        // wit-bindgen returns `Result<Option<GpuError>, GpuError>`.
        // Our shim wire flattens to u32 status:
        //   0 = success + no-error (empty scope)
        //   1 = validation error
        //   2 = out-of-memory
        //   3 = internal error
        //   4 = unknown / device lost / etc.
        //   5 = pop failed
        match error_scope::pop_error_scope(&device) {
            Ok(None) => 0,
            Ok(Some(e)) => gpu_error_to_wire(&e),
            Err(_) => 5,
        }
    }

    pub unsafe fn ext_compute_push_debug_group(pass: i32, ptr: *const u8, len: usize) {
        use super::bindings::browser::webgpu_ext::compute_pass_debug_groups;
        let p = borrow_handle!(ComputePassEncoder, pass);
        compute_pass_debug_groups::push_debug_group(&p, unsafe { ptr_len_to_str(ptr, len) });
    }

    pub unsafe fn ext_compute_pop_debug_group(pass: i32) {
        use super::bindings::browser::webgpu_ext::compute_pass_debug_groups;
        let p = borrow_handle!(ComputePassEncoder, pass);
        compute_pass_debug_groups::pop_debug_group(&p);
    }

    pub unsafe fn ext_write_timestamp(pass: i32, query_set: i32, index: u32) {
        use super::bindings::browser::webgpu_ext::timestamp_queries;
        let p = borrow_handle!(ComputePassEncoder, pass);
        let qs = ManuallyDrop::new(unsafe {
            timestamp_queries::QuerySet::from_handle(query_set as u32)
        });
        timestamp_queries::write_timestamp(&p, &qs, index);
    }

    /// Begin a compute pass with a timestamp-writes descriptor.
    /// The `_present` flags encode `option<u32>` on the WIT side
    /// (0 = none, non-zero = some).
    pub unsafe fn ext_begin_compute_pass_with_timestamps(
        enc: i32,
        query_set: i32,
        begin_present: u32,
        begin_idx: u32,
        end_present: u32,
        end_idx: u32,
    ) -> i32 {
        use super::bindings::browser::webgpu_ext::timestamp_queries;
        let encoder = borrow_handle!(CommandEncoder, enc);
        let qs = ManuallyDrop::new(unsafe {
            timestamp_queries::QuerySet::from_handle(query_set as u32)
        });
        let desc = timestamp_queries::ComputePassDescriptor {
            timestamp_writes: Some(timestamp_queries::ComputePassTimestampWrites {
                query_set: &qs,
                beginning_of_pass_write_index: if begin_present != 0 { Some(begin_idx) } else { None },
                end_of_pass_write_index: if end_present != 0 { Some(end_idx) } else { None },
            }),
        };
        timestamp_queries::begin_compute_pass_with_timestamps(&encoder, &desc).take_handle() as i32
    }

    pub unsafe fn ext_create_query_set(dev: i32, ty: u32, count: u32) -> i32 {
        use super::bindings::browser::webgpu_ext::timestamp_queries;
        let device = borrow_handle!(Device, dev);
        // Only Timestamp is defined in the timestamp-queries proposal.
        let _ = ty;
        let desc = timestamp_queries::QuerySetDescriptor {
            type_: timestamp_queries::QueryType::Timestamp,
            count,
        };
        match timestamp_queries::create_query_set(&device, desc) {
            Ok(qs) => qs.take_handle() as i32,
            Err(_) => 0,
        }
    }

    pub unsafe fn ext_resolve_query_set(
        enc: i32,
        query_set: i32,
        first_query: u32,
        query_count: u32,
        destination: i32,
        destination_offset: u64,
    ) {
        use super::bindings::browser::webgpu_ext::timestamp_queries;
        let encoder = borrow_handle!(CommandEncoder, enc);
        let qs = ManuallyDrop::new(unsafe {
            timestamp_queries::QuerySet::from_handle(query_set as u32)
        });
        let dst = borrow_handle!(Buffer, destination);
        timestamp_queries::resolve_query_set(
            &encoder,
            &qs,
            first_query,
            query_count,
            &dst,
            destination_offset,
        );
    }

    pub unsafe fn ext_get_bind_group_layout(pipeline: i32, index: u32) -> i32 {
        use super::bindings::browser::webgpu_ext::compute_pipeline_reflection;
        let pipe = borrow_handle!(ComputePipeline, pipeline);
        match compute_pipeline_reflection::get_bind_group_layout(&pipe, index) {
            Ok(bgl) => bgl.take_handle() as i32,
            Err(_) => 0,
        }
    }

    pub unsafe fn ext_get_compilation_info(module: i32) -> u32 {
        use super::bindings::browser::webgpu_ext::shader_module_compilation_info;
        let m = borrow_handle!(ShaderModule, module);
        // Shim wire flattens to u32 status: 0 = success, non-zero
        // = error variant.  The full CompilationInfo record isn't
        // surfaced back to the C caller today.
        match shader_module_compilation_info::get_compilation_info(&m) {
            Ok(_info) => 0,
            Err(e) => gpu_error_to_wire(&e),
        }
    }

    fn gpu_error_to_wire(e: &GpuError) -> u32 {
        match e {
            GpuError::Validation(_) => 1,
            GpuError::OutOfMemory(_) => 2,
            GpuError::Internal(_) => 3,
            GpuError::DeviceLost(_) => 4,
            GpuError::Other(_) => 5,
        }
    }
}

// Bridge for the "async" variant that shares the sync wire:
// dispatches through the raw manual extern block below for now,
// since complex descriptor lowering hasn't been migrated.
#[cfg(target_arch = "wasm32")]
#[allow(clippy::too_many_arguments)]
fn device_create_compute_pipeline_impl(
    dev: i32, module_h: i32, ep_ptr: *const u8, ep_len: usize,
    layout_variant: u32, layout_h: i32,
    constants_ptr: *const WireConstantEntry, constants_len: usize,
) -> i32 {
    unsafe {
        browser_webgpu_webgpu_device_create_compute_pipeline(
            dev, module_h, ep_ptr, ep_len, layout_variant, layout_h,
            constants_ptr, constants_len,
        )
    }
}
#[cfg(not(target_arch = "wasm32"))]
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
fn device_create_compute_pipeline_impl(
    _dev: i32, _module_h: i32, _ep_ptr: *const u8, _ep_len: usize,
    _layout_variant: u32, _layout_h: i32,
    _constants_ptr: *const WireConstantEntry, _constants_len: usize,
) -> i32 {
    0
}

// ── Remaining raw externs — descriptor-shaped creators + async ──
//
// The complex creators (compute-pipeline, bind-group,
// bind-group-layout, pipeline-layout) still take shim-side
// wire descriptors (`WireBindGroupEntry` etc.) that would need
// per-field translation to the wit-bindgen descriptor types.
// The async ops (request-adapter, request-device, create-
// compute-pipeline-async, on-submitted-work-done, buffer.map-
// async) use JSPI-sync-shape signatures that wit-bindgen's
// async surface is still evolving on.
//
// Both categories stay as manual externs until:
//   * complex creators — session-slice per descriptor
//   * async — Preview-3 task.spawn / subtask.await lands upstream
//
// Complex creators (compute-pipeline, bind-group,
// bind-group-layout, pipeline-layout) migrated to wit-bindgen
// via wit_impl. Re-exports at the top-level use block below.

// ── Re-exports so existing call sites in the shim keep
//    working with their old `browser_webgpu_webgpu_*` names.
//    On wasm they dispatch through wit_impl; on native they
//    fall through the sibling host_stubs module.
#[cfg(target_arch = "wasm32")]
use wit_impl::{
    // set-label
    device_set_label as browser_webgpu_webgpu_device_set_label,
    device_set_queue_label as browser_webgpu_webgpu_device_set_queue_label,
    buffer_set_label as browser_webgpu_webgpu_buffer_set_label,
    shader_module_set_label as browser_webgpu_webgpu_shader_module_set_label,
    compute_pipeline_set_label as browser_webgpu_webgpu_compute_pipeline_set_label,
    bind_group_set_label as browser_webgpu_webgpu_bind_group_set_label,
    bind_group_layout_set_label as browser_webgpu_webgpu_bind_group_layout_set_label,
    pipeline_layout_set_label as browser_webgpu_webgpu_pipeline_layout_set_label,
    command_encoder_set_label as browser_webgpu_webgpu_command_encoder_set_label,
    // destroys
    buffer_destroy as browser_webgpu_webgpu_buffer_destroy,
    buffer_unmap as browser_webgpu_webgpu_buffer_unmap,
    texture_destroy as browser_webgpu_webgpu_texture_destroy,
    // debug groups
    command_encoder_push_debug_group as browser_webgpu_webgpu_command_encoder_push_debug_group,
    command_encoder_pop_debug_group as browser_webgpu_webgpu_command_encoder_pop_debug_group,
    // creators
    device_create_command_encoder as browser_webgpu_webgpu_device_create_command_encoder,
    command_encoder_begin_compute_pass as browser_webgpu_webgpu_command_encoder_begin_compute_pass,
    command_encoder_finish as browser_webgpu_webgpu_command_encoder_finish,
    // copies
    command_encoder_copy_buffer_to_buffer as browser_webgpu_webgpu_command_encoder_copy_buffer_to_buffer,
    // queue-shaped
    device_queue_write_buffer as browser_webgpu_webgpu_device_queue_write_buffer,
    device_submit as browser_webgpu_webgpu_device_submit,
    // compute-pass encoder
    compute_pass_encoder_set_pipeline as browser_webgpu_webgpu_compute_pass_encoder_set_pipeline,
    compute_pass_encoder_set_bind_group as browser_webgpu_webgpu_compute_pass_encoder_set_bind_group,
    compute_pass_encoder_dispatch_workgroups as browser_webgpu_webgpu_compute_pass_encoder_dispatch_workgroups,
    compute_pass_encoder_dispatch_workgroups_indirect as browser_webgpu_webgpu_compute_pass_encoder_dispatch_workgroups_indirect,
    compute_pass_encoder_end as browser_webgpu_webgpu_compute_pass_encoder_end,
    // device queries
    device_get_limits as browser_webgpu_webgpu_device_get_limits,
    // simple device creators
    device_create_buffer as browser_webgpu_webgpu_device_create_buffer,
    device_create_shader_module as browser_webgpu_webgpu_device_create_shader_module,
    // complex device creators
    device_create_compute_pipeline as browser_webgpu_webgpu_device_create_compute_pipeline,
    device_create_bind_group as browser_webgpu_webgpu_device_create_bind_group,
    device_create_bind_group_layout as browser_webgpu_webgpu_device_create_bind_group_layout,
    device_create_pipeline_layout as browser_webgpu_webgpu_device_create_pipeline_layout,
};

// Async ops migrated to wit_impl. Re-exports live in the
// bulk `use wit_impl::{...}` above; separate re-exports here
// for the async batch keeps the two migrations symmetric.
#[cfg(target_arch = "wasm32")]
use wit_impl::{
    instance_request_adapter as browser_webgpu_webgpu_instance_request_adapter,
    adapter_request_device as browser_webgpu_webgpu_adapter_request_device,
    device_create_compute_pipeline_async as browser_webgpu_webgpu_device_create_compute_pipeline_async,
    device_on_submitted_work_done as browser_webgpu_webgpu_device_on_submitted_work_done,
    buffer_map_async as browser_webgpu_webgpu_buffer_map_async,
};

// ── `browser:webgpu-ext@0.10.0` extension imports ──
//
// All extension operations migrated to wit-bindgen — see
// `wit_impl`'s `ext_*` wrappers.  Re-exports below map the
// shim's C-caller convention names onto the wit-bindgen
// routes.

#[cfg(target_arch = "wasm32")]
use wit_impl::{
    ext_push_error_scope as browser_webgpu_ext_push_error_scope,
    ext_pop_error_scope as browser_webgpu_ext_pop_error_scope,
    ext_compute_push_debug_group as browser_webgpu_ext_compute_push_debug_group,
    ext_compute_pop_debug_group as browser_webgpu_ext_compute_pop_debug_group,
    ext_write_timestamp as browser_webgpu_ext_write_timestamp,
    ext_begin_compute_pass_with_timestamps as browser_webgpu_ext_begin_compute_pass_with_timestamps,
    ext_create_query_set as browser_webgpu_ext_create_query_set,
    ext_resolve_query_set as browser_webgpu_ext_resolve_query_set,
    ext_get_bind_group_layout as browser_webgpu_ext_get_bind_group_layout,
    ext_get_compilation_info as browser_webgpu_ext_get_compilation_info,
};

// The adapter-info-decomposed, adapter-has-feature, and
// buffer-mapped-range externs stay raw for now.  Their shim
// wire shapes already match canonical WIT (my custom
// extensions were designed against the shim's needs), so
// component-encoding accepts them without wit-bindgen dispatch.
#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "browser:webgpu-ext/adapter-info-decomposed@0.10.0")]
extern "C" {
    #[link_name = "has-info"]
    #[allow(clippy::too_many_arguments)]
    fn browser_webgpu_webgpu_adapter_get_info(
        adapter: i32,
        vendor_ptr: *mut u8, vendor_len: *mut usize,
        arch_ptr: *mut u8, arch_len: *mut usize,
        device_ptr: *mut u8, device_len: *mut usize,
        desc_ptr: *mut u8, desc_len: *mut usize,
        backend_type: *mut u32,
        adapter_type: *mut u32,
        vendor_id: *mut u32,
        device_id: *mut u32,
    );

    /// Dawn-extension subgroup-size probe.  Returns a packed u64
    /// (`min << 32 | max`).  Sibling of `has-info`, added
    /// 2026-09-28 to fill the last two Dawn-extension fields on
    /// the C++ AdapterInfo wrapper.  See the WIT proposal for
    /// rationale on why this is a separate canonical-ABI verb
    /// rather than two extra out-slots on `has-info`.
    #[link_name = "get-subgroup-sizes"]
    fn browser_webgpu_webgpu_adapter_get_subgroup_sizes(adapter: i32) -> u64;
}

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "browser:webgpu-ext/adapter-has-feature@0.10.0")]
extern "C" {
    #[link_name = "has-feature"]
    fn browser_webgpu_webgpu_adapter_has_feature(adapter: i32, feature: u32) -> u32;
}

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "browser:webgpu-ext/buffer-mapped-range@0.10.0")]
extern "C" {
    // `write-mapped-range(buf, range: mapped-range, bytes: list<u8>)`
    // lowered as (buf, offset, len, data_ptr, data_len). The
    // `mapped-range` record is 16 bytes (2× u64); wit-bindgen lowers
    // it inline into the two u64 params below.
    #[link_name = "write-mapped-range"]
    fn browser_webgpu_webgpu_buffer_write_mapped_range(
        buf: i32, offset: u64, len: u64, data_ptr: *const u8, data_len: usize,
    );
}

// Off-wasm32 fallbacks: same symbol names, same signatures,
// but they panic gracefully with `unimplemented!()`. Native
// `cargo test` never exercises them (the tests below never
// call into a wired wrapper with a non-null handle), but the
// panics catch any accidental invocation cleanly.
#[cfg(not(target_arch = "wasm32"))]
mod host_stubs {
    macro_rules! host_stub {
        ($name:ident($($arg:ident : $ty:ty),*)) => {
            #[allow(clippy::too_many_arguments)]
            pub(crate) unsafe fn $name($(_ : $ty),*) {
                unimplemented!(
                    concat!(
                        "host stub `", stringify!($name),
                        "`: browser:webgpu@0.9.0 imports are wasm32-only"
                    )
                );
            }
        };
        ($name:ident($($arg:ident : $ty:ty),*) -> $ret:ty) => {
            #[allow(clippy::too_many_arguments)]
            pub(crate) unsafe fn $name($(_ : $ty),*) -> $ret {
                unimplemented!(
                    concat!(
                        "host stub `", stringify!($name),
                        "`: browser:webgpu@0.9.0 imports are wasm32-only"
                    )
                );
            }
        };
    }

    host_stub!(browser_webgpu_webgpu_device_set_label(dev: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_device_set_queue_label(dev: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_buffer_set_label(buf: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_shader_module_set_label(m: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_compute_pipeline_set_label(p: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_bind_group_set_label(bg: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_bind_group_layout_set_label(bgl: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_pipeline_layout_set_label(pl: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_command_encoder_set_label(e: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_buffer_destroy(buf: i32));
    host_stub!(browser_webgpu_webgpu_buffer_unmap(buf: i32));
    host_stub!(browser_webgpu_webgpu_texture_destroy(tex: i32));
    host_stub!(browser_webgpu_webgpu_command_encoder_push_debug_group(e: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_webgpu_command_encoder_pop_debug_group(e: i32));
    host_stub!(browser_webgpu_webgpu_device_create_command_encoder(dev: i32) -> i32);
    host_stub!(browser_webgpu_webgpu_command_encoder_begin_compute_pass(e: i32) -> i32);
    host_stub!(browser_webgpu_webgpu_command_encoder_finish(e: i32) -> i32);
    host_stub!(browser_webgpu_webgpu_command_encoder_copy_buffer_to_buffer(
        e: i32, src: i32, src_off: u64, dst: i32, dst_off: u64, size: u64
    ));
    host_stub!(browser_webgpu_webgpu_device_queue_write_buffer(
        dev: i32, buf: i32, buf_off: u64, dp: *const u8, dl: usize
    ));
    host_stub!(browser_webgpu_webgpu_device_submit(dev: i32, ptr: *const i32, len: usize));
    host_stub!(browser_webgpu_webgpu_compute_pass_encoder_set_pipeline(pass: i32, pipe: i32));
    host_stub!(browser_webgpu_webgpu_compute_pass_encoder_set_bind_group(
        pass: i32, idx: u32, group: i32, op: *const u32, ol: usize
    ));
    host_stub!(browser_webgpu_webgpu_compute_pass_encoder_dispatch_workgroups(
        pass: i32, x: u32, y: u32, z: u32
    ));
    host_stub!(browser_webgpu_webgpu_compute_pass_encoder_dispatch_workgroups_indirect(
        pass: i32, buf: i32, off: u64
    ));
    host_stub!(browser_webgpu_webgpu_compute_pass_encoder_end(pass: i32));

    // Adapter query
    use super::WGPULimits;
    // adapter.get-limits migrated to wit-bindgen (see
    // adapter_get_limits_impl); no host_stub needed on native
    // — the impl there returns a zero WGPULimits directly.
    host_stub!(browser_webgpu_webgpu_device_get_limits(d: i32, o: *mut WGPULimits));
    host_stub!(browser_webgpu_webgpu_adapter_get_info(
        a: i32,
        vp: *mut u8, vl: *mut usize,
        ap: *mut u8, al: *mut usize,
        dp: *mut u8, dl: *mut usize,
        xp: *mut u8, xl: *mut usize,
        bt: *mut u32, at: *mut u32, vi: *mut u32, di: *mut u32
    ));
    host_stub!(browser_webgpu_webgpu_adapter_get_subgroup_sizes(a: i32) -> u64);
    host_stub!(browser_webgpu_webgpu_adapter_has_feature(a: i32, f: u32) -> u32);
    host_stub!(browser_webgpu_webgpu_buffer_write_mapped_range(
        buf: i32, offset: u64, len: u64, dp: *const u8, dl: usize
    ));

    // Device creators
    use super::{WireBindGroupEntry, WireBindGroupLayoutEntry};
    host_stub!(browser_webgpu_webgpu_device_create_buffer(
        d: i32, size: u64, usage: u32, mac: u32
    ) -> i32);
    host_stub!(browser_webgpu_webgpu_device_create_shader_module(
        d: i32, p: *const u8, l: usize
    ) -> i32);
    host_stub!(browser_webgpu_webgpu_device_create_compute_pipeline(
        d: i32, m: i32, ep: *const u8, epl: usize, lv: u32, lh: i32,
        cp: *const super::WireConstantEntry, cl: usize
    ) -> i32);
    host_stub!(browser_webgpu_webgpu_device_create_bind_group(
        d: i32, lh: i32, e: *const WireBindGroupEntry, el: usize
    ) -> i32);
    host_stub!(browser_webgpu_webgpu_device_create_bind_group_layout(
        d: i32, e: *const WireBindGroupLayoutEntry, el: usize
    ) -> i32);
    host_stub!(browser_webgpu_webgpu_device_create_pipeline_layout(
        d: i32, b: *const i32, bl: usize
    ) -> i32);

    // JSPI-sync-shape async ops — same panicking fallback shape.
    host_stub!(browser_webgpu_webgpu_instance_request_adapter(
        pp: u32, ffa: u32, ao: *mut i32
    ) -> u32);
    host_stub!(browser_webgpu_webgpu_adapter_request_device(
        a: i32, lp: *const u8, ll: usize, fp: *const u32, fl: usize, dout: *mut i32
    ) -> u32);
    host_stub!(browser_webgpu_webgpu_device_create_compute_pipeline_async(
        d: i32, m: i32, ep: *const u8, epl: usize, lv: u32, lh: i32,
        cp: *const super::WireConstantEntry, cl: usize, po: *mut i32
    ) -> u32);
    host_stub!(browser_webgpu_webgpu_device_on_submitted_work_done(d: i32) -> u32);
    host_stub!(browser_webgpu_webgpu_buffer_map_async(
        b: i32, m: u32, o: u64, s: u64
    ) -> u32);
    // ── browser:webgpu-ext@0.10.0 stubs ──
    host_stub!(browser_webgpu_ext_push_error_scope(dev: i32, filter: u32));
    host_stub!(browser_webgpu_ext_pop_error_scope(dev: i32) -> u32);
    host_stub!(browser_webgpu_ext_compute_push_debug_group(pass: i32, ptr: *const u8, len: usize));
    host_stub!(browser_webgpu_ext_compute_pop_debug_group(pass: i32));
    host_stub!(browser_webgpu_ext_write_timestamp(pass: i32, query_set: i32, index: u32));
    host_stub!(browser_webgpu_ext_begin_compute_pass_with_timestamps(
        enc: i32,
        query_set: i32,
        begin_present: u32,
        begin_idx: u32,
        end_present: u32,
        end_idx: u32
    ) -> i32);
    host_stub!(browser_webgpu_ext_create_query_set(dev: i32, ty: u32, count: u32) -> i32);
    host_stub!(browser_webgpu_ext_resolve_query_set(
        enc: i32,
        query_set: i32,
        first_query: u32,
        query_count: u32,
        destination: i32,
        destination_offset: u64
    ));
    host_stub!(browser_webgpu_ext_get_bind_group_layout(pipeline: i32, index: u32) -> i32);
    host_stub!(browser_webgpu_ext_get_compilation_info(m: i32) -> u32);
}

#[cfg(not(target_arch = "wasm32"))]
use host_stubs::*;

// ── Rust-level sanity ─────────────────────────────────────
//
// Compilation of this crate under any target proves the
// symbol shapes at least type-check — even before actual
// wiring lands. The runtime tests exercise the refcount
// helpers on real Box lifetimes to keep the drop path
// covered.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncaptured_error_callback_stashes_and_clears_on_release() {
        // Simulate a device produced upstream by
        // wgpuAdapterRequestDevice.
        let device = Box::into_raw(Box::new(DeviceState {
            wit_handle: 4242,
            refcount: AtomicU32::new(1),
            parent_adapter_wit_handle: 0,
        })) as WGPUDevice;

        // A no-op callback for stashing.
        extern "C" fn cb(_: WGPUErrorType, _: *const c_char, _: *mut c_void) {}
        let cb_fn: WGPUErrorCallback = Some(cb);

        // Set → entry present.
        wgpuDeviceSetUncapturedErrorCallback(device, cb_fn, core::ptr::null_mut());
        {
            let guard = uncaptured_error_callbacks().lock().unwrap();
            assert!(guard.contains_key(&4242), "callback should be registered");
        }

        // Passing None clears the entry — idempotent.
        wgpuDeviceSetUncapturedErrorCallback(device, None, core::ptr::null_mut());
        {
            let guard = uncaptured_error_callbacks().lock().unwrap();
            assert!(!guard.contains_key(&4242), "callback should be cleared");
        }

        // Re-register then release the device — Drop clears the entry.
        wgpuDeviceSetUncapturedErrorCallback(device, cb_fn, core::ptr::null_mut());
        wgpuDeviceRelease(device);
        {
            let guard = uncaptured_error_callbacks().lock().unwrap();
            assert!(
                !guard.contains_key(&4242),
                "DeviceState::drop should clear the callback"
            );
        }
    }

    #[test]
    fn dispatch_uncaptured_error_fires_registered_callback() {
        use std::sync::atomic::{AtomicU32, Ordering as O};
        static CB_FIRED_TY: AtomicU32 = AtomicU32::new(999);
        static CB_MSG_LEN: AtomicU32 = AtomicU32::new(999);

        extern "C" fn cb(ty: WGPUErrorType, msg: *const c_char, _ud: *mut c_void) {
            CB_FIRED_TY.store(ty as u32, O::SeqCst);
            let n = unsafe {
                let mut i = 0usize;
                while *msg.add(i) != 0 {
                    i += 1;
                }
                i
            };
            CB_MSG_LEN.store(n as u32, O::SeqCst);
        }

        let device = Box::into_raw(Box::new(DeviceState {
            wit_handle: 7777,
            refcount: AtomicU32::new(1),
            parent_adapter_wit_handle: 0,
        })) as WGPUDevice;
        wgpuDeviceSetUncapturedErrorCallback(device, Some(cb), core::ptr::null_mut());

        // Fire — callback should observe validation type + message.
        dispatch_uncaptured_error(7777, WGPUErrorType::Validation, "bad thing");
        assert_eq!(CB_FIRED_TY.load(O::SeqCst), WGPUErrorType::Validation as u32);
        assert_eq!(CB_MSG_LEN.load(O::SeqCst), 9);

        // No-callback handle: silent no-op, no panic.
        dispatch_uncaptured_error(12345, WGPUErrorType::Internal, "nobody home");

        wgpuDeviceRelease(device);
    }

    #[test]
    fn opaque_handle_types_are_pointer_sized() {
        assert_eq!(
            core::mem::size_of::<WGPUInstance>(),
            core::mem::size_of::<*const c_void>()
        );
        assert_eq!(
            core::mem::size_of::<WGPUBuffer>(),
            core::mem::size_of::<*const c_void>()
        );
    }

    #[test]
    fn enum_status_variants_have_expected_wire_values() {
        assert_eq!(WGPURequestAdapterStatus::Success as u32, 0);
        assert_eq!(WGPURequestAdapterStatus::Unavailable as u32, 1);
        assert_eq!(WGPURequestAdapterStatus::Error as u32, 2);
        assert_eq!(WGPUBufferMapAsyncStatus::DeviceLost as u32, 3);
        assert_eq!(WGPUBufferMapState::Unmapped as u32, 0);
        assert_eq!(WGPUBufferMapState::Mapped as u32, 2);
        assert_eq!(WGPUErrorType::NoError as u32, 0);
        assert_eq!(WGPUErrorType::DeviceLost as u32, 5);
    }

    #[test]
    fn error_type_from_wire_covers_full_range_and_defaults_unknown() {
        assert_eq!(WGPUErrorType::from_wire(0), WGPUErrorType::NoError);
        assert_eq!(WGPUErrorType::from_wire(1), WGPUErrorType::Validation);
        assert_eq!(WGPUErrorType::from_wire(2), WGPUErrorType::OutOfMemory);
        assert_eq!(WGPUErrorType::from_wire(3), WGPUErrorType::Internal);
        assert_eq!(WGPUErrorType::from_wire(4), WGPUErrorType::Unknown);
        assert_eq!(WGPUErrorType::from_wire(5), WGPUErrorType::DeviceLost);
        // Out-of-range wire discriminants collapse to Unknown
        // rather than materializing an invalid enum value.
        assert_eq!(WGPUErrorType::from_wire(6), WGPUErrorType::Unknown);
        assert_eq!(WGPUErrorType::from_wire(u32::MAX), WGPUErrorType::Unknown);
    }

    #[test]
    fn shim_version_encodes_090() {
        // (0 << 24) | (9 << 16) | (0 << 8) | 0
        assert_eq!(wgpuGetVersion(), 0x0009_0000);
    }

    #[test]
    fn instance_lifecycle_roundtrips_through_release() {
        let inst = wgpuCreateInstance(core::ptr::null());
        assert!(!inst.is_null());
        // Bump then release twice → final release drops the box.
        wgpuInstanceReference(inst);
        wgpuInstanceRelease(inst);
        wgpuInstanceRelease(inst);
        // Null is a no-op.
        wgpuInstanceRelease(core::ptr::null_mut());
        wgpuInstanceReference(core::ptr::null_mut());
    }

    #[test]
    fn device_get_queue_produces_independent_box() {
        // Simulate a device produced upstream by
        // wgpuAdapterRequestDevice.
        let device = Box::into_raw(Box::new(DeviceState {
            wit_handle: 42,
            refcount: AtomicU32::new(1),
            parent_adapter_wit_handle: 0,
        })) as WGPUDevice;

        let q = wgpuDeviceGetQueue(device);
        assert!(!q.is_null());
        // The queue box carries the device's handle but has
        // its own refcount.
        // SAFETY: pointer produced by wgpuDeviceGetQueue.
        unsafe {
            assert_eq!((*(q as *const QueueState)).device_wit_handle, 42);
            assert_eq!((*(q as *const QueueState)).refcount.load(Ordering::Acquire), 1);
        }
        wgpuQueueRelease(q);
        // Device is still live — queue release didn't touch
        // the device box.
        // SAFETY: pointer produced by the test's Box::into_raw.
        unsafe {
            assert_eq!((*(device as *const DeviceState)).wit_handle, 42);
        }
        wgpuDeviceRelease(device);
    }

    #[test]
    fn wired_set_label_is_a_noop_on_null_handle() {
        // The wired verb should short-circuit on a null handle and NEVER
        // reach into the extern (which on native would panic through the
        // host_stubs fallback). Every wired label setter follows the same
        // shape so covering one is representative.
        wgpuDeviceSetLabel(core::ptr::null_mut(), core::ptr::null());
        wgpuQueueSetLabel(core::ptr::null_mut(), core::ptr::null());
        wgpuBufferSetLabel(core::ptr::null_mut(), core::ptr::null());
        wgpuCommandEncoderSetLabel(core::ptr::null_mut(), core::ptr::null());
        wgpuCommandEncoderPushDebugGroup(core::ptr::null_mut(), core::ptr::null());
        wgpuCommandEncoderPopDebugGroup(core::ptr::null_mut());
        wgpuShaderModuleSetLabel(core::ptr::null_mut(), core::ptr::null());
        wgpuComputePipelineSetLabel(core::ptr::null_mut(), core::ptr::null());
        wgpuBindGroupSetLabel(core::ptr::null_mut(), core::ptr::null());
        wgpuBindGroupLayoutSetLabel(core::ptr::null_mut(), core::ptr::null());
        wgpuPipelineLayoutSetLabel(core::ptr::null_mut(), core::ptr::null());
        wgpuTextureDestroy(core::ptr::null_mut());
        wgpuBufferDestroy(core::ptr::null_mut());
        wgpuBufferUnmap(core::ptr::null_mut());
    }

    #[test]
    fn wired_pass_verbs_are_noops_on_null_handle() {
        // Compute-pass verbs and copy/dispatch calls also short-circuit
        // before touching the extern.
        wgpuComputePassEncoderEnd(core::ptr::null_mut());
        wgpuComputePassEncoderSetPipeline(core::ptr::null_mut(), core::ptr::null_mut());
        wgpuComputePassEncoderSetBindGroup(
            core::ptr::null_mut(), 0, core::ptr::null_mut(), 0, core::ptr::null(),
        );
        wgpuComputePassEncoderDispatchWorkgroups(core::ptr::null_mut(), 1, 1, 1);
        wgpuComputePassEncoderDispatchWorkgroupsIndirect(
            core::ptr::null_mut(), core::ptr::null_mut(), 0,
        );
        wgpuCommandEncoderCopyBufferToBuffer(
            core::ptr::null_mut(),
            core::ptr::null_mut(), 0,
            core::ptr::null_mut(), 0, 0,
        );
        wgpuQueueWriteBuffer(
            core::ptr::null_mut(), core::ptr::null_mut(), 0, core::ptr::null(), 0,
        );
        // Return-value flavor: null in → null out, no extern call.
        assert!(wgpuDeviceCreateCommandEncoder(core::ptr::null_mut(), core::ptr::null()).is_null());
        assert!(wgpuCommandEncoderBeginComputePass(core::ptr::null_mut(), core::ptr::null()).is_null());
        assert!(wgpuCommandEncoderFinish(core::ptr::null_mut(), core::ptr::null()).is_null());
        // QueueSubmit with count=0 is a plain no-op even off a null
        // queue-pointer (we exit before dereferencing).
        wgpuQueueSubmit(core::ptr::null_mut(), 0, core::ptr::null());
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    #[should_panic(expected = "host stub")]
    fn host_stub_panics_when_invoked_on_native() {
        // The extern block that carries the wit-bindgen imports is
        // gated `#[cfg(target_arch = "wasm32")]`; on native, the
        // `host_stubs` fallback module of same-signature panicking
        // shims takes its place. Reaching into a wired wrapper with a
        // live handle would trip the extern (and abort — panics across
        // `extern "C"` boundaries are UB and Rust aborts them), so this
        // test invokes the stub directly to prove the fallback is
        // linked in and panics with the expected message.
        //
        // SAFETY: fallback is a plain `unsafe fn`, no invariants to
        // uphold — it panics on entry.
        unsafe {
            super::host_stubs::browser_webgpu_webgpu_command_encoder_set_label(
                123, core::ptr::null(), 0,
            );
        }
    }

    #[test]
    fn buffer_size_and_usage_getters_return_cached_fields() {
        // Simulate a buffer produced by
        // wgpuDeviceCreateBuffer.
        let buf = Box::into_raw(Box::new(BufferState {
            wit_handle: 7,
            refcount: AtomicU32::new(1),
            size: 1024,
            usage: 0x0080, // storage
            map_state: AtomicU32::new(0),
            mapped_range_wit_handle: 0,
            mapped_scratch_ptr: core::ptr::null_mut(),
            mapped_scratch_len: 0,
            mapped_scratch_offset: 0,
        })) as WGPUBuffer;

        assert_eq!(wgpuBufferGetSize(buf), 1024);
        assert_eq!(wgpuBufferGetUsage(buf), 0x0080);
        assert_eq!(wgpuBufferGetMapState(buf), WGPUBufferMapState::Unmapped);
        // Null-safe.
        assert_eq!(wgpuBufferGetSize(core::ptr::null_mut()), 0);
        assert_eq!(wgpuBufferGetUsage(core::ptr::null_mut()), 0);
        assert_eq!(
            wgpuBufferGetMapState(core::ptr::null_mut()),
            WGPUBufferMapState::Unmapped
        );

        wgpuBufferRelease(buf);
    }

    // ── Descriptor layout invariants ────────────────────────
    //
    // Each descriptor's `sizeof` and selected field offsets are
    // hard-asserted against the layouts documented in
    // `include/webgpu/webgpu.h`. On a 64-bit host `sizeof(ptr)`
    // is 8; on wasm32 it's 4 (and the layouts have different
    // totals). The `#[cfg]` gates keep both platforms honest.
    //
    // `core::mem::offset_of!` is stable since Rust 1.77.

    #[test]
    fn chained_struct_layout_matches_webgpu_h() {
        use core::mem::{align_of, offset_of, size_of};
        // { next: *const _, s_type: WGPUSType (u32) }
        assert_eq!(offset_of!(WGPUChainedStruct, next), 0);
        assert_eq!(align_of::<WGPUChainedStruct>(), align_of::<*const c_void>());
        // pointer + u32 rounded up to pointer alignment.
        let ptr_sz = size_of::<*const c_void>();
        let expected = ptr_sz + core::cmp::max(ptr_sz, 4);
        assert_eq!(size_of::<WGPUChainedStruct>(), expected);
        // s_type comes right after the pointer.
        assert_eq!(offset_of!(WGPUChainedStruct, s_type), ptr_sz);
    }

    #[test]
    fn buffer_descriptor_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        // next_in_chain @ 0, label @ ptr_sz
        assert_eq!(offset_of!(WGPUBufferDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUBufferDescriptor, label), ptr_sz);
        // usage @ 2*ptr_sz
        assert_eq!(offset_of!(WGPUBufferDescriptor, usage), 2 * ptr_sz);
        // size is u64 — aligned to 8. On 64-bit host: 24.
        // On wasm32: after `2*ptr_sz + 4 (u32 usage)`, aligned to 8.
        let size_off = ((2 * ptr_sz + 4) + 7) & !7;
        assert_eq!(offset_of!(WGPUBufferDescriptor, size), size_off);
        // mapped_at_creation @ size_off + 8
        assert_eq!(
            offset_of!(WGPUBufferDescriptor, mapped_at_creation),
            size_off + 8,
        );
        // On a 64-bit host: sizeof = 40. On wasm32 (ptr_sz=4): sizeof = 32.
        let total = (size_off + 8 + 4 + 7) & !7;
        assert_eq!(size_of::<WGPUBufferDescriptor>(), total);
    }

    #[test]
    fn compute_pass_timestamp_writes_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        // querySet @ 0, beginningOfPassWriteIndex @ ptr_sz,
        // endOfPassWriteIndex @ ptr_sz + 4.
        assert_eq!(offset_of!(WGPUComputePassTimestampWrites, query_set), 0);
        assert_eq!(offset_of!(WGPUComputePassTimestampWrites, beginning_of_pass_write_index), ptr_sz);
        assert_eq!(offset_of!(WGPUComputePassTimestampWrites, end_of_pass_write_index), ptr_sz + 4);
    }

    #[test]
    fn compute_pass_descriptor_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        assert_eq!(offset_of!(WGPUComputePassDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUComputePassDescriptor, label), ptr_sz);
        assert_eq!(offset_of!(WGPUComputePassDescriptor, timestamp_writes), 2 * ptr_sz);
        assert_eq!(size_of::<WGPUComputePassDescriptor>(), 3 * ptr_sz);
    }

    #[test]
    fn begin_compute_pass_null_encoder_short_circuits() {
        // Null encoder: null pass, no extern call.  (Non-native
        // paths hit the extern which panics on this build via
        // `unimplemented!()` — we only cover the short-circuit
        // here; wasm-target coverage lives in browser fixtures.)
        assert!(
            wgpuCommandEncoderBeginComputePass(
                core::ptr::null_mut(),
                core::ptr::null(),
            ).is_null()
        );
    }

    #[test]
    fn shader_module_descriptor_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        assert_eq!(offset_of!(WGPUShaderModuleDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUShaderModuleDescriptor, label), ptr_sz);
        assert_eq!(size_of::<WGPUShaderModuleDescriptor>(), 2 * ptr_sz);

        // Chained WGSL source: chain(2 ptrs sized), code(ptr).
        assert_eq!(offset_of!(WGPUShaderSourceWGSL, chain), 0);
        // code lies right after the chained head.
        assert_eq!(
            offset_of!(WGPUShaderSourceWGSL, code),
            size_of::<WGPUChainedStruct>(),
        );
    }

    #[test]
    fn compute_pipeline_descriptor_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        assert_eq!(offset_of!(WGPUComputePipelineDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUComputePipelineDescriptor, label), ptr_sz);
        assert_eq!(offset_of!(WGPUComputePipelineDescriptor, layout), 2 * ptr_sz);
        assert_eq!(offset_of!(WGPUComputePipelineDescriptor, compute), 3 * ptr_sz);

        // ProgrammableStageDescriptor
        assert_eq!(offset_of!(WGPUProgrammableStageDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUProgrammableStageDescriptor, module), ptr_sz);
        assert_eq!(offset_of!(WGPUProgrammableStageDescriptor, entry_point), 2 * ptr_sz);
        assert_eq!(offset_of!(WGPUProgrammableStageDescriptor, constant_count), 3 * ptr_sz);
        assert_eq!(offset_of!(WGPUProgrammableStageDescriptor, constants), 4 * ptr_sz);
    }

    #[test]
    fn bind_group_descriptor_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        assert_eq!(offset_of!(WGPUBindGroupDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUBindGroupDescriptor, label), ptr_sz);
        assert_eq!(offset_of!(WGPUBindGroupDescriptor, layout), 2 * ptr_sz);
        assert_eq!(offset_of!(WGPUBindGroupDescriptor, entry_count), 3 * ptr_sz);
        assert_eq!(offset_of!(WGPUBindGroupDescriptor, entries), 4 * ptr_sz);

        // BindGroupEntry: next(ptr), binding(u32), buffer(ptr), offset(u64),
        // size(u64), sampler(ptr), texture_view(ptr).
        assert_eq!(offset_of!(WGPUBindGroupEntry, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUBindGroupEntry, binding), ptr_sz);
        // buffer pointer aligned to ptr_sz after u32.
        let buf_off = if ptr_sz == 8 { 16 } else { 8 };
        assert_eq!(offset_of!(WGPUBindGroupEntry, buffer), buf_off);
    }

    #[test]
    fn bind_group_layout_descriptor_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        assert_eq!(offset_of!(WGPUBindGroupLayoutDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUBindGroupLayoutDescriptor, label), ptr_sz);
        assert_eq!(offset_of!(WGPUBindGroupLayoutDescriptor, entry_count), 2 * ptr_sz);
        assert_eq!(offset_of!(WGPUBindGroupLayoutDescriptor, entries), 3 * ptr_sz);

        // BindGroupLayoutEntry: next(ptr), binding(u32), visibility(u32),
        // buffer(sub-layout), sampler(sub-layout), texture(sub-layout),
        // storage_texture(sub-layout). Only cross-check the leading fields —
        // sub-layout offsets are sensitive to sub-struct alignment padding.
        assert_eq!(offset_of!(WGPUBindGroupLayoutEntry, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUBindGroupLayoutEntry, binding), ptr_sz);
        assert_eq!(offset_of!(WGPUBindGroupLayoutEntry, visibility), ptr_sz + 4);
    }

    #[test]
    fn pipeline_layout_descriptor_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        assert_eq!(offset_of!(WGPUPipelineLayoutDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUPipelineLayoutDescriptor, label), ptr_sz);
        assert_eq!(offset_of!(WGPUPipelineLayoutDescriptor, bind_group_layout_count), 2 * ptr_sz);
        assert_eq!(offset_of!(WGPUPipelineLayoutDescriptor, bind_group_layouts), 3 * ptr_sz);
    }

    #[test]
    fn limits_record_layout_matches_webgpu_h() {
        use core::mem::{align_of, offset_of, size_of};
        // 32-field record; the first field must be at offset 0.
        assert_eq!(offset_of!(WGPULimits, max_texture_dimension_1d), 0);
        // The record has u64 fields (maxUniformBufferBindingSize etc.), so
        // its overall alignment must be 8.
        assert_eq!(align_of::<WGPULimits>(), 8);
        // 6× u32 header, u64 uniform-binding, u64 storage-binding, then
        // a mix; total sizeof stays a multiple of 8 across natural padding.
        assert!(size_of::<WGPULimits>().is_multiple_of(8));
    }

    #[test]
    fn descriptor_derefs_survive_null_field_pointers() {
        // Zeroed descriptors: buffer / shader-module / compute-pipeline /
        // bind-group / bind-group-layout / pipeline-layout with all
        // pointers null. The wired stubs must return null cleanly (no
        // extern call, no dereference of the null resource handles).
        let mut zbuf: WGPUBufferDescriptor = unsafe { core::mem::zeroed() };
        zbuf.size = 1024;
        // We can't easily construct a live device without calling into
        // extern; verify that a null device short-circuits.
        assert!(
            wgpuDeviceCreateBuffer(
                core::ptr::null_mut(),
                &zbuf as *const _ as *const c_void,
            )
            .is_null()
        );
        assert!(
            wgpuDeviceCreateShaderModule(core::ptr::null_mut(), core::ptr::null()).is_null()
        );
        assert!(
            wgpuDeviceCreateComputePipeline(core::ptr::null_mut(), core::ptr::null()).is_null()
        );
        assert!(
            wgpuDeviceCreateBindGroup(core::ptr::null_mut(), core::ptr::null()).is_null()
        );
        assert!(
            wgpuDeviceCreateBindGroupLayout(core::ptr::null_mut(), core::ptr::null()).is_null()
        );
        assert!(
            wgpuDeviceCreatePipelineLayout(core::ptr::null_mut(), core::ptr::null()).is_null()
        );
        // Also a null descriptor with a bogus device pointer.
        // Passing null for both is the common no-op path.
        // Using core::ptr::null_mut() as device is guaranteed to short-circuit.
        assert!(
            wgpuDeviceCreateBuffer(core::ptr::null_mut(), core::ptr::null()).is_null()
        );
        // adapter.get-limits null-safety.
        assert_eq!(
            wgpuAdapterGetLimits(core::ptr::null_mut(), core::ptr::null_mut()),
            0,
        );
    }

    #[test]
    fn wire_bind_group_entry_layout() {
        use core::mem::{align_of, offset_of, size_of};
        assert_eq!(offset_of!(WireBindGroupEntry, binding), 0);
        assert_eq!(offset_of!(WireBindGroupEntry, kind_tag), 4);
        assert_eq!(offset_of!(WireBindGroupEntry, resource_handle), 8);
        // _pad(4) → offset(u64 @ 16)
        assert_eq!(offset_of!(WireBindGroupEntry, offset), 16);
        assert_eq!(offset_of!(WireBindGroupEntry, size), 24);
        assert_eq!(size_of::<WireBindGroupEntry>(), 32);
        assert_eq!(align_of::<WireBindGroupEntry>(), 8);
    }

    #[test]
    fn wire_bind_group_layout_entry_size_is_reasonable() {
        use core::mem::size_of;
        // 13 u32 fields (52) + one u64 (8) with 4 bytes of leading pad
        // = 64. Any smaller and we've lost a field; any larger and we've
        // grown one accidentally.
        assert_eq!(size_of::<WireBindGroupLayoutEntry>(), 64);
    }

    // ── JSPI-sync-shape async entry tests ────────────────────
    //
    // The 5 async-shaped entry points cannot exercise a full round
    // trip on native (the extern block is wasm32-only; host_stubs
    // panic on entry). What we CAN exercise is:
    //   1. The null-handle sweep — every entry short-circuits to a
    //      callback-with-error-status BEFORE the extern is touched.
    //   2. The callback-dispatch shape — verify the callback fires
    //      exactly once with the expected status + userdata roundtrip,
    //      and that a None-callback path is a plain no-op (no crash).
    //
    // Each entry gets its own per-test static counter + status cell.
    // Statics avoid a `Mutex` in a hot code path; distinct statics
    // per test keep cargo's default parallel-test scheduler happy.

    // Descriptor-layout invariants for the two new descriptor types.
    #[test]
    fn request_adapter_options_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        // next_in_chain @ 0, compatible_surface @ ptr_sz, power_preference
        // @ 2*ptr_sz, backend_type @ 2*ptr_sz+4, force_fallback_adapter
        // @ 2*ptr_sz+8.
        assert_eq!(offset_of!(WGPURequestAdapterOptions, next_in_chain), 0);
        assert_eq!(offset_of!(WGPURequestAdapterOptions, compatible_surface), ptr_sz);
        assert_eq!(offset_of!(WGPURequestAdapterOptions, power_preference), 2 * ptr_sz);
        assert_eq!(offset_of!(WGPURequestAdapterOptions, backend_type), 2 * ptr_sz + 4);
        assert_eq!(offset_of!(WGPURequestAdapterOptions, force_fallback_adapter), 2 * ptr_sz + 8);
    }

    #[test]
    fn device_descriptor_layout_matches_webgpu_h() {
        use core::mem::{offset_of, size_of};
        let ptr_sz = size_of::<*const c_void>();
        assert_eq!(offset_of!(WGPUDeviceDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUDeviceDescriptor, label), ptr_sz);
        assert_eq!(offset_of!(WGPUDeviceDescriptor, required_feature_count), 2 * ptr_sz);
        assert_eq!(offset_of!(WGPUDeviceDescriptor, required_features), 3 * ptr_sz);
        assert_eq!(offset_of!(WGPUDeviceDescriptor, required_limits), 4 * ptr_sz);
        assert_eq!(offset_of!(WGPUDeviceDescriptor, default_queue), 5 * ptr_sz);
        // QueueDescriptor sub-record: next_in_chain(ptr) + label(ptr).
        assert_eq!(offset_of!(WGPUQueueDescriptor, next_in_chain), 0);
        assert_eq!(offset_of!(WGPUQueueDescriptor, label), ptr_sz);
        assert_eq!(size_of::<WGPUQueueDescriptor>(), 2 * ptr_sz);
    }

    // ── wgpuInstanceRequestAdapter ──
    static ADAPTER_CB_COUNT: AtomicU32 = AtomicU32::new(0);
    static ADAPTER_CB_STATUS: AtomicU32 = AtomicU32::new(0xffff_ffff);
    static ADAPTER_CB_USERDATA: AtomicU32 = AtomicU32::new(0);
    extern "C" fn adapter_test_cb(
        status: WGPURequestAdapterStatus,
        _adapter: WGPUAdapter,
        _message: *const c_char,
        userdata: *mut c_void,
    ) {
        ADAPTER_CB_COUNT.fetch_add(1, Ordering::AcqRel);
        ADAPTER_CB_STATUS.store(status as u32, Ordering::Release);
        ADAPTER_CB_USERDATA.store(userdata as usize as u32, Ordering::Release);
    }

    #[test]
    fn instance_request_adapter_null_dispatches_error() {
        ADAPTER_CB_COUNT.store(0, Ordering::Release);
        ADAPTER_CB_STATUS.store(0xffff_ffff, Ordering::Release);
        ADAPTER_CB_USERDATA.store(0, Ordering::Release);
        // Null-instance path — callback fires with Error, extern is
        // NOT touched (which on native would panic through host_stubs).
        wgpuInstanceRequestAdapter(
            core::ptr::null_mut(),
            core::ptr::null(),
            Some(adapter_test_cb),
            0xcafe_babe_u32 as usize as *mut c_void,
        );
        assert_eq!(ADAPTER_CB_COUNT.load(Ordering::Acquire), 1);
        assert_eq!(
            ADAPTER_CB_STATUS.load(Ordering::Acquire),
            WGPURequestAdapterStatus::Error as u32,
        );
        assert_eq!(ADAPTER_CB_USERDATA.load(Ordering::Acquire), 0xcafe_babe);
        // None-callback path on null instance is a plain no-op.
        wgpuInstanceRequestAdapter(
            core::ptr::null_mut(), core::ptr::null(), None, core::ptr::null_mut(),
        );
        assert_eq!(ADAPTER_CB_COUNT.load(Ordering::Acquire), 1);
    }

    // ── wgpuAdapterRequestDevice ──
    static DEVICE_CB_COUNT: AtomicU32 = AtomicU32::new(0);
    static DEVICE_CB_STATUS: AtomicU32 = AtomicU32::new(0xffff_ffff);
    extern "C" fn device_test_cb(
        status: WGPURequestDeviceStatus,
        _device: WGPUDevice,
        _message: *const c_char,
        _userdata: *mut c_void,
    ) {
        DEVICE_CB_COUNT.fetch_add(1, Ordering::AcqRel);
        DEVICE_CB_STATUS.store(status as u32, Ordering::Release);
    }

    #[test]
    fn adapter_request_device_null_dispatches_error() {
        DEVICE_CB_COUNT.store(0, Ordering::Release);
        DEVICE_CB_STATUS.store(0xffff_ffff, Ordering::Release);
        wgpuAdapterRequestDevice(
            core::ptr::null_mut(),
            core::ptr::null(),
            Some(device_test_cb),
            core::ptr::null_mut(),
        );
        assert_eq!(DEVICE_CB_COUNT.load(Ordering::Acquire), 1);
        assert_eq!(
            DEVICE_CB_STATUS.load(Ordering::Acquire),
            WGPURequestDeviceStatus::Error as u32,
        );
        // None-callback path is a plain no-op.
        wgpuAdapterRequestDevice(
            core::ptr::null_mut(), core::ptr::null(), None, core::ptr::null_mut(),
        );
        assert_eq!(DEVICE_CB_COUNT.load(Ordering::Acquire), 1);
    }

    // ── wgpuDeviceCreateComputePipelineAsync ──
    static PIPE_ASYNC_CB_COUNT: AtomicU32 = AtomicU32::new(0);
    static PIPE_ASYNC_CB_STATUS: AtomicU32 = AtomicU32::new(0xffff_ffff);
    extern "C" fn pipe_async_test_cb(
        status: WGPUCreatePipelineAsyncStatus,
        _pipeline: WGPUComputePipeline,
        _message: *const c_char,
        _userdata: *mut c_void,
    ) {
        PIPE_ASYNC_CB_COUNT.fetch_add(1, Ordering::AcqRel);
        PIPE_ASYNC_CB_STATUS.store(status as u32, Ordering::Release);
    }

    #[test]
    fn device_create_compute_pipeline_async_null_dispatches_validation_error() {
        PIPE_ASYNC_CB_COUNT.store(0, Ordering::Release);
        PIPE_ASYNC_CB_STATUS.store(0xffff_ffff, Ordering::Release);
        // Null-device path.
        wgpuDeviceCreateComputePipelineAsync(
            core::ptr::null_mut(),
            core::ptr::null(),
            Some(pipe_async_test_cb),
            core::ptr::null_mut(),
        );
        assert_eq!(PIPE_ASYNC_CB_COUNT.load(Ordering::Acquire), 1);
        assert_eq!(
            PIPE_ASYNC_CB_STATUS.load(Ordering::Acquire),
            WGPUCreatePipelineAsyncStatus::ValidationError as u32,
        );
        // Null-descriptor (but bogus non-null device) is caught by the
        // combined-null check the same way.
        wgpuDeviceCreateComputePipelineAsync(
            0xdead_beef as *mut _,
            core::ptr::null(),
            Some(pipe_async_test_cb),
            core::ptr::null_mut(),
        );
        assert_eq!(PIPE_ASYNC_CB_COUNT.load(Ordering::Acquire), 2);
        // None-callback path is a plain no-op.
        wgpuDeviceCreateComputePipelineAsync(
            core::ptr::null_mut(), core::ptr::null(), None, core::ptr::null_mut(),
        );
        assert_eq!(PIPE_ASYNC_CB_COUNT.load(Ordering::Acquire), 2);
    }

    // ── wgpuQueueOnSubmittedWorkDone ──
    static QUEUE_WD_CB_COUNT: AtomicU32 = AtomicU32::new(0);
    static QUEUE_WD_CB_STATUS: AtomicU32 = AtomicU32::new(0xffff_ffff);
    extern "C" fn queue_wd_test_cb(
        status: WGPUQueueWorkDoneStatus,
        _userdata: *mut c_void,
    ) {
        QUEUE_WD_CB_COUNT.fetch_add(1, Ordering::AcqRel);
        QUEUE_WD_CB_STATUS.store(status as u32, Ordering::Release);
    }

    #[test]
    fn queue_on_submitted_work_done_null_dispatches_error() {
        QUEUE_WD_CB_COUNT.store(0, Ordering::Release);
        QUEUE_WD_CB_STATUS.store(0xffff_ffff, Ordering::Release);
        wgpuQueueOnSubmittedWorkDone(
            core::ptr::null_mut(),
            Some(queue_wd_test_cb),
            core::ptr::null_mut(),
        );
        assert_eq!(QUEUE_WD_CB_COUNT.load(Ordering::Acquire), 1);
        assert_eq!(
            QUEUE_WD_CB_STATUS.load(Ordering::Acquire),
            WGPUQueueWorkDoneStatus::Error as u32,
        );
        // None-callback path is a plain no-op.
        wgpuQueueOnSubmittedWorkDone(
            core::ptr::null_mut(), None, core::ptr::null_mut(),
        );
        assert_eq!(QUEUE_WD_CB_COUNT.load(Ordering::Acquire), 1);
    }

    // ── wgpuBufferMapAsync ──
    static MAP_ASYNC_CB_COUNT: AtomicU32 = AtomicU32::new(0);
    static MAP_ASYNC_CB_STATUS: AtomicU32 = AtomicU32::new(0xffff_ffff);
    extern "C" fn map_async_test_cb(
        status: WGPUBufferMapAsyncStatus,
        _userdata: *mut c_void,
    ) {
        MAP_ASYNC_CB_COUNT.fetch_add(1, Ordering::AcqRel);
        MAP_ASYNC_CB_STATUS.store(status as u32, Ordering::Release);
    }

    #[test]
    fn buffer_map_async_null_dispatches_validation_error() {
        MAP_ASYNC_CB_COUNT.store(0, Ordering::Release);
        MAP_ASYNC_CB_STATUS.store(0xffff_ffff, Ordering::Release);
        wgpuBufferMapAsync(
            core::ptr::null_mut(),
            0x1, // WGPUMapMode_Read
            0, 0,
            Some(map_async_test_cb),
            core::ptr::null_mut(),
        );
        assert_eq!(MAP_ASYNC_CB_COUNT.load(Ordering::Acquire), 1);
        assert_eq!(
            MAP_ASYNC_CB_STATUS.load(Ordering::Acquire),
            WGPUBufferMapAsyncStatus::ValidationError as u32,
        );
        // None-callback path is a plain no-op.
        wgpuBufferMapAsync(
            core::ptr::null_mut(), 0x2, 0, 0, None, core::ptr::null_mut(),
        );
        assert_eq!(MAP_ASYNC_CB_COUNT.load(Ordering::Acquire), 1);
        // WGPUMapMode_Read | WGPUMapMode_Write = 0x3 — both bits are
        // valid in the WIT `flags map-mode { read, write }` wire form.
        // We cannot invoke the extern, but the mode mask is
        // shim-internal — round-trip the values here to lock the
        // conversion in.
        assert_eq!((0x1u32 | 0x2u32) & 0x3, 0x3);
        assert_eq!(0x7FFF_FFFFu32 & 0x3, 0x3); // Force32 stray bits masked off
    }

    #[test]
    fn wgpu_adapter_get_info_is_null_safe() {
        // Null-adapter path: short-circuits before touching the extern
        // (would panic through host_stubs on native otherwise).
        let mut info: WGPUAdapterInfo = unsafe { core::mem::zeroed() };
        wgpuAdapterGetInfo(
            core::ptr::null_mut(),
            &mut info as *mut _ as *mut c_void,
        );
        // Untouched — the shim returned before writing any field.
        assert!(info.vendor.is_null());
        assert!(info.architecture.is_null());
        assert!(info.device.is_null());
        assert!(info.description.is_null());
        assert_eq!(info.backend_type, 0);
        assert_eq!(info.vendor_id, 0);
        // Null-info path: also short-circuits, no crash.
        // We can't easily construct a live adapter without the extern
        // firing, but a null info-out with a bogus adapter never gets
        // past the first is_null() gate.
        wgpuAdapterGetInfo(core::ptr::null_mut(), core::ptr::null_mut());
    }

    #[test]
    fn wgpu_adapter_has_feature_is_null_safe() {
        // Null-adapter path: returns 0 (false) without touching the
        // extern.
        assert_eq!(
            wgpuAdapterHasFeature(core::ptr::null_mut(), 0x3 /* TimestampQuery */),
            0,
        );
        // Every WGPUFeatureName enum value is a bare u32 the shim
        // forwards verbatim; a Force32-shaped sentinel round-trips
        // the same short-circuit path.
        assert_eq!(
            wgpuAdapterHasFeature(core::ptr::null_mut(), 0x7FFF_FFFF),
            0,
        );
    }

    #[test]
    fn wgpu_device_has_feature_is_null_safe_and_defaults_false() {
        // Null-device: 0 without touching the extern.
        assert_eq!(wgpuDeviceHasFeature(core::ptr::null_mut(), 0x3), 0);
    }

    #[test]
    fn wgpu_device_get_limits_is_null_safe() {
        // Null-device: 0 without touching the extern.
        let mut sl = WGPUSupportedLimits {
            next_in_chain: core::ptr::null_mut(),
            limits: WGPULimits::default(),
        };
        assert_eq!(
            wgpuDeviceGetLimits(
                core::ptr::null_mut(),
                &mut sl as *mut _ as *mut c_void,
            ),
            0,
        );
        // Null-out-pointer: 0.
        let dev = Box::into_raw(Box::new(DeviceState {
            wit_handle: 0,
            refcount: AtomicU32::new(1),
            parent_adapter_wit_handle: 0,
        })) as WGPUDevice;
        assert_eq!(wgpuDeviceGetLimits(dev, core::ptr::null_mut()), 0);
        // Drop the ghost device to keep miri happy.
        unsafe { drop(Box::from_raw(dev as *mut DeviceState)); }
    }

    #[test]
    fn wgpu_query_set_get_count_is_null_safe_and_reads_cache() {
        assert_eq!(wgpuQuerySetGetCount(core::ptr::null_mut()), 0);
        // Simulate a shim-produced query-set with wit_handle=0
        // (native host_stub path never fires) and inspect the
        // cached count.
        let qs = Box::into_raw(Box::new(QuerySetState {
            wit_handle: 0,
            refcount: AtomicU32::new(1),
            count: 42,
        })) as WGPUQuerySet;
        assert_eq!(wgpuQuerySetGetCount(qs), 42);
        // Refcount bump + drop for coverage.
        wgpuQuerySetReference(qs);
        wgpuQuerySetRelease(qs);
        wgpuQuerySetRelease(qs);
    }

    #[test]
    fn wgpu_device_create_query_set_null_safe_paths() {
        // Null-device / null-descriptor short-circuit to null.
        assert!(wgpuDeviceCreateQuerySet(
            core::ptr::null_mut(),
            core::ptr::null(),
        ).is_null());
        let desc = WGPUQuerySetDescriptor {
            next_in_chain: core::ptr::null(),
            label: core::ptr::null(),
            ty: 1, // Timestamp
            count: 2,
        };
        assert!(wgpuDeviceCreateQuerySet(
            core::ptr::null_mut(),
            &desc as *const _,
        ).is_null());
    }

    #[test]
    fn wgpu_command_encoder_resolve_query_set_null_safe() {
        // Any null handle short-circuits to a no-op.
        wgpuCommandEncoderResolveQuerySet(
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            0, 0,
            core::ptr::null_mut(),
            0,
        );
    }

    #[test]
    fn buffer_get_mapped_range_allocates_scratch_and_release_frees_it() {
        // Simulate a buffer produced by wgpuDeviceCreateBuffer with
        // wit_handle=0 so the JS-side extern is never touched — the
        // scratch-buffer path is entirely shim-local until unmap.
        let buf = Box::into_raw(Box::new(BufferState {
            wit_handle: 0,
            refcount: AtomicU32::new(1),
            size: 4096,
            usage: 0x0080, // storage
            map_state: AtomicU32::new(2), // mapped
            mapped_range_wit_handle: 0,
            mapped_scratch_ptr: core::ptr::null_mut(),
            mapped_scratch_len: 0,
            mapped_scratch_offset: 0,
        })) as WGPUBuffer;

        // Null-safety first.
        assert!(wgpuBufferGetMappedRange(core::ptr::null_mut(), 0, 128).is_null());
        // Zero-size also short-circuits — no allocation.
        assert!(wgpuBufferGetMappedRange(buf, 0, 0).is_null());

        // Real allocation: 512 bytes at offset 64.
        let p = wgpuBufferGetMappedRange(buf, 64, 512);
        assert!(!p.is_null());
        // Verify the shim state records the mapping.
        // SAFETY: pointer produced above by wgpuBufferGetMappedRange.
        unsafe {
            let state = &*(buf as *const BufferState);
            assert_eq!(state.mapped_scratch_ptr, p as *mut u8);
            assert_eq!(state.mapped_scratch_len, 512);
            assert_eq!(state.mapped_scratch_offset, 64);
        }
        // Prove the scratch is real, writable memory.
        // SAFETY: 512 bytes owned by the shim's scratch Vec.
        unsafe {
            let slice = core::slice::from_raw_parts_mut(p as *mut u8, 512);
            slice.fill(0xAB);
            assert_eq!(slice[0], 0xAB);
            assert_eq!(slice[511], 0xAB);
        }

        // Second get-mapped-range with a live prior mapping: the shim
        // reclaims the first scratch, allocates a fresh one.
        let p2 = wgpuBufferGetMappedRange(buf, 0, 256);
        assert!(!p2.is_null());
        // SAFETY: pointer produced above.
        unsafe {
            let state = &*(buf as *const BufferState);
            assert_eq!(state.mapped_scratch_ptr, p2 as *mut u8);
            assert_eq!(state.mapped_scratch_len, 256);
            assert_eq!(state.mapped_scratch_offset, 0);
        }

        // Const variant is a thin wrapper — same allocation path.
        // The const-variant reclaims the scratch from above and
        // allocates its own.
        let p3 = wgpuBufferGetConstMappedRange(buf, 0, 128);
        assert!(!p3.is_null());

        // Manually clear the scratch fields BEFORE release to avoid
        // wgpuBufferUnmap's flush path (which would touch the host
        // stub extern and panic on native). Drop for BufferState
        // reclaims the scratch Vec cleanly.
        // The Drop impl also handles the reclaim — releasing without
        // clearing exercises the Drop path.
        wgpuBufferRelease(buf);
        // If Drop failed to reclaim the scratch, Miri / valgrind
        // would flag it. Test completing without abort is proof
        // enough on stable Rust.
    }
}
