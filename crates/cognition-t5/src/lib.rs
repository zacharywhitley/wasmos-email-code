//! T5-family encoder-decoder text-generation runtime — the
//! target Rust component for the `T5Template` HF import.
//!
//! # Slice split
//!
//! - **Slice 1 (this crate)** — trait mirror + MockBackend.
//!   Consumers wire against the seam today + swap in the
//!   real encoder-decoder decode loop when it lands.
//!
//! - **Slice 2** — real ONNX encoder+decoder loop. Ships a
//!   `OrtT5Backend` behind `host:onnx-runtime@0.1.0` (via
//!   `wasmos-host-primitives-w48`'s satisfier on wasmtime
//!   consumers, `web/src/adopt/onnx-runtime-impl.js` on the
//!   browser lane). The loop maintains decoder KV state
//!   across steps + honors T5's `decoder_with_past_model.onnx`
//!   incremental variant for the O(n) generation path.
//!
//! - **Slice 3** — cargo-component-driven build producing a
//!   wasi-p2 component `dist/text-generation.t5.wasm` (mirrors
//!   `dist/text-generation.mock.wasm` / `.llama.wasm` from
//!   cognition-text-generation-component slices 5c / 5d).
//!
//! # Same output shape as slice 5b
//!
//! T5 exposes `tegmentum:ai/text-generation@0.1.0` — the same
//! output interface llama.cpp text-generation ships. The
//! difference is what's behind the trait: encoder-decoder
//! architecture instead of decoder-only. From the caller's
//! perspective (a semantic-model consumer using
//! `pipeline("text-generation", "t5-small")`) the two are
//! interchangeable via TASK_TO_CAPABILITY dispatch.
//!
//! # Why a separate crate
//!
//! T5's encoder-decoder loop is architecturally distinct from
//! llama.cpp's decoder-only loop:
//!
//! * T5 runs the encoder ONCE per prompt (encoded hidden
//!   states cached), then the decoder N times to sample N
//!   tokens.
//! * T5 uses the `<pad>` token as decoder BOS, not `<s>`.
//! * FLAN-T5 + T5 use different task prefixes conventionally.
//! * T5's tokenizer is SentencePiece with a specific vocab
//!   layout (extra ids <extra_id_0>..<extra_id_99>).
//!
//! Rather than fork `cognition-ggml-adapter` (llama.cpp
//! decoder-only) or `cognition-text-generation-component` (a
//! WIT-facing wrap of a single backend), a dedicated
//! `cognition-t5` crate owns the T5-specific decode logic +
//! ships behind the same public WIT surface.

use std::fmt;

use thiserror::Error;

/// Sampling knobs — same shape as cognition-text-generation-
/// component's SamplingOptions so a consumer that already
/// wires against that Rust type doesn't need a second type
/// mirror.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SamplingOptions {
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub seed: Option<u64>,
    pub stop_sequences: Option<Vec<String>>,
}

/// One decoded event. Matches the WIT `variant event` shape
/// 1:1 so a downstream wit-bindgen wrap has a straight mirror.
#[derive(Debug, Clone, PartialEq)]
pub enum GenerationEvent {
    Token(String),
    Done(StopReason),
    Error(String),
}

/// Why did the loop end. Same enum as
/// cognition-text-generation-component.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum StopReason {
    StopToken,
    MaxTokens,
    Cancelled,
    OutOfCache,
}

impl fmt::Display for StopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StopToken => write!(f, "stop-token"),
            Self::MaxTokens => write!(f, "max-tokens"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::OutOfCache => write!(f, "out-of-cache"),
        }
    }
}

/// Errors a T5 backend surfaces.
#[derive(Debug, Error)]
pub enum BackendError {
    #[error("engine load failed: {0}")]
    Load(String),
    #[error("prompt encoding failed: {0}")]
    PromptEncode(String),
    #[error("encoder run failed: {0}")]
    EncoderRun(String),
    #[error("decoder run failed: {0}")]
    DecoderRun(String),
    #[error("embedding error: {0}")]
    Embed(String),
}

