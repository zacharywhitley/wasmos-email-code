//! Multi-stage capability pipelines — spec §31 Phase 5.
//!
//! A [`Pipeline`] chains capability operations, feeding each
//! stage's outputs into the next.  Common shapes:
//!
//! * `Detect → Classify`  (open-vocab detection then per-crop
//!   classification)
//! * `Segment → Estimate` (mask each object then estimate depth
//!   inside the mask)
//! * `Transform → Embed`  (preprocess an image then produce an
//!   embedding).
//!
//! # What Phase 5 covers
//!
//! * [`Pipeline`] — an ordered list of [`PipelineStage`]s.
//! * [`PipelineStage`] — one stage: a capability query + policy +
//!   optional pinned model + a [`StageBinding`] describing how the
//!   stage's inputs are supplied (either the pipeline's global
//!   input or the output of a prior stage).
//! * [`Pipeline::plan`] — walks the stages, resolves each against
//!   a [`crate::registry::Registry`] through
//!   [`crate::resolver::CapabilityResolver`], and returns a
//!   [`PipelinePlan`] pairing each stage with its
//!   [`crate::resolver::ExecutionPlan`].  Zero-copy planning
//!   annotations live on the plan (`prefer_zero_copy` flag per
//!   stage boundary — actual buffer-reuse enforcement is an
//!   adapter concern).
//!
//! # What's still absent
//!
//! * Actual execution — the pipeline planner emits plans;
//!   downstream adapter chains run them.  This mirrors the
//!   [`crate::resolver`] boundary (resolver picks, adapter runs).
//! * Cross-stage streaming.  A phase-5b iteration will add a
//!   `run_stream` that fuses [`crate::stream::Stream`] across
//!   adjacent stages.

use crate::{
    invoke::InvocationOptions,
    operation::Modality,
    registry::{CapabilityQuery, Registry},
    resolver::{CapabilityResolver, ExecutionPlan, ResolutionPolicy},
    result::EmbeddingSpace,
    Result,
};

/// How a stage's inputs are supplied.
///
/// The pipeline planner uses this to describe upstream data flow;
/// downstream adapters use it to route zero-copy buffer reuse.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum StageBinding {
    /// The stage consumes the pipeline's top-level input.  Used
    /// for the first stage.  Also allowed for any stage that
    /// re-reads the original input alongside upstream outputs.
    PipelineInput,
    /// The stage consumes the output of a prior stage by index.
    /// Index is 0-based into the pipeline's stage list.
    StageOutput {
        /// Prior stage index (must be less than this stage's
        /// index).
        stage: u32,
    },
}

/// One stage of a pipeline.  Pairs a capability query with the
/// planning constraints and upstream binding.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PipelineStage {
    /// Stage-local label (`"detect"`, `"crop-classify"`).  Used
    /// for diagnostics + zero-copy graph rendering.
    pub label: String,
    /// The operation this stage runs.
    pub query: PipelineQuery,
    /// Optional pinned model (skip capability resolution).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_model: Option<String>,
    /// Optional pinned embedding space (only meaningful for
    /// `Operation::Embed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_space: Option<EmbeddingSpace>,
    /// Planning policy for THIS stage (each stage may want
    /// different constraints — a fast detector then a slow
    /// classifier, for example).
    #[serde(default, skip_serializing_if = "is_default_policy")]
    pub policy: ResolutionPolicy,
    /// How this stage's inputs are wired.
    pub binding: StageBinding,
    /// Invocation options threaded through when the stage runs.
    #[serde(default, skip_serializing_if = "is_default_options")]
    pub options: InvocationOptions,
    /// When `true`, the planner requests zero-copy handoff to the
    /// NEXT stage.  Actual enforcement is an adapter concern;
    /// this flag is a policy request.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub prefer_zero_copy: bool,
}

fn is_default_policy(p: &ResolutionPolicy) -> bool {
    p == &ResolutionPolicy::default()
}

fn is_default_options(o: &InvocationOptions) -> bool {
    o == &InvocationOptions::default()
}

