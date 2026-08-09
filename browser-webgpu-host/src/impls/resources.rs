//! Host-side trait impls for every `resource` declared in
//! `browser:webgpu/gpu@0.8.0`. All method bodies stub to
//! `unimplemented!()` at scaffold — M18.5 replaces each stub with
//! the wgpu-backed logic.
//!
//! One `impl` block per WIT resource. `drop` is always the last
//! method and lets the [`crate::handle_table::GpuState`] resource
//! table release its wgpu payload via Rust RAII — `self.gpu.table
//! .delete(rep)?;` is the boilerplate M18.5 will fill in.

#![allow(unused_variables)]

use wasmtime::Result;
use wasmtime::component::Resource;

use crate::HostState;
use crate::bindings::browser::webgpu::gpu::{
    Adapter, AdapterInfo, BindGroup, BindGroupDescriptor, BindGroupLayout,
    BindGroupLayoutDescriptor, Buffer, BufferDescriptor, BufferUsage,
    CanvasConfiguration, CanvasContext, CommandBuffer, CommandEncoder,
    ComputePassEncoder, ComputePipeline, ComputePipelineDescriptor, Device,
    DeviceDescriptor, Extent3d, GpuError, HostAdapter, HostBindGroup,
    HostBindGroupLayout, HostBuffer, HostCanvasContext, HostCommandBuffer,
    HostCommandEncoder, HostComputePassEncoder, HostComputePipeline, HostDevice,
    HostMappedRange, HostPipelineLayout, HostRenderBundle,
    HostRenderBundleEncoder, HostRenderPassEncoder, HostRenderPipeline,
    HostSampler, HostShaderModule, HostTexture, HostTextureView, IndexFormat,
    MapMode, MappedRange, PipelineLayout, RenderBundle, RenderBundleEncoder,
    RenderBundleEncoderDescriptor, RenderPassDescriptor, RenderPassEncoder,
    RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerDescriptor,
    ShaderModule, TexelCopyBufferInfo, TexelCopyTextureInfo, Texture,
    TextureDescriptor, TextureFormat, TextureView, TextureViewDescriptor,
    WorkDoneStatus,
};

// ---- adapter ---------------------------------------------------------

impl HostAdapter for HostState {
    fn request_device(
        &mut self,
        self_: Resource<Adapter>,
        desc: DeviceDescriptor,
    ) -> Result<Result<Resource<Device>, GpuError>> {
        unimplemented!("adapter.request-device — M18.5")
    }

    fn info(&mut self, self_: Resource<Adapter>) -> Result<AdapterInfo> {
        unimplemented!("adapter.info — M18.5")
    }

    fn drop(&mut self, rep: Resource<Adapter>) -> Result<()> {
        unimplemented!("[resource-drop]adapter — M18.5")
    }
}

// ---- device ----------------------------------------------------------

impl HostDevice for HostState {
    fn create_shader_module(
        &mut self,
        self_: Resource<Device>,
        wgsl: String,
    ) -> Result<Result<Resource<ShaderModule>, GpuError>> {
        unimplemented!("device.create-shader-module — M18.5")
    }

    fn create_render_pipeline(
        &mut self,
        self_: Resource<Device>,
        desc: RenderPipelineDescriptor,
    ) -> Result<Result<Resource<RenderPipeline>, GpuError>> {
        unimplemented!("device.create-render-pipeline — M18.5")
    }

    fn create_command_encoder(
        &mut self,
        self_: Resource<Device>,
    ) -> Result<Resource<CommandEncoder>> {
        unimplemented!("device.create-command-encoder — M18.5")
    }

    fn get_canvas_context(
        &mut self,
        self_: Resource<Device>,
        selector: String,
    ) -> Result<Option<Resource<CanvasContext>>> {
        unimplemented!("device.get-canvas-context — M18.5")
    }

    fn submit(
        &mut self,
        self_: Resource<Device>,
        buffers: Vec<Resource<CommandBuffer>>,
    ) -> Result<()> {
        unimplemented!("device.submit — M18.5")
    }

    fn on_submitted_work_done(
        &mut self,
        self_: Resource<Device>,
    ) -> Result<WorkDoneStatus> {
        unimplemented!("device.on-submitted-work-done — M18.5")
    }

    fn create_buffer(
        &mut self,
        self_: Resource<Device>,
        desc: BufferDescriptor,
    ) -> Result<Result<Resource<Buffer>, GpuError>> {
        unimplemented!("device.create-buffer — M18.5")
    }

    fn queue_write_buffer(
        &mut self,
        self_: Resource<Device>,
        buf: Resource<Buffer>,
        buffer_offset: u64,
        data: Vec<u8>,
    ) -> Result<()> {
        unimplemented!("device.queue-write-buffer — M18.5")
    }

