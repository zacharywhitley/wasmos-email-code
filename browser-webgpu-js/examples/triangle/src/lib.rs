// Triangle demo — imports browser:webgpu@0.1.0, runs the minimum
// path: adapter → device → shader module → render pipeline →
// canvas context → per-frame acquire+encode+submit.
//
// WGSL: the shader generates its own vertex positions from
// @builtin(vertex_index) — no vertex buffers, no bindings — so it hits
// only the pieces browser:webgpu@0.1.0 covers.

use std::sync::OnceLock;

#[allow(warnings)]
mod bindings;

use crate::bindings::browser::webgpu::gpu::{
    AdapterOptions, CanvasAlphaMode, CanvasConfiguration, CanvasContext, ColorAttachment,
    ColorTargetState, ColorWriteMask, CullMode, Device, DeviceDescriptor, FragmentState,
    FrontFace, LoadOp, PipelineLayoutOption, PrimitiveState, PrimitiveTopology,
    RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor, StoreOp, VertexState,
    preferred_canvas_format, request_adapter,
};
use crate::bindings::browser::webgpu::types::Color;
use crate::bindings::Guest;

const WGSL: &str = r#"
@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    // Equilateral triangle in clip space, apex up.
    var p = array<vec2<f32>, 3>(
        vec2(-0.6, -0.5),
        vec2( 0.6, -0.5),
        vec2( 0.0,  0.6),
    );
    return vec4(p[i], 0.0, 1.0);
}

@fragment
fn fs() -> @location(0) vec4<f32> {
    return vec4(0.85, 0.35, 0.20, 1.0);  // warm terracotta
}
"#;

// Per-instance state, initialised by `init` and consumed by `render`.
// OnceLock keeps the whole thing single-init and drops nicely at
// component tear-down. Wit-bindgen guest resources are already
// Send+Sync via their table indices, so no extra sync is needed under
// wasip1 (single-threaded).
struct GpuState {
    device: Device,
    pipeline: RenderPipeline,
    context: CanvasContext,
}

static STATE: OnceLock<GpuState> = OnceLock::new();

struct Component;

impl Guest for Component {
    fn init(canvas_selector: String) -> bool {
        let Some(adapter) = request_adapter(AdapterOptions {
            power_preference: None,
            force_fallback_adapter: false,
        }) else {
            return false;
        };
        let Ok(device) = adapter.request_device(&DeviceDescriptor {
            required_features: vec![],
            required_limits: None,
        }) else {
            return false;
        };
        let Ok(shader) = device.create_shader_module(WGSL) else {
            return false;
        };
        let format = preferred_canvas_format();
        let Ok(pipeline) = device.create_render_pipeline(&RenderPipelineDescriptor {
            vertex: VertexState {
                module: &shader,
                entry_point: "vs".to_string(),
                // v0.4: no vertex buffers — shader derives position
                // from @builtin(vertex_index).
                buffers: vec![],
            },
            fragment: FragmentState {
                module: &shader,
                entry_point: "fs".to_string(),
                // v0.6: color-target-state grew `blend?` and `write-mask`.
                targets: vec![ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWriteMask::RED
                        | ColorWriteMask::GREEN
                        | ColorWriteMask::BLUE
                        | ColorWriteMask::ALPHA,
                }],
            },
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                // v0.6: strip-index-format only meaningful for strip
                // topologies; front-face + cull-mode drive rasterisation.
                strip_index_format: None,
                front_face: FrontFace::Ccw,
                cull_mode: CullMode::None,
            },
            // v0.3: explicit layout not needed — shader has no bindings.
            layout: PipelineLayoutOption::Auto,
            // v0.6: no depth/stencil, no MSAA.
            depth_stencil: None,
            multisample: None,
        }) else {
            return false;
        };
        let Some(context) = device.get_canvas_context(&canvas_selector) else {
            return false;
        };
        context.configure(&CanvasConfiguration {
            device: &device,
            format,
            alpha_mode: CanvasAlphaMode::Opaque,
            // v0.8: host default present-mode.
            present_mode: None,
        });

        STATE
            .set(GpuState {
                device,
                pipeline,
                context,
            })
            .is_ok()
    }

    fn render() {
        let Some(state) = STATE.get() else { return };
        let texture = state.context.get_current_texture();
        let view = texture.create_view(None);
        let encoder = state.device.create_command_encoder();
        {
            let pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: vec![ColorAttachment {
                    view: &view,
                    load_op: LoadOp::Clear,
                    store_op: StoreOp::Store,
                    // Pale blue-grey backdrop.
                    clear_value: Color {
                        r: 0.10,
                        g: 0.12,
                        b: 0.16,
                        a: 1.0,
                    },
                }],
                // v0.6: no depth/stencil buffer bound.
                depth_stencil_attachment: None,
            });
            pass.set_pipeline(&state.pipeline);
            pass.draw(3, 1, 0, 0);
            pass.end();
        }
        let cmd = encoder.finish();
        state.device.submit(vec![cmd]);
    }
}

bindings::export!(Component with_types_in bindings);
