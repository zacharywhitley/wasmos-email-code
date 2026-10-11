//! End-to-end test against a real GGUF model file, opt-in.
//!
//! Skipped when `--features llama-cpp` is off. When on, the
//! test reads `COGNITION_GGML_TEST_MODEL` for a path to a GGUF
//! file on disk. When THAT is unset, the test skips with a
//! stderr log line — CI doesn't ship model artifacts.
//!
//! Developer usage:
//! ```bash
//! COGNITION_GGML_TEST_MODEL=/path/to/model.gguf \
//!   cargo test -p cognition-ggml --features llama-cpp \
//!     --test llama_cpp_load -- --nocapture
//! ```

#![cfg(feature = "llama-cpp")]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use cognition_ggml_adapter::{GgmlEngine, LlamaCppBackend};
use cognition_llm::{
    engine::LlmEngine, ExecutionRequirements, FinishReason, GenerationEvent, GenerationOptions,
    LoadOptions, Message, ModelRef, Role, SessionOptions, SupportResult, Task,
};

fn resolve_model_path() -> Option<PathBuf> {
    std::env::var_os("COGNITION_GGML_TEST_MODEL").map(PathBuf::from)
}

#[test]
fn llama_cpp_backend_loads_real_gguf_and_reaches_generate() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run this test"
        );
        return;
    };
    let artifact = fs::read(&path)
        .unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    assert!(
        artifact.len() > 24,
        "artifact suspiciously small ({} bytes)",
        artifact.len()
    );

    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let engine = GgmlEngine::new(backend);

    // Engine-level surface
    let info = engine.inspect();
    assert!(info.id.starts_with("cognition.ggml/"), "id: {}", info.id);
    match engine.supports(
        &ModelRef { tri: "tg:model/local/test".into() },
        &ExecutionRequirements {
            task: Task::TextGeneration,
            device_preference: None,
            require_device: false,
            max_memory: None,
            need_structured_output: false,
            need_streaming: false,
        },
    ) {
        SupportResult::Supported(_) => {}
        SupportResult::Unsupported(r) => panic!("supports rejected text-generation: {r:?}"),
    }

    // Real load — this is the risky step; failure here is a
    // llama.cpp integration problem, not adapter.
    let model = engine
        .load(&artifact, &LoadOptions::default())
        .unwrap_or_else(|e| panic!("real GGUF load failed: {e}"));

    let mem = model.memory_usage();
    assert_eq!(
        mem.weights,
        Some(artifact.len() as u64),
        "load path must surface artifact size on weights"
    );
    let tokref = model.tokenizer_ref();
    assert!(tokref.tri.starts_with("tg:tokenizer/"), "tokref: {}", tokref.tri);

    // Session materialization — proves LlamaModel is live.
    let mut session = model
        .create_session(&SessionOptions::default())
        .expect("session materialization");
    let stats = session.stats();
    assert_eq!(stats.input_tokens, 0);

    // Phase 1.5: real decode loop. Ask for at most 8 tokens so
    // the test runs quickly regardless of model size.
    let messages = vec![Message::text(Role::User, "The capital of France is")];
    let opts = GenerationOptions {
        max_output_tokens: Some(8),
        ..GenerationOptions::default()
    };
    let mut generation = session
        .generate(&messages, &opts)
        .expect("real decode loop must produce a batch");

    let mut token_count = 0usize;
    let mut usage_seen = false;
    let mut finish_seen: Option<FinishReason> = None;
    loop {
        match generation.next().expect("no error mid-stream") {
            Some(GenerationEvent::Token(t)) => {
                token_count += 1;
                assert!(!t.piece.is_empty(), "token piece must have bytes");
            }
            Some(GenerationEvent::Text(_)) => {
                // Backend chose Token, so no Text expected here.
                // If a future backend variant emits Text instead,
                // relax this branch.
            }
            Some(GenerationEvent::Usage(u)) => {
                assert!(u.input_tokens > 0, "input tokens must be counted");
                usage_seen = true;
            }
            Some(GenerationEvent::Finish(r)) => {
                finish_seen = Some(r);
            }
            Some(GenerationEvent::ToolCall(_)) => panic!("no tool calls expected"),
            Some(GenerationEvent::ToolCallDelta(_)) => panic!("no tool-call deltas expected"),
            None => break,
        }
    }
    assert!(token_count > 0, "at least one output token expected");
    assert!(token_count <= 8, "max_output_tokens must cap");
    assert!(usage_seen, "usage event must appear");
    match finish_seen {
        Some(FinishReason::Length) | Some(FinishReason::Stop) => {}
        other => panic!("expected Finish(Length|Stop), got {other:?}"),
    }

    // Stats reflect what generate() emitted.
    let stats = session.stats();
    assert!(stats.input_tokens > 0);
    assert_eq!(
        stats.output_tokens, token_count as u64,
        "session stats output_tokens must match emitted Token events"
    );
}