    fn create_bind_group_layout(
        &mut self,
        self_: Resource<Device>,
        desc: BindGroupLayoutDescriptor,
    ) -> Result<Result<Resource<BindGroupLayout>, GpuError>> {
        unimplemented!("device.create-bind-group-layout — M18.5")
    }

    fn create_bind_group(
        &mut self,
        self_: Resource<Device>,
        desc: BindGroupDescriptor,
    ) -> Result<Result<Resource<BindGroup>, GpuError>> {
        unimplemented!("device.create-bind-group — M18.5")
    }

    fn create_pipeline_layout(
        &mut self,
        self_: Resource<Device>,
        layouts: Vec<Resource<BindGroupLayout>>,
    ) -> Result<Result<Resource<PipelineLayout>, GpuError>> {
        unimplemented!("device.create-pipeline-layout — M18.5")
    }

    fn create_texture(
        &mut self,
        self_: Resource<Device>,
        desc: TextureDescriptor,
    ) -> Result<Result<Resource<Texture>, GpuError>> {
        unimplemented!("device.create-texture — M18.5")
    }

    fn create_sampler(
        &mut self,
        self_: Resource<Device>,
        desc: SamplerDescriptor,
    ) -> Result<Result<Resource<Sampler>, GpuError>> {
        unimplemented!("device.create-sampler — M18.5")
    }

    fn create_compute_pipeline(
        &mut self,
        self_: Resource<Device>,
        desc: ComputePipelineDescriptor,
    ) -> Result<Result<Resource<ComputePipeline>, GpuError>> {
        unimplemented!("device.create-compute-pipeline — M18.5")
    }

    fn create_render_bundle_encoder(
        &mut self,
        self_: Resource<Device>,
        desc: RenderBundleEncoderDescriptor,
    ) -> Result<Result<Resource<RenderBundleEncoder>, GpuError>> {
        unimplemented!("device.create-render-bundle-encoder — M18.5")
    }

    fn drop(&mut self, rep: Resource<Device>) -> Result<()> {
        unimplemented!("[resource-drop]device — M18.5")
    }
}

// ---- shader-module ---------------------------------------------------

impl HostShaderModule for HostState {
    fn drop(&mut self, rep: Resource<ShaderModule>) -> Result<()> {
        unimplemented!("[resource-drop]shader-module — M18.5")
    }
}

// ---- render-pipeline -------------------------------------------------

impl HostRenderPipeline for HostState {
    fn drop(&mut self, rep: Resource<RenderPipeline>) -> Result<()> {
        unimplemented!("[resource-drop]render-pipeline — M18.5")
    }
}

// ---- pipeline-layout -------------------------------------------------

impl HostPipelineLayout for HostState {
    fn drop(&mut self, rep: Resource<PipelineLayout>) -> Result<()> {
        unimplemented!("[resource-drop]pipeline-layout — M18.5")
    }
}

// ---- canvas-context --------------------------------------------------

impl HostCanvasContext for HostState {
    fn configure(
        &mut self,
        self_: Resource<CanvasContext>,
        config: CanvasConfiguration,
    ) -> Result<()> {
        unimplemented!("canvas-context.configure — M18.5")
    }

    fn get_current_texture(
        &mut self,
        self_: Resource<CanvasContext>,
    ) -> Result<Resource<Texture>> {
        unimplemented!("canvas-context.get-current-texture — M18.5")
    }

    fn drop(&mut self, rep: Resource<CanvasContext>) -> Result<()> {
        unimplemented!("[resource-drop]canvas-context — M18.5")
    }
}

// ---- command-encoder -------------------------------------------------

impl HostCommandEncoder for HostState {
    fn begin_render_pass(
        &mut self,
        self_: Resource<CommandEncoder>,
        desc: RenderPassDescriptor,
    ) -> Result<Resource<RenderPassEncoder>> {
        unimplemented!("command-encoder.begin-render-pass — M18.5")
    }

    fn finish(
        &mut self,
        self_: Resource<CommandEncoder>,
    ) -> Result<Resource<CommandBuffer>> {
        unimplemented!("command-encoder.finish — M18.5")
    }

    fn copy_buffer_to_buffer(
        &mut self,
        self_: Resource<CommandEncoder>,
        src: Resource<Buffer>,
        src_offset: u64,
        dst: Resource<Buffer>,
        dst_offset: u64,
        size: u64,
    ) -> Result<()> {
        unimplemented!("command-encoder.copy-buffer-to-buffer — M18.5")
    }

    fn copy_buffer_to_texture(
        &mut self,
        self_: Resource<CommandEncoder>,
        src: TexelCopyBufferInfo,
        dst: TexelCopyTextureInfo,
        copy_size: Extent3d,
    ) -> Result<()> {
        unimplemented!("command-encoder.copy-buffer-to-texture — M18.5")
    }

