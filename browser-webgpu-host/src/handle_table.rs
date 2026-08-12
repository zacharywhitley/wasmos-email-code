//! Bridge between wasmtime's component-model resource handles and
//! the `wgpu` crate's Rust-side objects.
//!
//! Every `resource X` in `browser:webgpu@0.8.0` corresponds to one
//! of the `Wgpu*` wrapper types below. The wasmtime `bindgen!`
//! macro is told (via `with = { … }` in `bindings.rs`) to use
//! these Rust types as the concrete backing for each WIT resource,
//! so trait method signatures land as
//! `Resource<WgpuAdapter>` etc.
//!
//! Handle storage is delegated to [`wasmtime::component::ResourceTable`],
//! which is the standard bookkeeping shape for host-side resources.
//! Drop semantics rely on Rust RAII — removing an entry from the
//! table drops the wrapped `wgpu` object, which cleans up the
//! underlying GPU resource.
//!
//! Every wrapper struct here is a scaffold-time placeholder. The
//! payloads are `Option<T>` (empty by default) so the crate compiles
//! without any real `wgpu` state; M18.5 will populate them.

use std::marker::PhantomData;

use wasmtime::component::ResourceTable;

// ---- Instance init helper --------------------------------------------

/// Convenience: create a fresh `wgpu::Instance` with the default
/// backend/flags. Kept as a free fn so both `GpuState::instance_or_init`
/// and any host-side tests can share the same construction path.
pub fn new_instance() -> wgpu::Instance {
    wgpu::Instance::new(&wgpu::InstanceDescriptor::default())
}

/// Central handle table + wgpu-instance carrier for the host state.
pub struct GpuState {
    /// One resource table drives *all* WIT resource handles — each
    /// `Resource<T>` is keyed on `T`, so a single table handles the
    /// full family. This matches wasmtime-wasi's own pattern.
    pub table: ResourceTable,

    /// The `wgpu::Instance` is created lazily on the first
    /// `request-adapter` call; keep it `Option<_>` so `GpuState::new`
    /// stays infallible.
    pub instance: Option<wgpu::Instance>,
}

impl Default for GpuState {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuState {
    pub fn new() -> Self {
        Self {
            table: ResourceTable::new(),
            instance: None,
        }
    }