/// Rust-side mirror of the T5 text-generation surface. Slice 2
/// binds this to `wit-bindgen`'s generated `Guest` trait so a
/// single impl serves both native + wasm callers.
pub trait T5Backend {
    /// Kick off a generation from a text prompt. Returns every
    /// decoded event in a single Vec — batch-shape at slice 1
    /// (matches the WIT `generate` verb's return shape). A
    /// future streaming variant would return an iterator + a
    /// per-step Sink.
    fn generate(
        &self,
        prompt: &str,
        options: &SamplingOptions,
    ) -> Result<Vec<GenerationEvent>, BackendError>;

    /// Encode `text` via T5's encoder + return the pooled
    /// hidden state as a fixed-dim vector. Sentence-transformers
    /// / T5-style embeddings pool the encoder output; the
    /// specific pooling (mean-pool + L2-normalize) matches the
    /// standard sentence-transformers T5 recipe.
    fn embed(&self, text: &str) -> Result<Vec<f32>, BackendError>;

    /// Generate from pre-encoded token ids. Escape hatch that
    /// skips the tokenizer step — useful for slice-2 tests that
    /// exercise the ORT path without needing a real
    /// SentencePiece tokenizer wired in. Default: delegates to
    /// [`Self::generate`] via a debug-repr fallback, which
    /// backends are expected to override with the real
    /// tokenizer-free path.
    fn generate_from_ids(
        &self,
        _input_ids: &[u32],
        _options: &SamplingOptions,
    ) -> Result<Vec<GenerationEvent>, BackendError> {
        Err(BackendError::PromptEncode(
            "generate_from_ids not implemented for this backend".into(),
        ))
    }

    /// Encode a pre-tokenized sequence via the encoder + return
    /// the pooled hidden state. Same escape-hatch shape as
    /// [`Self::generate_from_ids`].
    fn embed_from_ids(
        &self,
        _input_ids: &[u32],
    ) -> Result<Vec<f32>, BackendError> {
        Err(BackendError::Embed(
            "embed_from_ids not implemented for this backend".into(),
        ))
    }
}

/// Deterministic synthetic-token backend for smoke testing.
/// Returns 3 mock tokens then `done(stop-token)`. Same pattern
/// cognition-text-generation-component's slice-5b MockBackend
/// uses — lets consumers wire against the T5 seam today
/// without depending on a real ONNX runtime.
#[derive(Debug, Default)]
pub struct MockT5Backend;

impl T5Backend for MockT5Backend {
    fn generate(
        &self,
        prompt: &str,
        options: &SamplingOptions,
    ) -> Result<Vec<GenerationEvent>, BackendError> {
        if prompt.is_empty() {
            return Err(BackendError::PromptEncode(
                "MockT5Backend: empty prompt".into(),
            ));
        }
        let cap = options.max_tokens.unwrap_or(3).min(8).max(1) as usize;
        let mut events = Vec::with_capacity(cap + 1);
        for i in 0..cap {
            events.push(GenerationEvent::Token(format!("t5-mock-{i} ")));
        }
        events.push(GenerationEvent::Done(StopReason::StopToken));
        Ok(events)
    }

    fn embed(&self, text: &str) -> Result<Vec<f32>, BackendError> {
        // Deterministic per-string 8-dim embedding, hash-based —
        // same shape MockLlamaBackend uses on the JS side. Enough
        // for dimension tests, not meaningful for similarity.
        let mut h: u32 = 0;
        for b in text.bytes() {
            h = h.wrapping_mul(31).wrapping_add(b as u32);
        }
        let mut out = Vec::with_capacity(8);
        for i in 0..8 {
            out.push(((h >> (i * 4)) & 0xF) as f32 / 15.0);
        }
        Ok(out)
    }

    fn generate_from_ids(
        &self,
        input_ids: &[u32],
        options: &SamplingOptions,
    ) -> Result<Vec<GenerationEvent>, BackendError> {
        if input_ids.is_empty() {
            return Err(BackendError::PromptEncode(
                "MockT5Backend: empty token sequence".into(),
            ));
        }
        // Delegate — the mock's decode loop doesn't care about
        // the ids' contents.
        self.generate("<from-ids>", options)
    }

