//! Phase 3b — pipeline / multi-component continuity.
//!
//! A wac-composed pipeline runs multiple wasm components in
//! parallel or in series. Freezing the pipeline is the union
//! of freezing every stage's live state plus the pipeline-
//! level plumbing that lives between stages: edge buffers,
//! backpressure hints, and a step counter that lets the
//! destination confirm it resumed exactly where the source
//! left off.
//!
//! Every stage's snapshot delegates to the layer below:
//!
//! - Session-carrying stages (LLM decoder) project to
//!   [`CognitionSessionState`](crate::state::CognitionSessionState)
//!   via the Phase 0 bridge.
//! - Continuous-batching stages project to
//!   [`BatchState`](crate::batch::BatchState) via the Phase 3a
//!   projection.
//! - Stateless stages (a resampler, a normalizer) carry no
//!   state and hydrate as a no-op.
//! - Opaque stages (a component whose state format the
//!   pipeline doesn't natively understand) carry raw bytes; the
//!   destination-side `StageFactory` interprets them.
//!
//! What Phase 3b does NOT do:
//!
//! - Wire this up to a running wasmos runtime — that's a
//!   downstream integration once cognition-continuity compiles
//!   to wasm32-wasip2.
//! - Cross-engine mapping across stages (source stage runs on
//!   llama.cpp, destination stage runs on TVM). The design doc
//!   §3 explicitly defers cross-engine handoff.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{batch::BatchState, state::CognitionSessionState, CONTINUITY_SCHEMA_V1};

/// Top-level pipeline snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PipelineState {
    /// Schema version — always [`CONTINUITY_SCHEMA_V1`] today.
    pub version: u32,

    /// Wac composition identity — the destination uses this to
    /// pick the same composition on its side. Free-form; the
    /// spec expects `<namespace>:<name>@<version>` per the
    /// wac package-id normalization landed earlier this
    /// session, but the substrate doesn't parse it.
    pub composition_id: String,

    /// Ordered list of stages. Order matches the wac source's
    /// declaration order so a destination iterating stages
    /// sees the same graph shape.
    pub stages: Vec<PipelineStageState>,

    /// Buffered records waiting on inter-stage edges. Each
    /// entry names its source + destination stage id and
    /// carries opaque record bytes. Order within an edge is
    /// preserved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<PipelineEdgeState>,

    /// Pipeline-wide position — step counter + per-stage
    /// pause hints.
    pub position: PipelinePosition,
}

impl PipelineState {
    pub const SCHEMA_V1: u32 = CONTINUITY_SCHEMA_V1;

    /// Build an empty pipeline state — the caller populates
    /// stages / edges / position via field access before
    /// sealing.
    pub fn new(composition_id: impl Into<String>) -> Self {
        Self {
            version: Self::SCHEMA_V1,
            composition_id: composition_id.into(),
            stages: Vec::new(),
            edges: Vec::new(),
            position: PipelinePosition::default(),
        }
    }

