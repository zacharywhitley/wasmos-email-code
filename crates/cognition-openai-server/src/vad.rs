//! Voice-activity-detection scaffold for `/v1/realtime`.
//!
//! Trait + type definitions live in `cognition-audio`. This
//! module re-exports them so existing consumers of
//! `cognition_openai_server::{VadDetector, ...}` keep working
//! without a source change, and adds any server-specific
//! wiring / doc.
//!
//! The realtime driver invokes a registered [`VadDetector`]
//! per `input_audio_buffer.append` frame WHEN the session's
//! `turn_detection.type == "server_vad"`. See
//! [`crate::realtime`] for the driver-side handling of
//! speech-start / speech-end transitions.
//!
//! # No detector ships in this crate
//!
//! Shipped backends live in the `cognition-silero-vad` and
//! `cognition-webrtc-vad` crates. Deployments plug them in
//! via [`crate::ServerState::with_vad_factory`]. A production
//! server that only cares about coarse speech-vs-silence
//! detection uses webrtc-vad; one that wants Silero's better
//! accuracy uses silero-vad.

pub use cognition_audio::{
    VadConfig, VadDecision, VadDetector, VadDetectorFactory, VadFactoryFn,
};
