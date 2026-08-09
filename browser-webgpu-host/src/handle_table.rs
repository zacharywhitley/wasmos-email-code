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

/// Analogous to `WgpuRenderPassEncoder` — compute passes borrow the
/// command encoder in wgpu, resolved via `forget_lifetime` at 18.5.
pub struct WgpuComputePassEncoder {
    pub _placeholder: PhantomData<()>,
}

/// Command buffers are single-use in WebGPU (`submit()` consumes
/// them); the `Option<_>` reflects the pending-submit state.
pub struct WgpuCommandBuffer {
    pub inner: Option<wgpu::CommandBuffer>,
}

pub struct WgpuBuffer {
    pub inner: Option<wgpu::Buffer>,
}

/// A view into a currently-mapped buffer. M18.5 will hold either a
/// `wgpu::BufferSlice<'static>` (via `forget_lifetime`) or an owned
/// `Vec<u8>` staging copy — TBD by the mapping path chosen.
pub struct WgpuMappedRange {
    pub _placeholder: PhantomData<()>,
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