/// Serde-friendly clone of [`CapabilityQuery`].  The registry's
/// [`CapabilityQuery`] is `Clone` but not `Serialize` (it carries
/// a `Modality` with an Extension variant), so pipeline descriptors
/// use this mirror struct instead and materialize into the
/// registry query at plan time.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PipelineQuery {
    /// The operation.
    pub operation: crate::operation::Operation,
    /// Optional first-input modality filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_modality: Option<Modality>,
}

impl PipelineQuery {
    /// Constructor.
    pub fn new(operation: crate::operation::Operation) -> Self {
        PipelineQuery {
            operation,
            input_modality: None,
        }
    }

    /// Chainable — pin an input modality.
    #[must_use]
    pub fn with_modality(mut self, m: Modality) -> Self {
        self.input_modality = Some(m);
        self
    }

    fn to_capability_query(&self) -> CapabilityQuery {
        let mut q = CapabilityQuery::for_op(self.operation);
        if let Some(m) = &self.input_modality {
            q = q.with_modality(m.clone());
        }
        q
    }
}

/// A multi-stage capability pipeline.
///
/// Pipelines are pure data: they describe intent, not execution.
/// [`Pipeline::plan`] resolves them against a
/// [`crate::registry::Registry`] to produce a [`PipelinePlan`].
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Pipeline {
    /// Pipeline-level display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Ordered stages.  Index into this list is the stage's ID.
    pub stages: Vec<PipelineStage>,
}

impl Pipeline {
    /// Empty pipeline.
    pub fn new() -> Self {
        Self::default()
    }

    /// Chainable — set the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Chainable — push a stage.
    #[must_use]
    pub fn stage(mut self, stage: PipelineStage) -> Self {
        self.stages.push(stage);
        self
    }

    /// Resolve every stage against the registry.  Returns a
    /// [`PipelinePlan`] pairing each stage with its
    /// [`ExecutionPlan`] plus zero-copy annotations on the
    /// resulting boundaries.
    ///
    /// Fails with [`crate::CapabilityError::NoMatch`] if any
    /// stage's capability doesn't resolve, and
    /// [`crate::CapabilityError::Invariant`] if a stage binding
    /// references an out-of-range prior stage.
    pub fn plan(&self, registry: &Registry) -> Result<PipelinePlan> {
        let resolver = CapabilityResolver::new(registry);
        let mut stages: Vec<PipelineStagePlan> = Vec::with_capacity(self.stages.len());

        for (idx, stage) in self.stages.iter().enumerate() {
            // Validate binding.
            if let StageBinding::StageOutput { stage: prev } = &stage.binding {
                if *prev as usize >= idx {
                    return Err(crate::CapabilityError::Invariant(format!(
                        "stage {idx} `{}` binds to future/current stage {}",
                        stage.label, prev,
                    )));
                }
            }

            let query = stage.query.to_capability_query();
            let plan = resolver.resolve(
                &query,
                stage.pinned_model.as_deref(),
                stage.pinned_space.as_ref(),
                &stage.policy,
                stage.options.clone(),
            )?;

            stages.push(PipelineStagePlan {
                label: stage.label.clone(),
                binding: stage.binding.clone(),
                execution: plan,
                zero_copy_downstream: stage.prefer_zero_copy,
            });
        }

        // Compute the zero-copy boundary map: a boundary between
        // stage N and stage M is zero-copy-preferred when stage N
        // sets `prefer_zero_copy` AND stage M binds to
        // `StageOutput { stage: N }`.  A single upstream stage may
        // fan out; we record the first downstream consumer only.
        let mut zero_copy_boundaries: Vec<ZeroCopyBoundary> = Vec::new();
        for (idx, stage) in self.stages.iter().enumerate() {
            if !stage.prefer_zero_copy {
                continue;
            }
            for (m, dn) in self.stages.iter().enumerate().skip(idx + 1) {
                if let StageBinding::StageOutput { stage: prev } = &dn.binding {
                    if *prev as usize == idx {
                        zero_copy_boundaries.push(ZeroCopyBoundary {
                            from_stage: idx as u32,
                            to_stage: m as u32,
                        });
                        break;
                    }
                }
            }
        }

        Ok(PipelinePlan {
            name: self.name.clone(),
            stages,
            zero_copy_boundaries,
        })
    }
}

