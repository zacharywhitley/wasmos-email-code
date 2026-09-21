//! Host-side trait impls for every `resource` declared in
//! `browser:webgpu/gpu@0.8.0`. Tier-1 compute-path methods (M18.5) are
//! implemented against `wgpu` 26; tier-2 render-path methods stay
//! `unimplemented!()` per the M18.5 scope decision (VTK will drive the
//! render fill-in). Every empty-trait resource (ShaderModule,
//! BindGroupLayout, BindGroup, PipelineLayout, ComputePipeline,
//! CommandBuffer, Sampler, Texture, TextureView, RenderPipeline,
//! RenderBundle) only carries a `drop` slot — the resource-table entry
//! is released via Rust RAII when we call `table.delete(...)`, and the
//! wrapped wgpu payload's `Drop` impl frees the underlying GPU
//! resource.
//!
//! Async model: `request-device` and `map-async` are declared
//! synchronous on the WIT (see the file-level `Async model` note in
//! `webgpu.wit`). The host blocks on the wgpu future via
//! `pollster::block_on(...)`, matching the M15.5 decision documented
//! in `docs/milestone-15-api-mapping.md §5.5`.

#![allow(unused_variables)]

use wasmtime::Result;
use wasmtime::component::Resource;

use crate::HostState;
use crate::bindings::browser::webgpu::gpu::{
    Adapter, AdapterInfo, BindGroup, BindGroupDescriptor, BindGroupLayout,
    BindGroupLayoutDescriptor, BindingResource, BindingType, Buffer, BufferDescriptor,
    BufferUsage, CanvasConfiguration, CanvasContext, CommandBuffer, CommandEncoder,
    ComputePassEncoder, ComputePipeline, ComputePipelineDescriptor, Device,
    DeviceDescriptor, Extent3d, GpuError, HostAdapter, HostBindGroup,
    HostBindGroupLayout, HostBuffer, HostCanvasContext, HostCommandBuffer,
    HostCommandEncoder, HostComputePassEncoder, HostComputePipeline, HostDevice,
    HostMappedRange, HostPipelineLayout, HostRenderBundle,
    HostRenderBundleEncoder, HostRenderPassEncoder, HostRenderPipeline,
    HostSampler, HostShaderModule, HostTexture, HostTextureView, IndexFormat,
    Limits, MapMode, MappedRange, PipelineLayout, PipelineLayoutOption,
    AdapterType, BackendType, FeatureName, RenderBundle,
    RenderBundleEncoder, RenderBundleEncoderDescriptor, RenderPassDescriptor,
    RenderPassEncoder, RenderPipeline, RenderPipelineDescriptor, Sampler,
    SamplerDescriptor, ShaderModule, TexelCopyBufferInfo, TexelCopyTextureInfo,
    Texture, TextureDescriptor, TextureFormat, TextureView, TextureViewDescriptor,
    WorkDoneStatus,
};
use crate::handle_table::{
    WgpuBindGroup, WgpuBindGroupLayout, WgpuBuffer, WgpuCommandBuffer,
    WgpuCommandEncoder, WgpuComputePassEncoder, WgpuComputePipeline, WgpuDevice,
    WgpuMappedRange, WgpuPipelineLayout, WgpuShaderModule,
};
use super::convert;

// ---- adapter ---------------------------------------------------------

impl HostAdapter for HostState {
    fn request_device(
        &mut self,
        self_: Resource<Adapter>,
        desc: DeviceDescriptor,
    ) -> Result<Result<Resource<Device>, GpuError>> {
        // Feature-string decoding: browser-wit's `required-features` is
        // `list<string>` (GPUFeatureName spec strings). wgpu ships its
        // own strongly-typed `Features` bitset — for the compute path
        // the empty set is sufficient (VITS + TVM kernels don't need
        // optional features), and cognition's actual driver code hasn't
        // been asking for any. Non-empty required_features surfaces as
        // a validation error until VTK asks for texture-compression.
        if !desc.required_features.is_empty() {
            return Ok(Err(GpuError::Validation(format!(
                "request_device: required-features not yet routed ({:?})",
                desc.required_features
            ))));
        }

        let required_limits = match desc.required_limits {
            None => wgpu::Limits::default(),
            Some(l) => {
                // Start from the wgpu default and overlay the WIT
                // subset. Fields absent from the WIT record stay at
                // wgpu's defaults — matching the browser-wit
                // "minimum-subset" contract.
                let mut lim = wgpu::Limits::default();
                lim.max_texture_dimension_1d = l.max_texture_dimension1d;
                lim.max_texture_dimension_2d = l.max_texture_dimension2d;
                lim.max_texture_dimension_3d = l.max_texture_dimension3d;
                lim.max_texture_array_layers = l.max_texture_array_layers;
                lim.max_bind_groups = l.max_bind_groups;
                lim.max_uniform_buffer_binding_size =
                    u32::try_from(l.max_uniform_buffer_binding_size).unwrap_or(u32::MAX);
                lim.max_storage_buffer_binding_size =
                    u32::try_from(l.max_storage_buffer_binding_size).unwrap_or(u32::MAX);
                lim.max_vertex_buffers = l.max_vertex_buffers;
                lim.max_vertex_attributes = l.max_vertex_attributes;
                lim.max_compute_workgroup_size_x = l.max_compute_workgroup_size_x;
                lim.max_compute_workgroup_size_y = l.max_compute_workgroup_size_y;
                lim.max_compute_workgroup_size_z = l.max_compute_workgroup_size_z;
                lim.max_compute_workgroups_per_dimension =
                    l.max_compute_workgroups_per_dimension;
                lim
            }
        };

        let adapter = self.gpu.table.get(&self_)?;
        let adapter_ref = adapter.inner.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("adapter.request-device: adapter handle empty")
        })?;
        let wgpu_desc = wgpu::DeviceDescriptor {
            label: Some("browser-webgpu-host device"),
            required_features: wgpu::Features::empty(),
            required_limits,
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        };
        let (device, queue) =
            match pollster::block_on(adapter_ref.request_device(&wgpu_desc)) {
                Ok(pair) => pair,
                Err(e) => return Ok(Err(convert::request_device_err(e))),
            };
        let rep = self.gpu.table.push(WgpuDevice {
            device: Some(device),
            queue: Some(queue),
        })?;
        Ok(Ok(rep))
    }

    fn info(&mut self, self_: Resource<Adapter>) -> Result<AdapterInfo> {
        let adapter = self.gpu.table.get(&self_)?;
        let adapter_ref = adapter
            .inner
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("adapter.info: adapter handle empty"))?;
        let info = adapter_ref.get_info();
        // wgpu's AdapterInfo fields don't line up 1:1 with browser-wit's
        // {vendor, architecture, device, description}. Map:
        //   vendor      = numeric vendor id as decimal string
        //   architecture= backend name (vulkan / metal / dx12 / gles)
        //   device      = adapter name
        //   description = driver + driver_info concatenated
        let description = if info.driver_info.is_empty() {
            info.driver.clone()
        } else {
            format!("{} ({})", info.driver, info.driver_info)
        };
        Ok(AdapterInfo {
            vendor: info.vendor.to_string(),
            architecture: format!("{:?}", info.backend).to_lowercase(),
            device: info.name,
            description,
            backend_type: BackendType::Undefined,
            adapter_type: AdapterType::Unknown,
            vendor_id: info.vendor,
            device_id: info.device,
        })
    }

    fn get_info(&mut self, self_: Resource<Adapter>) -> Result<AdapterInfo> {
        self.info(self_)
    }

    fn drop(&mut self, rep: Resource<Adapter>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    /// v0.8: `adapter.limits` — report wgpu's default limits mapped
    /// into the widened WIT record. Stub-quality: doesn't yet probe
    /// the concrete adapter (`adapter.limits()`), which would require
    /// the adapter to actually be requested first; the default set is
    /// safe for the compute-path smoke consumers that don't inspect
    /// the numbers.
    fn get_limits(&mut self, self_: Resource<Adapter>) -> Result<Limits> {
        Ok(limits_from_wgpu_default())
    }

    /// v0.8: `adapter.features` — the concrete set of optional
    /// features the adapter advertises. Stub returns an empty set,
    /// matching the `request_device` path that also rejects any
    /// required-features request.
    fn get_features(&mut self, self_: Resource<Adapter>) -> Result<Vec<FeatureName>> {
        Ok(Vec::new())
    }
}

