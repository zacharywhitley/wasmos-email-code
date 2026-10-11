//! Phase 3b acceptance test — freeze a multi-stage pipeline
//! (LlmSession + Batch + Stateless + Opaque), ship it through
//! JSON, hydrate on the destination, and prove the composite
//! state survived byte-for-byte plus the per-stage handles
//! carry the right shape.

use std::collections::BTreeMap;

use cognition_continuity::batch::{
    ActiveRequestState, AllocatorState, BatchState, BatcherStatsSerde,
};
use cognition_continuity::pipeline::{
    HydratedStage, PauseReason, PipelineEdgeState, PipelinePosition, PipelineStageState,
    PipelineState, StageFactory, StageFactoryError, StageStateKind,
};
use cognition_continuity::state::{PrefixHint, SemanticState, StopCheckerSnapshot};
use cognition_continuity::CognitionSessionState;
use cognition_llm::{ModelRef, TokenizerRef};
use cognition_model::Digest;

fn session_state(seed: u8) -> CognitionSessionState {
    CognitionSessionState::new(
        ModelRef {
            tri: format!("teg:model/mock@sha256:{seed:02x}"),
        },
        TokenizerRef {
            tri: format!("teg:tokenizer/mock@sha256:{seed:02x}"),
        },
        Digest::sha256_of(&[seed]),
        vec![seed; 4],
        SemanticState {
            prompt_ids: vec![1, 2, 3],
            prompt_text: Some(format!("prompt {seed}")),
            decoded_ids: vec![10, 11, 12],
            sampler_stages: vec![],
            stop_checker: StopCheckerSnapshot {
                criteria: vec![],
                n_generated: 3,
                running: "abc".into(),
            },
            grammar_state: None,
            prefix_hint: Some(PrefixHint {
                key_hex: format!("{seed:02x}"),
                hit_len_tokens: 3,
            }),
            options: Default::default(),
        },
    )
}

fn batch_state() -> BatchState {
    BatchState {
        version: BatchState::SCHEMA_V1,
        next_seq: 4,
        stats: BatcherStatsSerde::default(),
        active: vec![ActiveRequestState {
            seq_id: 2,
            max_output_tokens: 8,
            output_tokens: 3,
            tokens: vec![100, 101, 102],
            done: false,
            finish: None,
        }],
        allocator: AllocatorState {
            total_pages: 4,
            page_size: 16,
            next_id: 1,
            free: vec![],
            tables: vec![],
            lru: vec![],
        },
    }
}

fn whisper_pipeline() -> PipelineState {
    let mut p = PipelineState::new("openai:whisper-small@0.1.0");
    p.stages = vec![
        PipelineStageState::new(
            "decode",
            "cognition-audio-decode",
            StageStateKind::Stateless,
        ),
        PipelineStageState::new(
            "features",
            "whisper-feature",
            StageStateKind::Opaque {
                component_hint: "mel-cache".into(),
                bytes: vec![1, 2, 3, 4],
            },
        ),
        PipelineStageState::new(
            "encoder",
            "whisper-encoder",
            StageStateKind::LlmSession(session_state(0xAB)),
        ),
        PipelineStageState::new(
            "generation",
            "cognition-generation",
            StageStateKind::Batch(batch_state()),
        ),
        PipelineStageState::new(
            "decoder",
            "whisper-decoder",
            StageStateKind::LlmSession(session_state(0xCD)),
        ),
    ];
    p.edges = vec![
        PipelineEdgeState::value(
            "features",
            "encoder",
            vec![vec![10, 20, 30], vec![40, 50]],
        ),
        PipelineEdgeState::value("encoder", "generation", vec![]),
        PipelineEdgeState::value("generation", "decoder", vec![vec![255]]),
    ];
    p.position = PipelinePosition {
        step: 123,
        pause_hints: {
            let mut m = BTreeMap::new();
            m.insert("generation".into(), PauseReason::WaitingForCapacity);
            m
        },
    };
    p
}