    /// Ensure a `wgpu::Instance` exists and return a mutable ref.
    /// M18.5 will call this from `request-adapter`.
    pub fn instance_or_init(&mut self) -> &wgpu::Instance {
        self.instance.get_or_insert_with(|| {
            wgpu::Instance::new(&wgpu::InstanceDescriptor::default())
        })
    }
}

// ---- Resource wrappers ------------------------------------------------
//
// One type per WIT `resource` declaration in `browser:webgpu/gpu`.
// At scaffold time each holds `Option<T>` (or `PhantomData` where the
// wgpu counterpart borrows a lifetime — those are populated with the
// `forget_lifetime()` variant in M18.5).

pub struct WgpuAdapter {
    pub inner: Option<wgpu::Adapter>,
}

pub struct WgpuDevice {
    pub device: Option<wgpu::Device>,
    /// wgpu's `Queue` is a separate object from `Device`; browser:webgpu
    /// keeps the queue implicit on the device resource, so we carry
    /// both here and route `submit` / `queue-write-buffer` through this
    /// pair.
    pub queue: Option<wgpu::Queue>,
}

pub struct WgpuShaderModule {
    pub inner: Option<wgpu::ShaderModule>,
}

pub struct WgpuRenderPipeline {
    pub inner: Option<wgpu::RenderPipeline>,
}

pub struct WgpuPipelineLayout {
    pub inner: Option<wgpu::PipelineLayout>,
}

/// Represents a `canvas-context` bound to a device. The standalone
/// wasmtime host has no browser DOM — this resource will resolve to
/// an off-screen surface in M18.5 (either a hidden window via
/// `raw-window-handle` or a texture-backed swapchain stand-in).
pub struct WgpuCanvasContext {
    pub _placeholder: PhantomData<()>,
}

/// Command encoders in wgpu are consumed by `finish()` — the
/// `Option<_>` reflects that lifecycle: `Some(_)` while recording,
/// `None` after finish.
pub struct WgpuCommandEncoder {
    pub inner: Option<wgpu::CommandEncoder>,
}

/// Render pass encoders in wgpu borrow the command encoder. wgpu 22+
/// exposes `RenderPass::forget_lifetime` which erases the borrow so
/// the pass can live in a resource table as `'static`. M18.5 will
/// wire that in.
pub struct WgpuRenderPassEncoder {
    pub _placeholder: PhantomData<()>,
}

/// Compute pass encoder. wgpu's `ComputePass<'a>` borrows the parent
/// `CommandEncoder`; we call `forget_lifetime()` to get a
/// `ComputePass<'static>` that can live in the resource table. Any
/// mutation on the parent encoder while the pass is still recording is
/// a wgpu runtime error, which the WIT surface papers over by
/// disciplining callers to `end()` before returning the encoder.
pub struct WgpuComputePassEncoder {
    pub inner: Option<wgpu::ComputePass<'static>>,
}

/// Command buffers are single-use in WebGPU (`submit()` consumes
/// them); the `Option<_>` reflects the pending-submit state.
pub struct WgpuCommandBuffer {
    pub inner: Option<wgpu::CommandBuffer>,
}

pub struct WgpuBuffer {
    pub inner: Option<wgpu::Buffer>,
}

/// A view into a currently-mapped buffer.
///
/// The M18.5 mapping path re-materializes the wgpu `BufferView` /
/// `BufferViewMut` on every `read` / `write` call: this resource just
/// records which buffer + which byte range the view covers, plus the
/// resource-table rep of the buffer so we can look it up without
/// wrestling the borrow checker. Multiple mapped-range resources may
/// alias the same buffer as long as their byte ranges don't overlap
/// (per wgpu's `get_mapped_range` contract), and dropping this resource
/// is a no-op — the underlying map lives on the buffer.
pub struct WgpuMappedRange {
    pub buffer_rep: u32,
    pub offset: u64,
    pub size: u64,
}

pub struct WgpuTexture {
    pub inner: Option<wgpu::Texture>,
}

pub struct WgpuTextureView {
    pub inner: Option<wgpu::TextureView>,
}

pub struct WgpuBindGroupLayout {
    pub inner: Option<wgpu::BindGroupLayout>,
}

pub struct WgpuBindGroup {
    pub inner: Option<wgpu::BindGroup>,
}

pub struct WgpuSampler {
    pub inner: Option<wgpu::Sampler>,
}

pub struct WgpuComputePipeline {
    pub inner: Option<wgpu::ComputePipeline>,
}

pub struct WgpuRenderBundleEncoder {
    pub _placeholder: PhantomData<()>,
}

pub struct WgpuRenderBundle {
    pub inner: Option<wgpu::RenderBundle>,
}

/// v0.8 additive: query-set resource. The compute-path smoke does not
/// exercise timestamp/occlusion queries (ExecuTorch's WEBGPUQueryPool
/// is bench-only, gated on WEBGPU_TIMESTAMP_QUERY), so the concrete
/// wgpu payload stays unused for now — the wrapper exists solely so
/// the WIT `resource query-set` has a Rust-side backing type. When a
/// consumer needs real query pools, populate `inner` from
/// `wgpu::Device::create_query_set(...)`.
pub struct WgpuQuerySet {
    pub inner: Option<wgpu::QuerySet>,
    /// The declared query-type (spec: `GPUQuerySet.type`); stored so
    /// the `type()` accessor can return it without probing wgpu.
    pub query_type: crate::bindings::browser::webgpu::gpu::QueryType,
    /// The declared count (spec: `GPUQuerySet.count`).
    pub count: u32,
}