// ---- widened-limits helper -------------------------------------------
//
// v0.8 widening: browser:webgpu's `limits` record grew from the
// original 13-field VTK subset to all 31 spec fields. Consumers that
// call `adapter.get_limits()` or `device.get_limits()` need a fully
// populated record. Until the host learns to probe the concrete
// adapter/device, seed every field from `wgpu::Limits::default()` —
// safe upper-bound for the compute-path smoke.
fn limits_from_wgpu_default() -> Limits {
    let d = wgpu::Limits::default();
    Limits {
        max_texture_dimension1d: d.max_texture_dimension_1d,
        max_texture_dimension2d: d.max_texture_dimension_2d,
        max_texture_dimension3d: d.max_texture_dimension_3d,
        max_texture_array_layers: d.max_texture_array_layers,
        max_bind_groups: d.max_bind_groups,
        max_uniform_buffer_binding_size: d.max_uniform_buffer_binding_size as u64,
        max_storage_buffer_binding_size: d.max_storage_buffer_binding_size as u64,
        max_vertex_buffers: d.max_vertex_buffers,
        max_vertex_attributes: d.max_vertex_attributes,
        max_compute_workgroup_size_x: d.max_compute_workgroup_size_x,
        max_compute_workgroup_size_y: d.max_compute_workgroup_size_y,
        max_compute_workgroup_size_z: d.max_compute_workgroup_size_z,
        max_compute_workgroups_per_dimension: d.max_compute_workgroups_per_dimension,
        // wgpu 26 doesn't expose max-bind-groups-plus-vertex-buffers as a
        // separate limit; derive a safe upper bound from the two limits
        // it does expose. Matches the spec's default (bind_groups=4 +
        // vertex_buffers=8 = 12, spec default is 24 — take the larger of
        // the derived value and the spec default).
        max_bind_groups_plus_vertex_buffers:
            std::cmp::max(24, d.max_bind_groups + d.max_vertex_buffers),
        max_bindings_per_bind_group: d.max_bindings_per_bind_group,
        max_dynamic_uniform_buffers_per_pipeline_layout:
            d.max_dynamic_uniform_buffers_per_pipeline_layout,
        max_dynamic_storage_buffers_per_pipeline_layout:
            d.max_dynamic_storage_buffers_per_pipeline_layout,
        max_sampled_textures_per_shader_stage: d.max_sampled_textures_per_shader_stage,
        max_samplers_per_shader_stage: d.max_samplers_per_shader_stage,
        max_storage_buffers_per_shader_stage: d.max_storage_buffers_per_shader_stage,
        max_storage_textures_per_shader_stage: d.max_storage_textures_per_shader_stage,
        max_uniform_buffers_per_shader_stage: d.max_uniform_buffers_per_shader_stage,
        min_uniform_buffer_offset_alignment: d.min_uniform_buffer_offset_alignment,
        min_storage_buffer_offset_alignment: d.min_storage_buffer_offset_alignment,
        max_buffer_size: d.max_buffer_size,
        max_vertex_buffer_array_stride: d.max_vertex_buffer_array_stride,
        max_inter_stage_shader_variables: d.max_inter_stage_shader_components,
        max_color_attachments: d.max_color_attachments,
        max_color_attachment_bytes_per_sample: d.max_color_attachment_bytes_per_sample,
        max_compute_workgroup_storage_size: d.max_compute_workgroup_storage_size,
        max_compute_invocations_per_workgroup: d.max_compute_invocations_per_workgroup,
        max_immediate_size: 0,
    }
}

// ---- device ----------------------------------------------------------