/// Factory that maps `LlmSession` stages to a synthesized
/// Opaque handle carrying just the model TRI — enough to prove
/// the factory saw the right shape without wiring a real
/// engine.
struct TriAwareFactory;

impl StageFactory for TriAwareFactory {
    fn hydrate(
        &self,
        stage: &PipelineStageState,
    ) -> Result<Option<HydratedStage>, StageFactoryError> {
        match &stage.kind {
            StageStateKind::LlmSession(s) => Ok(Some(HydratedStage::Opaque {
                component_hint: format!(
                    "model:{} tokenizer:{}",
                    s.model_ref.tri, s.tokenizer_ref.tri
                ),
                bytes: s.engine_bytes.clone(),
            })),
            _ => Ok(None),
        }
    }
}

#[test]
fn whisper_pipeline_survives_freeze_hydrate_round_trip() {
    let src = whisper_pipeline();
    src.validate().unwrap();

    // Ship — JSON is the current wire form.
    let wire = serde_json::to_vec(&src).unwrap();
    let received: PipelineState = serde_json::from_slice(&wire).unwrap();
    assert_eq!(src, received, "serde round-trip is bit-identical");

    // Hydrate on the destination.
    let hydrated = received.hydrate(&TriAwareFactory).unwrap();
    assert_eq!(hydrated.composition_id, "openai:whisper-small@0.1.0");
    assert_eq!(hydrated.position.step, 123);
    assert_eq!(
        hydrated.position.pause_hints.get("generation"),
        Some(&PauseReason::WaitingForCapacity)
    );

    // Every stage produced a handle.
    assert_eq!(hydrated.stages.len(), 5);
    assert!(matches!(
        hydrated.stages.get("decode"),
        Some(HydratedStage::Stateless)
    ));
    // Two LlmSession stages went through TriAwareFactory → Opaque
    // with the model TRI embedded in the hint.
    match hydrated.stages.get("encoder").unwrap() {
        HydratedStage::Opaque { component_hint, .. } => {
            assert!(component_hint.contains("teg:model/mock@sha256:ab"));
        }
        other => panic!("encoder expected Opaque, got {other:?}"),
    }
    match hydrated.stages.get("decoder").unwrap() {
        HydratedStage::Opaque { component_hint, .. } => {
            assert!(component_hint.contains("teg:model/mock@sha256:cd"));
        }
        other => panic!("decoder expected Opaque, got {other:?}"),
    }
    // Opaque + Batch fall through the TriAwareFactory → Opaque.
    match hydrated.stages.get("features").unwrap() {
        HydratedStage::Opaque { component_hint, bytes } => {
            assert_eq!(component_hint, "mel-cache");
            assert_eq!(bytes, &vec![1, 2, 3, 4]);
        }
        other => panic!("features expected Opaque, got {other:?}"),
    }

    // Edge buffers survive verbatim.
    let features_to_encoder = hydrated
        .edges
        .iter()
        .find(|e| e.from_stage == "features" && e.to_stage == "encoder")
        .unwrap();
    assert_eq!(features_to_encoder.buffered.len(), 2);
    assert_eq!(features_to_encoder.buffered[0], vec![10, 20, 30]);
    assert_eq!(features_to_encoder.buffered[1], vec![40, 50]);
    let gen_to_decoder = hydrated
        .edges
        .iter()
        .find(|e| e.from_stage == "generation" && e.to_stage == "decoder")
        .unwrap();
    assert_eq!(gen_to_decoder.buffered, vec![vec![255]]);
}

#[test]
fn validate_before_hydrate_catches_bogus_edges() {
    let mut p = whisper_pipeline();
    p.edges.push(PipelineEdgeState::value(
        "features",
        "no-such-destination",
        vec![],
    ));
    let err = p.hydrate(&TriAwareFactory).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("no-such-destination"), "{msg}");
}
