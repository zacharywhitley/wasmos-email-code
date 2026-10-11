//! `onnxruntime-genai` bridge — Phase 6 peer to `OrtRtBackend`.
//!
//! Feature-gated behind `--features ort-genai` so the default
//! build stays lean. Turn on with `--features ort-genai` to
//! get the type surface; actually wiring against the
//! `onnxruntime-genai` C API requires the library installed on
//! the host + bindgen against its headers — deferred as the
//! Phase 6.2 slice.
//!
//! # Why a separate backend
//!
//! `OrtRtBackend` (this crate's raw-ORT path) drives the base
//! ONNX Runtime session API — `Session::run` + explicit
//! past_key_values threading. That works for any decoder-only
//! ONNX export with the standard `past_key_values.<i>.key/value`
//! schema.
//!
//! `onnxruntime-genai` is a HIGHER-LEVEL library that Microsoft
//! ships as a companion to ORT. It bundles:
//!
//! - Tokenizer + chat-template rendering.
//! - KV cache management (paged for supported models, static
//!   for others).
//! - Sampler chain (temperature/top-k/top-p, penalties,
//!   grammar-constrained sampling).
//! - Model-family-specific optimizations (Phi-3 attention
//!   fusions, Llama-3-genai-optimized paths).
//!
//! For models it supports natively (Phi-3, Llama-3-genai-
//! optimized variants, Qwen2, Gemma-2), genai is faster and
//! smaller-code than driving raw ORT + past-KV threading
//! ourselves.
//!
//! For everything else the caller sticks with `OrtRtBackend`.
//!
//! # Status
//!
//! **Scaffold — Backend impl returns `EngineError::UnsupportedTask`
//! on `load` / `generate` until the FFI bindgen lands.** The
//! type surface is stable so downstream consumers can code
//! against it today; the switch flip happens when
//! `--features ort-genai-real` (planned) gets added.
//!
//! ## Planned wiring shape (Phase 6.2)
//!
//! ```text
//!   OrtGenAiBackend::load(bytes)
//!     → OgaModel::from_bytes(bytes)          [or ::from_dir]
//!     → OgaTokenizer::from_model(&model)
//!
//!   Backend::generate(prompt, options)
//!     → tokenizer.encode(prompt) → input_ids
//!     → OgaGeneratorParams::new(&model)
//!         .set_max_length(options.max_output_tokens)
//!         .set_search_options(options.temperature, top_p, ...)
//!         .set_input_ids(&input_ids)
//!     → OgaGenerator::new(&model, &params)
//!     → loop:
//!         .compute_logits()
//!         .generate_next_token()
//!         .get_next_tokens() → emit Token event
//!         if .is_done() { break }
//! ```
//!
//! The scaffolded builder pattern (`with_max_length`,
//! `with_temperature`, etc.) mirrors what `OgaGeneratorParams`
//! exposes so the flip-day change is entirely internal.

use std::sync::{Arc, Mutex};

use cognition_llm::{
    tokenizer::Tokenizer, EngineError, GenerationError, GenerationOptions, LoadOptions,
    MemoryInfo, TokenizerRef,
};

use crate::backend::{Backend, GeneratedBatch, SessionOpenOptions};