/// Resolved plan for one stage — pairs the stage's static shape
/// (label, binding) with the resolver's decision
/// ([`ExecutionPlan`]) and a zero-copy hint flag.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PipelineStagePlan {
    /// Stage label (mirrors [`PipelineStage::label`]).
    pub label: String,
    /// Where this stage's inputs come from.
    pub binding: StageBinding,
    /// Resolver decision for this stage.
    pub execution: ExecutionPlan,
    /// `true` when the stage requests zero-copy handoff to its
    /// downstream consumer.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub zero_copy_downstream: bool,
}

/// Named zero-copy boundary between two adjacent stage plans.
/// Adapters consulting the [`PipelinePlan`] use these to allocate
/// shared buffers.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ZeroCopyBoundary {
    /// Producer stage index.
    pub from_stage: u32,
    /// Consumer stage index.
    pub to_stage: u32,
}

/// Fully-resolved pipeline plan — the output of [`Pipeline::plan`].
///
/// A pipeline plan carries enough for a downstream adapter chain
/// to run the whole pipeline without further consulting the
/// registry or resolver.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PipelinePlan {
    /// Optional pipeline display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// One entry per pipeline stage, in stage order.
    pub stages: Vec<PipelineStagePlan>,
    /// Zero-copy boundaries computed at plan time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zero_copy_boundaries: Vec<ZeroCopyBoundary>,
}

