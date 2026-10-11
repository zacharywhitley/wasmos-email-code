//! C.1 pilot: MediaPipe `template_matching_desktop` graph
//! projected onto a cognition [`TypedPlan`].
//!
//! `template_matching_desktop` is one of the five 100%-§40-mapped
//! graphs from the 21-graph full-corpus validation
//! (docs/spec/cognition-component-pipeline-framework.md §2140).
//! Twelve calculators, every one resolves to a cognition-side
//! §40 row.  This crate expresses that shape as a `TypedPlan`
//! the runtime scheduler drives — the same shape B.3 will
//! drive for `hand_landmark_desktop_live` once the underlying
//! wasm components exist.
//!
//! The shape (matching the MediaPipe pbtxt):
//!
//! ```text
//!  source_frame ─► gpu_buffer_to_image_frame ─► scale_image ┐
//!                                                            ├─► feature_matching
//!  template_image ─► scale_image_template ─► feature_extract ┘
//!                                                            ↓
//!                                                        keypoints
//!                                                            ↓
//!                                          annotation_renderer ← source_frame
//!                                                            ↓
//!                                        image_frame_to_gpu_buffer
//!                                                            ↓
//!                                                       output_frame
//! ```
//!
//! Every edge is value-mode single-shot (no queues) — one
//! frame in, one frame + keypoints out.  Perfect for a
//! request/response verb like `cognition::detect_template()`
//! (verb catalog extension out of scope for A.2.x).

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use cognition_pipeline_types::TypeTag;
use cognition_typed_plan::{BindingRef, TypedPlan};
use cognition_vision::Image;
use wasmos_compose::plan::{
    ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy, ResourceLimits,
};

/// Node identifiers used by the reference pipeline.  Public so
/// downstream tests can name them without magic-string
/// duplication.
pub mod nodes {
    /// Live-camera image source.  MediaPipe:
    /// `input_video`.
    pub const SOURCE_FRAME: &str = "source-frame";
    /// Template image source (the pattern to match).  MediaPipe:
    /// `template_image`.
    pub const TEMPLATE_IMAGE: &str = "template-image";
    /// GPU-buffer-to-image-frame conversion for the source.
    pub const SOURCE_TO_CPU: &str = "source-to-cpu";
    /// GPU-buffer-to-image-frame conversion for the template.
    pub const TEMPLATE_TO_CPU: &str = "template-to-cpu";
    /// Downscale the source frame for feature extraction.
    pub const SCALE_SOURCE: &str = "scale-source";
    /// Downscale the template frame.
    pub const SCALE_TEMPLATE: &str = "scale-template";
    /// Extract feature keypoints from the source.
    pub const FEATURE_EXTRACT_SOURCE: &str = "feature-extract-source";
    /// Extract feature keypoints from the template.
    pub const FEATURE_EXTRACT_TEMPLATE: &str = "feature-extract-template";
    /// Match source keypoints against template keypoints.
    pub const FEATURE_MATCH: &str = "feature-match";
    /// Overlay match markers on the source frame.
    pub const ANNOTATE: &str = "annotate";
    /// Convert annotated image back to GPU buffer.
    pub const OUTPUT_TO_GPU: &str = "output-to-gpu";
    /// Live-preview sink.
    pub const SINK: &str = "sink";
}

/// Component references for each node.  These are the wasm
/// component ids the runtime resolver looks up.  Real wasm
/// components matching these ids are the second-slice
/// deliverable — this crate ships the graph shape.
pub mod components {
    /// See [`super::nodes::SOURCE_FRAME`].
    pub const SOURCE_FRAME: &str = "cognition:mediapipe/source-frame";
    /// See [`super::nodes::TEMPLATE_IMAGE`].
    pub const TEMPLATE_IMAGE: &str = "cognition:mediapipe/template-image";
    /// See [`super::nodes::SOURCE_TO_CPU`].
    pub const SOURCE_TO_CPU: &str = "cognition:mediapipe/gpu-buffer-to-image-frame";
    /// See [`super::nodes::TEMPLATE_TO_CPU`].
    pub const TEMPLATE_TO_CPU: &str = "cognition:mediapipe/gpu-buffer-to-image-frame";
    /// See [`super::nodes::SCALE_SOURCE`].
    pub const SCALE_SOURCE: &str = "cognition:mediapipe/scale-image";
    /// See [`super::nodes::SCALE_TEMPLATE`].
    pub const SCALE_TEMPLATE: &str = "cognition:mediapipe/scale-image";
    /// See [`super::nodes::FEATURE_EXTRACT_SOURCE`].
    pub const FEATURE_EXTRACT_SOURCE: &str = "cognition:mediapipe/feature-extract";
    /// See [`super::nodes::FEATURE_EXTRACT_TEMPLATE`].
    pub const FEATURE_EXTRACT_TEMPLATE: &str = "cognition:mediapipe/feature-extract";
    /// See [`super::nodes::FEATURE_MATCH`].
    pub const FEATURE_MATCH: &str = "cognition:mediapipe/feature-match";
    /// See [`super::nodes::ANNOTATE`].
    pub const ANNOTATE: &str = "cognition:mediapipe/annotation-overlay";
    /// See [`super::nodes::OUTPUT_TO_GPU`].
    pub const OUTPUT_TO_GPU: &str = "cognition:mediapipe/image-frame-to-gpu-buffer";
    /// See [`super::nodes::SINK`].
    pub const SINK: &str = "cognition:mediapipe/sink";
}