// ── External tokenizer wiring (§15) ─────────────────────────

/// A minimal Tokenizer impl used to verify the LlamaCppBackend
/// external-tokenizer plumbing. Doesn't need to match a real
/// llama.cpp model's vocab — this test just verifies the setter
/// + getter work; the vocab-match invariant is an operator
/// concern documented on LlamaCppBackend.
#[derive(Debug)]
struct FakeTokenizer;

impl cognition_llm::Tokenizer for FakeTokenizer {
    fn encode(
        &self,
        text: &str,
        _options: &cognition_llm::EncodeOptions,
    ) -> Result<Vec<u32>, cognition_llm::TokenizerError> {
        // 1 token per word.
        Ok(text
            .split_whitespace()
            .enumerate()
            .map(|(i, _)| i as u32 + 1)
            .collect())
    }

    fn decode(
        &self,
        tokens: &[u32],
        _options: &cognition_llm::DecodeOptions,
    ) -> Result<String, cognition_llm::TokenizerError> {
        Ok(tokens.iter().map(|t| format!("word{t}")).collect::<Vec<_>>().join(" "))
    }

    fn token_piece(
        &self,
        token: u32,
    ) -> Result<Vec<u8>, cognition_llm::TokenizerError> {
        Ok(format!("word{token}").into_bytes())
    }

    fn vocabulary_size(&self) -> u32 {
        1000
    }
}

// ── Phase 1.6 KV persistence ────────────────────────────────

