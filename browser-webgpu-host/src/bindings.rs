//! wasmtime host bindings for `browser:webgpu@0.8.0`.
//!
//! Generated at compile time by the `wasmtime::component::bindgen!`
//! macro. Both the WIT source (`wit/deps/browser-webgpu/webgpu.wit`,
//! symlinked to the browser-wit root) and the companion import world
//! (`wit/world.wit`) are inputs.
//!
//! The `with` map plumbs the WIT resource names to the wgpu-backed
//! wrapper types defined in [`crate::handle_table`]. Every trait
//! method the macro generates therefore takes a
//! `Resource<crate::handle_table::Wgpu*>` handle, and the crate's
//! implementation surface (in [`crate::impls`]) can operate on wgpu
//! objects directly.

wasmtime::component::bindgen!({
    path: "wit",
    world: "linker",
    with: {
        // Path shape follows wasmtime's convention:
        //   "<pkg-namespace>:<pkg-name>/<interface>.<resource>"
        // The dot separates the interface (`gpu`) from the resource
        // (`adapter`, `device`, ...). Compare wasmtime-wasi's
        // `"wasi:filesystem/types.descriptor"`.
        "browser:webgpu/gpu.adapter":               crate::handle_table::WgpuAdapter,
        "browser:webgpu/gpu.device":                crate::handle_table::WgpuDevice,
        "browser:webgpu/gpu.shader-module":         crate::handle_table::WgpuShaderModule,
        "browser:webgpu/gpu.render-pipeline":       crate::handle_table::WgpuRenderPipeline,
        "browser:webgpu/gpu.pipeline-layout":       crate::handle_table::WgpuPipelineLayout,
        "browser:webgpu/gpu.canvas-context":        crate::handle_table::WgpuCanvasContext,
        "browser:webgpu/gpu.command-encoder":       crate::handle_table::WgpuCommandEncoder,
        "browser:webgpu/gpu.render-pass-encoder":   crate::handle_table::WgpuRenderPassEncoder,
        "browser:webgpu/gpu.command-buffer":        crate::handle_table::WgpuCommandBuffer,
        "browser:webgpu/gpu.buffer":                crate::handle_table::WgpuBuffer,
        "browser:webgpu/gpu.mapped-range":          crate::handle_table::WgpuMappedRange,
        "browser:webgpu/gpu.texture":               crate::handle_table::WgpuTexture,
        "browser:webgpu/gpu.texture-view":          crate::handle_table::WgpuTextureView,
        "browser:webgpu/gpu.bind-group-layout":     crate::handle_table::WgpuBindGroupLayout,
        "browser:webgpu/gpu.bind-group":            crate::handle_table::WgpuBindGroup,
        "browser:webgpu/gpu.sampler":               crate::handle_table::WgpuSampler,
        "browser:webgpu/gpu.compute-pipeline":      crate::handle_table::WgpuComputePipeline,
        "browser:webgpu/gpu.compute-pass-encoder":  crate::handle_table::WgpuComputePassEncoder,
        "browser:webgpu/gpu.render-bundle-encoder": crate::handle_table::WgpuRenderBundleEncoder,
        "browser:webgpu/gpu.render-bundle":         crate::handle_table::WgpuRenderBundle,
        "browser:webgpu/gpu.query-set":             crate::handle_table::WgpuQuerySet,
    },
    imports: { default: trappable },
});
