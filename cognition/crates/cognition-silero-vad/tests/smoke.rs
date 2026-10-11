//! Silero smoke test — opt-in via env var so CI without the
//! model file skips this cleanly.

use cognition_audio::{VadConfig, VadDetectorFactory};
use cognition_silero_vad::SileroVadFactory;

/// Set COGNITION_SILERO_VAD_ONNX to a silero_vad.onnx path
/// and run: `cargo test -p cognition-silero-vad -- --ignored`.
#[test]
#[ignore]
fn load_silero_and_feed_synthetic_silence() {
    let path = std::env::var("COGNITION_SILERO_VAD_ONNX")
        .expect("set COGNITION_SILERO_VAD_ONNX to silero_vad.onnx path");
    let factory = SileroVadFactory::from_file(&path).expect("load silero");
    let mut det = factory.new_detector(&VadConfig {
        sample_rate_hz: 16_000,
        ..Default::default()
    });
    // 1 second of PCM16 silence = 16000 samples × 2 bytes.
    let silence = vec![0u8; 16_000 * 2];
    // Feed in 512-sample chunks (1024 bytes each) — Silero's
    // native 16 kHz window.
    for chunk in silence.chunks(1024) {
        let _ = det.analyze(chunk);
    }
    // If we got here without panic the model loaded + ran.
    // Silence shouldn't trigger SpeechStarted (though the
    // untrained state might spike briefly — this is a smoke
    // test, not a behavioral one).
}
