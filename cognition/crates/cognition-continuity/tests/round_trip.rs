//! Same-host round-trip test — Phase 0 acceptance criterion.
//!
//! Freeze a session → seal an envelope → verify integrity →
//! hydrate → assert the projected state comes back
//! bit-identical. No engine needed for the state-only path;
//! the bridge's engine wire-up is exercised in
//! `tests/determinism.rs`.

use cognition_continuity::{
    bridge_component_identity, CognitionSessionSnapshot, CognitionSessionState, ContinuityPolicy,
    PrefixHint, SemanticState, StopCheckerSnapshot,
};
use cognition_llm::{
    GenerationOptions, ModelRef, SamplerStage, StopCriterion, TokenizerRef,
};
use cognition_model::Digest;
use wasm_continuity::{
    ContinuityEnvelope, EnvelopeBody, Generation, LogicalEncoding, Snapshotable, WorkloadId,
};

fn sample_state() -> CognitionSessionState {
    CognitionSessionState::new(
        ModelRef {
            tri: "teg:model/mock/round-trip@sha256:0000".into(),
        },
        TokenizerRef {
            tri: "teg:tokenizer/mock/round-trip@sha256:0000".into(),
        },
        Digest::sha256_of(b"round-trip-artifact"),
        b"opaque-engine-blob".to_vec(),
        SemanticState {
            prompt_ids: vec![101, 102, 103, 104],
            prompt_text: Some("round-trip prompt".into()),
            decoded_ids: vec![200, 201, 202],
            sampler_stages: vec![
                SamplerStage::Temperature { value: 0.7 },
                SamplerStage::TopK { k: 40 },
                SamplerStage::Dist { seed: Some(42) },
            ],
            stop_checker: StopCheckerSnapshot {
                criteria: vec![
                    StopCriterion::MaxTokens { n: 32 },
                    StopCriterion::StopString {
                        strings: vec!["<end>".into()],
                    },
                ],
                n_generated: 3,
                running: "abc".into(),
            },
            grammar_state: None,
            prefix_hint: Some(PrefixHint {
                key_hex: "deadbeef".into(),
                hit_len_tokens: 4,
            }),
            options: GenerationOptions {
                max_output_tokens: Some(64),
                temperature: Some(0.7),
                top_k: Some(40),
                seed: Some(42),
                ..Default::default()
            },
        },
    )
}

/// Seal the [`Snapshotable`]'s projected state into a full
/// [`ContinuityEnvelope`] without threading a substrate. Uses
/// the same fields the substrate would populate; skips the
/// FenceGuard machinery so the test stays hermetic to the
/// bridge's serialization contract.
fn seal_envelope(snap: &CognitionSessionSnapshot) -> ContinuityEnvelope {
    let logical_state = snap.snapshot_state();
    let workload_id = WorkloadId::new();
    let source_generation = Generation::new(1);
    let component = CognitionSessionSnapshot::workload_identity();
    EnvelopeBody::new(workload_id, source_generation, component, logical_state)
        .seal()
        .expect("canonical JSON always succeeds for CognitionSessionState")
}

#[test]
fn snapshot_state_round_trips_bit_identical() {
    let state = sample_state();
    let snap = CognitionSessionSnapshot::new(state);

    let logical = snap.snapshot_state();
    assert_eq!(logical.encoding, LogicalEncoding::Json);
    assert_eq!(logical.version, CognitionSessionState::SCHEMA_V1);

    let restored = CognitionSessionSnapshot::hydrate(&logical).unwrap();
    assert_eq!(snap, restored);
}

#[test]
fn envelope_seal_and_verify_round_trip() {
    let snap = CognitionSessionSnapshot::new(sample_state());
    let envelope = seal_envelope(&snap);
    envelope
        .verify_integrity()
        .expect("integrity digest matches body");
    let restored = CognitionSessionSnapshot::hydrate(&envelope.body.logical_state).unwrap();
    assert_eq!(snap, restored);
}

#[test]
fn tampered_envelope_fails_integrity() {
    let snap = CognitionSessionSnapshot::new(sample_state());
    let mut envelope = seal_envelope(&snap);
    // Mutate the logical state's bytes AFTER sealing — the
    // integrity digest was computed over the pristine body.
    envelope.body.logical_state.bytes.push(0xFF);
    let err = envelope.verify_integrity().unwrap_err();
    assert!(
        matches!(err, wasm_continuity::EnvelopeError::IntegrityMismatch),
        "expected IntegrityMismatch, got {err:?}"
    );
}

#[test]
fn bridge_component_identity_stable_across_calls() {
    let a = bridge_component_identity();
    let b = bridge_component_identity();
    assert_eq!(a, b);
    assert_eq!(a.name, "cognition-continuity");
}

#[test]
fn policy_default_is_strict() {
    let p = ContinuityPolicy::default();
    assert!(!p.verify_prompt_retokenize);
    assert!(!p.allow_inline_artifact);
    assert!(p.require_identical_package);
    assert!(!p.include_prompt_text);
}
