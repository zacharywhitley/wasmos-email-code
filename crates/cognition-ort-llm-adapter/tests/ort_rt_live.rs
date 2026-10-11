//! Live-model integration smoke for the ORT runtime backend.
//!
//! Gated on the `ort-rt` cargo feature + the `LLM_BENCH_ORT_MODEL`
//! env var pointing at a real HuggingFace-style .onnx decoder
//! export (single-graph `input_ids -> logits`, or the `use_cache=True`
//! variant with past/present KV pairs).  When either is absent
//! the test prints a `test skipped:` diagnostic and returns Ok,
//! matching the discipline used by the executorch sibling's
//! `session_cache_hit.rs` and the raw ORT native smoke tests.
//!
//! This is the smallest end-to-end exercise of the Phase 6
//! promotion path per `docs/backlog-trigger-register.md` §3.1:
//! `OrtRtBackend::load` commits an ONNX Session, `open_session`
//! initialises the KV state (`PastKv` convention only), and
//! `generate` runs a decode loop end-to-end.

#![cfg(feature = "ort-rt")]

use std::path::PathBuf;
use std::sync::Arc;

use cognition_llm::{
    engine::LlmEngine,
    error::TokenizerError,
    tokenizer::{DecodeOptions, EncodeOptions, Tokenizer},
    GenerationEvent, GenerationOptions, LoadOptions, Message, Role, SessionOptions,
};
use cognition_ort_llm_adapter::{OrtConvention, OrtLlmEngine, OrtRtBackend};

/// Byte-level identity tokenizer used only to satisfy the
/// Backend's tokenizer requirement.  Every byte is its own token;
/// EOS is byte 0.  Real callers wire a HuggingFace tokenizer via
/// `OrtRtBackend::with_tokenizer(...)`.
#[derive(Debug, Default)]
struct ByteTokenizer;

impl Tokenizer for ByteTokenizer {
    fn encode(&self, text: &str, _options: &EncodeOptions) -> Result<Vec<u32>, TokenizerError> {
        Ok(text.bytes().map(|b| b as u32).collect())
    }

    fn decode(&self, tokens: &[u32], _options: &DecodeOptions) -> Result<String, TokenizerError> {
        Ok(tokens.iter().map(|&id| (id as u8) as char).collect())
    }

    fn token_piece(&self, token: u32) -> Result<Vec<u8>, TokenizerError> {
        Ok(vec![token as u8])
    }

    fn vocabulary_size(&self) -> u32 {
        256
    }
}

#[test]
fn ort_rt_backend_end_to_end_smoke() {
    let Ok(model_path) = std::env::var("LLM_BENCH_ORT_MODEL") else {
        eprintln!(
            "test skipped: LLM_BENCH_ORT_MODEL unset; point at a HuggingFace-style \
             .onnx decoder export to exercise this smoke"
        );
        return;
    };
    let path = PathBuf::from(&model_path);
    if !path.is_file() {
        eprintln!(
            "test skipped: LLM_BENCH_ORT_MODEL={model_path} does not point at a file"
        );
        return;
    }

    let convention = match std::env::var("LLM_BENCH_ORT_CONVENTION")
        .unwrap_or_else(|_| "relay".into())
        .as_str()
    {
        "past-kv" | "past_kv" | "pastkv" => OrtConvention::PastKv,
        _ => OrtConvention::Relay,
    };

    let backend = OrtRtBackend::new()
        .with_tokenizer(Arc::new(ByteTokenizer) as Arc<dyn Tokenizer>)
        .with_eos_token(0)
        .with_convention(convention);
    let engine = OrtLlmEngine::new(backend);

    let info = engine.inspect();
    eprintln!(
        "OrtLlmEngine (ort-rt): id={} v{} convention={:?}",
        info.id, info.version, convention
    );

    // Path-based load — ORT mmaps the model instead of pulling
    // bytes into memory.  Matches production callers.
    let artifact = cognition_llm::FileArtifact::open(path.clone(), model_path.clone())
        .expect("FileArtifact::open");
    let model = engine
        .load_lazy(&artifact, &LoadOptions::default())
        .expect("engine.load_lazy on real ONNX");
    let mut session = model
        .create_session(&SessionOptions::default())
        .expect("model.create_session");

    let messages = vec![Message::text(Role::User, "hi".to_string())];
    let opts = GenerationOptions {
        max_output_tokens: Some(4),
        ..GenerationOptions::default()
    };
    let mut generation = session
        .generate(&messages, &opts)
        .expect("session.generate");

    // Drain events — we don't assert content (that depends on
    // model), just that generate() emits at least one event and
    // returns None (finish) without panicking.
    let mut event_count = 0usize;
    let mut token_count = 0usize;
    loop {
        match generation.next().expect("generation.next") {
            Some(GenerationEvent::Token(_)) => {
                event_count += 1;
                token_count += 1;
            }
            Some(_) => event_count += 1,
            None => break,
        }
    }
    eprintln!(
        "generation drained: events={event_count} tokens={token_count}"
    );
    assert!(
        event_count > 0,
        "generate emitted zero events — expected at least one token or usage/finish event"
    );
}
