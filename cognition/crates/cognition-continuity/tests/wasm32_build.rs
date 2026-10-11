//! Cross-target wasm32-wasip2 build & test scaffolding.
//!
//! This file exists mainly to be picked up by
//! `cargo test --target wasm32-wasip2 --no-default-features`
//! and prove — under a real wasm runtime — that the core
//! substrate paths deserialize + hydrate correctly on the
//! same target the guest would run on.
//!
//! The core state, projection, bridge, batch, pipeline, and
//! prng modules all live in the default-features-off build so
//! a guest wasm importing `cognition-continuity` gets the same
//! freeze/hydrate primitives the host uses — the transport
//! layer stays host-only (behind the `transport-http` feature).

use cognition_continuity::{CognitionSessionSnapshot, CognitionSessionState};
use cognition_continuity::batch::BatchState;
use cognition_continuity::pipeline::{PipelineState, StageStateKind, PipelineStageState};
use cognition_continuity::prng::{seeded_next_token, REFERENCE_PROMPT_HASH, REFERENCE_SEED};
use cognition_continuity::state::{PrefixHint, SemanticState, StopCheckerSnapshot};
use cognition_llm::{ModelRef, TokenizerRef};
use cognition_model::Digest;
use wasm_continuity::Snapshotable;

#[test]
fn session_state_hydrate_works_on_this_target() {
    let state = CognitionSessionState::new(
        ModelRef {
            tri: "teg:model/wasm-target@sha256:0".into(),
        },
        TokenizerRef {
            tri: "teg:tokenizer/wasm-target@sha256:0".into(),
        },
        Digest::sha256_of(b"weights"),
        b"engine-bytes".to_vec(),
        SemanticState {
            prompt_ids: vec![1, 2, 3],
            prompt_text: None,
            decoded_ids: vec![10],
            sampler_stages: vec![],
            stop_checker: StopCheckerSnapshot {
                criteria: vec![],
                n_generated: 1,
                running: String::new(),
            },
            grammar_state: None,
            prefix_hint: Some(PrefixHint {
                key_hex: "aa".into(),
                hit_len_tokens: 3,
            }),
            options: cognition_llm::GenerationOptions::default(),
        },
    );
    let snap = CognitionSessionSnapshot::new(state);
    let logical = snap.snapshot_state();
    let back = CognitionSessionSnapshot::hydrate(&logical).unwrap();
    assert_eq!(snap, back);
}

#[test]
fn prng_reference_vector_agrees_with_native_host() {
    // The load-bearing cross-target proof. If this test passes
    // under `cargo test --target wasm32-wasip2` AND under
    // native, the substrate's PRNG produces byte-identical
    // output on both — same-seed handoff across the boundary
    // is safe.
    let first_four: Vec<u32> = (0..4)
        .map(|i| seeded_next_token(REFERENCE_SEED, i, REFERENCE_PROMPT_HASH))
        .collect();
    assert_eq!(
        first_four,
        vec![0x91ED, 0x8747, 0xA0BD, 0x1352]
    );
}

#[test]
fn empty_pipeline_hydrates_on_this_target() {
    let p = PipelineState::new("wasm-target:noop@0.1.0");
    let hydrated = p
        .hydrate(&FallthroughFactory)
        .expect("wasm-target pipeline hydration");
    assert_eq!(hydrated.stages.len(), 0);
}

#[test]
fn pipeline_with_stateless_stage_hydrates_on_this_target() {
    let mut p = PipelineState::new("wasm-target:passthrough@0.1.0");
    p.stages.push(PipelineStageState::new(
        "passthrough",
        "id",
        StageStateKind::Stateless,
    ));
    let hydrated = p.hydrate(&FallthroughFactory).unwrap();
    assert!(hydrated.stages.contains_key("passthrough"));
}

#[test]
fn empty_batch_state_survives_serde_on_this_target() {
    let state = BatchState {
        version: BatchState::SCHEMA_V1,
        next_seq: 1,
        stats: Default::default(),
        active: vec![],
        allocator: cognition_continuity::batch::AllocatorState {
            total_pages: 1,
            page_size: 16,
            next_id: 0,
            free: vec![],
            tables: vec![],
            lru: vec![],
        },
    };
    let bytes = serde_json::to_vec(&state).unwrap();
    let back: BatchState = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(state, back);
}

struct FallthroughFactory;
impl cognition_continuity::pipeline::StageFactory for FallthroughFactory {
    fn hydrate(
        &self,
        _stage: &PipelineStageState,
    ) -> Result<
        Option<cognition_continuity::pipeline::HydratedStage>,
        cognition_continuity::pipeline::StageFactoryError,
    > {
        Ok(None)
    }
}