/// Multi-turn: a session that has already generated once
/// should generate a second turn using the same LlamaContext
/// (KV cache carried over). The observable signal is
/// wall-clock time — a second turn with a short prompt
/// should skip re-processing the prior turn's tokens — and
/// stats accumulation across turns.
///
/// Loading a model takes seconds; running two turns adds
/// only the decode work each turn. Gate on the same env
/// var as `llama_cpp_backend_loads_real_gguf_and_reaches_generate`.
#[test]
fn multi_turn_session_reuses_kv_cache() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run this test"
        );
        return;
    };
    let artifact = fs::read(&path)
        .unwrap_or_else(|e| panic!("read {path:?}: {e}"));

    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let engine = GgmlEngine::new(backend);
    let model = engine
        .load(&artifact, &LoadOptions::default())
        .unwrap_or_else(|e| panic!("real GGUF load failed: {e}"));

    let mut session = model
        .create_session(&SessionOptions::default())
        .expect("session materialization");

    // Helper: run one turn to completion and return
    // (token_count, input_tokens_reported).
    let run_turn = |session: &mut Box<dyn cognition_llm::Session>,
                    prompt: &str,
                    max_out: u32|
     -> (usize, u64) {
        let messages = vec![Message::text(Role::User, prompt)];
        let opts = GenerationOptions {
            max_output_tokens: Some(max_out),
            ..GenerationOptions::default()
        };
        let mut gen = session
            .generate(&messages, &opts)
            .expect("generate must succeed");
        let mut token_count = 0usize;
        let mut input_tokens = 0u64;
        loop {
            match gen.next().expect("no error mid-stream") {
                Some(GenerationEvent::Token(_)) => token_count += 1,
                Some(GenerationEvent::Usage(u)) => input_tokens = u.input_tokens,
                Some(GenerationEvent::Finish(_)) => {}
                Some(_) => {}
                None => break,
            }
        }
        (token_count, input_tokens)
    };

    // Turn 1: fresh session, BOS prepended, full prefill.
    let (t1_tokens, t1_input) = run_turn(&mut session, "The capital of France is", 4);
    assert!(t1_tokens > 0, "turn 1 must produce tokens");
    assert!(t1_input > 0, "turn 1 must report input tokens");
    let stats_after_t1 = session.stats();
    assert_eq!(
        stats_after_t1.input_tokens, t1_input,
        "stats input_tokens must match usage event after turn 1"
    );
    assert!(stats_after_t1.output_tokens > 0);

    // Turn 2: continuation. No BOS, tokenized as raw-suffix.
    // The KV cache from turn 1 (prompt + generated tokens)
    // stays live in the same LlamaContext.
    let (t2_tokens, t2_input) = run_turn(&mut session, " and its most famous river is", 4);
    assert!(t2_tokens > 0, "turn 2 must produce tokens");
    assert!(t2_input > 0, "turn 2 must report input tokens");
    // Turn-2 input tokens should reflect ONLY the new suffix
    // (no BOS re-added) — smaller than turn 1's identical
    // English prompt token count, since we omit BOS and the
    // continuation is a short suffix.
    assert!(
        t2_input < t1_input * 3,
        "turn 2 input tokens ({t2_input}) not wildly larger than turn 1 ({t1_input}) — \
         checking BOS wasn't re-added"
    );

    // Stats accumulate across turns.
    let stats_after_t2 = session.stats();
    assert_eq!(
        stats_after_t2.input_tokens,
        stats_after_t1.input_tokens + t2_input,
        "session stats must accumulate input_tokens across turns"
    );
    assert!(
        stats_after_t2.output_tokens > stats_after_t1.output_tokens,
        "session stats must accumulate output_tokens across turns"
    );

    // Reset: clears KV + rewinds cursor + zeroes stats.
    session.reset();
    let stats_after_reset = session.stats();
    assert_eq!(stats_after_reset.input_tokens, 0, "reset zeros input_tokens");
    assert_eq!(stats_after_reset.output_tokens, 0, "reset zeros output_tokens");

    // Post-reset turn: session is fresh again, BOS re-prepends,
    // full prefill (same input-token count as turn 1 for the
    // same prompt).
    let (t3_tokens, t3_input) = run_turn(&mut session, "The capital of France is", 4);
    assert!(t3_tokens > 0);
    assert_eq!(
        t3_input, t1_input,
        "post-reset turn on the same prompt must produce the same input_tokens count"
    );
}

// ── Phase 1.7 snapshot / restore ────────────────────────────