    /// Structural validation — non-empty version, no
    /// duplicate stage ids, edges reference known stage ids.
    /// Called on both freeze and hydrate paths so a malformed
    /// snapshot is refused before it can corrupt a destination.
    pub fn validate(&self) -> Result<(), PipelineValidationError> {
        if self.version != Self::SCHEMA_V1 {
            return Err(PipelineValidationError::UnsupportedVersion(
                self.version,
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for stage in &self.stages {
            if !seen.insert(stage.stage_id.as_str()) {
                return Err(PipelineValidationError::DuplicateStageId(
                    stage.stage_id.clone(),
                ));
            }
        }
        for edge in &self.edges {
            if !seen.contains(edge.from_stage.as_str()) {
                return Err(PipelineValidationError::UnknownEdgeStage {
                    from_or_to: "from".into(),
                    stage_id: edge.from_stage.clone(),
                });
            }
            if !seen.contains(edge.to_stage.as_str()) {
                return Err(PipelineValidationError::UnknownEdgeStage {
                    from_or_to: "to".into(),
                    stage_id: edge.to_stage.clone(),
                });
            }
        }
        for stage_id in self.position.pause_hints.keys() {
            if !seen.contains(stage_id.as_str()) {
                return Err(PipelineValidationError::UnknownPauseStage(
                    stage_id.clone(),
                ));
            }
        }
        // Framework §15: stages MAY share a component_ref if
        // each names a distinct operation via `operation`.
        // Reject the mixed shape (two stages on one component
        // where one names an op and the other doesn't, or two
        // ops with the same name), since that would leave the
        // component-instance-sharing rule ambiguous.
        let mut by_component: BTreeMap<&str, Vec<&PipelineStageState>> =
            BTreeMap::new();
        for stage in &self.stages {
            by_component
                .entry(stage.component_ref.as_str())
                .or_default()
                .push(stage);
        }
        for (component_ref, stages) in &by_component {
            if stages.len() < 2 {
                continue;
            }
            // With more than one stage on this component, every
            // stage MUST declare its operation — that's the
            // only way the runtime can dispatch each stage to a
            // distinct export.
            let mut ops = std::collections::HashSet::new();
            for st in stages {
                match st.operation.as_deref() {
                    None => {
                        return Err(PipelineValidationError::DuplicateOperation {
                            component_ref: (*component_ref).into(),
                            operation: None,
                        });
                    }
                    Some(op) => {
                        if !ops.insert(op) {
                            return Err(
                                PipelineValidationError::DuplicateOperation {
                                    component_ref: (*component_ref).into(),
                                    operation: Some(op.to_owned()),
                                },
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Framework §15 grouping — return each component along
    /// with the stage ids that point at it. The pipeline
    /// runtime SHOULD instantiate the component once per group
    /// and dispatch each stage's operation to the matching
    /// export.
    ///
    /// Groups are returned in a stable order (component_ref
    /// ascending, stage ids in declaration order within each
    /// group) so callers walking the map deterministically get
    /// the same schedule across runs.
    pub fn group_by_component(&self) -> BTreeMap<&str, Vec<&PipelineStageState>> {
        let mut out: BTreeMap<&str, Vec<&PipelineStageState>> = BTreeMap::new();
        for stage in &self.stages {
            out.entry(stage.component_ref.as_str())
                .or_default()
                .push(stage);
        }
        out
    }
}

/// One stage's snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PipelineStageState {
    /// Stable stage identifier within the composition — often
    /// the wac `let <id> = new pkg:name { ... };` name.
    pub stage_id: String,
    /// Component reference (wac package name). Free-form; the
    /// destination-side factory uses this + `kind` to pick
    /// the right hydration path.
    ///
    /// Under the components-vs-operations model (framework §15),
    /// multiple stages MAY share a `component_ref` when they
    /// name different exported operations on the same wasm
    /// artifact — see [`Self::operation`] and
    /// [`PipelineState::group_by_component`].
    pub component_ref: String,
    /// Optional operation identifier — the specific exported
    /// verb within `component_ref` that this stage represents.
    /// Absence means the stage uses the component's canonical
    /// single-op path (the pre-§15 model), so existing
    /// snapshots deserialize unchanged.
    ///
    /// Example: a `libvips` component exposes `resize`, `crop`,
    /// `rotate`, `colorspace` — one visual node per operation,
    /// all sharing `component_ref = "libvips"`. The pipeline
    /// runtime SHOULD instantiate `libvips` once and route each
    /// operation node to the matching export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// Actual state carried by the stage.
    pub kind: StageStateKind,
}

impl PipelineStageState {
    /// Convenience constructor for the pre-§15 shape: one
    /// stage → one component with no distinct operation name.
    pub fn new(
        stage_id: impl Into<String>,
        component_ref: impl Into<String>,
        kind: StageStateKind,
    ) -> Self {
        Self {
            stage_id: stage_id.into(),
            component_ref: component_ref.into(),
            operation: None,
            kind,
        }
    }

    /// Constructor for the §15 shape: one stage points at a
    /// specific operation exported by a component.
    pub fn with_operation(
        stage_id: impl Into<String>,
        component_ref: impl Into<String>,
        operation: impl Into<String>,
        kind: StageStateKind,
    ) -> Self {
        Self {
            stage_id: stage_id.into(),
            component_ref: component_ref.into(),
            operation: Some(operation.into()),
            kind,
        }
    }

    /// A stable, human-readable label for this stage's op.
    /// Returns `"<component_ref>::<operation>"` for §15-shaped
    /// stages and `"<component_ref>"` for the pre-§15 shape.
    /// Used for logs, diagnostics, and graph labels.
    pub fn op_label(&self) -> String {
        match &self.operation {
            Some(op) => format!("{}::{}", self.component_ref, op),
            None => self.component_ref.clone(),
        }
    }
}

/// Discriminator over the per-stage state shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum StageStateKind {
    /// A stage whose live state is one LLM Session — the Phase
    /// 0 projection covers everything the destination needs.
    LlmSession(CognitionSessionState),
    /// A stage whose live state is a `ContinuousBatcher` — the
    /// Phase 3a projection covers it.
    Batch(BatchState),
    /// A stage carrying no live state. Hydrating is a no-op.
    Stateless,
    /// A stage whose state format the pipeline layer doesn't
    /// natively understand — the destination-side
    /// [`StageFactory`] parses `bytes` per `component_hint`.
    /// Used for future stage kinds (audio decoder cache,
    /// image tokenizer temp buffer, ...) that the substrate
    /// hasn't yet been taught about.
    Opaque {
        component_hint: String,
        bytes: Vec<u8>,
    },
}

/// An edge between two stages carrying buffered records that
/// were in flight at freeze time.
///
/// Records are ordered — the destination re-plays them into
/// the destination stage's input in the same order the source
/// would have.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PipelineEdgeState {
    pub from_stage: String,
    pub to_stage: String,
    /// How records travel over this edge. Component Pipeline
    /// Framework §6 defines three modes:
    ///
    /// - `Value` — the pre-§66 default: records are opaque
    ///   bytes copied through the edge buffer.
    /// - `Stream` — WASI-style stream semantics (§47); records
    ///   are opaque frames but the destination is meant to
    ///   consume them incrementally.
    /// - `Resource` — zero-copy via Component Model resource
    ///   handles (§46, §66). `buffered` entries are the
    ///   resource identifiers rather than the payloads
    ///   themselves; the destination-side factory reconstitutes
    ///   the handle from the identifier without copying the
    ///   underlying tensor / image / audio buffer.
    ///
    /// Absence deserializes to `Value` so snapshots produced
    /// before this field existed round-trip unchanged.
    #[serde(default, skip_serializing_if = "EdgeMode::is_default")]
    pub mode: EdgeMode,
    /// Buffered opaque records. Empty edges are legal — the
    /// destination just starts with a fresh input queue.
    /// Under `EdgeMode::Resource` each entry is the encoded
    /// resource identifier, not the payload.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buffered: Vec<Vec<u8>>,
}

impl PipelineEdgeState {
    /// A value-mode edge — the pre-§66 shape.
    pub fn value(
        from_stage: impl Into<String>,
        to_stage: impl Into<String>,
        buffered: Vec<Vec<u8>>,
    ) -> Self {
        Self {
            from_stage: from_stage.into(),
            to_stage: to_stage.into(),
            mode: EdgeMode::Value,
            buffered,
        }
    }

    /// A resource-mode edge — carries handle identifiers
    /// rather than payload copies. Framework §46 zero-copy
    /// path: prefer this whenever both endpoints are
    /// resource-aware (`NodeLifecycle::Resource` /
    /// `StreamProcessor` per pipeline-framework §21).
    pub fn resource(
        from_stage: impl Into<String>,
        to_stage: impl Into<String>,
        handle_ids: Vec<Vec<u8>>,
    ) -> Self {
        Self {
            from_stage: from_stage.into(),
            to_stage: to_stage.into(),
            mode: EdgeMode::Resource,
            buffered: handle_ids,
        }
    }

    /// A stream-mode edge — records are opaque frames, but
    /// the destination is expected to consume them
    /// incrementally per pipeline-framework §47.
    pub fn stream(
        from_stage: impl Into<String>,
        to_stage: impl Into<String>,
        frames: Vec<Vec<u8>>,
    ) -> Self {
        Self {
            from_stage: from_stage.into(),
            to_stage: to_stage.into(),
            mode: EdgeMode::Stream,
            buffered: frames,
        }
    }

    /// True iff this edge is carrying resource handles by
    /// reference — the §46 / §66 zero-copy path. Runtimes
    /// should use this to decide whether to serialize the
    /// buffered payloads or thread them through as opaque
    /// handle identifiers.
    pub fn is_zero_copy(&self) -> bool {
        matches!(self.mode, EdgeMode::Resource)
    }
}

/// Pipeline-framework §6 edge-mode discriminator. Additive —
/// new modes MAY land as callers grow, but the initial three
/// (`Value`, `Stream`, `Resource`) cover every case the
/// runtime currently distinguishes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EdgeMode {
    /// Records copy through the edge as owned byte blobs.
    /// The pre-§66 default.
    #[default]
    Value,
    /// WASI-style incremental stream — records are opaque
    /// frames.
    Stream,
    /// Zero-copy resource handles — `buffered` entries are
    /// handle identifiers, not payload bytes.
    Resource,
}

impl EdgeMode {
    /// serde skip predicate — omit the field from wire output
    /// when the mode is the pre-§66 default so old snapshots
    /// re-serialize byte-identically.
    fn is_default(&self) -> bool {
        matches!(self, EdgeMode::Value)
    }
}

/// Pipeline-wide position — a coarse marker the destination
/// uses to double-check it resumed from where the source froze.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelinePosition {
    /// Monotonic count of scheduling ticks the pipeline has
    /// executed. Advances by one per `pipeline.step()` on the
    /// source — a destination that resumes should see this
    /// number as its starting step, incrementing on subsequent
    /// polls.
    pub step: u64,
    /// Per-stage pause reasons. Absence = running.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pause_hints: BTreeMap<String, PauseReason>,
}

/// Why a specific stage is currently not running.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PauseReason {
    /// Waiting for its input edge to have data.
    WaitingForInput,
    /// Waiting for its output edge to have capacity.
    WaitingForCapacity,
    /// Explicitly idle — the scheduler paused it.
    Idle,
}

/// Errors from `PipelineState::validate`.
#[derive(Debug, thiserror::Error, Clone, PartialEq)]
pub enum PipelineValidationError {
    #[error("PipelineState: unsupported schema version {0}")]
    UnsupportedVersion(u32),
    #[error("PipelineState: duplicate stage id {0:?}")]
    DuplicateStageId(String),
    #[error("PipelineState: edge references unknown {from_or_to} stage id {stage_id:?}")]
    UnknownEdgeStage {
        from_or_to: String,
        stage_id: String,
    },
    #[error("PipelineState: pause hint references unknown stage id {0:?}")]
    UnknownPauseStage(String),
    /// Two or more stages share a `component_ref` and either
    /// (a) both name the same operation, or (b) one names an
    /// operation and the other doesn't — either way the §15
    /// instance-sharing rule can't decide which export a given
    /// stage points at.
    #[error(
        "PipelineState: component {component_ref:?} has two stages with the same \
         operation slot {operation:?}; distinct stages sharing a component must \
         each declare a unique `operation`"
    )]
    DuplicateOperation {
        component_ref: String,
        operation: Option<String>,
    },
}

/// Destination-side stage factory — the seam that hydrates one
/// stage's snapshot into a live component. A caller supplies
/// their own implementation per composition (usually a
/// dispatch on `component_ref` picking the right runtime
/// adapter).
pub trait StageFactory {
    /// Hydrate one stage's snapshot into a runtime handle.
    /// Return `Ok(None)` when the factory recognizes the stage
    /// but has no concrete hydration path yet — the pipeline
    /// then treats that stage as opaque-restore for later
    /// wire-up.
    fn hydrate(
        &self,
        stage: &PipelineStageState,
    ) -> Result<Option<HydratedStage>, StageFactoryError>;

    /// Framework §15 group hydration hook — the pipeline layer
    /// calls this once per `component_ref` group returned by
    /// [`PipelineState::group_by_component`], so a factory that
    /// wants to share ONE component instance across every stage
    /// pointing at that component can instantiate it here and
    /// dispatch each stage's operation to the matching export.
    ///
    /// The default implementation preserves the pre-§15 shape:
    /// it just walks the group calling [`Self::hydrate`] per
    /// stage. Factories with no dedupe requirement keep working
    /// unchanged. Override this method to observe the whole
    /// group at once (e.g. build one `wasmtime::Instance`,
    /// then produce one handle per stage referencing shared
    /// resource ids).
    ///
    /// Returned tuples MUST preserve the input `stages` order
    /// so the pipeline layer inserts them under matching
    /// `stage_id`s deterministically.
    fn hydrate_group(
        &self,
        _component_ref: &str,
        stages: &[&PipelineStageState],
    ) -> Result<Vec<(String, HydratedStage)>, StageFactoryError> {
        let mut out = Vec::with_capacity(stages.len());
        for stage in stages {
            let hydrated = self.hydrate(stage)?.unwrap_or_else(|| default_opaque(stage));
            out.push((stage.stage_id.clone(), hydrated));
        }
        Ok(out)
    }
}

/// Pre-§15 opaque fallback — used both when the factory returns
/// `Ok(None)` and when the default `hydrate_group` decays to
/// per-stage hydrate. Extracted so `hydrate_group` overrides
/// can invoke the same "unrecognized-stage" branch if they
/// choose not to hydrate a member of the group themselves.
pub fn default_opaque(stage: &PipelineStageState) -> HydratedStage {
    match &stage.kind {
        StageStateKind::Opaque { component_hint, bytes } => HydratedStage::Opaque {
            component_hint: component_hint.clone(),
            bytes: bytes.clone(),
        },
        StageStateKind::Stateless => HydratedStage::Stateless,
        other => HydratedStage::Opaque {
            component_hint: stage.component_ref.clone(),
            bytes: serde_json::to_vec(other).unwrap_or_default(),
        },
    }
}

/// One hydrated stage — engine-specific handle exposed as a
/// small enum so the caller can drive it without knowing every
/// possible concrete type.
pub enum HydratedStage {
    /// Session-shaped stage — the caller can immediately call
    /// `.generate()` on it.
    Session(Box<dyn cognition_llm::Session>),
    /// Continuous-batching stage.
    Batch(cognition_llm::continuous_batch::ContinuousBatcher),
    /// A stateless stage — the caller reads `component_ref`
    /// from the enclosing `PipelineStageState` to decide what
    /// to instantiate. No state to feed in.
    Stateless,
    /// An opaque stage — the caller-supplied factory couldn't
    /// finish hydration; the raw bytes ride with the handle so
    /// a downstream integration can consume them.
    Opaque { component_hint: String, bytes: Vec<u8> },
}

impl std::fmt::Debug for HydratedStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Session(_) => f.debug_tuple("Session").field(&"<dyn Session>").finish(),
            Self::Batch(b) => f.debug_tuple("Batch").field(b).finish(),
            Self::Stateless => f.write_str("Stateless"),
            Self::Opaque { component_hint, bytes } => f
                .debug_struct("Opaque")
                .field("component_hint", component_hint)
                .field("bytes", &bytes.len())
                .finish(),
        }
    }
}