    fn copy_texture_to_buffer(
        &mut self,
        self_: Resource<CommandEncoder>,
        src: TexelCopyTextureInfo,
        dst: TexelCopyBufferInfo,
        copy_size: Extent3d,
    ) -> Result<()> {
        unimplemented!("command-encoder.copy-texture-to-buffer — M18.5")
    }

    fn begin_compute_pass(
        &mut self,
        self_: Resource<CommandEncoder>,
    ) -> Result<Resource<ComputePassEncoder>> {
        unimplemented!("command-encoder.begin-compute-pass — M18.5")
    }

    fn drop(&mut self, rep: Resource<CommandEncoder>) -> Result<()> {
        unimplemented!("[resource-drop]command-encoder — M18.5")
    }
}

// ---- buffer ----------------------------------------------------------

impl HostBuffer for HostState {
    fn map_async(
        &mut self,
        self_: Resource<Buffer>,
        mode: MapMode,
        offset: u64,
        size: u64,
    ) -> Result<Result<(), GpuError>> {
        unimplemented!("buffer.map-async — M18.5")
    }

    fn get_mapped_range(
        &mut self,
        self_: Resource<Buffer>,
        offset: u64,
        size: u64,
    ) -> Result<Result<Resource<MappedRange>, GpuError>> {
        unimplemented!("buffer.get-mapped-range — M18.5")
    }

    fn unmap(&mut self, self_: Resource<Buffer>) -> Result<()> {
        unimplemented!("buffer.unmap — M18.5")
    }

    fn destroy(&mut self, self_: Resource<Buffer>) -> Result<()> {
        unimplemented!("buffer.destroy — M18.5")
    }

    fn size(&mut self, self_: Resource<Buffer>) -> Result<u64> {
        unimplemented!("buffer.size — M18.5")
    }

    fn usage(&mut self, self_: Resource<Buffer>) -> Result<BufferUsage> {
        unimplemented!("buffer.usage — M18.5")
    }

    fn drop(&mut self, rep: Resource<Buffer>) -> Result<()> {
        unimplemented!("[resource-drop]buffer — M18.5")
    }
}

// ---- mapped-range ----------------------------------------------------

impl HostMappedRange for HostState {
    fn byte_size(&mut self, self_: Resource<MappedRange>) -> Result<u64> {
        unimplemented!("mapped-range.byte-size — M18.5")
    }

    fn read(
        &mut self,
        self_: Resource<MappedRange>,
        offset: u64,
        size: u64,
    ) -> Result<Vec<u8>> {
        unimplemented!("mapped-range.read — M18.5")
    }

    fn write(
        &mut self,
        self_: Resource<MappedRange>,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Result<(), GpuError>> {
        unimplemented!("mapped-range.write — M18.5")
    }

    fn drop(&mut self, rep: Resource<MappedRange>) -> Result<()> {
        unimplemented!("[resource-drop]mapped-range — M18.5")
    }
}

// ---- render-pass-encoder ---------------------------------------------

impl HostRenderPassEncoder for HostState {
    fn set_pipeline(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        pipeline: Resource<RenderPipeline>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-pipeline — M18.5")
    }

    fn draw(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.draw — M18.5")
    }

    fn set_bind_group(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        index: u32,
        group: Resource<BindGroup>,
        dynamic_offsets: Vec<u32>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-bind-group — M18.5")
    }

    fn set_vertex_buffer(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        slot: u32,
        buf: Resource<Buffer>,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-vertex-buffer — M18.5")
    }

    fn set_index_buffer(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        buf: Resource<Buffer>,
        format: IndexFormat,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-index-buffer — M18.5")
    }

    fn draw_indexed(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.draw-indexed — M18.5")
    }

    fn execute_bundles(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        bundles: Vec<Resource<RenderBundle>>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.execute-bundles — M18.5")
    }

    fn end(&mut self, self_: Resource<RenderPassEncoder>) -> Result<()> {
        unimplemented!("render-pass-encoder.end — M18.5")
    }

    fn drop(&mut self, rep: Resource<RenderPassEncoder>) -> Result<()> {
        unimplemented!("[resource-drop]render-pass-encoder — M18.5")
    }
}

// ---- command-buffer --------------------------------------------------

impl HostCommandBuffer for HostState {
    fn drop(&mut self, rep: Resource<CommandBuffer>) -> Result<()> {
        unimplemented!("[resource-drop]command-buffer — M18.5")
    }
}

// ---- texture ---------------------------------------------------------

impl HostTexture for HostState {
    fn create_view(
        &mut self,
        self_: Resource<Texture>,
        desc: Option<TextureViewDescriptor>,
    ) -> Result<Resource<TextureView>> {
        unimplemented!("texture.create-view — M18.5")
    }

    fn destroy(&mut self, self_: Resource<Texture>) -> Result<()> {
        unimplemented!("texture.destroy — M18.5")
    }