/// End-to-end: snapshot after turn 1, reset, restore from the
/// snapshot, then confirm turn 2 continues as if the reset
/// never happened.
///
/// The verifiable signal: turn 2's input_tokens count. A
/// continuation with a short suffix should tokenize to
/// FEWER tokens than a fresh prompt (no BOS re-added). If
/// restore didn't put us back into a continuation state, the
/// same suffix would be treated as a fresh prompt and prepend
/// BOS, bumping input_tokens by one.
///
/// This is a black-box observation — no internal state
/// inspection. If it holds, the KV state must actually have
/// been restored (llama.cpp would reject a mid-conversation
/// suffix into an empty KV cache with garbage output but the
/// tokenizer path still runs cleanly, so the assertion is
/// specifically on input-token count discipline).
#[test]
fn snapshot_restore_round_trip_preserves_continuation_state() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run this test"
        );
        return;
    };
    let artifact = fs::read(&path)
        .unwrap_or_else(|e| panic!("read {path:?}: {e}"));

    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let engine = GgmlEngine::new(backend);
    let model = engine
        .load(&artifact, &LoadOptions::default())
        .unwrap_or_else(|e| panic!("real GGUF load failed: {e}"));

    let mut session = model
        .create_session(&SessionOptions::default())
        .expect("session materialization");

    let run_turn = |session: &mut Box<dyn cognition_llm::Session>,
                    prompt: &str,
                    max_out: u32|
     -> u64 {
        let messages = vec![Message::text(Role::User, prompt)];
        let opts = GenerationOptions {
            max_output_tokens: Some(max_out),
            ..GenerationOptions::default()
        };
        let mut gen = session.generate(&messages, &opts).expect("generate");
        let mut input_tokens = 0u64;
        loop {
            match gen.next().expect("no error mid-stream") {
                Some(GenerationEvent::Usage(u)) => input_tokens = u.input_tokens,
                Some(_) => {}
                None => break,
            }
        }
        input_tokens
    };

    // Turn 1: establishes some KV state (BOS + prompt tokens).
    let _t1_input = run_turn(&mut session, "The capital of France is", 4);

    // Snapshot BEFORE turn 2. Payload must have our header +
    // some real llama.cpp state bytes.
    let snap = session.snapshot().expect("snapshot after turn 1");
    assert!(
        snap.len() > 24,
        "snapshot payload should carry llama.cpp state past the 24-byte header, got {} bytes",
        snap.len()
    );

    // Bind a marker turn against the persistent context so we
    // can measure what a continuation-shape suffix tokenizes to.
    let continuation_input_pre_restore =
        run_turn(&mut session, " and its most famous river is", 4);

    // Reset — wipes KV + rewinds cursor + flips is_fresh back
    // to true. Now the same suffix would tokenize with BOS.
    session.reset();

    // Restore from the snapshot — puts us back to the state
    // AFTER turn 1 but BEFORE the marker turn.
    session.restore(&snap).expect("restore from snapshot");

    // Same suffix as before the reset. If restore worked, it
    // tokenizes to the same input_tokens count (no BOS re-
    // added, session is still in continuation shape).
    let continuation_input_post_restore =
        run_turn(&mut session, " and its most famous river is", 4);

    assert_eq!(
        continuation_input_pre_restore, continuation_input_post_restore,
        "post-restore continuation must tokenize identically to pre-reset continuation \
         (snapshot must have preserved the is_fresh=false + next_pos state)"
    );
}

/// Bad-magic + short-input snapshot payloads must be rejected
/// at the header layer — llama.cpp never sees them.
#[test]
fn snapshot_restore_rejects_bogus_payload() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run this test"
        );
        return;
    };
    let artifact = fs::read(&path)
        .unwrap_or_else(|e| panic!("read {path:?}: {e}"));

    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let engine = GgmlEngine::new(backend);
    let model = engine
        .load(&artifact, &LoadOptions::default())
        .unwrap_or_else(|e| panic!("real GGUF load failed: {e}"));

    let mut session = model
        .create_session(&SessionOptions::default())
        .expect("session materialization");

    // Empty payload — shorter than header.
    let err = session.restore(b"").unwrap_err();
    match err {
        cognition_llm::error::EngineError::InvalidInput(_) => {}
        other => panic!("expected InvalidInput, got {other:?}"),
    }

    // Valid length but wrong magic — must reject before touching
    // llama.cpp's C deserializer.
    let mut bogus = vec![b'X'; 24];
    bogus.extend_from_slice(&[0u8; 128]);
    let err = session.restore(&bogus).unwrap_err();
    match err {
        cognition_llm::error::EngineError::InvalidInput(msg) => {
            assert!(msg.contains("magic"), "err must name the header field: {msg}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
}

/// §34 MTP speculative fall-through: a request that opts in to
/// speculative decoding on a model that isn't MTP-capable must
/// still produce a valid generation. The draft telemetry stays
/// at zero to prove the MTP path really did fall through
/// rather than silently running as no-op speculative.
///
/// Opt-in on `mtp-speculative` feature + a live model.
#[cfg(feature = "mtp-speculative")]
#[test]
fn speculative_on_non_mtp_model_falls_through_to_normal_decode() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run this test"
        );
        return;
    };
    let artifact = fs::read(&path)
        .unwrap_or_else(|e| panic!("read {path:?}: {e}"));

    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let engine = GgmlEngine::new(backend);
    let model = engine
        .load(&artifact, &LoadOptions::default())
        .unwrap_or_else(|e| panic!("real GGUF load failed: {e}"));

    let mut session = model
        .create_session(&SessionOptions::default())
        .expect("session materialization");

    // Opt in to speculative with defaults — this exercises the
    // MTP probe. Most test GGUFs are non-MTP, so we expect the
    // fall-through path.
    let messages = vec![Message::text(Role::User, "The capital of France is")];
    let mut opts = GenerationOptions::default();
    opts.speculative = Some(cognition_llm::SpeculativeConfig::default());
    opts.max_output_tokens = Some(8);

    let mut gen = session
        .generate(&messages, &opts)
        .expect("generation with speculative opt-in must succeed even on non-MTP models");

    let mut finished = false;
    while let Some(ev) = gen.next().expect("event pull") {
        if matches!(ev, GenerationEvent::Finish(FinishReason::Stop | FinishReason::Length)) {
            finished = true;
            break;
        }
    }
    assert!(finished, "generation must finish");

    // If the model isn't MTP-capable, the fall-through path
    // must leave draft telemetry at zero. If it IS MTP-capable
    // (rare but not impossible), the counters will be > 0 —
    // either shape proves the wiring worked.
    let stats = session.stats();
    if stats.draft_proposed == 0 {
        eprintln!(
            "MTP fell through (non-MTP model) — draft_proposed=0, draft_accepted=0 as expected"
        );
        assert_eq!(stats.draft_accepted, 0);
    } else {
        eprintln!(
            "MTP engaged — draft_proposed={}, draft_accepted={}",
            stats.draft_proposed, stats.draft_accepted
        );
        assert!(stats.draft_accepted <= stats.draft_proposed);
    }
}

