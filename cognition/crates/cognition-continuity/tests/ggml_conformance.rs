#![cfg(feature = "real-engine-conformance")]
//! Real-engine continuity conformance — cognition-ggml-adapter.
//!
//! Phase 1 acceptance from
//! `docs/spec/cognition-inference-continuity.md`:
//! `cognition-ggml-adapter in Node ↔ cognition-ggml-adapter in
//! Wasmtime round-trip determinism.` This file ships the
//! same-host analogue of that acceptance test — a real
//! llama.cpp session on the source, freeze via
//! `SourceBridge`, hydrate on a destination session against
//! the same model, resume decode, and assert the resumed
//! session's continuation behavior is consistent with the
//! source's.
//!
//! # Skip semantics
//!
//! - Skips when `COGNITION_GGML_TEST_MODEL` isn't set — no
//!   GGUF, no test. This mirrors the discipline that
//!   cognition-ggml-adapter's own snapshot/restore tests
//!   already established.
//! - Requires the `llama-cpp` feature on cognition-ggml-adapter.
//!   The dev-dep in Cargo.toml pins it on, so a `cargo test`
//!   on cognition-continuity gets it for free.

use std::path::PathBuf;

use cognition_continuity::{
    bridge_component_identity, ContinuityPolicy, DestinationBridge, SemanticState, SourceBridge,
    StopCheckerSnapshot,
};
use cognition_ggml_adapter::{GgmlEngine, LlamaCppBackend};
use cognition_llm::{
    Generation, GenerationEvent, GenerationOptions, LlmEngine, LoadOptions, Message, ModelRef,
    Role, SessionOptions, TokenizerRef,
};
use cognition_model::Digest;
use wasm_continuity::ProfileRegistry;
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceGuard;

fn resolve_model_path() -> Option<PathBuf> {
    std::env::var_os("COGNITION_GGML_TEST_MODEL").map(PathBuf::from)
}

/// Consume a generation stream until it ends, returning
/// (input_tokens, output_tokens_count).
fn drain(gen: &mut Box<dyn Generation>) -> (u64, usize) {
    let mut input = 0u64;
    let mut output = 0usize;
    loop {
        match gen.next().expect("no error mid-stream") {
            Some(GenerationEvent::Text(_)) => output += 1,
            Some(GenerationEvent::Usage(u)) => input = u.input_tokens,
            Some(_) => {}
            None => break,
        }
    }
    (input, output)
}

/// Real-engine acceptance — mirrors §12.1's determinism claim
/// against a live llama.cpp session.
///
/// The observation the test gates on: a session that has
/// received freeze/hydrate carries its `next_pos` and
/// `is_fresh=false` state, so a suffix prompt tokenizes without
/// re-adding BOS. If freeze/hydrate through the bridge broke
/// that discipline, the same suffix would tokenize to
/// `input_tokens + 1` on the destination.
///
/// Same black-box signal cognition-ggml-adapter's own
/// snapshot/restore test uses, extended to route through
/// SourceBridge + DestinationBridge (i.e., through the wasm-
/// continuity substrate) rather than the raw
/// `Session::snapshot` / `Session::restore` API.
#[test]
fn ggml_freeze_restore_through_bridge_preserves_continuation_state() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run the real-engine conformance test"
        );
        return;
    };
    let artifact_bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));

    // ── Source: load, warm with one turn, snapshot next-suffix
    //    input token count for the baseline.
    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let engine = GgmlEngine::new(backend);
    let src_model = engine
        .load(&artifact_bytes, &LoadOptions::default())
        .unwrap_or_else(|e| panic!("real GGUF load failed: {e}"));
    let mut src_session = src_model
        .create_session(&SessionOptions::default())
        .expect("source session");

    // Warm the source session so KV state exists.
    let opts = GenerationOptions {
        max_output_tokens: Some(4),
        ..GenerationOptions::default()
    };
    let mut warm =
        src_session.generate(&[Message::text(Role::User, "The capital of France is")], &opts).unwrap();
    let _ = drain(&mut warm);

    // Baseline: how does the SAME suffix tokenize while the
    // source session is still hot (is_fresh=false)?
    let mut suffix_pre = src_session
        .generate(
            &[Message::text(Role::User, " and its most famous river is")],
            &opts,
        )
        .unwrap();
    let (suffix_input_baseline, _) = drain(&mut suffix_pre);

    // ── Freeze source through SourceBridge.
    let src_substrate = Substrate::new(ProfileRegistry::new());
    let workload = wasm_continuity::WorkloadId::new();
    let fence = FenceGuard::new(workload, wasm_continuity::Generation::new(1));
    let semantic = SemanticState {
        prompt_ids: vec![],
        prompt_text: Some("continuation-under-continuity".into()),
        decoded_ids: vec![],
        sampler_stages: vec![],
        stop_checker: StopCheckerSnapshot {
            criteria: vec![],
            n_generated: 0,
            running: String::new(),
        },
        grammar_state: None,
        prefix_hint: None,
        options: opts.clone(),
    };
    let bridge = SourceBridge {
        substrate: &src_substrate,
        fence: &fence,
        policy: ContinuityPolicy::default(),
    };
    let envelope = bridge
        .freeze(
            &*src_session,
            ModelRef {
                tri: "teg:model/gguf@sha256:0".into(),
            },
            TokenizerRef {
                tri: "teg:tokenizer/gguf@sha256:0".into(),
            },
            Digest::sha256_of(&artifact_bytes),
            semantic,
        )
        .expect("bridge freeze against real llama.cpp session");

    // ── Ship: serialize + deserialize simulates the HTTP wire.
    let wire = serde_json::to_vec(&envelope).unwrap();
    let received: wasm_continuity::ContinuityEnvelope =
        serde_json::from_slice(&wire).unwrap();

    // ── Destination: same engine + same weights + fresh
    //    session, then restore through DestinationBridge.
    let dst_backend = LlamaCppBackend::new().expect("llama.cpp init dst");
    let dst_engine = GgmlEngine::new(dst_backend);
    let dst_model = dst_engine
        .load(&artifact_bytes, &LoadOptions::default())
        .expect("destination GGUF load");
    let dst_substrate = Substrate::new(ProfileRegistry::new());
    let dst_bridge = DestinationBridge {
        substrate: &dst_substrate,
        policy: ContinuityPolicy::default(),
        expected_component: bridge_component_identity(),
        model: &*dst_model,
        session_options: SessionOptions::default(),
    };
    let mut hydrated = dst_bridge
        .restore(&received, wasm_continuity::Generation::new(1))
        .expect("destination bridge restore against real llama.cpp");
    assert_eq!(
        hydrated.activated_generation,
        wasm_continuity::Generation::new(2)
    );

    // ── Same suffix on the restored destination session. If
    //    freeze/hydrate through the bridge preserved the
    //    continuation state, this tokenizes to the SAME
    //    input_tokens count as the baseline. A broken hydrate
    //    would reset is_fresh=true and prepend BOS, bumping
    //    the count by one.
    let mut suffix_post = hydrated
        .session
        .generate(
            &[Message::text(Role::User, " and its most famous river is")],
            &opts,
        )
        .expect("post-restore generate");
    let (suffix_input_after, _) = drain(&mut suffix_post);

    assert_eq!(
        suffix_input_baseline, suffix_input_after,
        "post-hydrate continuation must tokenize identically to pre-freeze continuation \
         — SourceBridge → serialize → DestinationBridge must preserve \
         llama.cpp's is_fresh=false + next_pos state"
    );
}

