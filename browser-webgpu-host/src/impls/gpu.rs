//! `browser:webgpu/gpu` interface — the two free functions on the
//! interface itself (`request-adapter`, `preferred-canvas-format`).
//! Every resource's methods live in [`super::resources`].

use wasmtime::Result;
use wasmtime::component::Resource;

use crate::HostState;
use crate::bindings::browser::webgpu::gpu::{
    Adapter, AdapterOptions, Host, TextureFormat,
};

impl Host for HostState {
    /// `navigator.gpu.requestAdapter({...})`. M18.5 will pull the
    /// power-preference / force-fallback hints into a
    /// `wgpu::RequestAdapterOptions` and call
    /// `pollster::block_on(instance.request_adapter(...))`.
    fn request_adapter(
        &mut self,
        _options: AdapterOptions,
    ) -> Result<Option<Resource<Adapter>>> {
        unimplemented!("gpu.request-adapter — M18.5")
    }

    /// The format `configure()` should be called with for the
    /// fastest path on the current host. M18.5 will inspect the
    /// picked wgpu adapter and return the matching format.
    fn preferred_canvas_format(&mut self) -> Result<TextureFormat> {
        unimplemented!("gpu.preferred-canvas-format — M18.5")
    }
}
