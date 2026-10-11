// webrtc-vad-component — real WebRTC VAD backed by libfvad
// (Chromium's VAD C source, via the `webrtc-vad = "0.4"` Rust
// crate). Sibling to `mock-vad-component`: same exported
// tegmentum:ai/voice-activity seam, real GMM-based classifier
// behind it.
//
// Design idioms transferred from the native
// `crates/cognition-webrtc-vad`:
//
//   - Sample rates 8/16/32/48 kHz are handled natively by libfvad.
//     Other rates get downsampled to 16 kHz by decimation. VAD is
//     envelope-sensitive, not phase-sensitive, so decimation is
//     fine (same rationale as cognition-silero-vad).
//   - Frame size fixed at 20 ms per libfvad's contract — the middle
//     of the 10/20/30 ms options. 20 ms × 16 kHz = 320 samples.
//   - Aggressiveness (libfvad mode 0..3) is derived from
//     `vad-config.threshold` when set (< 0.25 → 0, < 0.50 → 1,
//     < 0.75 → 2, >= 0.75 → 3). Explicit
//     `vad-config.aggressiveness` overrides.
//   - `min-silence-ms` gates the SpeechEnded transition — libfvad
//     reports per-frame; we accumulate silence-run and only emit
//     SpeechEnded once it exceeds the configured window.
//
// State management: the WIT resource's methods are `&self`
// (immutable borrow), so per-detector state (libfvad instance,
// leftover-samples buffer, silence-run counter, current
// speaking flag) lives inside a `RefCell`. Component resources
// are inherently single-borrower from the caller's perspective,
// so the borrow_mut() is safe.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "webrtc-vad-component",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use std::cell::RefCell;

use bindings::exports::tegmentum::ai::voice_activity::{
    Detector, FrameShape, Guest, GuestDetector, VadConfig, VadDecision, VadError,
};
use webrtc_vad::{SampleRate, Vad, VadMode};

struct Component;

impl Guest for Component {
    type Detector = WebrtcVadDetector;
}

pub struct WebrtcVadDetector {
    input_rate_hz: u32,
    target_rate_hz: u32,
    frame_samples: usize,
    silence_needed_ms: u32,
    state: RefCell<DetectorState>,
}

struct DetectorState {
    vad: Vad,
    silence_ms_since_speech: u32,
    speaking: bool,
}

impl WebrtcVadDetector {
    fn build(config: VadConfig) -> Result<Self, VadError> {
        // libfvad supports 8/16/32/48 kHz natively. Other rates
        // get decimated to 16 kHz (same policy as
        // cognition-webrtc-vad — envelope-only VAD tolerates the
        // resampling loss well).
        let (target_rate_hz, sr) = match config.sample_rate_hz {
            8_000 => (8_000, SampleRate::Rate8kHz),
            16_000 => (16_000, SampleRate::Rate16kHz),
            32_000 => (32_000, SampleRate::Rate32kHz),
            48_000 => (48_000, SampleRate::Rate48kHz),
            _ => (16_000, SampleRate::Rate16kHz),
        };
        let mode = resolve_mode(&config);
        let vad = Vad::new_with_rate_and_mode(sr, mode);
        // 20 ms frame — middle of libfvad's 10/20/30 ms options.
        // Caller must feed frames sized at the INPUT rate; we
        // decimate them to the target rate before analyzing.
        let frame_samples =
            (config.sample_rate_hz as usize).saturating_mul(20) / 1000;
        if frame_samples == 0 {
            return Err(VadError::InvalidInput(format!(
                "sample_rate_hz {} produces 0 samples per 20 ms frame",
                config.sample_rate_hz
            )));
        }
        Ok(Self {
            input_rate_hz: config.sample_rate_hz,
            target_rate_hz,
            frame_samples,
            silence_needed_ms: config.min_silence_ms.unwrap_or(500),
            state: RefCell::new(DetectorState {
                vad,
                silence_ms_since_speech: 0,
                speaking: false,
            }),
        })
    }