/// Ships-today scaffold for the `onnxruntime-genai` bridge.
///
/// Backend impl currently returns `EngineError::UnsupportedTask`
/// / `GenerationError::EngineFailure` with a specific
/// "phase-6.2 wiring pending" message. Consumers can construct
/// + wire builders today; the switch to real behavior happens
/// when the FFI slice lands (see module docs).
#[derive(Debug)]
pub struct OrtGenAiBackend {
    version: &'static str,
    tokenizer_tri: Option<String>,
    /// Advisory tokenizer surfaced through the LLM SPI.
    /// `onnxruntime-genai` ships its own tokenizer bundled
    /// with each model; this field is for callers who want to
    /// override or pre-tokenize.
    #[allow(dead_code)]
    tokenizer: Option<Arc<dyn Tokenizer>>,
    /// GenAI's `max_length` param — total sequence length cap
    /// (prompt + generated). `None` = leave at the model's
    /// declared default.
    max_length: Option<u32>,
    /// GenAI's `temperature` search option. `None` = greedy.
    temperature: Option<f32>,
    /// GenAI's `top_p` search option (nucleus sampling).
    top_p: Option<f32>,
    /// GenAI's `top_k` search option.
    top_k: Option<u32>,
    /// GenAI's `repetition_penalty` search option.
    repetition_penalty: Option<f32>,
    /// GenAI's `random_seed` search option — deterministic
    /// sampling for reproducibility.
    random_seed: Option<u64>,
}

impl Default for OrtGenAiBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl OrtGenAiBackend {
    pub fn new() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION"),
            tokenizer_tri: None,
            tokenizer: None,
            max_length: None,
            temperature: None,
            top_p: None,
            top_k: None,
            repetition_penalty: None,
            random_seed: None,
        }
    }

    pub fn with_tokenizer_tri(mut self, tri: impl Into<String>) -> Self {
        self.tokenizer_tri = Some(tri.into());
        self
    }

    /// Override the bundled tokenizer with a caller-supplied
    /// one. Rarely useful — genai ships its own — but exists
    /// for callers wiring their own preprocessing chain.
    pub fn with_tokenizer(mut self, tokenizer: Arc<dyn Tokenizer>) -> Self {
        self.tokenizer = Some(tokenizer);
        self
    }

    /// Set the genai `max_length` param — total sequence
    /// length cap (prompt + generated). Distinct from
    /// `GenerationOptions::max_output_tokens` which caps only
    /// generated tokens.
    pub fn with_max_length(mut self, n: u32) -> Self {
        self.max_length = Some(n);
        self
    }

    pub fn with_temperature(mut self, t: f32) -> Self {
        self.temperature = Some(t);
        self
    }

    pub fn with_top_p(mut self, p: f32) -> Self {
        self.top_p = Some(p);
        self
    }

    pub fn with_top_k(mut self, k: u32) -> Self {
        self.top_k = Some(k);
        self
    }

    pub fn with_repetition_penalty(mut self, p: f32) -> Self {
        self.repetition_penalty = Some(p);
        self
    }

    pub fn with_random_seed(mut self, seed: u64) -> Self {
        self.random_seed = Some(seed);
        self
    }

    /// Read-only snapshot of the configured genai search
    /// options. Advisory accessor for logging + tests.
    pub fn search_config(&self) -> GenAiSearchConfig {
        GenAiSearchConfig {
            max_length: self.max_length,
            temperature: self.temperature,
            top_p: self.top_p,
            top_k: self.top_k,
            repetition_penalty: self.repetition_penalty,
            random_seed: self.random_seed,
        }
    }
}

/// Snapshot of the configured genai search-options. Passed to
/// `OgaGeneratorParams::set_search_options` when the FFI slice
/// lands.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GenAiSearchConfig {
    pub max_length: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub repetition_penalty: Option<f32>,
    pub random_seed: Option<u64>,
}

/// Model handle produced by [`OrtGenAiBackend::load`]. Real
/// impl wraps an `OgaModel` + `OgaTokenizer` pair; scaffold
/// carries the artifact byte count only.
#[derive(Clone, Debug)]
pub struct OrtGenAiModelHandle {
    #[allow(dead_code)]
    artifact_bytes: u64,
}

/// Session handle. Real impl wraps an `OgaGeneratorParams`
/// snapshot for the caller's per-generate config; scaffold
/// carries a reference to the model handle only.
#[derive(Debug)]
pub struct OrtGenAiSessionHandle {
    #[allow(dead_code)]
    model: Arc<Mutex<OrtGenAiModelHandle>>,
}

