//! [`TypedPlan`] — the composition data model cognition
//! operates on.
//!
//! Fields:
//!
//! - `plan: wasmos_compose::plan::PlanV1` — the composition
//!   source-of-truth.  Owns components + bindings + policy +
//!   linkage.  Passed verbatim to wasmos-compose when
//!   composing the sealed artifact.
//! - Side-tables carrying cognition-side metadata keyed by
//!   `BindingRef` (per-edge) or `ComponentId` (per-node).
//! - Pipeline-level fields (`execution_mode`, `trust_floor`)
//!   at the top level.
//!
//! Construction: callers build one via [`TypedPlanBuilder`]
//! (fluent builder + defaults for missing side-tables), or by
//! wrapping a fresh `PlanV1` directly.

use crate::binding_ref::BindingRef;
use cognition_pipeline_types::{
    Determinism, EdgeMode, ExecutionHint, ExecutionMode, NodeLifecycle,
    QueueConfig, TypeTag,
};
use std::collections::HashMap;
use wasmos_compose::plan::{ComponentId, PlanV1};

/// The composition data model cognition operates on.
///
/// `plan` is the wasmos-compose composition source.  The
/// side-tables carry per-edge / per-node metadata cognition
/// uses for validation, planning, driving, and observability.
///
/// Serde derives don't apply to the whole struct because
/// `wasmos_compose::plan::PlanV1` doesn't itself derive
/// Serialize/Deserialize — canonicalization goes through
/// `canonical_bytes()` which composes wasmos-compose's own
/// `PlanV1::to_cbor()` with per-side-table serialization.
#[derive(Debug, Clone)]
pub struct TypedPlan {
    /// The composition source-of-truth.  Consumed verbatim by
    /// wasmos-compose::compose.
    pub plan: PlanV1,

    /// Per-edge WIT-typed identity (§11-13 TypeTag).  Missing
    /// entries mean "unknown / opaque"; validators consult
    /// present entries.
    pub types: HashMap<BindingRef, TypeTag>,

    /// Per-node lifecycle (§21).  Missing entries default to
    /// [`NodeLifecycle::Function`] (stateless).
    pub lifecycles: HashMap<ComponentId, NodeLifecycle>,

    /// Per-node execution hint (§26-27).  Missing entries mean
    /// [`ExecutionHint::None`] (unhinted).
    pub hints: HashMap<ComponentId, ExecutionHint>,

    /// Per-edge mode (§6).  Missing entries default to
    /// [`EdgeMode::Value`].
    pub modes: HashMap<BindingRef, EdgeMode>,

    /// Per-edge queue configuration (§25).  Only meaningful
    /// for edges whose `mode` is [`EdgeMode::Stream`].
    pub queues: HashMap<BindingRef, QueueConfig>,

    /// Per-node determinism override (§65).  Missing entries
    /// inherit from `plan.policy.determinism`; present
    /// entries override for that node.
    pub node_determinism: HashMap<ComponentId, Determinism>,

    /// Pipeline-level execution mode (§22).  Governs the
    /// top-level invocation shape.
    pub execution_mode: ExecutionMode,

    /// Trust floor (§57).  Every component descriptor must be
    /// at least this trusted; enforced by validator E1041.
    pub trust_floor: cognition_component_trust::TrustTier,
}

impl TypedPlan {
    /// Wrap a bare `PlanV1` with default (empty / permissive)
    /// side-tables.  Consumers add metadata as it becomes
    /// available.
    pub fn from_plan(plan: PlanV1) -> Self {
        Self {
            plan,
            types: HashMap::new(),
            lifecycles: HashMap::new(),
            hints: HashMap::new(),
            modes: HashMap::new(),
            queues: HashMap::new(),
            node_determinism: HashMap::new(),
            execution_mode: ExecutionMode::default(),
            trust_floor: cognition_component_trust::TrustTier::default(),
        }
    }

    /// Resolved lifecycle for a node.  `NodeLifecycle::Function`
    /// when no side-table entry exists.
    pub fn lifecycle_of(&self, id: &str) -> NodeLifecycle {
        self.lifecycles.get(id).copied().unwrap_or_default()
    }