impl HostDevice for HostState {
    fn create_shader_module(
        &mut self,
        self_: Resource<Device>,
        wgsl: String,
    ) -> Result<Result<Resource<ShaderModule>, GpuError>> {
        let device = self.gpu.table.get(&self_)?;
        let device_ref = device.device.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.create-shader-module: device empty")
        })?;
        // WGSL compilation errors are surfaced asynchronously via the
        // uncaptured-error scope; here `create_shader_module` returns a
        // module handle synchronously even for invalid WGSL. That
        // matches the JS satisfier, which also returns the module and
        // lets `getCompilationInfo()` / pipeline-create surface the
        // parse error.
        let module = device_ref.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("browser-webgpu-host shader"),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let rep = self
            .gpu
            .table
            .push(WgpuShaderModule { inner: Some(module) })?;
        Ok(Ok(rep))
    }

    fn create_render_pipeline(
        &mut self,
        self_: Resource<Device>,
        desc: RenderPipelineDescriptor,
    ) -> Result<Result<Resource<RenderPipeline>, GpuError>> {
        // Tier-2 render path — stub. VTK will drive the descriptor
        // decode when they land render-pipeline consumers.
        Ok(Err(GpuError::Validation(
            "device.create-render-pipeline: render path not implemented (M18.5 tier-2)".into(),
        )))
    }

    fn create_command_encoder(
        &mut self,
        self_: Resource<Device>,
    ) -> Result<Resource<CommandEncoder>> {
        let device = self.gpu.table.get(&self_)?;
        let device_ref = device.device.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.create-command-encoder: device empty")
        })?;
        let encoder =
            device_ref.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("browser-webgpu-host command encoder"),
            });
        let rep = self.gpu.table.push(WgpuCommandEncoder {
            inner: Some(encoder),
        })?;
        Ok(rep)
    }

    fn get_canvas_context(
        &mut self,
        self_: Resource<Device>,
        selector: String,
    ) -> Result<Option<Resource<CanvasContext>>> {
        // No DOM in the standalone host — matches the JS satisfier's
        // `getCanvasContext` stub, which also returns null (option::none).
        Ok(None)
    }

    fn submit(
        &mut self,
        self_: Resource<Device>,
        buffers: Vec<Resource<CommandBuffer>>,
    ) -> Result<()> {
        // Drain the submitted CommandBuffers' wgpu payload out of the
        // resource table. wgpu's `queue.submit(...)` consumes the
        // `CommandBuffer` value, but the WIT resource handle is
        // released separately by the caller via the `[resource-drop]`
        // path. Take the inner `Option<_>` and leave the wrapper in
        // place so a follow-up drop still finds the handle — the
        // ExecuTorch shim (crates/wasi-dawn-shim) calls submit then
        // wgpuCommandBufferRelease, and deleting the handle here would
        // trip the `unknown handle index` trap on the release.
        let mut wgpu_bufs = Vec::with_capacity(buffers.len());
        for cb_res in buffers {
            let cb_wrap = self.gpu.table.get_mut(&cb_res)?;
            if let Some(cmd) = cb_wrap.inner.take() {
                wgpu_bufs.push(cmd);
            }
        }
        let device = self.gpu.table.get(&self_)?;
        let queue = device
            .queue
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("device.submit: queue empty"))?;
        let _submission = queue.submit(wgpu_bufs);
        Ok(())
    }

    fn dispatch_compute_one(
        &mut self,
        self_: Resource<Device>,
        pipeline: Resource<ComputePipeline>,
        bind_group: Resource<BindGroup>,
        workgroup_count_x: u32,
        workgroup_count_y: u32,
        workgroup_count_z: u32,
    ) -> Result<()> {
        // Fused equivalent of the eight-verb dispatch sequence — see
        // the WIT doc-comment on `device.dispatch-compute-one`. The
        // encoder is created, one compute pass records the dispatch,
        // it's finished, and the resulting cbuf submits — all inside
        // a single host trap so JSPI guests pay one crossing instead
        // of eight.
        let pipeline_wrap = self.gpu.table.get(&pipeline)?;
        let pipeline_ref = pipeline_wrap.inner.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.dispatch-compute-one: pipeline empty")
        })?;
        let pipeline_owned = pipeline_ref.clone();
        let bg_wrap = self.gpu.table.get(&bind_group)?;
        let bg_ref = bg_wrap.inner.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.dispatch-compute-one: bind-group empty")
        })?;
        let bg_owned = bg_ref.clone();
        let device = self.gpu.table.get(&self_)?;
        let device_ref = device.device.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.dispatch-compute-one: device empty")
        })?;
        let queue = device.queue.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.dispatch-compute-one: queue empty")
        })?;
        let mut encoder =
            device_ref.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("browser-webgpu-host fused-dispatch encoder"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("browser-webgpu-host fused-dispatch pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline_owned);
            pass.set_bind_group(0, Some(&bg_owned), &[]);
            pass.dispatch_workgroups(
                workgroup_count_x,
                workgroup_count_y,
                workgroup_count_z,
            );
        }
        let cbuf = encoder.finish();
        let _submission = queue.submit([cbuf]);
        Ok(())
    }

    fn on_submitted_work_done(
        &mut self,
        self_: Resource<Device>,
    ) -> Result<WorkDoneStatus> {
        // wgpu's `queue.on_submitted_work_done(callback)` fires the
        // callback from the poll thread once the queue drains. On
        // native backends, driving that requires `device.poll(Wait)` —
        // do it inline here so the sync-declared WIT surface behaves
        // like JS's `queue.onSubmittedWorkDone()` (blocks until
        // settled).
        let device = self.gpu.table.get(&self_)?;
        let device_ref = device
            .device
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("device.on-submitted-work-done: device empty"))?;
        match device_ref.poll(wgpu::PollType::Wait) {
            Ok(_) => Ok(WorkDoneStatus::Success),
            Err(_) => Ok(WorkDoneStatus::Error),
        }
    }

    fn create_buffer(
        &mut self,
        self_: Resource<Device>,
        desc: BufferDescriptor,
    ) -> Result<Result<Resource<Buffer>, GpuError>> {
        let device = self.gpu.table.get(&self_)?;
        let device_ref = device
            .device
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("device.create-buffer: device empty"))?;
        let usage = convert::to_wgpu_buffer_usage(desc.usage);
        let buffer = device_ref.create_buffer(&wgpu::BufferDescriptor {
            label: Some("browser-webgpu-host buffer"),
            size: desc.size,
            usage,
            mapped_at_creation: desc.mapped_at_creation,
        });
        let rep = self
            .gpu
            .table
            .push(WgpuBuffer { inner: Some(buffer) })?;
        Ok(Ok(rep))
    }

    fn queue_write_buffer(
        &mut self,
        self_: Resource<Device>,
        buf: Resource<Buffer>,
        buffer_offset: u64,
        data: Vec<u8>,
    ) -> Result<()> {
        // Split the borrows: `buf` and `self_` may share the resource
        // table. Pull the queue clone first, then borrow the buffer.
        let buffer_ref = self.gpu.table.get(&buf)?;
        let buffer_ref = buffer_ref.inner.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.queue-write-buffer: buffer empty")
        })?;
        // wgpu's queue.write_buffer takes &Buffer + &[u8] and copies
        // synchronously (queues an internal staging upload); safe to
        // drop `data` after this returns.
        let device = self.gpu.table.get(&self_)?;
        let queue = device.queue.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.queue-write-buffer: queue empty")
        })?;
        queue.write_buffer(buffer_ref, buffer_offset, &data);
        Ok(())
    }

    fn create_bind_group_layout(
        &mut self,
        self_: Resource<Device>,
        desc: BindGroupLayoutDescriptor,
    ) -> Result<Result<Resource<BindGroupLayout>, GpuError>> {
        let device = self.gpu.table.get(&self_)?;
        let device_ref = device.device.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.create-bind-group-layout: device empty")
        })?;
        let mut entries: Vec<wgpu::BindGroupLayoutEntry> =
            Vec::with_capacity(desc.entries.len());
        for entry in desc.entries {
            let visibility = convert::to_wgpu_shader_stages(entry.visibility);
            let ty = match entry.ty {
                BindingType::Buffer(bbl) => wgpu::BindingType::Buffer {
                    ty: convert::to_wgpu_buffer_binding_type(bbl.type_),
                    has_dynamic_offset: bbl.has_dynamic_offset,
                    min_binding_size: bbl.min_binding_size.and_then(std::num::NonZeroU64::new),
                },
                // Sampler / Texture / StorageTexture arms are tier-2
                // render path — refuse until VTK asks for them.
                BindingType::Sampler(_)
                | BindingType::Texture(_)
                | BindingType::StorageTexture(_) => {
                    return Ok(Err(GpuError::Validation(
                        "create-bind-group-layout: sampler/texture bindings not implemented (M18.5 tier-2)"
                            .into(),
                    )));
                }
            };
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: entry.binding,
                visibility,
                ty,
                count: None,
            });
        }
        let layout = device_ref.create_bind_group_layout(
            &wgpu::BindGroupLayoutDescriptor {
                label: Some("browser-webgpu-host bind-group-layout"),
                entries: &entries,
            },
        );
        let rep = self
            .gpu
            .table
            .push(WgpuBindGroupLayout { inner: Some(layout) })?;
        Ok(Ok(rep))
    }

    fn create_bind_group(
        &mut self,
        self_: Resource<Device>,
        desc: BindGroupDescriptor,
    ) -> Result<Result<Resource<BindGroup>, GpuError>> {
        // Collect buffer-binding descriptors up-front. Sampler /
        // texture-view arms in `BindingResource` are tier-2 render path.
        //
        // The wgpu builder takes `&[BindGroupEntry<'_>]` whose
        // `resource: BindingResource<'_>` variants borrow the underlying
        // `&wgpu::Buffer`. We materialize the borrows in a Vec then
        // build BindingResource entries pointing into it, so lifetimes
        // stay tied to the local frame.
        //
        // The layout borrow needs a separate lookup that does *not*
        // alias any of the buffer borrows — hence we resolve layout_rep
        // first, then buffer reps, then finally take borrows.
        enum Slot {
            Buffer { binding: u32, buffer_rep: u32, offset: u64, size: Option<u64> },
        }
        let mut slots = Vec::with_capacity(desc.entries.len());
        for entry in desc.entries {
            match entry.resource {
                BindingResource::Buffer(bb) => {
                    slots.push(Slot::Buffer {
                        binding: entry.binding,
                        buffer_rep: bb.buffer.rep(),
                        offset: bb.offset,
                        size: bb.size,
                    });
                }
                BindingResource::Sampler(_) | BindingResource::TextureView(_) => {
                    return Ok(Err(GpuError::Validation(
                        "create-bind-group: sampler/texture-view bindings not implemented (M18.5 tier-2)"
                            .into(),
                    )));
                }
            }
        }
        let layout_rep = desc.layout.rep();

        // First resolve the layout + device to satisfy the mutable-
        // borrow-once discipline on `table`. `get` on an owned-handle
        // rep is fine because Resource<T> keys are just u32 wrappers.
        // We borrow the table read-only for the duration of this call.
        let table = &self.gpu.table;
        let device_wrap = table.get(&self_)?;
        let device_ref = device_wrap.device.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.create-bind-group: device empty")
        })?;
        let layout_wrap = table
            .get(&Resource::<BindGroupLayout>::new_borrow(layout_rep))?;
        let layout_ref = layout_wrap.inner.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.create-bind-group: layout empty")
        })?;
        // Buffer borrows are stable while `table` is borrowed
        // immutably: each `WgpuBuffer::inner` is an Option<Buffer>
        // pinned inside the resource table's arena.
        let mut buffer_refs: Vec<&wgpu::Buffer> = Vec::with_capacity(slots.len());
        for slot in &slots {
            match slot {
                Slot::Buffer { buffer_rep, .. } => {
                    let bwrap = table
                        .get(&Resource::<Buffer>::new_borrow(*buffer_rep))?;
                    let buf_ref = bwrap.inner.as_ref().ok_or_else(|| {
                        wasmtime::Error::msg("device.create-bind-group: buffer empty")
                    })?;
                    buffer_refs.push(buf_ref);
                }
            }
        }

        let mut entries = Vec::with_capacity(slots.len());
        for (idx, slot) in slots.iter().enumerate() {
            match slot {
                Slot::Buffer { binding, offset, size, .. } => {
                    entries.push(wgpu::BindGroupEntry {
                        binding: *binding,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: buffer_refs[idx],
                            offset: *offset,
                            size: size.and_then(wgpu::BufferSize::new),
                        }),
                    });
                }
            }
        }
        let group = device_ref.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("browser-webgpu-host bind-group"),
            layout: layout_ref,
            entries: &entries,
        });
        drop(buffer_refs);
        drop(entries);
        // The read-only borrow ends here; take a mutable borrow to push.
        let rep = self
            .gpu
            .table
            .push(WgpuBindGroup { inner: Some(group) })?;
        Ok(Ok(rep))
    }

    fn create_pipeline_layout(
        &mut self,
        self_: Resource<Device>,
        layouts: Vec<Resource<BindGroupLayout>>,
    ) -> Result<Result<Resource<PipelineLayout>, GpuError>> {
        // Resolve reps first, then borrow — same borrow-discipline
        // dance as `create_bind_group`.
        let reps: Vec<u32> = layouts.iter().map(|r| r.rep()).collect();
        let table = &self.gpu.table;
        let device_wrap = table.get(&self_)?;
        let device_ref = device_wrap.device.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.create-pipeline-layout: device empty")
        })?;
        let mut layout_refs: Vec<&wgpu::BindGroupLayout> = Vec::with_capacity(reps.len());
        for rep in &reps {
            let lw = table.get(&Resource::<BindGroupLayout>::new_borrow(*rep))?;
            let lr = lw.inner.as_ref().ok_or_else(|| {
                wasmtime::Error::msg("device.create-pipeline-layout: layout empty")
            })?;
            layout_refs.push(lr);
        }
        let pipeline_layout =
            device_ref.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("browser-webgpu-host pipeline-layout"),
                bind_group_layouts: &layout_refs,
                push_constant_ranges: &[],
            });
        drop(layout_refs);
        let rep = self.gpu.table.push(WgpuPipelineLayout {
            inner: Some(pipeline_layout),
        })?;
        Ok(Ok(rep))
    }

    fn create_texture(
        &mut self,
        self_: Resource<Device>,
        desc: TextureDescriptor,
    ) -> Result<Result<Resource<Texture>, GpuError>> {
        Ok(Err(GpuError::Validation(
            "device.create-texture: render path not implemented (M18.5 tier-2)".into(),
        )))
    }

    fn create_sampler(
        &mut self,
        self_: Resource<Device>,
        desc: SamplerDescriptor,
    ) -> Result<Result<Resource<Sampler>, GpuError>> {
        Ok(Err(GpuError::Validation(
            "device.create-sampler: render path not implemented (M18.5 tier-2)".into(),
        )))
    }

    fn create_compute_pipeline(
        &mut self,
        self_: Resource<Device>,
        desc: ComputePipelineDescriptor,
    ) -> Result<Result<Resource<ComputePipeline>, GpuError>> {
        // Resolve reps + entry-point string first.
        let module_rep = desc.compute.module.rep();
        let entry_point = desc.compute.entry_point;
        let layout_rep = match desc.layout {
            PipelineLayoutOption::Auto => None,
            PipelineLayoutOption::Explicit(pl) => Some(pl.rep()),
        };

        let table = &self.gpu.table;
        let device_wrap = table.get(&self_)?;
        let device_ref = device_wrap.device.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.create-compute-pipeline: device empty")
        })?;
        let module_wrap =
            table.get(&Resource::<ShaderModule>::new_borrow(module_rep))?;
        let module_ref = module_wrap.inner.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("device.create-compute-pipeline: module empty")
        })?;

        // Borrow layout via a temporary Option<&BindGroupLayout-parent>.
        let layout_wrap_opt = match layout_rep {
            Some(r) => Some(table.get(&Resource::<PipelineLayout>::new_borrow(r))?),
            None => None,
        };
        let layout_ref: Option<&wgpu::PipelineLayout> = match &layout_wrap_opt {
            Some(w) => Some(w.inner.as_ref().ok_or_else(|| {
                wasmtime::Error::msg("device.create-compute-pipeline: layout empty")
            })?),
            None => None,
        };

        let pipeline =
            device_ref.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("browser-webgpu-host compute-pipeline"),
                layout: layout_ref,
                module: module_ref,
                entry_point: Some(entry_point.as_str()),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
        let rep = self.gpu.table.push(WgpuComputePipeline {
            inner: Some(pipeline),
        })?;
        Ok(Ok(rep))
    }

    fn create_render_bundle_encoder(
        &mut self,
        self_: Resource<Device>,
        desc: RenderBundleEncoderDescriptor,
    ) -> Result<Result<Resource<RenderBundleEncoder>, GpuError>> {
        Ok(Err(GpuError::Validation(
            "device.create-render-bundle-encoder: render path not implemented (M18.5 tier-2)".into(),
        )))
    }

    fn drop(&mut self, rep: Resource<Device>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    /// v0.8: `device.limits`. Stub-quality — returns wgpu's default
    /// limit set rather than probing the concrete device. The
    /// compute-path smoke doesn't inspect these values.
    fn get_limits(&mut self, self_: Resource<Device>) -> Result<Limits> {
        Ok(limits_from_wgpu_default())
    }

    /// v0.9: `device.queue.writeTexture` — render path, not exercised by
    /// the compute-path smoke. Trap stub.
    fn queue_write_texture(
        &mut self,
        _self_: Resource<Device>,
        _destination: TexelCopyTextureInfo,
        _data: Vec<u8>,
        _data_layout_offset: u64,
        _data_layout_bytes_per_row: Option<u32>,
        _data_layout_rows_per_image: Option<u32>,
        _write_size: Extent3d,
    ) -> Result<()> {
        Err(wasmtime::Error::msg(
            "device.queue-write-texture: render path not implemented (M18.5 tier-2)",
        ))
    }

    fn set_label(&mut self, _self_: Resource<Device>, _label: String) -> Result<()> {
        Ok(())
    }

    fn set_queue_label(&mut self, _self_: Resource<Device>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- shader-module ---------------------------------------------------

impl HostShaderModule for HostState {
    fn drop(&mut self, rep: Resource<ShaderModule>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<ShaderModule>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- render-pipeline -------------------------------------------------

impl HostRenderPipeline for HostState {
    fn drop(&mut self, rep: Resource<RenderPipeline>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<RenderPipeline>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- pipeline-layout -------------------------------------------------

impl HostPipelineLayout for HostState {
    fn drop(&mut self, rep: Resource<PipelineLayout>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<PipelineLayout>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- canvas-context --------------------------------------------------

impl HostCanvasContext for HostState {
    fn configure(
        &mut self,
        self_: Resource<CanvasContext>,
        config: CanvasConfiguration,
    ) -> Result<()> {
        unimplemented!("canvas-context.configure — M18.5 tier-2 (render path)")
    }

    fn get_current_texture(
        &mut self,
        self_: Resource<CanvasContext>,
    ) -> Result<Resource<Texture>> {
        unimplemented!("canvas-context.get-current-texture — M18.5 tier-2 (render path)")
    }

    fn drop(&mut self, rep: Resource<CanvasContext>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }
}

// ---- command-encoder -------------------------------------------------

impl HostCommandEncoder for HostState {
    fn begin_render_pass(
        &mut self,
        self_: Resource<CommandEncoder>,
        desc: RenderPassDescriptor,
    ) -> Result<Resource<RenderPassEncoder>> {
        unimplemented!("command-encoder.begin-render-pass — M18.5 tier-2 (render path)")
    }

    fn finish(
        &mut self,
        self_: Resource<CommandEncoder>,
    ) -> Result<Resource<CommandBuffer>> {
        // wgpu's CommandEncoder::finish consumes the encoder — take
        // the wrapped Option<_> value out so subsequent operations on
        // the same encoder handle observe a "None" and fail cleanly.
        let encoder_wrap = self.gpu.table.get_mut(&self_)?;
        let encoder = encoder_wrap.inner.take().ok_or_else(|| {
            wasmtime::Error::msg("command-encoder.finish: encoder already consumed")
        })?;
        let cb = encoder.finish();
        let rep = self
            .gpu
            .table
            .push(WgpuCommandBuffer { inner: Some(cb) })?;
        Ok(rep)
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
        let src_rep = src.rep();
        let dst_rep = dst.rep();

        // Read-only borrows of the two buffers first.
        let (src_buf_ptr, dst_buf_ptr): (*const wgpu::Buffer, *const wgpu::Buffer) = {
            let src_wrap = self.gpu.table.get(&Resource::<Buffer>::new_borrow(src_rep))?;
            let src_buf = src_wrap.inner.as_ref().ok_or_else(|| {
                wasmtime::Error::msg("command-encoder.copy-buffer-to-buffer: src empty")
            })?;
            let dst_wrap = self.gpu.table.get(&Resource::<Buffer>::new_borrow(dst_rep))?;
            let dst_buf = dst_wrap.inner.as_ref().ok_or_else(|| {
                wasmtime::Error::msg("command-encoder.copy-buffer-to-buffer: dst empty")
            })?;
            (src_buf as *const _, dst_buf as *const _)
        };
        // Now take the encoder mutably. SAFETY: the pointers above
        // reference wgpu Buffers stored in the resource table's arena;
        // those aren't moved by pushing/popping unrelated entries and
        // we don't drop the source rows within this method. Reborrow
        // read-only as `&wgpu::Buffer` before the encoder call to
        // enforce the aliasing rule at the call site.
        let encoder_wrap = self.gpu.table.get_mut(&self_)?;
        let encoder = encoder_wrap.inner.as_mut().ok_or_else(|| {
            wasmtime::Error::msg("command-encoder.copy-buffer-to-buffer: encoder consumed")
        })?;
        let src_ref = unsafe { &*src_buf_ptr };
        let dst_ref = unsafe { &*dst_buf_ptr };
        encoder.copy_buffer_to_buffer(src_ref, src_offset, dst_ref, dst_offset, Some(size));
        Ok(())
    }

    fn copy_buffer_to_texture(
        &mut self,
        self_: Resource<CommandEncoder>,
        src: TexelCopyBufferInfo,
        dst: TexelCopyTextureInfo,
        copy_size: Extent3d,
    ) -> Result<()> {
        // Cross-cutting texture path — tier-2 render.
        unimplemented!("command-encoder.copy-buffer-to-texture — M18.5 tier-2 (texture path)")
    }

    fn copy_texture_to_buffer(
        &mut self,
        self_: Resource<CommandEncoder>,
        src: TexelCopyTextureInfo,
        dst: TexelCopyBufferInfo,
        copy_size: Extent3d,
    ) -> Result<()> {
        unimplemented!("command-encoder.copy-texture-to-buffer — M18.5 tier-2 (texture path)")
    }

    fn begin_compute_pass(
        &mut self,
        self_: Resource<CommandEncoder>,
    ) -> Result<Resource<ComputePassEncoder>> {
        // wgpu's ComputePass borrows the encoder for its lifetime;
        // `forget_lifetime()` (wgpu 22+) drops the borrow so the pass
        // can live in the resource table as `'static`. Callers must
        // finish (`.end()`) the pass before touching the encoder again;
        // a violation raises a wgpu runtime error.
        let encoder_wrap = self.gpu.table.get_mut(&self_)?;
        let encoder = encoder_wrap.inner.as_mut().ok_or_else(|| {
            wasmtime::Error::msg("command-encoder.begin-compute-pass: encoder consumed")
        })?;
        let pass = encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("browser-webgpu-host compute-pass"),
                timestamp_writes: None,
            })
            .forget_lifetime();
        let rep = self.gpu.table.push(WgpuComputePassEncoder {
            inner: Some(pass),
        })?;
        Ok(rep)
    }

    fn drop(&mut self, rep: Resource<CommandEncoder>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn push_debug_group(&mut self, _self_: Resource<CommandEncoder>, _group_label: String) -> Result<()> {
        Ok(())
    }

    fn pop_debug_group(&mut self, _self_: Resource<CommandEncoder>) -> Result<()> {
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<CommandEncoder>, _label: String) -> Result<()> {
        Ok(())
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
        // wgpu maps are asynchronous: `buffer.map_async(mode, range, cb)`
        // registers a callback, and completion requires the host to
        // drive the device via `device.poll(Wait)`. Since browser-wit
        // declares this WIT method synchronous (spec footnote in
        // `webgpu.wit`) we block until the callback fires. Use a
        // one-shot channel to bridge the callback → sync return.
        //
        // Wrap the buffer lookup in a scope so its borrow ends before
        // we grab the instance for polling.
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), wgpu::BufferAsyncError>>();
        {
            let buffer_wrap = self.gpu.table.get(&self_)?;
            let buffer = buffer_wrap.inner.as_ref().ok_or_else(|| {
                wasmtime::Error::msg("buffer.map-async: buffer empty")
            })?;
            let slice = buffer.slice(offset..offset + size);
            slice.map_async(convert::to_wgpu_map_mode(mode), move |res| {
                let _ = tx.send(res);
            });
        }
        // Drive the instance so the map callback fires. `poll_all(true)`
        // blocks until every device has caught up on its pending work,
        // including the map operation we just enqueued.
        let instance = self.gpu.instance_or_init().clone();
        let _ = instance.poll_all(true);
        match rx.recv() {
            Ok(Ok(())) => Ok(Ok(())),
            Ok(Err(e)) => Ok(Err(GpuError::Validation(format!(
                "buffer.map-async failed: {e}"
            )))),
            Err(e) => Ok(Err(GpuError::Other(format!(
                "buffer.map-async channel error: {e}"
            )))),
        }
    }

    fn get_mapped_range(
        &mut self,
        self_: Resource<Buffer>,
        offset: u64,
        size: u64,
    ) -> Result<Result<Resource<MappedRange>, GpuError>> {
        // Validate the range against buffer size; wgpu would panic on
        // OOB slice bounds. We *don't* materialize the wgpu BufferView
        // here — it borrows the buffer and we can't cross the resource
        // table with a lifetime. Read/write re-derive views on demand
        // (safe under wgpu's contract: multiple non-overlapping views
        // of a mapped range are allowed).
        let buffer_rep = self_.rep();
        let buffer_wrap = self.gpu.table.get(&self_)?;
        let buffer = buffer_wrap.inner.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("buffer.get-mapped-range: buffer empty")
        })?;
        let buf_size = buffer.size();
        if offset.checked_add(size).map(|s| s > buf_size).unwrap_or(true) {
            return Ok(Err(GpuError::Validation(format!(
                "buffer.get-mapped-range: [{offset}, {}) out of range [0, {buf_size})",
                offset + size
            ))));
        }
        let rep = self.gpu.table.push(WgpuMappedRange {
            buffer_rep,
            offset,
            size,
        })?;
        Ok(Ok(rep))
    }

    fn unmap(&mut self, self_: Resource<Buffer>) -> Result<()> {
        let buffer_wrap = self.gpu.table.get(&self_)?;
        let buffer = buffer_wrap
            .inner
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("buffer.unmap: buffer empty"))?;
        buffer.unmap();
        Ok(())
    }

    fn destroy(&mut self, self_: Resource<Buffer>) -> Result<()> {
        let buffer_wrap = self.gpu.table.get(&self_)?;
        let buffer = buffer_wrap
            .inner
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("buffer.destroy: buffer empty"))?;
        buffer.destroy();
        Ok(())
    }

    fn size(&mut self, self_: Resource<Buffer>) -> Result<u64> {
        let buffer_wrap = self.gpu.table.get(&self_)?;
        let buffer = buffer_wrap
            .inner
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("buffer.size: buffer empty"))?;
        Ok(buffer.size())
    }

    fn usage(&mut self, self_: Resource<Buffer>) -> Result<BufferUsage> {
        let buffer_wrap = self.gpu.table.get(&self_)?;
        let buffer = buffer_wrap
            .inner
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("buffer.usage: buffer empty"))?;
        Ok(convert::to_wit_buffer_usage(buffer.usage()))
    }

    fn drop(&mut self, rep: Resource<Buffer>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<Buffer>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- mapped-range ----------------------------------------------------

impl HostMappedRange for HostState {
    fn byte_size(&mut self, self_: Resource<MappedRange>) -> Result<u64> {
        let mr = self.gpu.table.get(&self_)?;
        Ok(mr.size)
    }

    fn read(
        &mut self,
        self_: Resource<MappedRange>,
        offset: u64,
        size: u64,
    ) -> Result<Vec<u8>> {
        let mr = self.gpu.table.get(&self_)?;
        let mr_offset = mr.offset;
        let mr_size = mr.size;
        let buffer_rep = mr.buffer_rep;
        // Range is relative to the mapped-range's start (not the
        // buffer's start) — mirrors the JS satisfier + the WIT doc
        // comment. `offset + size` must fit inside the range.
        if offset.checked_add(size).map(|s| s > mr_size).unwrap_or(true) {
            // mapped-range.read has no result wrapper (per M15.4 handoff
            // note #8); a range failure surfaces as a component-model
            // trap.
            return Err(wasmtime::Error::msg(format!(
                "mapped-range.read: [{offset}, {}) out of range [0, {mr_size})",
                offset + size
            )));
        }
        let abs_offset = mr_offset + offset;
        let buffer_wrap = self
            .gpu
            .table
            .get(&Resource::<Buffer>::new_borrow(buffer_rep))?;
        let buffer = buffer_wrap.inner.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("mapped-range.read: buffer empty")
        })?;
        let slice = buffer.slice(abs_offset..abs_offset + size);
        let view = slice.get_mapped_range();
        Ok(view.to_vec())
    }

    fn write(
        &mut self,
        self_: Resource<MappedRange>,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Result<(), GpuError>> {
        let mr = self.gpu.table.get(&self_)?;
        let mr_offset = mr.offset;
        let mr_size = mr.size;
        let buffer_rep = mr.buffer_rep;
        let write_len = data.len() as u64;
        if offset.checked_add(write_len).map(|s| s > mr_size).unwrap_or(true) {
            return Ok(Err(GpuError::Validation(format!(
                "mapped-range.write: [{offset}, {}) out of range [0, {mr_size})",
                offset + write_len
            ))));
        }
        let abs_offset = mr_offset + offset;
        let buffer_wrap = self
            .gpu
            .table
            .get(&Resource::<Buffer>::new_borrow(buffer_rep))?;
        let buffer = buffer_wrap.inner.as_ref().ok_or_else(|| {
            wasmtime::Error::msg("mapped-range.write: buffer empty")
        })?;
        let slice = buffer.slice(abs_offset..abs_offset + write_len);
        let mut view = slice.get_mapped_range_mut();
        view.copy_from_slice(&data);
        Ok(Ok(()))
    }

    fn drop(&mut self, rep: Resource<MappedRange>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }
}

// ---- render-pass-encoder ---------------------------------------------

impl HostRenderPassEncoder for HostState {
    fn set_pipeline(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        pipeline: Resource<RenderPipeline>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-pipeline — M18.5 tier-2 (render path)")
    }

    fn draw(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.draw — M18.5 tier-2 (render path)")
    }

    fn set_bind_group(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        index: u32,
        group: Resource<BindGroup>,
        dynamic_offsets: Vec<u32>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-bind-group — M18.5 tier-2 (render path)")
    }

    fn set_vertex_buffer(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        slot: u32,
        buf: Resource<Buffer>,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-vertex-buffer — M18.5 tier-2 (render path)")
    }

    fn set_index_buffer(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        buf: Resource<Buffer>,
        format: IndexFormat,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-index-buffer — M18.5 tier-2 (render path)")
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
        unimplemented!("render-pass-encoder.draw-indexed — M18.5 tier-2 (render path)")
    }

    fn execute_bundles(
        &mut self,
        self_: Resource<RenderPassEncoder>,
        bundles: Vec<Resource<RenderBundle>>,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.execute-bundles — M18.5 tier-2 (render path)")
    }

    fn end(&mut self, self_: Resource<RenderPassEncoder>) -> Result<()> {
        unimplemented!("render-pass-encoder.end — M18.5 tier-2 (render path)")
    }

    fn drop(&mut self, rep: Resource<RenderPassEncoder>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_viewport(
        &mut self,
        _self_: Resource<RenderPassEncoder>,
        _x: f32, _y: f32, _width: f32, _height: f32,
        _min_depth: f32, _max_depth: f32,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-viewport — M18.5 tier-2 (render path)")
    }

    fn set_scissor_rect(
        &mut self,
        _self_: Resource<RenderPassEncoder>,
        _x: u32, _y: u32, _width: u32, _height: u32,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-scissor-rect — M18.5 tier-2 (render path)")
    }

    fn set_blend_constant(
        &mut self,
        _self_: Resource<RenderPassEncoder>,
        _color: crate::bindings::browser::webgpu::gpu::Color,
    ) -> Result<()> {
        unimplemented!("render-pass-encoder.set-blend-constant — M18.5 tier-2 (render path)")
    }

    fn push_debug_group(&mut self, _self_: Resource<RenderPassEncoder>, _group_label: String) -> Result<()> {
        Ok(())
    }

    fn pop_debug_group(&mut self, _self_: Resource<RenderPassEncoder>) -> Result<()> {
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<RenderPassEncoder>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- command-buffer --------------------------------------------------

impl HostCommandBuffer for HostState {
    fn drop(&mut self, rep: Resource<CommandBuffer>) -> Result<()> {
        // Tolerant drop: WebGPU spec + wgpu both consume a
        // CommandBuffer via `queue.submit(...)`, but the ExecuTorch
        // wasi-dawn-shim (crates/wasi-dawn-shim/src/webgpu_impl.c
        // ~L1421) still calls `[resource-drop]command-buffer` on the
        // wit handle inside its own `wgpuCommandBufferRelease` — even
        // after submit. Under canonical ABI's `list<own<...>>` lift,
        // wasmtime may have already removed the handle by the time we
        // land here. Treat a missing entry as a benign double-release,
        // not a trap, so the compute-path smoke can finish. This
        // preserves the entry-cleanup contract for the well-behaved
        // caller: if the handle IS present, we still delete it.
        let _ = self.gpu.table.delete(rep);
        Ok(())
    }
}

// ---- texture ---------------------------------------------------------

impl HostTexture for HostState {
    fn create_view(
        &mut self,
        self_: Resource<Texture>,
        desc: Option<TextureViewDescriptor>,
    ) -> Result<Resource<TextureView>> {
        unimplemented!("texture.create-view — M18.5 tier-2 (texture path)")
    }

    fn destroy(&mut self, self_: Resource<Texture>) -> Result<()> {
        unimplemented!("texture.destroy — M18.5 tier-2 (texture path)")
    }

    fn size(&mut self, self_: Resource<Texture>) -> Result<Extent3d> {
        unimplemented!("texture.size — M18.5 tier-2 (texture path)")
    }

    fn format(&mut self, self_: Resource<Texture>) -> Result<TextureFormat> {
        unimplemented!("texture.format — M18.5 tier-2 (texture path)")
    }

    fn drop(&mut self, rep: Resource<Texture>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<Texture>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- texture-view ----------------------------------------------------

impl HostTextureView for HostState {
    fn drop(&mut self, rep: Resource<TextureView>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<TextureView>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- bind-group-layout -----------------------------------------------

impl HostBindGroupLayout for HostState {
    fn drop(&mut self, rep: Resource<BindGroupLayout>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<BindGroupLayout>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- bind-group ------------------------------------------------------

impl HostBindGroup for HostState {
    fn drop(&mut self, rep: Resource<BindGroup>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<BindGroup>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- sampler ---------------------------------------------------------

impl HostSampler for HostState {
    fn drop(&mut self, rep: Resource<Sampler>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<Sampler>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- compute-pipeline ------------------------------------------------

impl HostComputePipeline for HostState {
    fn drop(&mut self, rep: Resource<ComputePipeline>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<ComputePipeline>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- compute-pass-encoder --------------------------------------------

impl HostComputePassEncoder for HostState {
    fn set_pipeline(
        &mut self,
        self_: Resource<ComputePassEncoder>,
        pipeline: Resource<ComputePipeline>,
    ) -> Result<()> {
        let pipeline_rep = pipeline.rep();
        // Read the pipeline pointer while we hold a read borrow, then
        // take a mutable borrow of the pass. SAFETY: same aliasing
        // argument as `copy-buffer-to-buffer` — the wgpu payload lives
        // in the ResourceTable arena, we hold no mutable references to
        // it in this method, and no reallocation happens between the
        // read and the mutating call.
        let pipeline_ptr: *const wgpu::ComputePipeline = {
            let pwrap = self
                .gpu
                .table
                .get(&Resource::<ComputePipeline>::new_borrow(pipeline_rep))?;
            let p = pwrap.inner.as_ref().ok_or_else(|| {
                wasmtime::Error::msg("compute-pass-encoder.set-pipeline: pipeline empty")
            })?;
            p as *const _
        };
        let pass_wrap = self.gpu.table.get_mut(&self_)?;
        let pass = pass_wrap.inner.as_mut().ok_or_else(|| {
            wasmtime::Error::msg("compute-pass-encoder.set-pipeline: pass ended")
        })?;
        pass.set_pipeline(unsafe { &*pipeline_ptr });
        Ok(())
    }

    fn set_bind_group(
        &mut self,
        self_: Resource<ComputePassEncoder>,
        index: u32,
        group: Resource<BindGroup>,
        dynamic_offsets: Vec<u32>,
    ) -> Result<()> {
        let group_rep = group.rep();
        let group_ptr: *const wgpu::BindGroup = {
            let gwrap = self
                .gpu
                .table
                .get(&Resource::<BindGroup>::new_borrow(group_rep))?;
            let g = gwrap.inner.as_ref().ok_or_else(|| {
                wasmtime::Error::msg("compute-pass-encoder.set-bind-group: group empty")
            })?;
            g as *const _
        };
        let pass_wrap = self.gpu.table.get_mut(&self_)?;
        let pass = pass_wrap.inner.as_mut().ok_or_else(|| {
            wasmtime::Error::msg("compute-pass-encoder.set-bind-group: pass ended")
        })?;
        pass.set_bind_group(index, Some(unsafe { &*group_ptr }), &dynamic_offsets);
        Ok(())
    }

    fn dispatch_workgroups(
        &mut self,
        self_: Resource<ComputePassEncoder>,
        x: u32,
        y: u32,
        z: u32,
    ) -> Result<()> {
        let pass_wrap = self.gpu.table.get_mut(&self_)?;
        let pass = pass_wrap.inner.as_mut().ok_or_else(|| {
            wasmtime::Error::msg("compute-pass-encoder.dispatch-workgroups: pass ended")
        })?;
        pass.dispatch_workgroups(x, y, z);
        Ok(())
    }

    fn dispatch_workgroups_indirect(
        &mut self,
        self_: Resource<ComputePassEncoder>,
        indirect_buffer: Resource<Buffer>,
        indirect_offset: u64,
    ) -> Result<()> {
        let buffer_rep = indirect_buffer.rep();
        let buffer_ptr: *const wgpu::Buffer = {
            let bwrap = self
                .gpu
                .table
                .get(&Resource::<Buffer>::new_borrow(buffer_rep))?;
            let b = bwrap.inner.as_ref().ok_or_else(|| {
                wasmtime::Error::msg(
                    "compute-pass-encoder.dispatch-workgroups-indirect: buffer empty"
                )
            })?;
            b as *const _
        };
        let pass_wrap = self.gpu.table.get_mut(&self_)?;
        let pass = pass_wrap.inner.as_mut().ok_or_else(|| {
            wasmtime::Error::msg(
                "compute-pass-encoder.dispatch-workgroups-indirect: pass ended"
            )
        })?;
        pass.dispatch_workgroups_indirect(unsafe { &*buffer_ptr }, indirect_offset);
        Ok(())
    }

    fn end(&mut self, self_: Resource<ComputePassEncoder>) -> Result<()> {
        // wgpu 26 has no `ComputePass::end()`: dropping the pass ends
        // it and returns the borrow on its parent encoder. Take the
        // wrapped value so subsequent operations on this handle trap
        // cleanly (`inner.as_mut()` will yield None).
        let pass_wrap = self.gpu.table.get_mut(&self_)?;
        let pass = pass_wrap.inner.take().ok_or_else(|| {
            wasmtime::Error::msg("compute-pass-encoder.end: pass already ended")
        })?;
        drop(pass);
        Ok(())
    }

    fn drop(&mut self, rep: Resource<ComputePassEncoder>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }
}

// ---- render-bundle-encoder -------------------------------------------

impl HostRenderBundleEncoder for HostState {
    fn set_pipeline(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        pipeline: Resource<RenderPipeline>,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.set-pipeline — M18.5 tier-2 (render path)")
    }

    fn set_bind_group(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        index: u32,
        group: Resource<BindGroup>,
        dynamic_offsets: Vec<u32>,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.set-bind-group — M18.5 tier-2 (render path)")
    }

    fn set_vertex_buffer(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        slot: u32,
        buf: Resource<Buffer>,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.set-vertex-buffer — M18.5 tier-2 (render path)")
    }

    fn set_index_buffer(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        buf: Resource<Buffer>,
        format: IndexFormat,
        offset: Option<u64>,
        size: Option<u64>,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.set-index-buffer — M18.5 tier-2 (render path)")
    }

    fn draw(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<()> {
        unimplemented!("render-bundle-encoder.draw — M18.5 tier-2 (render path)")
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
        unimplemented!("render-bundle-encoder.draw-indexed — M18.5 tier-2 (render path)")
    }

    fn finish(
        &mut self,
        self_: Resource<RenderBundleEncoder>,
    ) -> Result<Resource<RenderBundle>> {
        unimplemented!("render-bundle-encoder.finish — M18.5 tier-2 (render path)")
    }

    fn drop(&mut self, rep: Resource<RenderBundleEncoder>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }

    fn push_debug_group(&mut self, _self_: Resource<RenderBundleEncoder>, _group_label: String) -> Result<()> {
        Ok(())
    }

    fn pop_debug_group(&mut self, _self_: Resource<RenderBundleEncoder>) -> Result<()> {
        Ok(())
    }

    fn set_label(&mut self, _self_: Resource<RenderBundleEncoder>, _label: String) -> Result<()> {
        Ok(())
    }
}

// ---- render-bundle ---------------------------------------------------

impl HostRenderBundle for HostState {
    fn drop(&mut self, rep: Resource<RenderBundle>) -> Result<()> {
        let _ = self.gpu.table.delete(rep)?;
        Ok(())
    }
}