    fn size(&mut self, self_: Resource<Texture>) -> Result<Extent3d> {
        unimplemented!("texture.size — M18.5")
    }

    fn format(&mut self, self_: Resource<Texture>) -> Result<TextureFormat> {
        unimplemented!("texture.format — M18.5")
    }

    fn drop(&mut self, rep: Resource<Texture>) -> Result<()> {
        unimplemented!("[resource-drop]texture — M18.5")
    }
}

// ---- texture-view ----------------------------------------------------

impl HostTextureView for HostState {
    fn drop(&mut self, rep: Resource<TextureView>) -> Result<()> {
        unimplemented!("[resource-drop]texture-view — M18.5")
    }
}

// ---- bind-group-layout -----------------------------------------------

impl HostBindGroupLayout for HostState {
    fn drop(&mut self, rep: Resource<BindGroupLayout>) -> Result<()> {
        unimplemented!("[resource-drop]bind-group-layout — M18.5")
    }
}

// ---- bind-group ------------------------------------------------------

impl HostBindGroup for HostState {
    fn drop(&mut self, rep: Resource<BindGroup>) -> Result<()> {
        unimplemented!("[resource-drop]bind-group — M18.5")
    }
}

// ---- sampler ---------------------------------------------------------

impl HostSampler for HostState {
    fn drop(&mut self, rep: Resource<Sampler>) -> Result<()> {
        unimplemented!("[resource-drop]sampler — M18.5")
    }
}

// ---- compute-pipeline ------------------------------------------------

impl HostComputePipeline for HostState {
    fn drop(&mut self, rep: Resource<ComputePipeline>) -> Result<()> {
        unimplemented!("[resource-drop]compute-pipeline — M18.5")
    }
}

// ---- compute-pass-encoder --------------------------------------------

impl HostComputePassEncoder for HostState {
    fn set_pipeline(
        &mut self,
        self_: Resource<ComputePassEncoder>,
        pipeline: Resource<ComputePipeline>,
    ) -> Result<()> {
        unimplemented!("compute-pass-encoder.set-pipeline — M18.5")
    }

    fn set_bind_group(
        &mut self,
        self_: Resource<ComputePassEncoder>,
        index: u32,
        group: Resource<BindGroup>,
        dynamic_offsets: Vec<u32>,
    ) -> Result<()> {
        unimplemented!("compute-pass-encoder.set-bind-group — M18.5")
    }

    fn dispatch_workgroups(
        &mut self,
        self_: Resource<ComputePassEncoder>,
        x: u32,
        y: u32,
        z: u32,
    ) -> Result<()> {
        unimplemented!("compute-pass-encoder.dispatch-workgroups — M18.5")
    }

    fn dispatch_workgroups_indirect(
        &mut self,
        self_: Resource<ComputePassEncoder>,
        indirect_buffer: Resource<Buffer>,
        indirect_offset: u64,
    ) -> Result<()> {
        unimplemented!(
            "compute-pass-encoder.dispatch-workgroups-indirect — M18.5"
        )
    }

    fn end(&mut self, self_: Resource<ComputePassEncoder>) -> Result<()> {
        unimplemented!("compute-pass-encoder.end — M18.5")
    }

    fn drop(&mut self, rep: Resource<ComputePassEncoder>) -> Result<()> {
        unimplemented!("[resource-drop]compute-pass-encoder — M18.5")
    }
}

// ---- render-bundle-encoder -------------------------------------------

impl HostRenderBundleEncoder for HostState {
    fn set_pipeline(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        pipeline: Resource<RenderPipeline>,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.set-pipeline — M18.5")
    }

    fn set_bind_group(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        index: u32,
        group: Resource<BindGroup>,
        dynamic_offsets: Vec<u32>,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.set-bind-group — M18.5")
    }

    fn set_vertex_buffer(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        slot: u32,
        buf: Resource<Buffer>,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.set-vertex-buffer — M18.5")
    }

    fn set_index_buffer(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        buf: Resource<Buffer>,
        format: IndexFormat,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.set-index-buffer — M18.5")
    }

    fn draw(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.draw — M18.5")
    }

    fn draw_indexed(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.draw-indexed — M18.5")
    }

    fn finish(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
    ) -> Result<Resource<RenderBundle>> {
        unimplemented!("render-bundle-encoder.finish — M18.5")
    }

    fn drop(&mut self, rep: Resource<RenderBundleEncoder>) -> Result<()> {
        unimplemented!("[resource-drop]render-bundle-encoder — M18.5")
    }
}

// ---- render-bundle ---------------------------------------------------

impl HostRenderBundle for HostState {
    fn drop(&mut self, rep: Resource<RenderBundle>) -> Result<()> {
        unimplemented!("[resource-drop]render-bundle — M18.5")
    }
}