const UNIMPLEMENTED_MSG: &str = "OrtGenAiBackend: onnxruntime-genai FFI \
    wiring is the Phase 6.2 slice — see crate docs. Use OrtRtBackend for \
    raw-ORT past-KV models today; OrtGenAiBackend surfaces will flip on \
    when `--features ort-genai-real` lands.";

impl Backend for OrtGenAiBackend {
    type ModelHandle = OrtGenAiModelHandle;
    type SessionHandle = OrtGenAiSessionHandle;

    fn id(&self) -> &str {
        "ort-genai"
    }
    fn version(&self) -> &str {
        self.version
    }

    fn load(
        &self,
        artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        if artifact.is_empty() {
            return Err(EngineError::InvalidInput(
                "ort-genai backend rejects empty artifacts".into(),
            ));
        }
        // Phase 6.2 gap: hand `artifact` to `OgaModel::from_bytes`
        // or extract to a temp dir and call `OgaModel::from_dir`.
        // genai expects a model folder with `genai_config.json`
        // + weights + tokenizer files. Byte-buffer load may
        // require its own fixup.
        Err(EngineError::UnsupportedTask(UNIMPLEMENTED_MSG.into()))
    }

    fn memory_usage(&self, _model: &Self::ModelHandle) -> MemoryInfo {
        MemoryInfo::default()
    }

    fn tokenizer_ref(&self, _model: &Self::ModelHandle) -> TokenizerRef {
        TokenizerRef {
            tri: self
                .tokenizer_tri
                .clone()
                .unwrap_or_else(|| "tg:tokenizer/cognition/ort-genai-bundled@0.0.0".into()),
        }
    }

    fn open_session(
        &self,
        _model: &Self::ModelHandle,
        _options: &SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError> {
        Err(EngineError::UnsupportedTask(UNIMPLEMENTED_MSG.into()))
    }

    fn generate(
        &self,
        _session: &mut Self::SessionHandle,
        _prompt: &str,
        _options: &GenerationOptions,
    ) -> Result<GeneratedBatch, GenerationError> {
        Err(GenerationError::EngineFailure(UNIMPLEMENTED_MSG.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_id_is_ort_genai() {
        let b = OrtGenAiBackend::new();
        assert_eq!(b.id(), "ort-genai");
    }

    #[test]
    fn defaults_have_no_search_options() {
        let b = OrtGenAiBackend::new();
        let cfg = b.search_config();
        assert_eq!(cfg, GenAiSearchConfig::default());
    }

    #[test]
    fn search_option_builders_wire_through() {
        let b = OrtGenAiBackend::new()
            .with_max_length(2048)
            .with_temperature(0.7)
            .with_top_p(0.95)
            .with_top_k(40)
            .with_repetition_penalty(1.1)
            .with_random_seed(42);
        let cfg = b.search_config();
        assert_eq!(cfg.max_length, Some(2048));
        assert_eq!(cfg.temperature, Some(0.7));
        assert_eq!(cfg.top_p, Some(0.95));
        assert_eq!(cfg.top_k, Some(40));
        assert_eq!(cfg.repetition_penalty, Some(1.1));
        assert_eq!(cfg.random_seed, Some(42));
    }

    #[test]
    fn load_empty_artifact_rejected() {
        let b = OrtGenAiBackend::new();
        let err = b.load(b"", &LoadOptions::default()).unwrap_err();
        match err {
            EngineError::InvalidInput(msg) => assert!(msg.contains("empty artifacts")),
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_nonempty_artifact_surfaces_unimplemented() {
        let b = OrtGenAiBackend::new();
        let err = b.load(b"nonempty", &LoadOptions::default()).unwrap_err();
        match err {
            EngineError::UnsupportedTask(msg) => {
                assert!(msg.contains("Phase 6.2"), "msg: {msg}");
                assert!(msg.contains("OrtRtBackend"), "msg should point at fallback: {msg}");
            }
            other => panic!("expected UnsupportedTask, got {other:?}"),
        }
    }
}
