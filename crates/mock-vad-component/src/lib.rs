// mock-vad-component — trivial always-quiet voice-activity
// detector that exists purely to validate the resource-based
// `tegmentum:ai/voice-activity` seam design end-to-end (WIT →
// wit-bindgen → cdylib → wasm component) before real Silero /
// WebRTC-VAD backends are wired up.
//
// The mock:
//   - Accepts any (sample-rate, threshold, aggressiveness) config.
//   - Reports a fixed frame-shape of 512 samples at whatever
//     sample-rate was requested (matches Silero's canonical
//     16 kHz frame).
//   - Always returns `vad-decision::quiet` from `analyze`.
//   - `reset` is a no-op.
//
// Design note surfaced by the scaffold: wit-bindgen renders
// resource methods as `&self` (immutable borrow). Real VAD
// backends (Silero LSTM state, WebRTC-VAD per-band GMMs) will
// need interior mutability — RefCell for single-threaded state,
// or Cell for POD counters. Not a WIT design bug: cross-component
// resources are inherently one-borrower-at-a-time from the
// caller's perspective, so `&self` + interior mutability is the
// idiomatic pattern. Just needs a mention in the migration doc
// so the real backends don't hit it cold.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "mock-vad-component",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::voice_activity::{
    Detector, FrameShape, Guest, GuestDetector, VadConfig, VadDecision, VadError,
};

struct Component;

impl Guest for Component {
    type Detector = MockDetector;
}

/// Trivial detector — accepts any config, always reports quiet.
pub struct MockDetector {
    sample_rate_hz: u32,
}

impl GuestDetector for MockDetector {
    fn new(config: VadConfig) -> Self {
        MockDetector {
            sample_rate_hz: config.sample_rate_hz,
        }
    }

    fn open(config: VadConfig) -> Result<Detector, VadError> {
        Ok(Detector::new(MockDetector::new(config)))
    }

    fn frame_shape(&self) -> FrameShape {
        FrameShape {
            samples_per_frame: 512,
            sample_rate_hz: self.sample_rate_hz,
        }
    }

    fn analyze(&self, frame: Vec<f32>) -> Result<VadDecision, VadError> {
        // A real backend would run the frame through its model.
        // The mock returns quiet unconditionally; we do check the
        // frame length matches frame-shape so the seam contract
        // gets exercised.
        if frame.len() != 512 {
            return Err(VadError::InvalidInput(format!(
                "expected 512 samples, got {}",
                frame.len()
            )));
        }
        Ok(VadDecision::Quiet)
    }

    fn reset(&self) {
        // No-op — stateless mock has nothing to reset.
    }
}

#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);
