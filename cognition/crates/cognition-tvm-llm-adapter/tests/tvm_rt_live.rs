//! Live-model integration smoke for the TVM runtime backend.
//!
//! Gated on the `tvm-rt` cargo feature + the `LLM_BENCH_TVM_MODEL`
//! env var pointing at a real TVM Relax `.so`/`.tar` bundle
//! (compiled via `crates/inflect-tvm-kernel/scripts/tvm_compile.py`
//! or equivalent).  When either is absent the test prints a
//! `test skipped:` diagnostic and returns Ok — matching the
//! executorch sibling's `session_cache_hit.rs` and this crate's
//! OrtRt-side `ort_rt_live.rs`.
//!
//! Smallest end-to-end exercise of the Phase 5 (§3.1)
//! promotion path per `docs/backlog-trigger-register.md`:
//! `TvmRtBackend::load` calls `HostSession::load`, `open_session`
//! initialises the token-log KV state, and `generate` runs a
//! decode loop end-to-end.

#![cfg(feature = "tvm-rt")]

use std::path::PathBuf;
use std::sync::Arc;

use cognition_llm::{
    engine::LlmEngine,
    error::TokenizerError,
    tokenizer::{DecodeOptions, EncodeOptions, Tokenizer},
    GenerationEvent, GenerationOptions, LoadOptions, Message, Role, SessionOptions,
};
use cognition_tvm_llm_adapter::{TvmLlmEngine, TvmRtBackend};

/// Byte-level identity tokenizer used only to satisfy the
/// Backend's tokenizer requirement.  Every byte is its own
/// token; EOS is byte 0.  Real callers wire a HuggingFace
/// tokenizer via `TvmRtBackend::with_tokenizer(...)`.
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
fn tvm_rt_backend_end_to_end_smoke() {
    let Ok(model_path) = std::env::var("LLM_BENCH_TVM_MODEL") else {
        eprintln!(
            "test skipped: LLM_BENCH_TVM_MODEL unset; point at a TVM Relax .so/.tar \
             LLM bundle to exercise this smoke"
        );
        return;
    };
    let path = PathBuf::from(&model_path);
    if !path.is_file() {
        eprintln!(
            "test skipped: LLM_BENCH_TVM_MODEL={model_path} does not point at a file"
        );
        return;
    }

    let backend = TvmRtBackend::new()
        .with_tokenizer(Arc::new(ByteTokenizer) as Arc<dyn Tokenizer>)
        .with_eos_token(0);
    let engine = TvmLlmEngine::new(backend);

    let info = engine.inspect();
    eprintln!("TvmLlmEngine (tvm-rt): id={} v{}", info.id, info.version);

    let artifact_bytes = std::fs::read(&path).expect("read TVM bundle bytes");
    let model = engine
        .load(&artifact_bytes, &LoadOptions::default())
        .expect("engine.load on real TVM bundle");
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