/// Build the reference `template_matching_desktop`
/// [`TypedPlan`] directly.  12 components + 12 value-mode
/// bindings matching the MediaPipe pbtxt.
pub fn build_template_matching_typed_plan() -> TypedPlan {
    let image = Image::type_tag();
    let keypoints = TypeTag::new(
        "tegmentum:cognition-vision@1.0.0",
        "types",
        "landmark-list",
    );

    let stages = [
        (nodes::SOURCE_FRAME, components::SOURCE_FRAME),
        (nodes::TEMPLATE_IMAGE, components::TEMPLATE_IMAGE),
        (nodes::SOURCE_TO_CPU, components::SOURCE_TO_CPU),
        (nodes::TEMPLATE_TO_CPU, components::TEMPLATE_TO_CPU),
        (nodes::SCALE_SOURCE, components::SCALE_SOURCE),
        (nodes::SCALE_TEMPLATE, components::SCALE_TEMPLATE),
        (nodes::FEATURE_EXTRACT_SOURCE, components::FEATURE_EXTRACT_SOURCE),
        (nodes::FEATURE_EXTRACT_TEMPLATE, components::FEATURE_EXTRACT_TEMPLATE),
        (nodes::FEATURE_MATCH, components::FEATURE_MATCH),
        (nodes::ANNOTATE, components::ANNOTATE),
        (nodes::OUTPUT_TO_GPU, components::OUTPUT_TO_GPU),
        (nodes::SINK, components::SINK),
    ];
    let comps: Vec<ComponentSpec> = stages
        .iter()
        .map(|(id, source)| ComponentSpec {
            id: (*id).into(),
            digest: Vec::new(),
            source: Some((*source).into()),
        })
        .collect();

    let edge_specs: [(&str, &str, &str, &str, &TypeTag); 12] = [
        (nodes::SOURCE_FRAME, "out", nodes::SOURCE_TO_CPU, "in", &image),
        (nodes::SOURCE_TO_CPU, "out", nodes::SCALE_SOURCE, "in", &image),
        (nodes::SCALE_SOURCE, "out", nodes::FEATURE_EXTRACT_SOURCE, "in", &image),
        (nodes::TEMPLATE_IMAGE, "out", nodes::TEMPLATE_TO_CPU, "in", &image),
        (nodes::TEMPLATE_TO_CPU, "out", nodes::SCALE_TEMPLATE, "in", &image),
        (nodes::SCALE_TEMPLATE, "out", nodes::FEATURE_EXTRACT_TEMPLATE, "in", &image),
        (nodes::FEATURE_EXTRACT_SOURCE, "keypoints", nodes::FEATURE_MATCH, "source", &keypoints),
        (nodes::FEATURE_EXTRACT_TEMPLATE, "keypoints", nodes::FEATURE_MATCH, "template", &keypoints),
        (nodes::SOURCE_TO_CPU, "annotation_in", nodes::ANNOTATE, "frame", &image),
        (nodes::FEATURE_MATCH, "matches", nodes::ANNOTATE, "overlay", &keypoints),
        (nodes::ANNOTATE, "out", nodes::OUTPUT_TO_GPU, "in", &image),
        (nodes::OUTPUT_TO_GPU, "out", nodes::SINK, "in", &image),
    ];
    let bindings: Vec<ImportBinding> = edge_specs
        .iter()
        .map(|(provider, export, consumer, import, _)| ImportBinding {
            consumer_id: Some((*consumer).into()),
            import_name: (*import).into(),
            provider_id: (*provider).into(),
            export_name: (*export).into(),
            rename: None,
        })
        .collect();

    let plan = PlanV1 {
        version: "1".into(),
        root: nodes::SOURCE_FRAME.into(),
        components: comps,
        bindings,
        secrets: Vec::new(),
        policy: Policy {
            determinism: DeterminismMode::Audit,
            capabilities: Vec::new(),
            tenant: None,
            limits: ResourceLimits {
                cpu_ms: None,
                memory_bytes: None,
                io_ops: None,
            },
        },
        linkage: LinkageMode::Static,
        explicit_exports: Vec::new(),
    };
    let mut tp = TypedPlan::from_plan(plan);
    for ((_p, _e, _c, _i, tag), binding) in
        edge_specs.iter().zip(tp.plan.bindings.clone().iter())
    {
        let br = BindingRef::from_binding(binding);
        tp = tp.with_type(br, (*tag).clone());
    }
    tp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_has_twelve_components() {
        // Per the MediaPipe corpus survey — 12 calculators, all
        // §40-mapped.
        let tp = build_template_matching_typed_plan();
        assert_eq!(tp.plan.components.len(), 12);
    }

    #[test]
    fn typed_plan_variant_carries_every_binding() {
        let tp = build_template_matching_typed_plan();
        // The PipelineGraph has 12 edges; TypedPlan bindings
        // must match.
        assert_eq!(tp.plan.bindings.len(), 12);
    }

    #[test]
    fn xyflow_export_matches_schema() {
        // Reuses the B.4 xyflow emit to prove the C.1 pipeline
        // renders through the same viewer.
        let tp = build_template_matching_typed_plan();
        let value = tp.to_xyflow_value();
        assert_eq!(value["schema"], cognition_typed_plan::XYFLOW_SCHEMA);
        assert_eq!(value["nodes"].as_array().unwrap().len(), 12);
        assert_eq!(value["edges"].as_array().unwrap().len(), 12);
    }
}