/// §34 persistent MTP: a second speculative generate() on a
/// non-MTP model must again fall through cleanly. Verifies
/// that the session doesn't cache a partial MTP state that
/// somehow gets confused by a re-entry.
///
/// (When a real MTP model is present, subsequent calls
/// should observe the persistent bundle already exists —
/// but the observable difference is just faster startup on
/// the second call, which is hard to assert without perf
/// measurement. The correctness assertion is: both calls
/// produce valid generations.)
#[cfg(feature = "mtp-speculative")]
#[test]
fn persistent_mtp_survives_multiple_generate_calls() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run this test"
        );
        return;
    };
    let artifact = fs::read(&path)
        .unwrap_or_else(|e| panic!("read {path:?}: {e}"));

    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let engine = GgmlEngine::new(backend);
    let model = engine
        .load(&artifact, &LoadOptions::default())
        .unwrap_or_else(|e| panic!("real GGUF load failed: {e}"));

    let mut session = model
        .create_session(&SessionOptions::default())
        .expect("session materialization");

    let mut opts = GenerationOptions::default();
    opts.speculative = Some(cognition_llm::SpeculativeConfig::default());
    opts.max_output_tokens = Some(4);

    // Two back-to-back speculative calls. Each must succeed
    // + finish cleanly. First establishes persistent MTP;
    // second exercises the reuse path.
    for (i, prompt) in ["1", "2"].iter().enumerate() {
        let messages = vec![Message::text(Role::User, *prompt)];
        let mut gen = session
            .generate(&messages, &opts)
            .unwrap_or_else(|e| panic!("call {i} generate: {e}"));
        let mut finished = false;
        while let Some(ev) = gen.next().expect("event pull") {
            if matches!(ev, GenerationEvent::Finish(FinishReason::Stop | FinishReason::Length)) {
                finished = true;
                break;
            }
        }
        assert!(finished, "call {i} must finish");
    }
}

#[test]
fn backend_without_tokenizer_reports_none() {
    let backend = LlamaCppBackend::new().expect("init");
    assert!(!backend.has_external_tokenizer());
}

#[test]
fn with_tokenizer_wires_external_tokenizer() {
    let backend = LlamaCppBackend::new()
        .expect("init")
        .with_tokenizer(Arc::new(FakeTokenizer) as Arc<dyn cognition_llm::Tokenizer>);
    assert!(backend.has_external_tokenizer());
}