/// Component-mismatch preflight check against a real session —
/// proves the substrate's identity gate fires on a real
/// destination too, not just against the seeded mock.
#[test]
fn ggml_component_mismatch_rejects_before_engine_touch() {
    let Some(path) = resolve_model_path() else {
        eprintln!(
            "SKIP: set COGNITION_GGML_TEST_MODEL to a GGUF path to run the real-engine conformance test"
        );
        return;
    };
    let artifact_bytes = std::fs::read(&path).unwrap();

    let backend = LlamaCppBackend::new().expect("llama.cpp init");
    let engine = GgmlEngine::new(backend);
    let model = engine
        .load(&artifact_bytes, &LoadOptions::default())
        .expect("real GGUF load");
    let mut session = model
        .create_session(&SessionOptions::default())
        .expect("session");
    // Warm so snapshot has something to serialize.
    let mut warm = session
        .generate(
            &[Message::text(Role::User, "hi")],
            &GenerationOptions {
                max_output_tokens: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
    let _ = drain(&mut warm);

    let src_substrate = Substrate::new(ProfileRegistry::new());
    let workload = wasm_continuity::WorkloadId::new();
    let fence = FenceGuard::new(workload, wasm_continuity::Generation::new(1));
    let envelope = SourceBridge {
        substrate: &src_substrate,
        fence: &fence,
        policy: ContinuityPolicy::default(),
    }
    .freeze(
        &*session,
        ModelRef {
            tri: "teg:model/gguf@sha256:0".into(),
        },
        TokenizerRef {
            tri: "teg:tokenizer/gguf@sha256:0".into(),
        },
        Digest::sha256_of(&artifact_bytes),
        SemanticState {
            prompt_ids: vec![],
            prompt_text: None,
            decoded_ids: vec![],
            sampler_stages: vec![],
            stop_checker: StopCheckerSnapshot {
                criteria: vec![],
                n_generated: 0,
                running: String::new(),
            },
            grammar_state: None,
            prefix_hint: None,
            options: GenerationOptions::default(),
        },
    )
    .expect("freeze");

    // Destination with a deliberately-wrong expected component.
    let dst_substrate = Substrate::new(ProfileRegistry::new());
    let dst_backend = LlamaCppBackend::new().expect("dst llama.cpp");
    let dst_engine = GgmlEngine::new(dst_backend);
    let dst_model = dst_engine
        .load(&artifact_bytes, &LoadOptions::default())
        .unwrap();
    let bogus = wasm_continuity::ComponentIdentity {
        name: "stranger".into(),
        version: "9.9.9".into(),
        digest: wasm_continuity::ComponentDigest::blake3_of(b"wrong"),
    };
    let err = DestinationBridge {
        substrate: &dst_substrate,
        policy: ContinuityPolicy::default(),
        expected_component: bogus,
        model: &*dst_model,
        session_options: SessionOptions::default(),
    }
    .restore(&envelope, wasm_continuity::Generation::new(1))
    .expect_err("component mismatch must reject");

    assert!(matches!(
        err,
        cognition_continuity::RestoreError::Preflight(
            cognition_continuity::PreflightError::ComponentMismatch { .. }
        )
    ));
}