    /// Resolved hint for a node.  `ExecutionHint::None` when
    /// no side-table entry exists.
    pub fn hint_of(&self, id: &str) -> ExecutionHint {
        self.hints
            .get(id)
            .cloned()
            .unwrap_or(ExecutionHint::None)
    }

    /// Resolved edge mode for a binding.  `EdgeMode::Value`
    /// when no side-table entry exists.
    pub fn mode_of(&self, binding: &BindingRef) -> EdgeMode {
        self.modes.get(binding).copied().unwrap_or_default()
    }

    /// Effective queue config for a binding.  `None` when no
    /// side-table entry exists.
    pub fn queue_of(&self, binding: &BindingRef) -> Option<&QueueConfig> {
        self.queues.get(binding)
    }

    /// Resolved TypeTag on a binding.  `None` when no
    /// side-table entry exists (opaque edge).
    pub fn type_of(&self, binding: &BindingRef) -> Option<&TypeTag> {
        self.types.get(binding)
    }

    /// Resolved determinism for a node — the per-node override
    /// if present, otherwise the pipeline-level policy.
    pub fn determinism_of(&self, id: &str) -> Determinism {
        if let Some(overridden) = self.node_determinism.get(id) {
            return *overridden;
        }
        // Map from wasmos_compose::DeterminismMode into
        // cognition's Determinism enum.
        match self.plan.policy.determinism {
            wasmos_compose::plan::DeterminismMode::Strict => Determinism::Strict,
            wasmos_compose::plan::DeterminismMode::Audit => Determinism::Audit,
            wasmos_compose::plan::DeterminismMode::Relaxed => Determinism::Relaxed,
        }
    }

    // ── Mutating builders ─────────────────────────────────
    //
    // Fluent setters for the side-tables + pipeline-level
    // fields.  Every method takes `self` by move so consumers
    // can chain from `TypedPlan::from_plan(...)` end-to-end:
    //
    // ```ignore
    // let plan = TypedPlan::from_plan(PlanV1::new_empty("root"))
    //     .with_lifecycle("stage-1", NodeLifecycle::Actor)
    //     .with_mode(binding, EdgeMode::Stream)
    //     .with_queue(binding, QueueConfig { ... })
    //     .with_execution_mode(ExecutionMode::Stream);
    // ```

    /// Set the WIT-typed identity for one edge.
    #[must_use]
    pub fn with_type(mut self, binding: BindingRef, tag: TypeTag) -> Self {
        self.types.insert(binding, tag);
        self
    }

    /// Set the lifecycle for one node.
    #[must_use]
    pub fn with_lifecycle(
        mut self,
        id: impl Into<ComponentId>,
        lifecycle: NodeLifecycle,
    ) -> Self {
        self.lifecycles.insert(id.into(), lifecycle);
        self
    }

    /// Set the execution hint for one node.
    #[must_use]
    pub fn with_hint(mut self, id: impl Into<ComponentId>, hint: ExecutionHint) -> Self {
        self.hints.insert(id.into(), hint);
        self
    }

    /// Set the edge mode for one binding.
    #[must_use]
    pub fn with_mode(mut self, binding: BindingRef, mode: EdgeMode) -> Self {
        self.modes.insert(binding, mode);
        self
    }

    /// Set the queue configuration for one binding.
    #[must_use]
    pub fn with_queue(mut self, binding: BindingRef, queue: QueueConfig) -> Self {
        self.queues.insert(binding, queue);
        self
    }

    /// Override determinism for one node.
    #[must_use]
    pub fn with_determinism(
        mut self,
        id: impl Into<ComponentId>,
        determinism: Determinism,
    ) -> Self {
        self.node_determinism.insert(id.into(), determinism);
        self
    }

    /// Set the pipeline-level execution mode.
    #[must_use]
    pub fn with_execution_mode(mut self, mode: ExecutionMode) -> Self {
        self.execution_mode = mode;
        self
    }

    /// Set the pipeline-level trust floor.
    #[must_use]
    pub fn with_trust_floor(
        mut self,
        floor: cognition_component_trust::TrustTier,
    ) -> Self {
        self.trust_floor = floor;
        self
    }
}

