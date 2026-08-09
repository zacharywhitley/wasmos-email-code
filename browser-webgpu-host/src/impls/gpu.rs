//! `browser:webgpu/gpu` interface — the two free functions on the
//! interface itself (`request-adapter`, `preferred-canvas-format`).
//! Every resource's methods live in [`super::resources`].

use wasmtime::Result;
use wasmtime::component::Resource;

use crate::HostState;
use crate::bindings::browser::webgpu::gpu::{
    Adapter, AdapterOptions, Host, PowerPreference, TextureFormat,
};
use crate::handle_table::WgpuAdapter;

impl Host for HostState {
    /// `navigator.gpu.requestAdapter({...})`. WIT returns `option<adapter>`
    /// (no error envelope) — any wgpu-side failure collapses to
    /// `None`, mirroring the JS satisfier at
    /// `cognition/web/src/adopt/webgpu-host-impl.js::requestAdapter`.
    fn request_adapter(
        &mut self,
        options: AdapterOptions,
    ) -> Result<Option<Resource<Adapter>>> {
        let power_preference = match options.power_preference {
            Some(PowerPreference::LowPower) => wgpu::PowerPreference::LowPower,
            Some(PowerPreference::HighPerformance) => {
                wgpu::PowerPreference::HighPerformance
            }
            None => wgpu::PowerPreference::default(),
        };
        let opts = wgpu::RequestAdapterOptions {
            power_preference,
            force_fallback_adapter: options.force_fallback_adapter,
            compatible_surface: None,
        };
        let instance = self.gpu.instance_or_init().clone();
        let adapter = match pollster::block_on(instance.request_adapter(&opts)) {
            Ok(a) => a,
            Err(_) => return Ok(None),
        };
        let rep = self
            .gpu
            .table
            .push(WgpuAdapter { inner: Some(adapter) })?;
        Ok(Some(rep))
    }

    /// The preferred canvas texture-format. wgpu has no
    /// `preferred_canvas_format()` free function outside `wgpu::Surface`
    /// (which requires a real window handle); the WebGPU spec /
    /// browsers converge on `bgra8unorm` on Blink/WebKit and
    /// `rgba8unorm` on Gecko. We pick `bgra8unorm` — matches the JS
    /// satisfier's fallback and cognition's compute path is
    /// canvas-agnostic anyway.
    fn preferred_canvas_format(&mut self) -> Result<TextureFormat> {
        Ok(TextureFormat::Bgra8unorm)
    }
}