    fn embed_from_ids(
        &self,
        input_ids: &[u32],
    ) -> Result<Vec<f32>, BackendError> {
        if input_ids.is_empty() {
            return Err(BackendError::Embed(
                "MockT5Backend: empty token sequence".into(),
            ));
        }
        // Deterministic hash of the ids so tests that swap in
        // different token sequences see different vectors.
        let mut h: u32 = 0;
        for &id in input_ids {
            h = h.wrapping_mul(31).wrapping_add(id);
        }
        let mut out = Vec::with_capacity(8);
        for i in 0..8 {
            out.push(((h >> (i * 4)) & 0xF) as f32 / 15.0);
        }
        Ok(out)
    }
}

// Slice 2 — real ORT encoder+decoder loop. Feature-gated so
// the plain `cargo check -p cognition-t5` doesn't pull the
// ONNX Runtime dylib.
#[cfg(feature = "ort-rt")]
pub mod ort_rt;

#[cfg(feature = "ort-rt")]
pub use ort_rt::{OrtT5Backend, OrtT5Config};

// Slice 2.5 — KV-cached encoder+decoder loop against T5's
// three-artifact HF export (encoder_model / decoder_model /
// decoder_with_past_model). Same feature gate as slice 2.
#[cfg(feature = "ort-rt")]
pub mod ort_rt_past_kv;

#[cfg(feature = "ort-rt")]
pub use ort_rt_past_kv::{
    OrtT5PastKvBackend, OrtT5PastKvConfig, T5KvLayer, T5PastKvNaming,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_generate_produces_bounded_stream() {
        let b = MockT5Backend;
        let events = b
            .generate("hi", &SamplingOptions { max_tokens: Some(4), ..Default::default() })
            .unwrap();
        // 4 tokens + 1 done.
        assert_eq!(events.len(), 5);
        assert!(matches!(events[0], GenerationEvent::Token(_)));
        assert!(matches!(events[4], GenerationEvent::Done(StopReason::StopToken)));
    }

    #[test]
    fn mock_generate_caps_at_8_tokens() {
        let b = MockT5Backend;
        let events = b
            .generate("hi", &SamplingOptions { max_tokens: Some(100), ..Default::default() })
            .unwrap();
        // Caps at 8 + 1 done.
        assert_eq!(events.len(), 9);
    }

    #[test]
    fn mock_generate_min_one_token() {
        let b = MockT5Backend;
        let events = b
            .generate("hi", &SamplingOptions { max_tokens: Some(0), ..Default::default() })
            .unwrap();
        // 0 clamps to 1 + done.
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn mock_generate_empty_prompt_errors() {
        let b = MockT5Backend;
        let err = b.generate("", &SamplingOptions::default()).unwrap_err();
        matches!(err, BackendError::PromptEncode(_));
    }

    #[test]
    fn mock_embed_returns_8_dim_vector() {
        let b = MockT5Backend;
        let v = b.embed("hello").unwrap();
        assert_eq!(v.len(), 8);
    }

    #[test]
    fn mock_embed_is_deterministic_per_input() {
        let b = MockT5Backend;
        assert_eq!(b.embed("hello").unwrap(), b.embed("hello").unwrap());
    }

    #[test]
    fn stop_reason_display_kebab_case() {
        assert_eq!(StopReason::StopToken.to_string(), "stop-token");
        assert_eq!(StopReason::MaxTokens.to_string(), "max-tokens");
    }

    #[test]
    fn mock_generate_from_ids_delegates_to_generate() {
        let b = MockT5Backend;
        let events = b
            .generate_from_ids(&[7, 42, 99], &SamplingOptions { max_tokens: Some(2), ..Default::default() })
            .unwrap();
        assert_eq!(events.len(), 3); // 2 tokens + done
    }

    #[test]
    fn mock_generate_from_ids_empty_errors() {
        let b = MockT5Backend;
        let err = b.generate_from_ids(&[], &SamplingOptions::default()).unwrap_err();
        matches!(err, BackendError::PromptEncode(_));
    }

    #[test]
    fn mock_embed_from_ids_is_deterministic() {
        let b = MockT5Backend;
        let a = b.embed_from_ids(&[1, 2, 3]).unwrap();
        let c = b.embed_from_ids(&[1, 2, 3]).unwrap();
        assert_eq!(a, c);
    }

    #[test]
    fn mock_embed_from_ids_empty_errors() {
        let b = MockT5Backend;
        let err = b.embed_from_ids(&[]).unwrap_err();
        matches!(err, BackendError::Embed(_));
    }
}