/// Errors from `StageFactory::hydrate`.
#[derive(Debug, thiserror::Error)]
pub enum StageFactoryError {
    #[error("stage factory: unknown component {0:?}")]
    UnknownComponent(String),
    #[error("stage factory: state kind {kind:?} not supported for component {component_ref:?}")]
    UnsupportedKind { kind: String, component_ref: String },
    #[error("stage factory: hydrate failed for stage {stage_id:?}: {cause}")]
    HydrateFailed { stage_id: String, cause: String },
}

/// Composite result of hydrating a whole pipeline — one live
/// handle per stage in the same order the source declared
/// them, plus the pipeline-level edge + position state.
#[derive(Debug)]
pub struct HydratedPipeline {
    pub composition_id: String,
    /// Stage id → handle. Stages that the caller-supplied
    /// factory didn't hydrate show up as `Opaque` entries so
    /// the caller can walk them separately.
    pub stages: BTreeMap<String, HydratedStage>,
    pub edges: Vec<PipelineEdgeState>,
    pub position: PipelinePosition,
}

impl PipelineState {
    /// Hydrate the whole pipeline through `factory`. Runs
    /// `validate()` first; a malformed state aborts before
    /// the factory sees any stage.
    ///
    /// Walks stages by `component_ref` group (framework §15
    /// grouping via [`Self::group_by_component`]) and calls
    /// [`StageFactory::hydrate_group`] once per group. The
    /// default `hydrate_group` decays to per-stage
    /// [`StageFactory::hydrate`] so pre-§15 factories keep
    /// working; a factory that overrides `hydrate_group` sees
    /// every stage sharing a component in one call and can
    /// share one component instance across the group.
    pub fn hydrate<F: StageFactory>(
        self,
        factory: &F,
    ) -> Result<HydratedPipeline, PipelineHydrateError> {
        self.validate()?;
        let groups = self.group_by_component();
        let mut stages = BTreeMap::new();
        for (component_ref, group_stages) in &groups {
            let hydrated = factory.hydrate_group(component_ref, group_stages)?;
            for (stage_id, handle) in hydrated {
                stages.insert(stage_id, handle);
            }
        }
        Ok(HydratedPipeline {
            composition_id: self.composition_id,
            stages,
            edges: self.edges,
            position: self.position,
        })
    }
}

