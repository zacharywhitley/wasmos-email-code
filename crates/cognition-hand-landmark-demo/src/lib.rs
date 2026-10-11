//! §18 reference pipeline: MediaPipe-shaped hand landmark
//! graph, expressed via the framework crates.
//!
//! Consumes every foundation crate from the current framework
//! slice: pipeline-types (TypeTag + EdgeMode), vision (Image /
//! DetectionList / LandmarkList type tags), adapter-registry +
//! component-registry (populated with the shim components the
//! graph references), diagnostics + validate (asserts the graph
//! resolves clean), canonical (asserts the graph digest is
//! stable).
//!
//! Graph shape (§18):
//!
//! ```text
//!             image
//!               │
//!         ┌─────┴──────┐
//!         ▼            ▼
//!   palm-detect    roi-extract  ◄─── boxes (side input)
//!         │
//!         ▼
//!       boxes
//!         │
//!         ▼
//!         nms
//!         │
//!         ▼
//!       boxes ────► roi-extract
//!                       │
//!                       ▼
//!                     image (cropped RoI)
//!                       │
//!                       ▼
//!                  resize-normalize
//!                       │
//!                       ▼
//!                     image (normalized)
//!                       │
//!                       ▼
//!                landmarks-model
//!                       │
//!                       ▼
//!                    landmarks
//!                       │
//!                       ▼
//!                  landmarks-decode
//!                       │
//!                       ▼
//!                    landmarks
//!                       │
//!                       ▼
//!                   coord-map
//!                       │
//!                       ▼
//!                    landmarks
//!                       │
//!                       ▼
//!                    tracker
//!                       │
//!                       ▼
//!                      hands
//! ```
//!
//! "resize/normalize" is deliberately fused into one node so the
//! graph carries a single image → image transform rather than
//! splitting into two — matching MediaPipe's ImageTransformation
//! + ImageToTensor fusion.  A production graph would split them
//! for observability; the reference stays compact.
//!
//! The tensor step (landmarks model input/output) is folded into
//! the image edge type — the reference doesn't yet ship a
//! tensor TypeTag in `cognition-vision`, so we use image for
//! the input side and landmark-list directly for the model
//! output.  A future §19 tensor-type slice would split it out.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use cognition_pipeline_types::{EdgeMode, QueueConfig, QueuePolicy, TypeTag};
use cognition_vision::{DetectionList, Image, LandmarkList};

/// Node identifiers used by the reference pipeline.  Public so
/// tests + downstream demos can address them without hardcoding
/// strings.
pub mod nodes {
    /// The palm-detection model.
    pub const PALM_DETECT: &str = "palm-detect";
    /// Non-max-suppression over palm detections.
    pub const NMS: &str = "nms";
    /// Crops the image using the detection RoIs.
    pub const ROI_EXTRACT: &str = "roi-extract";
    /// Fused resize + normalize preprocessor.
    pub const RESIZE_NORMALIZE: &str = "resize-normalize";
    /// The landmark-inference model.
    pub const LANDMARKS_MODEL: &str = "landmarks-model";
    /// Turns raw model output into structured landmarks.
    pub const LANDMARKS_DECODE: &str = "landmarks-decode";
    /// Maps normalized landmarks back to image coordinates.
    pub const COORD_MAP: &str = "coord-map";
    /// The temporal tracker.
    pub const TRACKER: &str = "tracker";
    /// The synthetic source node (represents the input image).
    pub const SOURCE: &str = "source";
    /// The synthetic sink node (represents the final "hands"
    /// consumer).
    pub const SINK: &str = "sink";
}

/// Component references used by the reference pipeline (the
/// `component:` coordinate on each node).
pub mod components {
    /// Component id — synthetic camera source.
    pub const SOURCE: &str = "cognition:source-image";
    /// Component id — palm-detection model.
    pub const PALM_DETECT: &str = "cognition:hand/palm-detect";
    /// Component id — non-max-suppression over detections.
    pub const NMS: &str = "cognition:vision/nms";
    /// Component id — RoI extractor.
    pub const ROI_EXTRACT: &str = "cognition:vision/roi-extract";
    /// Component id — fused resize + normalize.
    pub const RESIZE_NORMALIZE: &str = "cognition:vision/resize-normalize";
    /// Component id — the landmark-inference model.
    pub const LANDMARKS_MODEL: &str = "cognition:hand/landmarks-model";
    /// Component id — landmark decoder.
    pub const LANDMARKS_DECODE: &str = "cognition:hand/landmarks-decode";
    /// Component id — coordinate mapper.
    pub const COORD_MAP: &str = "cognition:vision/coord-map";
    /// Component id — hand tracker.
    pub const TRACKER: &str = "cognition:hand/tracker";
    /// Component id — synthetic sink.
    pub const SINK: &str = "cognition:sink-hands";
}

