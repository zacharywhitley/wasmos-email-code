//! End-to-end integration test exercising the whole foundation
//! slice — pipeline-types + adapter-registry + component-
//! registry + diagnostics + validate + canonical — through the
//! §18 hand-landmark reference pipeline (TypedPlan variant).

use cognition_adapter_registry::AdapterRegistry;
use cognition_component_registry::ComponentRegistry;
use cognition_hand_landmark_demo::{build_hand_landmark_typed_plan, components, nodes};
use cognition_pipeline_canonical::PipelineIdentity;
use cognition_pipeline_types::EdgeMode;
use cognition_pipeline_validate::validate_typed_plan;
use cognition_typed_plan::BindingRef;

#[test]
fn pipeline_has_ten_components_and_ten_bindings() {
    let tp = build_hand_landmark_typed_plan();
    assert_eq!(tp.plan.components.len(), 10, "source + 8 stages + sink");
    assert_eq!(
        tp.plan.bindings.len(),
        10,
        "one per stage transition + branching source"
    );
}

#[test]
fn every_component_id_is_declared_publicly() {
    let tp = build_hand_landmark_typed_plan();
    let ids: Vec<&str> = tp.plan.components.iter().map(|c| c.id.as_str()).collect();
    for expected in [
        nodes::SOURCE,
        nodes::PALM_DETECT,
        nodes::NMS,
        nodes::ROI_EXTRACT,
        nodes::RESIZE_NORMALIZE,
        nodes::LANDMARKS_MODEL,
        nodes::LANDMARKS_DECODE,
        nodes::COORD_MAP,
        nodes::TRACKER,
        nodes::SINK,
    ] {
        assert!(ids.contains(&expected), "missing node id {expected}");
    }
    let sources: Vec<&str> = tp
        .plan
        .components
        .iter()
        .filter_map(|c| c.source.as_deref())
        .collect();
    for expected in [
        components::SOURCE,
        components::PALM_DETECT,
        components::NMS,
        components::ROI_EXTRACT,
        components::RESIZE_NORMALIZE,
        components::LANDMARKS_MODEL,
        components::LANDMARKS_DECODE,
        components::COORD_MAP,
        components::TRACKER,
        components::SINK,
    ] {
        assert!(sources.contains(&expected), "missing component id {expected}");
    }
}

#[test]
fn every_binding_is_stream_mode_with_latest_only_queue() {
    use cognition_pipeline_types::QueuePolicy;
    let tp = build_hand_landmark_typed_plan();
    for (i, binding) in tp.plan.bindings.iter().enumerate() {
        let br = BindingRef::from_binding(binding);
        assert_eq!(tp.mode_of(&br), EdgeMode::Stream, "binding {i} must be stream");
        let q = tp
            .queue_of(&br)
            .unwrap_or_else(|| panic!("binding {i} missing queue"));
        assert_eq!(q.policy, QueuePolicy::LatestOnly);
        assert_eq!(q.capacity, 1);
    }
}

#[test]
fn validate_produces_clean_report_with_empty_registries() {
    let tp = build_hand_landmark_typed_plan();
    let report = validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
    assert!(
        report.is_clean(),
        "reference pipeline must validate clean against empty registries: {:?}",
        report.diagnostics,
    );
}

#[test]
fn identity_of_reference_pipeline_is_stable() {
    let a = PipelineIdentity::from_typed_plan(&build_hand_landmark_typed_plan()).unwrap();
    let b = PipelineIdentity::from_typed_plan(&build_hand_landmark_typed_plan()).unwrap();
    assert_eq!(a.digest, b.digest);
    assert_eq!(a.hex_id().len(), 64);
    assert!(!a.bytes.is_empty());
}

#[test]
fn adjacent_pipelines_produce_different_digests() {
    // Mutate one binding's TypeTag side-table entry to prove
    // the digest is sensitive to plan content.
    let baseline = PipelineIdentity::from_typed_plan(&build_hand_landmark_typed_plan()).unwrap();
    let mut mutated = build_hand_landmark_typed_plan();
    let br = BindingRef::from_binding(&mutated.plan.bindings[0]);
    mutated.types.insert(
        br,
        cognition_pipeline_types::TypeTag::new(
            "tegmentum:cognition-vision@1.0.0",
            "types",
            "detection",
        ),
    );
    let mutated_id = PipelineIdentity::from_typed_plan(&mutated).unwrap();
    assert_ne!(
        baseline.digest, mutated_id.digest,
        "mutated plan must produce a different digest",
    );
}