/// Placeholder for cognition-component-registry's TrustTier.
///
/// The registry crate is a peer of typed-plan (both in the
/// framework foundation), so we can't take a direct dep
/// without a circular refactor.  We inline a tiny mirror here
/// with an From conversion the registry crate implements.
/// This is a temporary shim removed once the registry
/// crate's TrustTier lifts into cognition-pipeline-types.
pub mod cognition_component_trust {
    /// Trust tier for a component descriptor (§57).  See
    /// `cognition_component_registry::TrustTier`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    #[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
    #[non_exhaustive]
    pub enum TrustTier {
        /// Vendor-signed.
        Vendor,
        /// Community-verified.
        Community,
        /// Locally-built.  Default.
        Local,
        /// Explicitly-untrusted.
        Untrusted,
    }

    impl Default for TrustTier {
        fn default() -> Self {
            TrustTier::Local
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_compose::plan::{
        Capability, ComponentSpec, DeterminismMode, LinkageMode, Policy, ResourceLimits,
    };

    fn minimal_plan(root: &str) -> PlanV1 {
        PlanV1 {
            version: "1".into(),
            root: root.into(),
            components: vec![ComponentSpec {
                id: root.into(),
                digest: vec![],
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: Vec::<Capability>::new(),
                tenant: None,
                limits: ResourceLimits {
                    cpu_ms: None,
                    memory_bytes: None,
                    io_ops: None,
                },
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        }
    }

    #[test]
    fn from_plan_gives_empty_side_tables() {
        let tp = TypedPlan::from_plan(minimal_plan("root"));
        assert!(tp.types.is_empty());
        assert!(tp.lifecycles.is_empty());
        assert!(tp.hints.is_empty());
        assert!(tp.modes.is_empty());
        assert!(tp.queues.is_empty());
        assert!(tp.node_determinism.is_empty());
    }

    #[test]
    fn lifecycle_defaults_to_function() {
        let tp = TypedPlan::from_plan(minimal_plan("root"));
        assert_eq!(tp.lifecycle_of("root"), NodeLifecycle::Function);
    }

    #[test]
    fn lifecycle_override_takes_precedence() {
        let mut tp = TypedPlan::from_plan(minimal_plan("root"));
        tp.lifecycles
            .insert("root".into(), NodeLifecycle::ResourceInstance);
        assert_eq!(tp.lifecycle_of("root"), NodeLifecycle::ResourceInstance);
    }

    #[test]
    fn hint_defaults_to_none() {
        let tp = TypedPlan::from_plan(minimal_plan("root"));
        assert_eq!(tp.hint_of("root"), ExecutionHint::None);
    }

    #[test]
    fn mode_defaults_to_value() {
        let tp = TypedPlan::from_plan(minimal_plan("root"));
        let br = BindingRef {
            consumer_id: Some("c".into()),
            import_name: "i".into(),
            provider_id: "p".into(),
            export_name: "e".into(),
        };
        assert_eq!(tp.mode_of(&br), EdgeMode::Value);
    }

    #[test]
    fn queue_none_when_absent() {
        let tp = TypedPlan::from_plan(minimal_plan("root"));
        let br = BindingRef {
            consumer_id: Some("c".into()),
            import_name: "i".into(),
            provider_id: "p".into(),
            export_name: "e".into(),
        };
        assert!(tp.queue_of(&br).is_none());
    }

    #[test]
    fn determinism_falls_through_to_policy() {
        let tp = TypedPlan::from_plan(minimal_plan("root"));
        // Policy is Audit; per-node override absent.
        assert_eq!(tp.determinism_of("root"), Determinism::Audit);
    }

    #[test]
    fn determinism_override_takes_precedence() {
        let mut tp = TypedPlan::from_plan(minimal_plan("root"));
        tp.node_determinism.insert("root".into(), Determinism::Strict);
        assert_eq!(tp.determinism_of("root"), Determinism::Strict);
    }

    #[test]
    fn pipeline_execution_mode_defaults_to_request_response() {
        let tp = TypedPlan::from_plan(minimal_plan("root"));
        assert_eq!(tp.execution_mode, ExecutionMode::RequestResponse);
    }

    #[test]
    fn plan_field_is_passable_to_wasmos_compose_unchanged() {
        let source = minimal_plan("root");
        let expected_root = source.root.clone();
        let tp = TypedPlan::from_plan(source);
        // The `.plan` field is the wasmos-compose composition
        // source-of-truth.  Test just confirms it's accessible
        // as-is for handoff to wasmos-compose.
        assert_eq!(tp.plan.root, expected_root);
    }

    // ── Mutating builders ─────────────────────────────────

    fn sample_binding() -> BindingRef {
        BindingRef {
            consumer_id: Some("c".into()),
            import_name: "i".into(),
            provider_id: "p".into(),
            export_name: "e".into(),
        }
    }

    #[test]
    fn with_lifecycle_and_hint_chain() {
        let tp = TypedPlan::from_plan(minimal_plan("root"))
            .with_lifecycle("root", NodeLifecycle::ResourceInstance)
            .with_hint("root", ExecutionHint::None);
        assert_eq!(tp.lifecycle_of("root"), NodeLifecycle::ResourceInstance);
        assert_eq!(tp.hint_of("root"), ExecutionHint::None);
    }

    #[test]
    fn with_mode_and_queue_chain() {
        use cognition_pipeline_types::QueuePolicy;
        let br = sample_binding();
        let tp = TypedPlan::from_plan(minimal_plan("root"))
            .with_mode(br.clone(), EdgeMode::Stream)
            .with_queue(
                br.clone(),
                QueueConfig {
                    capacity: 8,
                    policy: QueuePolicy::LatestOnly,
                },
            );
        assert_eq!(tp.mode_of(&br), EdgeMode::Stream);
        let q = tp.queue_of(&br).expect("queue set");
        assert_eq!(q.capacity, 8);
        assert_eq!(q.policy, QueuePolicy::LatestOnly);
    }

    #[test]
    fn with_type_sets_type_tag() {
        let br = sample_binding();
        let tag = TypeTag::new("t:pkg@1.0.0", "types", "img");
        let tp = TypedPlan::from_plan(minimal_plan("root")).with_type(br.clone(), tag.clone());
        assert_eq!(tp.type_of(&br), Some(&tag));
    }

    #[test]
    fn with_determinism_overrides_policy_fallback() {
        // Policy is Audit; override at node-level to Strict.
        let tp = TypedPlan::from_plan(minimal_plan("root"))
            .with_determinism("root", Determinism::Strict);
        assert_eq!(tp.determinism_of("root"), Determinism::Strict);
    }

    #[test]
    fn with_execution_mode_sets_pipeline_level() {
        let tp = TypedPlan::from_plan(minimal_plan("root"))
            .with_execution_mode(ExecutionMode::Stream);
        assert_eq!(tp.execution_mode, ExecutionMode::Stream);
    }

    #[test]
    fn full_fluent_chain_composes() {
        use cognition_pipeline_types::QueuePolicy;
        let br = sample_binding();
        let tp = TypedPlan::from_plan(minimal_plan("root"))
            .with_execution_mode(ExecutionMode::Stream)
            .with_lifecycle("root", NodeLifecycle::StreamProcessor)
            .with_hint("root", ExecutionHint::None)
            .with_determinism("root", Determinism::Relaxed)
            .with_mode(br.clone(), EdgeMode::Stream)
            .with_queue(
                br.clone(),
                QueueConfig {
                    capacity: 4,
                    policy: QueuePolicy::Backpressure,
                },
            )
            .with_type(br.clone(), TypeTag::new("t:pkg@1.0.0", "types", "img"));
        assert_eq!(tp.execution_mode, ExecutionMode::Stream);
        assert_eq!(tp.lifecycle_of("root"), NodeLifecycle::StreamProcessor);
        assert_eq!(tp.determinism_of("root"), Determinism::Relaxed);
        assert_eq!(tp.mode_of(&br), EdgeMode::Stream);
        assert!(tp.queue_of(&br).is_some());
        assert!(tp.type_of(&br).is_some());
    }
}