impl PipelinePlan {
    /// `true` if the plan is empty (no stages).
    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }

    /// Number of stages.
    pub fn len(&self) -> usize {
        self.stages.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        descriptor::{
            ArtifactFormat, ArtifactLocation, CapabilityDescriptor, Digest, InputDescriptor,
            ModelArtifact, ModelDescriptor, OutputDescriptor, Precision, Requirements,
        },
        operation::Operation,
    };

    fn model(id: &str, op: Operation, modality: Modality) -> ModelDescriptor {
        ModelDescriptor {
            id: id.into(),
            revision: "1".into(),
            capabilities: vec![CapabilityDescriptor {
                operation: op,
                inputs: vec![InputDescriptor {
                    name: "input".into(),
                    modality,
                    formats: Vec::new(),
                    optional: false,
                }],
                outputs: vec![OutputDescriptor {
                    name: "output".into(),
                    kind: "detection".into(),
                    metadata: serde_json::Map::new(),
                }],
                parameters: Default::default(),
                semantics: Default::default(),
            }],
            artifacts: vec![ModelArtifact {
                format: ArtifactFormat::Onnx,
                location: ArtifactLocation::File {
                    path: format!("/models/{id}.onnx"),
                },
                precision: Precision::Fp32,
                quantization: None,
                requirements: Requirements::default(),
                checksum: Digest {
                    algorithm: "sha256".into(),
                    value: "deadbeef".into(),
                },
            }],
            metadata: Default::default(),
            requirements: Default::default(),
            provenance: Default::default(),
        }
    }

    fn detect_classify_pipeline() -> Pipeline {
        Pipeline::new()
            .with_name("detect-then-classify")
            .stage(PipelineStage {
                label: "detect".into(),
                query: PipelineQuery::new(Operation::Detect).with_modality(Modality::Image),
                pinned_model: None,
                pinned_space: None,
                policy: ResolutionPolicy::default(),
                binding: StageBinding::PipelineInput,
                options: InvocationOptions::default(),
                prefer_zero_copy: true,
            })
            .stage(PipelineStage {
                label: "classify".into(),
                query: PipelineQuery::new(Operation::Classify).with_modality(Modality::Image),
                pinned_model: None,
                pinned_space: None,
                policy: ResolutionPolicy::default(),
                binding: StageBinding::StageOutput { stage: 0 },
                options: InvocationOptions::default(),
                prefer_zero_copy: false,
            })
    }

    #[test]
    fn empty_pipeline_plans_to_empty_plan() {
        let reg = Registry::new();
        let plan = Pipeline::new().plan(&reg).unwrap();
        assert!(plan.is_empty());
        assert_eq!(plan.len(), 0);
    }

    #[test]
    fn missing_stage_capability_returns_no_match() {
        let reg = Registry::new();
        let p = detect_classify_pipeline();
        let err = p.plan(&reg).unwrap_err();
        assert!(matches!(err, crate::CapabilityError::NoMatch(_)));
    }

    #[test]
    fn two_stage_pipeline_resolves_both_stages() {
        let mut reg = Registry::new();
        reg.register(model("detector", Operation::Detect, Modality::Image));
        reg.register(model("classifier", Operation::Classify, Modality::Image));
        let plan = detect_classify_pipeline().plan(&reg).unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(plan.stages[0].label, "detect");
        assert_eq!(plan.stages[0].execution.model_id, "detector");
        assert_eq!(plan.stages[1].label, "classify");
        assert_eq!(plan.stages[1].execution.model_id, "classifier");
    }

    #[test]
    fn zero_copy_boundary_recorded_when_producer_flags_and_consumer_binds() {
        let mut reg = Registry::new();
        reg.register(model("detector", Operation::Detect, Modality::Image));
        reg.register(model("classifier", Operation::Classify, Modality::Image));
        let plan = detect_classify_pipeline().plan(&reg).unwrap();
        assert_eq!(plan.zero_copy_boundaries.len(), 1);
        assert_eq!(plan.zero_copy_boundaries[0].from_stage, 0);
        assert_eq!(plan.zero_copy_boundaries[0].to_stage, 1);
    }

    #[test]
    fn zero_copy_boundary_omitted_when_consumer_reads_pipeline_input() {
        let mut reg = Registry::new();
        reg.register(model("detector", Operation::Detect, Modality::Image));
        reg.register(model("classifier", Operation::Classify, Modality::Image));
        let pipeline = Pipeline::new()
            .stage(PipelineStage {
                label: "detect".into(),
                query: PipelineQuery::new(Operation::Detect).with_modality(Modality::Image),
                pinned_model: None,
                pinned_space: None,
                policy: ResolutionPolicy::default(),
                binding: StageBinding::PipelineInput,
                options: InvocationOptions::default(),
                prefer_zero_copy: true,
            })
            .stage(PipelineStage {
                // This stage re-reads pipeline input rather than
                // consuming the detector's output — no zero-copy
                // boundary between them.
                label: "classify".into(),
                query: PipelineQuery::new(Operation::Classify).with_modality(Modality::Image),
                pinned_model: None,
                pinned_space: None,
                policy: ResolutionPolicy::default(),
                binding: StageBinding::PipelineInput,
                options: InvocationOptions::default(),
                prefer_zero_copy: false,
            });
        let plan = pipeline.plan(&reg).unwrap();
        assert!(plan.zero_copy_boundaries.is_empty());
    }

    #[test]
    fn stage_binding_to_future_stage_reports_invariant_error() {
        let mut reg = Registry::new();
        reg.register(model("classifier", Operation::Classify, Modality::Image));
        let pipeline = Pipeline::new().stage(PipelineStage {
            label: "classify".into(),
            query: PipelineQuery::new(Operation::Classify).with_modality(Modality::Image),
            pinned_model: None,
            pinned_space: None,
            policy: ResolutionPolicy::default(),
            binding: StageBinding::StageOutput { stage: 5 },
            options: InvocationOptions::default(),
            prefer_zero_copy: false,
        });
        let err = pipeline.plan(&reg).unwrap_err();
        assert!(matches!(err, crate::CapabilityError::Invariant(_)));
    }

    #[test]
    fn pipeline_serde_round_trip_preserves_shape() {
        let p = detect_classify_pipeline();
        let json = serde_json::to_string(&p).unwrap();
        let back: Pipeline = serde_json::from_str(&json).unwrap();
        assert_eq!(back, p);
    }
}
