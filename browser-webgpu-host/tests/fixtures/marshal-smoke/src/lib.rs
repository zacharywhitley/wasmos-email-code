//! Guest fixture: imports `browser:webgpu/gpu@0.8.0`, exports the
//! `cognition:marshal-smoke/api` interface, and implements a single
//! `try-webgpu` function.
//!
//! The function walks the tier-1 compute-path setup —
//! `request-adapter` → `request-device` → `create-buffer` — and
//! reports which of those steps succeeded. Every step catches its own
//! failure mode (`None`, `Err(_)`) so the guest never traps; the WIT
//! marshalling test asserts on the full round-trip completing.

wit_bindgen::generate!({
    path: "wit",
    world: "smoke",
    generate_all,
});

use browser::webgpu::gpu::{
    AdapterOptions, BufferDescriptor, BufferUsage, DeviceDescriptor, PowerPreference,
    request_adapter,
};
use exports::cognition::marshal_smoke::api::{Guest, SmokeReport};

struct Component;

impl Guest for Component {
    fn try_webgpu() -> SmokeReport {
        let opts = AdapterOptions {
            power_preference: Some(PowerPreference::HighPerformance),
            force_fallback_adapter: false,
        };
        let Some(adapter) = request_adapter(opts) else {
            return SmokeReport {
                adapter_acquired: false,
                device_acquired: false,
                buffer_created: false,
            };
        };

        let dev_desc = DeviceDescriptor {
            required_features: Vec::new(),
            required_limits: None,
        };
        let device = match adapter.request_device(&dev_desc) {
            Ok(d) => d,
            Err(_) => {
                return SmokeReport {
                    adapter_acquired: true,
                    device_acquired: false,
                    buffer_created: false,
                };
            }
        };

        let buf_desc = BufferDescriptor {
            size: 64,
            usage: BufferUsage::STORAGE | BufferUsage::COPY_DST,
            mapped_at_creation: false,
        };
        let _buffer = device.create_buffer(buf_desc);

        SmokeReport {
            adapter_acquired: true,
            device_acquired: true,
            buffer_created: true,
        }
    }
}

export!(Component);