    fn decimate_to_target(&self, frame: &[f32]) -> Vec<i16> {
        // Simple decimation: pick every Nth sample. Only reached
        // when input_rate != target_rate. Both rates are always
        // integers so N = input_rate / target_rate is exact for
        // the rates we accept (24 kHz → 16 kHz uses N=1.5 which
        // rounds — the tradeoff is aliasing above ~5 kHz, well
        // above the speech-band VAD cares about).
        if self.input_rate_hz == self.target_rate_hz {
            return frame.iter().map(|&s| pcm_f32_to_i16(s)).collect();
        }
        let target_len =
            frame.len() * self.target_rate_hz as usize / self.input_rate_hz as usize;
        (0..target_len)
            .map(|i| {
                let src_idx = i * self.input_rate_hz as usize / self.target_rate_hz as usize;
                pcm_f32_to_i16(frame[src_idx])
            })
            .collect()
    }
}

fn pcm_f32_to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0) as i16
}

fn resolve_mode(config: &VadConfig) -> VadMode {
    // Explicit aggressiveness wins; else threshold-derived; else
    // Quality (the mildest mode) as default.
    if let Some(a) = config.aggressiveness {
        return match a {
            0 => VadMode::Quality,
            1 => VadMode::LowBitrate,
            2 => VadMode::Aggressive,
            _ => VadMode::VeryAggressive,
        };
    }
    match config.threshold {
        Some(t) if t < 0.25 => VadMode::Quality,
        Some(t) if t < 0.50 => VadMode::LowBitrate,
        Some(t) if t < 0.75 => VadMode::Aggressive,
        Some(_) => VadMode::VeryAggressive,
        None => VadMode::Quality,
    }
}

impl GuestDetector for WebrtcVadDetector {
    fn new(config: VadConfig) -> Self {
        // The constructor can't return a Result per Component
        // Model — trap on unsupported sample rates. Callers who
        // want a Result use `open()`.
        WebrtcVadDetector::build(config).unwrap_or_else(|e| {
            panic!("webrtc-vad-component: constructor failed: {e:?}")
        })
    }

    fn open(config: VadConfig) -> Result<Detector, VadError> {
        WebrtcVadDetector::build(config).map(Detector::new)
    }

    fn frame_shape(&self) -> FrameShape {
        FrameShape {
            samples_per_frame: self.frame_samples as u32,
            sample_rate_hz: self.input_rate_hz,
        }
    }

    fn analyze(&self, frame: Vec<f32>) -> Result<VadDecision, VadError> {
        if frame.len() != self.frame_samples {
            return Err(VadError::InvalidInput(format!(
                "expected {} samples, got {}",
                self.frame_samples,
                frame.len()
            )));
        }
        let target_frame = self.decimate_to_target(&frame);
        let mut state = self.state.borrow_mut();
        let is_speech = state
            .vad
            .is_voice_segment(&target_frame)
            .map_err(|_| VadError::BackendFailed("libfvad rejected the frame".into()))?;

        let was_speaking = state.speaking;
        let decision = if is_speech {
            state.silence_ms_since_speech = 0;
            if was_speaking {
                VadDecision::SpeechContinuing
            } else {
                state.speaking = true;
                VadDecision::SpeechStarted
            }
        } else {
            state.silence_ms_since_speech =
                state.silence_ms_since_speech.saturating_add(20);
            if was_speaking && state.silence_ms_since_speech >= self.silence_needed_ms {
                state.speaking = false;
                VadDecision::SpeechEnded
            } else if was_speaking {
                // In-utterance silence that hasn't hit the
                // min-silence window yet — still "speaking" from
                // the caller's turn-taking perspective.
                VadDecision::SpeechContinuing
            } else {
                VadDecision::Quiet
            }
        };
        Ok(decision)
    }

    fn reset(&self) {
        let mut state = self.state.borrow_mut();
        state.vad.reset();
        state.silence_ms_since_speech = 0;
        state.speaking = false;
    }
}

#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);