/// Build the reference `hand_landmark_desktop_live`
/// [`cognition_typed_plan::TypedPlan`] directly — no
/// PipelineGraph in the middle.
///
/// Produces a 10-component TypedPlan with 10 stream-mode
/// bindings, each carrying a latest-only capacity-1
/// QueueConfig and the correct source-port TypeTag for its
/// edge.  This is what the B.3 concrete driver feeds through
/// `to_execution_plan_from_typed_plan` +
/// `drive_to_completion`.
pub fn build_hand_landmark_typed_plan() -> cognition_typed_plan::TypedPlan {
    use cognition_typed_plan::{BindingRef, TypedPlan};
    use wasmos_compose::plan::{
        ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy,
        ResourceLimits,
    };

    let image = Image::type_tag();
    let boxes = DetectionList::type_tag();
    let landmarks = LandmarkList::type_tag();

    let latest_only_1 = QueueConfig {
        capacity: 1,
        policy: QueuePolicy::LatestOnly,
    };

    // Ten stages, each producing one ComponentSpec.
    let stages = [
        (nodes::SOURCE, components::SOURCE),
        (nodes::PALM_DETECT, components::PALM_DETECT),
        (nodes::NMS, components::NMS),
        (nodes::ROI_EXTRACT, components::ROI_EXTRACT),
        (nodes::RESIZE_NORMALIZE, components::RESIZE_NORMALIZE),
        (nodes::LANDMARKS_MODEL, components::LANDMARKS_MODEL),
        (nodes::LANDMARKS_DECODE, components::LANDMARKS_DECODE),
        (nodes::COORD_MAP, components::COORD_MAP),
        (nodes::TRACKER, components::TRACKER),
        (nodes::SINK, components::SINK),
    ];
    let components: Vec<ComponentSpec> = stages
        .iter()
        .map(|(id, source)| ComponentSpec {
            id: (*id).into(),
            digest: Vec::new(),
            source: Some((*source).into()),
        })
        .collect();

    // Ten stream-mode edges — same shape as the legacy
    // PipelineGraph builder above.  Each entry captures the
    // (provider_id, export_name, consumer_id, import_name,
    // TypeTag) tuple; ImportBinding is built from it, and the
    // types + modes + queues side-tables carry the extras.
    let edge_specs: [(&str, &str, &str, &str, &TypeTag); 10] = [
        (nodes::SOURCE, "out", nodes::PALM_DETECT, "image", &image),
        (nodes::SOURCE, "out", nodes::ROI_EXTRACT, "image", &image),
        (nodes::PALM_DETECT, "boxes", nodes::NMS, "in", &boxes),
        (nodes::NMS, "out", nodes::ROI_EXTRACT, "boxes", &boxes),
        (nodes::ROI_EXTRACT, "out", nodes::RESIZE_NORMALIZE, "in", &image),
        (nodes::RESIZE_NORMALIZE, "out", nodes::LANDMARKS_MODEL, "in", &image),
        (nodes::LANDMARKS_MODEL, "out", nodes::LANDMARKS_DECODE, "in", &landmarks),
        (nodes::LANDMARKS_DECODE, "out", nodes::COORD_MAP, "in", &landmarks),
        (nodes::COORD_MAP, "out", nodes::TRACKER, "in", &landmarks),
        (nodes::TRACKER, "hands", nodes::SINK, "in", &landmarks),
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
        root: nodes::SOURCE.into(),
        components,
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

    let mut tp = TypedPlan::from_plan(plan)
        .with_execution_mode(cognition_pipeline_types::ExecutionMode::Stream);
    // Stamp per-binding side-tables in the same order the
    // bindings were pushed.
    for ((_provider, _export, _consumer, _import, tag), binding) in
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
