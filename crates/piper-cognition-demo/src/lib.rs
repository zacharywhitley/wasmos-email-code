//! Library side of piper-cognition-demo: a real
//! [`CapabilityRunner`] impl for `tegmentum:ai/speech@0.1.0`
//! that invokes the composed Piper wasm via
//! `piper-tts-composed-host`.
//!
//! Slice 1 of framework #767. Downstream consumers of
//! `cognition-verify` plug this into a
//! `RunnerRegistry` to actually execute speech vectors
//! against a shipped .cognition archive.
//!
//! Design: `PiperSpeechRunner` extracts voice-bundle bytes
//! from the composed wasm's declared xet-scheme artifacts +
//! writes them to the `models_root/piper-voice/` convention
//! `piper-tts-composed-host` expects, then invokes
//! `run_synthesize`.
//!
//! Vector shape supported (subset — grows as more capability
//! surface lands in cognition-verify):
//!
//! ```toml
//! [[vector]]
//! name = "hello"
//! capability = "tegmentum:ai/speech@0.1.0"
//! input = { text = "Hello world" }
//! expected = { sample-rate = 22050, min-samples = 8000, max-samples = 200000 }
//! ```
//!
//! `input.text` (String, required) is what the runner
//! synthesizes. `expected.sample-rate` (u32) must match the
//! model's output. `expected.min-samples` / `max-samples`
//! (u64) bracket the returned sample count.

use std::path::PathBuf;

use cognition_manifest::VerificationVector;
use cognition_verify::{CapabilityRunner, VectorOutcome};
use piper_tts_composed_host::{run_synthesize, SynthesizeRequest};

/// Real speech runner. Takes a preopened voice-bundle
/// directory (materialized by the caller from the archive's
/// xet-scheme artifacts + optional path-scheme ones) + a
/// PATH to the composed wasm on disk. Both are extracted
/// once per archive; the runner reuses them across vectors.
pub struct PiperSpeechRunner {
    composed_wasm: PathBuf,
    models_root: PathBuf,
}

impl PiperSpeechRunner {
    /// Construct from already-extracted paths. `composed_wasm`
    /// is the piper.static-table.wasm file; `models_root` is
    /// the PARENT dir the composed host preopens at
    /// `/models/piper-voice` (holds a `piper-voice/`
    /// subdirectory with `config.json` + `model.onnx`).
    pub fn new(composed_wasm: PathBuf, models_root: PathBuf) -> Self {
        Self {
            composed_wasm,
            models_root,
        }
    }
}

impl CapabilityRunner for PiperSpeechRunner {
    fn capability(&self) -> &str {
        "tegmentum:ai/speech@0.1.0"
    }

    fn run(&self, vector: &VerificationVector, _composed_wasm: &[u8]) -> VectorOutcome {
        // Extract text from vector.input.
        let text = match vector.input.get("text").and_then(|v| v.as_str()) {
            Some(t) => t,
            None => {
                return VectorOutcome::Errored {
                    error: "vector.input missing required string field `text`".into(),
                };
            }
        };

        // Invoke composed wasm via the host.
        // Slice 1: no cancel, no voice/language hints, no
        // seed. All are opt-in for a richer vector shape.
        let request = SynthesizeRequest {
            component_wasm: self.composed_wasm.clone(),
            model_dir: self.models_root.clone(),
            text: text.to_string(),
            speed: None,
            variation: None,
            seed: None,
            voice: None,
            language: None,
            cancel: None,
        };
        let result = match run_synthesize(&request) {
            Ok(r) => r,
            Err(e) => {
                return VectorOutcome::Errored {
                    error: format!("piper synthesize: {e}"),
                };
            }
        };

        // Compare to vector.expected.
        // Slice 1 checks: sample-rate exact match, samples
        // in [min-samples, max-samples] range.
        let mut diffs: Vec<String> = Vec::new();

        if let Some(expected_sr) =
            vector.expected.get("sample-rate").and_then(|v| v.as_integer())
        {
            let actual_sr = result.sample_rate as i64;
            if actual_sr != expected_sr {
                diffs.push(format!(
                    "sample-rate: expected {expected_sr}, got {actual_sr}"
                ));
            }
        }
        let actual_samples = result.sample_count() as i64;
        if let Some(min) = vector.expected.get("min-samples").and_then(|v| v.as_integer()) {
            if actual_samples < min {
                diffs.push(format!(
                    "min-samples: expected >= {min}, got {actual_samples}"
                ));
            }
        }
        if let Some(max) = vector.expected.get("max-samples").and_then(|v| v.as_integer()) {
            if actual_samples > max {
                diffs.push(format!(
                    "max-samples: expected <= {max}, got {actual_samples}"
                ));
            }
        }

        if diffs.is_empty() {
            VectorOutcome::Passed
        } else {
            VectorOutcome::Failed {
                diff: diffs.join("; "),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_manifest::VerificationVector;

    fn make_vector(text: &str, expected_toml: &str) -> VerificationVector {
        VerificationVector {
            name: "test".into(),
            capability: "tegmentum:ai/speech@0.1.0".into(),
            input: toml::from_str(&format!(r#"text = "{text}""#)).unwrap(),
            expected: toml::from_str(expected_toml).unwrap(),
            tolerance: None,
        }
    }

    #[test]
    fn capability_reports_speech_tri() {
        // Construct with paths that don't have to exist for
        // this unit test (only capability() is called).
        let r = PiperSpeechRunner::new(
            PathBuf::from("/tmp/nonexistent.wasm"),
            PathBuf::from("/tmp/nonexistent"),
        );
        assert_eq!(r.capability(), "tegmentum:ai/speech@0.1.0");
    }

    #[test]
    fn vector_missing_text_input_errors() {
        let r = PiperSpeechRunner::new(
            PathBuf::from("/tmp/nonexistent.wasm"),
            PathBuf::from("/tmp/nonexistent"),
        );
        let v = VerificationVector {
            name: "no-text".into(),
            capability: "tegmentum:ai/speech@0.1.0".into(),
            input: toml::from_str(r#"other = 42"#).unwrap(),
            expected: toml::from_str(r#"sample-rate = 22050"#).unwrap(),
            tolerance: None,
        };
        let outcome = r.run(&v, &[]);
        assert!(
            matches!(outcome, VectorOutcome::Errored { error } if error.contains("text")),
        );
    }

    // The real synthesis test lives as a gated integration
    // test (needs the shipped piper.cognition + xet store to
    // exist). See tests/piper_speech_runner.rs.
}
