//! C.2 pilot: MediaPipe `face_detection_desktop_live` graph
//! projected onto a cognition [`TypedPlan`].
//!
//! `face_detection_desktop_live` is one of the five
//! 100%-§40-mapped graphs from the 21-graph full-corpus
//! validation (docs/spec/cognition-component-pipeline-framework.md
//! §2122).  Ten calculators, all §40-mapped.
//!
//! Second pilot after
//! [`cognition-template-matching-demo`](../cognition_template_matching_demo/) —
//! establishes that the shape pattern repeats trivially across
//! the corpus.  C.2 broader coverage follows the same pattern.
//!
//! Shape (matching the MediaPipe pbtxt):
//!
//! ```text
//!  input_video ─► gpu_buffer_to_image_frame ─► resize
//!                                                │
//!                                                ▼
//!                                       tflite_face_detector
//!                                                │
//!                                                ▼
//!                                       detections ─► ssd_decoder
//!                                                        │
//!                                                        ▼
//!                                                nms_processor
//!                                                        │
//!                                                        ▼
//!                                             detection_labeler
//!                                                        │
//!                                                        ▼
//!                                            detection_renderer
//!                                                        │
//!                                                        ▼
//!                                          image_frame_to_gpu_buffer
//!                                                        │
//!                                                        ▼
//!                                                       sink
//! ```
//!
//! Every edge is stream-mode with a latest-only queue of
//! capacity 1 — real-time live-camera pattern (drop old frames
//! rather than lag on a slow model).

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use cognition_pipeline_types::{EdgeMode, ExecutionMode, QueueConfig, QueuePolicy, TypeTag};
use cognition_typed_plan::{BindingRef, TypedPlan};
use cognition_vision::{DetectionList, Image};
use wasmos_compose::plan::{
    ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy, ResourceLimits,
};

/// Node identifiers used by the reference pipeline.
pub mod nodes {
    /// Live-camera frame source.
    pub const INPUT_VIDEO: &str = "input-video";
    /// GPU-buffer-to-image-frame conversion.
    pub const TO_CPU: &str = "to-cpu";
    /// Downscale frame for the face detector.
    pub const RESIZE: &str = "resize";
    /// TFLite face-detection inference.
    pub const FACE_DETECT: &str = "face-detect";
    /// SSD tensors → detection anchors.
    pub const SSD_DECODE: &str = "ssd-decode";
    /// Non-maximum suppression over overlapping detections.
    pub const NMS: &str = "nms";
    /// Attach class labels to the surviving detections.
    pub const LABELER: &str = "labeler";
    /// Overlay detections on the source frame.
    pub const RENDER: &str = "render";
    /// CPU→GPU buffer conversion for the annotated frame.
    pub const TO_GPU: &str = "to-gpu";
    /// Live-preview sink.
    pub const SINK: &str = "sink";
}

/// Component references for each node.  These are the wasm
/// component ids the runtime resolver looks up when composing.
pub mod components {
    /// See [`super::nodes::INPUT_VIDEO`].
    pub const INPUT_VIDEO: &str = "cognition:mediapipe/input-video";
    /// See [`super::nodes::TO_CPU`].
    pub const TO_CPU: &str = "cognition:mediapipe/gpu-buffer-to-image-frame";
    /// See [`super::nodes::RESIZE`].
    pub const RESIZE: &str = "cognition:mediapipe/scale-image";
    /// See [`super::nodes::FACE_DETECT`].
    pub const FACE_DETECT: &str = "cognition:mediapipe/tflite-inference";
    /// See [`super::nodes::SSD_DECODE`].
    pub const SSD_DECODE: &str = "cognition:mediapipe/ssd-decoder";
    /// See [`super::nodes::NMS`].
    pub const NMS: &str = "cognition:mediapipe/nms";
    /// See [`super::nodes::LABELER`].
    pub const LABELER: &str = "cognition:mediapipe/detection-labeler";
    /// See [`super::nodes::RENDER`].
    pub const RENDER: &str = "cognition:mediapipe/annotation-overlay";
    /// See [`super::nodes::TO_GPU`].
    pub const TO_GPU: &str = "cognition:mediapipe/image-frame-to-gpu-buffer";
    /// See [`super::nodes::SINK`].
    pub const SINK: &str = "cognition:mediapipe/sink";
}

/// Build the reference `face_detection_desktop_live`
/// [`TypedPlan`] directly.  10 components + 10 stream-mode
/// bindings with latest-only capacity-1 queues.
pub fn build_face_detection_typed_plan() -> TypedPlan {
    let image = Image::type_tag();
    let detections = DetectionList::type_tag();
    let latest_only_1 = QueueConfig {
        capacity: 1,
        policy: QueuePolicy::LatestOnly,
    };

    let stages = [
        (nodes::INPUT_VIDEO, components::INPUT_VIDEO),
        (nodes::TO_CPU, components::TO_CPU),
        (nodes::RESIZE, components::RESIZE),
        (nodes::FACE_DETECT, components::FACE_DETECT),
        (nodes::SSD_DECODE, components::SSD_DECODE),
        (nodes::NMS, components::NMS),
        (nodes::LABELER, components::LABELER),
        (nodes::RENDER, components::RENDER),
        (nodes::TO_GPU, components::TO_GPU),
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

    let edge_specs: [(&str, &str, &str, &str, &TypeTag); 10] = [
        (nodes::INPUT_VIDEO, "out", nodes::TO_CPU, "in", &image),
        (nodes::TO_CPU, "out", nodes::RESIZE, "in", &image),
        (nodes::RESIZE, "out", nodes::FACE_DETECT, "image", &image),
        (nodes::FACE_DETECT, "tensors", nodes::SSD_DECODE, "tensors", &detections),
        (nodes::SSD_DECODE, "detections", nodes::NMS, "in", &detections),
        (nodes::NMS, "out", nodes::LABELER, "in", &detections),
        (nodes::LABELER, "out", nodes::RENDER, "detections", &detections),
        (nodes::TO_CPU, "annotation_in", nodes::RENDER, "frame", &image),
        (nodes::RENDER, "out", nodes::TO_GPU, "in", &image),
        (nodes::TO_GPU, "out", nodes::SINK, "in", &image),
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
        root: nodes::INPUT_VIDEO.into(),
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
    let mut tp = TypedPlan::from_plan(plan).with_execution_mode(ExecutionMode::Stream);
    for ((_p, _e, _c, _i, tag), binding) in
        edge_specs.iter().zip(tp.plan.bindings.clone().iter())
    {
        let br = BindingRef::from_binding(binding);
        tp = tp
            .with_type(br.clone(), (*tag).clone())
            .with_mode(br.clone(), EdgeMode::Stream)
            .with_queue(br, latest_only_1);
    }
    tp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_has_ten_components() {
        let tp = build_face_detection_typed_plan();
        assert_eq!(tp.plan.components.len(), 10);
    }

    #[test]
    fn every_binding_is_stream_mode_with_latest_only_queue() {
        let tp = build_face_detection_typed_plan();
        for binding in &tp.plan.bindings {
            let br = BindingRef::from_binding(binding);
            assert_eq!(tp.mode_of(&br), EdgeMode::Stream);
            let queue = tp.queue_of(&br).expect("stream binding must have queue");
            assert_eq!(queue.policy, QueuePolicy::LatestOnly);
            assert_eq!(queue.capacity, 1);
        }
    }

    #[test]
    fn xyflow_export_renders_ten_nodes() {
        let tp = build_face_detection_typed_plan();
        let value = tp.to_xyflow_value();
        assert_eq!(value["nodes"].as_array().unwrap().len(), 10);
    }
}