/// Errors from `PipelineState::hydrate`.
#[derive(Debug, thiserror::Error)]
pub enum PipelineHydrateError {
    #[error(transparent)]
    Validate(#[from] PipelineValidationError),
    #[error(transparent)]
    Stage(#[from] StageFactoryError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::{ActiveRequestState, AllocatorState, BatcherStatsSerde};
    use cognition_llm::{ModelRef, TokenizerRef};
    use cognition_model::Digest;

    fn session_state() -> CognitionSessionState {
        use crate::{PrefixHint, SemanticState, StopCheckerSnapshot};
        CognitionSessionState::new(
            ModelRef { tri: "teg:model/mock@sha256:0".into() },
            TokenizerRef { tri: "teg:tokenizer/mock@sha256:0".into() },
            Digest::sha256_of(b"weights"),
            b"engine-blob".to_vec(),
            SemanticState {
                prompt_ids: vec![1, 2, 3],
                prompt_text: None,
                decoded_ids: vec![4, 5],
                sampler_stages: vec![],
                stop_checker: StopCheckerSnapshot {
                    criteria: vec![],
                    n_generated: 2,
                    running: String::new(),
                },
                grammar_state: None,
                prefix_hint: Some(PrefixHint {
                    key_hex: "abc".into(),
                    hit_len_tokens: 3,
                }),
                options: Default::default(),
            },
        )
    }

    fn sample_batch_state() -> BatchState {
        BatchState {
            version: BatchState::SCHEMA_V1,
            next_seq: 5,
            stats: BatcherStatsSerde::default(),
            active: vec![ActiveRequestState {
                seq_id: 3,
                max_output_tokens: 8,
                output_tokens: 2,
                tokens: vec![10, 11],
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

    fn sample_pipeline() -> PipelineState {
        let mut p = PipelineState::new("openai:whisper-small@0.1.0");
        p.stages = vec![
            PipelineStageState::new(
                "decoder",
                "whisper-decoder",
                StageStateKind::LlmSession(session_state()),
            ),
            PipelineStageState::new(
                "batcher",
                "generation",
                StageStateKind::Batch(sample_batch_state()),
            ),
            PipelineStageState::new(
                "resample",
                "cognition-resample",
                StageStateKind::Stateless,
            ),
            PipelineStageState::new(
                "features",
                "whisper-feature",
                StageStateKind::Opaque {
                    component_hint: "mel-cache".into(),
                    bytes: vec![7, 8, 9],
                },
            ),
        ];
        p.edges = vec![
            PipelineEdgeState::value(
                "resample",
                "features",
                vec![vec![1, 2, 3], vec![4, 5]],
            ),
            PipelineEdgeState::value("features", "decoder", vec![]),
        ];
        p.position = PipelinePosition {
            step: 42,
            pause_hints: {
                let mut m = BTreeMap::new();
                m.insert("batcher".into(), PauseReason::WaitingForCapacity);
                m
            },
        };
        p
    }

    #[test]
    fn validate_accepts_well_formed_pipeline() {
        sample_pipeline().validate().unwrap();
    }

    #[test]
    fn validate_rejects_wrong_version() {
        let mut p = sample_pipeline();
        p.version = 99;
        assert!(matches!(
            p.validate(),
            Err(PipelineValidationError::UnsupportedVersion(99))
        ));
    }

    #[test]
    fn validate_rejects_duplicate_stage_ids() {
        let mut p = sample_pipeline();
        p.stages[1].stage_id = "decoder".into();
        assert!(matches!(
            p.validate(),
            Err(PipelineValidationError::DuplicateStageId(_))
        ));
    }

    #[test]
    fn validate_rejects_edge_to_unknown_stage() {
        let mut p = sample_pipeline();
        p.edges[0].to_stage = "no-such-stage".into();
        assert!(matches!(
            p.validate(),
            Err(PipelineValidationError::UnknownEdgeStage { .. })
        ));
    }

    #[test]
    fn validate_rejects_pause_of_unknown_stage() {
        let mut p = sample_pipeline();
        p.position
            .pause_hints
            .insert("no-such-stage".into(), PauseReason::Idle);
        assert!(matches!(
            p.validate(),
            Err(PipelineValidationError::UnknownPauseStage(_))
        ));
    }

    // ── Framework §15 — components-vs-operations ──────────

    #[test]
    fn validate_accepts_two_ops_on_one_component() {
        // Two stages sharing a component_ref but naming distinct
        // operations is the whole point of §15. This must
        // validate cleanly.
        let mut p = PipelineState::new("test:libvips-pipeline@0.1.0");
        p.stages = vec![
            PipelineStageState::with_operation(
                "resize-hero",
                "libvips",
                "resize",
                StageStateKind::Stateless,
            ),
            PipelineStageState::with_operation(
                "rotate-hero",
                "libvips",
                "rotate",
                StageStateKind::Stateless,
            ),
        ];
        p.validate().unwrap();
    }

    #[test]
    fn validate_rejects_two_stages_on_one_component_without_op_disambiguation() {
        // Both stages point at "libvips" with no operation
        // declared → the runtime can't decide which export each
        // stage means.
        let mut p = PipelineState::new("test:libvips-broken@0.1.0");
        p.stages = vec![
            PipelineStageState::new("a", "libvips", StageStateKind::Stateless),
            PipelineStageState::new("b", "libvips", StageStateKind::Stateless),
        ];
        assert!(matches!(
            p.validate(),
            Err(PipelineValidationError::DuplicateOperation { .. })
        ));
    }

    #[test]
    fn validate_rejects_two_stages_naming_the_same_operation() {
        let mut p = PipelineState::new("test:libvips-collision@0.1.0");
        p.stages = vec![
            PipelineStageState::with_operation(
                "a",
                "libvips",
                "resize",
                StageStateKind::Stateless,
            ),
            PipelineStageState::with_operation(
                "b",
                "libvips",
                "resize",
                StageStateKind::Stateless,
            ),
        ];
        assert!(matches!(
            p.validate(),
            Err(PipelineValidationError::DuplicateOperation { .. })
        ));
    }

    #[test]
    fn validate_rejects_mixed_op_and_no_op_on_one_component() {
        // One stage declares an operation, the other doesn't —
        // the §15 rule can't tell whether the operation-less
        // stage means "the same op" or "a different op".
        let mut p = PipelineState::new("test:libvips-mixed@0.1.0");
        p.stages = vec![
            PipelineStageState::new("a", "libvips", StageStateKind::Stateless),
            PipelineStageState::with_operation(
                "b",
                "libvips",
                "resize",
                StageStateKind::Stateless,
            ),
        ];
        assert!(matches!(
            p.validate(),
            Err(PipelineValidationError::DuplicateOperation { .. })
        ));
    }

    #[test]
    fn group_by_component_collects_multi_op_and_single_op_alike() {
        let mut p = PipelineState::new("test:mixed@0.1.0");
        p.stages = vec![
            PipelineStageState::with_operation(
                "resize",
                "libvips",
                "resize",
                StageStateKind::Stateless,
            ),
            PipelineStageState::with_operation(
                "rotate",
                "libvips",
                "rotate",
                StageStateKind::Stateless,
            ),
            PipelineStageState::new(
                "solo",
                "cognition-solo",
                StageStateKind::Stateless,
            ),
        ];
        let groups = p.group_by_component();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups["libvips"].len(), 2);
        assert_eq!(groups["cognition-solo"].len(), 1);
    }

    #[test]
    fn hydrate_group_default_calls_per_stage_hydrate() {
        // Pre-§15 factories only override `hydrate`; the default
        // `hydrate_group` MUST decay to per-stage hydrate so
        // existing implementations keep working unchanged.
        use std::cell::Cell;
        struct Legacy {
            calls: Cell<usize>,
        }
        impl StageFactory for Legacy {
            fn hydrate(
                &self,
                _stage: &PipelineStageState,
            ) -> Result<Option<HydratedStage>, StageFactoryError> {
                self.calls.set(self.calls.get() + 1);
                Ok(Some(HydratedStage::Stateless))
            }
        }
        let mut p = PipelineState::new("test:legacy@0.1.0");
        p.stages = vec![
            PipelineStageState::with_operation("r", "libvips", "resize", StageStateKind::Stateless),
            PipelineStageState::with_operation("c", "libvips", "crop", StageStateKind::Stateless),
        ];
        let f = Legacy { calls: Cell::new(0) };
        let hp = p.hydrate(&f).unwrap();
        assert_eq!(f.calls.get(), 2, "per-stage hydrate must fire once per stage");
        assert_eq!(hp.stages.len(), 2);
    }

    #[test]
    fn hydrate_group_override_sees_whole_group_once() {
        // Factories that opt into §15 dedupe override
        // `hydrate_group` — the pipeline layer MUST route every
        // stage sharing a `component_ref` through a single call
        // so the factory can share ONE component instance.
        use std::cell::RefCell;
        struct Dedupe {
            groups: RefCell<Vec<(String, Vec<String>)>>,
        }
        impl StageFactory for Dedupe {
            fn hydrate(
                &self,
                _stage: &PipelineStageState,
            ) -> Result<Option<HydratedStage>, StageFactoryError> {
                unreachable!("dedupe factory routes every stage through hydrate_group")
            }
            fn hydrate_group(
                &self,
                component_ref: &str,
                stages: &[&PipelineStageState],
            ) -> Result<Vec<(String, HydratedStage)>, StageFactoryError> {
                let ids: Vec<String> = stages.iter().map(|s| s.stage_id.clone()).collect();
                self.groups.borrow_mut().push((component_ref.into(), ids));
                Ok(stages
                    .iter()
                    .map(|s| (s.stage_id.clone(), HydratedStage::Stateless))
                    .collect())
            }
        }
        let mut p = PipelineState::new("test:dedupe@0.1.0");
        p.stages = vec![
            PipelineStageState::with_operation("r", "libvips", "resize", StageStateKind::Stateless),
            PipelineStageState::with_operation("c", "libvips", "crop", StageStateKind::Stateless),
            PipelineStageState::new("solo", "cognition-solo", StageStateKind::Stateless),
        ];
        let f = Dedupe { groups: RefCell::new(Vec::new()) };
        let hp = p.hydrate(&f).unwrap();
        let groups = f.groups.borrow();
        assert_eq!(groups.len(), 2, "one call per component_ref group");
        assert!(groups.iter().any(|(c, ids)| c == "libvips" && ids == &vec!["r", "c"]));
        assert!(groups.iter().any(|(c, ids)| c == "cognition-solo" && ids == &vec!["solo"]));
        assert_eq!(hp.stages.len(), 3);
    }

    #[test]
    fn op_label_encodes_component_and_operation_when_present() {
        let with_op = PipelineStageState::with_operation(
            "s",
            "libvips",
            "resize",
            StageStateKind::Stateless,
        );
        assert_eq!(with_op.op_label(), "libvips::resize");
        let without =
            PipelineStageState::new("s", "libvips", StageStateKind::Stateless);
        assert_eq!(without.op_label(), "libvips");
    }

    #[test]
    fn snapshots_without_operation_field_deserialize_unchanged() {
        // Framework §15 addition MUST be back-compat with
        // snapshots written before the field existed.
        let json = r#"{
            "version": 1,
            "composition_id": "test:legacy@0.1.0",
            "stages": [{
                "stage_id": "s1",
                "component_ref": "cognition-legacy",
                "kind": { "type": "stateless" }
            }],
            "position": { "step": 0 }
        }"#;
        let p: PipelineState = serde_json::from_str(json).unwrap();
        assert!(p.stages[0].operation.is_none());
        p.validate().unwrap();
    }

    // ── Framework §46 / §66 — edge modes / zero-copy ──────

    #[test]
    fn edge_mode_defaults_to_value_for_back_compat() {
        // A snapshot written before EdgeMode existed lands the
        // edge with `mode` unset; serde must fill it with
        // `Value` and validation must accept it.
        let json = r#"{
            "version": 1,
            "composition_id": "test:legacy-edges@0.1.0",
            "stages": [
                {"stage_id":"a","component_ref":"cog-a","kind":{"type":"stateless"}},
                {"stage_id":"b","component_ref":"cog-b","kind":{"type":"stateless"}}
            ],
            "edges": [{"from_stage":"a","to_stage":"b","buffered":[]}],
            "position": {"step": 0}
        }"#;
        let p: PipelineState = serde_json::from_str(json).unwrap();
        assert_eq!(p.edges[0].mode, EdgeMode::Value);
        assert!(!p.edges[0].is_zero_copy());
        p.validate().unwrap();
    }

    #[test]
    fn value_edge_serializes_without_mode_field() {
        // With `EdgeMode::Value` treated as the default, the
        // field must be omitted on the wire so downstream
        // consumers pinning an older schema still parse
        // cleanly.
        let e = PipelineEdgeState::value("a", "b", vec![vec![1, 2]]);
        let json = serde_json::to_string(&e).unwrap();
        assert!(
            !json.contains("mode"),
            "value-mode edge serialized `mode`: {json}"
        );
        // Round-trip stays byte-identical for buffered content.
        let back: PipelineEdgeState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn resource_edge_serializes_the_mode_field() {
        // Zero-copy mode must be explicit on the wire — a
        // deserializer that omits `mode` treats the edge as
        // value-mode and copies payloads, defeating §46.
        let e = PipelineEdgeState::resource("a", "b", vec![vec![0, 0, 0, 7]]);
        assert!(e.is_zero_copy());
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("\"resource\""), "expected resource mode in wire: {json}");
        let back: PipelineEdgeState = serde_json::from_str(&json).unwrap();
        assert_eq!(back.mode, EdgeMode::Resource);
        assert_eq!(back, e);
    }

    #[test]
    fn stream_edge_carries_frames() {
        let e = PipelineEdgeState::stream(
            "audio-in",
            "vad",
            vec![vec![1], vec![2], vec![3]],
        );
        assert_eq!(e.mode, EdgeMode::Stream);
        assert!(!e.is_zero_copy());
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("\"stream\""), "expected stream mode: {json}");
    }

    #[test]
    fn validate_accepts_mixed_edge_modes() {
        // Every edge in a pipeline may independently choose a
        // mode. The runtime uses `edge.mode` to decide the
        // transport path.
        let mut p = PipelineState::new("test:mixed-edges@0.1.0");
        p.stages = vec![
            PipelineStageState::new("a", "cog-a", StageStateKind::Stateless),
            PipelineStageState::new("b", "cog-b", StageStateKind::Stateless),
            PipelineStageState::new("c", "cog-c", StageStateKind::Stateless),
        ];
        p.edges = vec![
            PipelineEdgeState::value("a", "b", vec![]),
            PipelineEdgeState::resource("b", "c", vec![]),
        ];
        p.validate().unwrap();
        let modes: Vec<_> = p.edges.iter().map(|e| e.mode).collect();
        assert_eq!(modes, vec![EdgeMode::Value, EdgeMode::Resource]);
    }

    #[test]
    fn serde_round_trip_preserves_every_stage_kind() {
        let p = sample_pipeline();
        let bytes = serde_json::to_vec(&p).unwrap();
        let back: PipelineState = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(p, back);
    }

    struct FallthroughFactory;
    impl StageFactory for FallthroughFactory {
        fn hydrate(
            &self,
            _stage: &PipelineStageState,
        ) -> Result<Option<HydratedStage>, StageFactoryError> {
            Ok(None)
        }
    }

    #[test]
    fn hydrate_with_fallthrough_factory_produces_one_handle_per_stage() {
        let hydrated = sample_pipeline().hydrate(&FallthroughFactory).unwrap();
        assert_eq!(hydrated.composition_id, "openai:whisper-small@0.1.0");
        assert_eq!(hydrated.stages.len(), 4);
        assert!(hydrated.stages.contains_key("decoder"));
        assert!(hydrated.stages.contains_key("batcher"));
        assert!(hydrated.stages.contains_key("resample"));
        assert!(hydrated.stages.contains_key("features"));
        // Stateless stays Stateless; Opaque + LlmSession + Batch
        // all fall through to Opaque.
        match hydrated.stages.get("resample").unwrap() {
            HydratedStage::Stateless => {}
            other => panic!("resample should hydrate as Stateless, got {other:?}"),
        }
        match hydrated.stages.get("features").unwrap() {
            HydratedStage::Opaque { component_hint, bytes } => {
                assert_eq!(component_hint, "mel-cache");
                assert_eq!(bytes, &vec![7, 8, 9]);
            }
            other => panic!("features should hydrate as Opaque, got {other:?}"),
        }
        assert_eq!(hydrated.position.step, 42);
        assert_eq!(hydrated.edges.len(), 2);
    }

    struct SessionOnlyFactory;
    impl StageFactory for SessionOnlyFactory {
        fn hydrate(
            &self,
            stage: &PipelineStageState,
        ) -> Result<Option<HydratedStage>, StageFactoryError> {
            match &stage.kind {
                StageStateKind::LlmSession(_) => {
                    // Concrete hydration would rebuild the
                    // session against the engine + model; the
                    // test just proves the factory is called
                    // with the right shape.
                    Err(StageFactoryError::HydrateFailed {
                        stage_id: stage.stage_id.clone(),
                        cause: "session hydration not wired in tests".into(),
                    })
                }
                _ => Ok(None),
            }
        }
    }

    #[test]
    fn factory_error_propagates_out_of_hydrate() {
        let err = sample_pipeline().hydrate(&SessionOnlyFactory).unwrap_err();
        match err {
            PipelineHydrateError::Stage(StageFactoryError::HydrateFailed {
                stage_id,
                ..
            }) => {
                assert_eq!(stage_id, "decoder");
            }
            other => panic!("expected HydrateFailed, got {other:?}"),
        }
    }

    #[test]
    fn empty_pipeline_hydrates_cleanly() {
        let p = PipelineState::new("empty:pipeline@0.1.0");
        let h = p.hydrate(&FallthroughFactory).unwrap();
        assert_eq!(h.stages.len(), 0);
        assert_eq!(h.edges.len(), 0);
        assert_eq!(h.position.step, 0);
    }
}
