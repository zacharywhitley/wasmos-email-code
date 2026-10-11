//! §31 Pipeline Compiler.
//!
//! Chains every framework phase into one call so a CLI verb, a
//! library consumer, or a resolver's compile-and-run flow does
//! not have to plumb the eight foundation crates itself.
//!
//! Phases:
//!
//! 1. **Validate** — cognition-pipeline-validate::validate walks
//!    every edge through the compat engine + adapter registry,
//!    every node through the component registry, and checks
//!    the §22 + §25 + §56 invariants.  Errors abort the
//!    compile; warnings pass through.
//! 2. **Plan** — cognition-pipeline-plan::to_execution_plan
//!    topologically sorts the graph and produces the runtime-
//!    ready ExecutionPlan.  Cycles abort the compile.
//! 3. **Canonicalize + digest** — cognition-pipeline-canonical
//!    produces the byte-stable PipelineIdentity.
//! 4. **Lockfile** — cognition-pipeline-lockfile packages the
//!    resolver's decisions (per-node ComponentPin from the
//!    registry lookup + no-op AdapterPin for this slice since
//!    we don't yet run adapter search here) into a byte-stable
//!    Lockfile.
//!
//! Adapter chain materialization: [`compile_with_chains`]
//! accepts a `HashMap<usize, AdapterPath>` mapping edge indices
//! to accepted bridging chains.  For each entry, the compiler
//! expands the original edge into a chain of synthetic nodes
//! + edges in a fresh "expanded" graph handed to plan
//! derivation.  The pipeline identity + validation still run
//! on the ORIGINAL graph so identity is stable regardless of
//! which chain the user accepted; Lockfile.adapter_pins
//! captures the chain choices so a rebuild against the same
//! lockfile picks the same chain.  §12 no-silent-scaffolding:
//! the compiler will NOT insert a chain unless the caller
//! explicitly passes one.
//!
//! ```ignore
//! // The pipeline model moved from PipelineGraph to TypedPlan
//! // (wraps wasmos-compose PlanV1 + per-side-table hashmaps).
//! // Build a real TypedPlan via cognition_typed_plan for a
//! // compilable example, then call compile_typed_plan.
//! use cognition_pipeline_compiler::{compile_typed_plan, CompileError};
//! use cognition_adapter_registry::AdapterRegistry;
//! use cognition_component_registry::ComponentRegistry;
//!
//! let plan = /* cognition_typed_plan::TypedPlan */ todo!();
//! let result = compile_typed_plan(&plan, &AdapterRegistry::new(), &ComponentRegistry::new()).unwrap();
//! assert!(result.lockfile.component_count() == 0);
//! assert!(result.plan.node_count() == 0);
//! assert!(result.identity.bytes.len() > 0);
//! ```

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use cognition_adapter_registry::{rank_paths, AdapterRegistry, Weights};
use cognition_component_registry::ComponentRegistry;
use cognition_pipeline_canonical::PipelineIdentity;
use cognition_pipeline_diagnostics::Diagnostic;
use cognition_pipeline_lockfile::{AdapterPin, ComponentPin, Lockfile};
use cognition_pipeline_plan::{ExecutionPlan, PlanError};
use cognition_pipeline_types::{AdapterLookup, AdapterPath, Compatibility};
use cognition_pipeline_validate::ValidationReport;
use std::collections::HashMap;

/// Result of a successful compile.
#[derive(Debug, Clone)]
pub struct CompileResult {
    /// Runtime-ready execution plan.
    pub plan: ExecutionPlan,
    /// Content-addressed pipeline identity.
    pub identity: PipelineIdentity,
    /// Reproducibility lockfile capturing the resolver's
    /// decisions.
    pub lockfile: Lockfile,
    /// Non-error diagnostics (warnings + notes) surfaced during
    /// validation but not blocking the compile.  CLI verbs
    /// render these alongside the success message.
    pub diagnostics: Vec<Diagnostic>,
}

/// Failure modes for [`compile`].
#[derive(Debug)]
#[non_exhaustive]
pub enum CompileError {
    /// Validation surfaced one or more errors.  The
    /// [`ValidationReport`] carries every diagnostic (errors +
    /// warnings) so the CLI can render them all.
    ValidationFailed {
        /// Every diagnostic the validator produced, errors and
        /// warnings together.
        report: ValidationReport,
    },
    /// Plan derivation failed (cycle or unknown node
    /// reference).
    PlanFailed(PlanError),
    /// PipelineIdentity computation failed — the graph didn't
    /// serialize cleanly.  Unusual; usually a downstream serde
    /// derive is missing.
    IdentityFailed(cognition_pipeline_canonical::CanonicalError),
}

impl core::fmt::Display for CompileError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CompileError::ValidationFailed { report } => write!(
                f,
                "pipeline validation failed with {} diagnostic{}",
                report.diagnostics().len(),
                if report.diagnostics().len() == 1 { "" } else { "s" },
            ),
            CompileError::PlanFailed(e) => write!(f, "plan derivation failed: {e}"),
            CompileError::IdentityFailed(e) => write!(f, "identity derivation failed: {e}"),
        }
    }
}

impl std::error::Error for CompileError {}

/// Compile a [`cognition_typed_plan::TypedPlan`] end-to-end.
///
/// Walks the plan structurally end-to-end:
/// [`validate_typed_plan`] surfaces diagnostics + errors,
/// [`to_execution_plan_from_typed_plan`] produces the runtime
/// plan, [`PipelineIdentity::from_typed_plan`] pins the
/// content-addressed identity from the plan's own canonical
/// bytes, and the lockfile pins one [`ComponentPin`] per
/// [`wasmos_compose::plan::ComponentSpec`] with version +
/// digest pulled from the component registry where available.
pub fn compile_typed_plan(
    typed: &cognition_typed_plan::TypedPlan,
    adapters: &AdapterRegistry,
    components: &ComponentRegistry,
) -> Result<CompileResult, CompileError> {
    compile_with_chains_typed_plan(typed, adapters, components, &HashMap::new())
}

/// TypedPlan sibling of [`compile_with_chains`].  Structural
/// walker: expands accepted adapter chains into synthetic
/// [`wasmos_compose::plan::ComponentSpec`] + [`ImportBinding`]
/// entries in a cloned TypedPlan, then feeds the expanded
/// plan through
/// [`to_execution_plan_from_typed_plan`].  Identity + lockfile
/// pin the ORIGINAL plan's components so the identity is stable
/// across chain choices.
///
/// `accepted_chains` maps binding indices (into
/// `typed.plan.bindings`) → the chain the caller accepted.
/// Every entry inserts one component per chain step + rewires
/// the binding through them.
pub fn compile_with_chains_typed_plan(
    typed: &cognition_typed_plan::TypedPlan,
    adapters: &AdapterRegistry,
    components: &ComponentRegistry,
    accepted_chains: &HashMap<usize, AdapterPath>,
) -> Result<CompileResult, CompileError> {
    use cognition_pipeline_validate::validate_typed_plan;
    use cognition_typed_plan::BindingRef;

    // Phase 1 — validate.  Errors abort; warnings + notes pass
    // through into the result.
    let report = validate_typed_plan(typed, adapters, components);
    if report.has_errors() {
        return Err(CompileError::ValidationFailed { report });
    }
    let diagnostics = report.diagnostics.clone();

    // Phase 2a — expand accepted chains into a fresh TypedPlan
    // (identity is still derived from the ORIGINAL below).
    let expanded = expand_chains_typed_plan(typed, accepted_chains);

    // Phase 2b — plan.
    let plan = cognition_pipeline_plan::to_execution_plan_from_typed_plan(&expanded)
        .map_err(CompileError::PlanFailed)?;

    // Phase 3 — identity.  Pull from the ORIGINAL plan's
    // canonical bytes.
    let identity = PipelineIdentity::from_typed_plan(typed)
        .map_err(|e| CompileError::IdentityFailed(canonical_error_bridge(e)))?;

    // Phase 4 — lockfile.
    let mut lockfile = Lockfile::new(identity.hex_id());
    for comp in &typed.plan.components {
        let (version, digest) = components
            .entries()
            .find(|d| d.id == comp.source.clone().unwrap_or_else(|| comp.id.clone()))
            .map(|d| (d.version.clone(), d.digest.clone()))
            .unwrap_or_else(|| (String::new(), String::new()));
        let component_ref = comp.source.clone().unwrap_or_else(|| comp.id.clone());
        lockfile.pin_component(ComponentPin::new(
            &comp.id,
            &component_ref,
            version,
            digest,
        ));
    }
    let root_id = typed.plan.root.clone();
    for (&binding_idx, path) in accepted_chains {
        let Some(binding) = typed.plan.bindings.get(binding_idx) else {
            continue;
        };
        let br = BindingRef::from_binding(binding);
        let consumer_id = binding
            .consumer_id
            .clone()
            .unwrap_or_else(|| root_id.clone());
        // Look up the TypeTag for edge diagnostics context —
        // matches the PipelineGraph path's edge.source.port
        // convention.
        let _tag = typed.type_of(&br);
        let chain: Vec<String> = path.steps.iter().map(|s| s.component.clone()).collect();
        lockfile.pin_adapter(AdapterPin::new(
            &binding.provider_id,
            &binding.export_name,
            &consumer_id,
            &binding.import_name,
            chain,
        ));
    }

    Ok(CompileResult {
        plan,
        identity,
        lockfile,
        diagnostics,
    })
}

/// Convert the typed-plan crate's [`CanonicalError`] into the
/// canonical-crate's error shape [`compile`] hands to
/// [`CompileError::IdentityFailed`].  A follow-on unifies the
/// two error shapes; this bridge keeps the outer signature
/// stable.
fn canonical_error_bridge(
    _err: cognition_typed_plan::CanonicalError,
) -> cognition_pipeline_canonical::CanonicalError {
    // The pipeline-canonical CanonicalError shape is a
    // ciborium serialization failure; use it as the carrier
    // for a typed-plan-side canonicalization failure so the
    // outer CompileError::IdentityFailed signature stays put.
    use ciborium::ser::Error as CborSerErr;
    use std::io::{Error as IoErr, ErrorKind};
    cognition_pipeline_canonical::CanonicalError::ReEncode(CborSerErr::<IoErr>::Io(IoErr::new(
        ErrorKind::Other,
        "typed-plan canonicalization failed",
    )))
}

/// Chain-expansion helper for the TypedPlan path.  Clones the
/// input plan; for each `(binding_idx, chain)` entry inserts
/// synthetic `ComponentSpec` + `ImportBinding` entries and
/// rewires the original binding through them.
fn expand_chains_typed_plan(
    typed: &cognition_typed_plan::TypedPlan,
    accepted_chains: &HashMap<usize, AdapterPath>,
) -> cognition_typed_plan::TypedPlan {
    use cognition_typed_plan::BindingRef;
    use wasmos_compose::plan::{ComponentSpec, ImportBinding};

    if accepted_chains.is_empty() {
        return typed.clone();
    }

    let mut expanded = typed.clone();
    let original_bindings = std::mem::take(&mut expanded.plan.bindings);
    let root_id = expanded.plan.root.clone();

    for (idx, binding) in original_bindings.iter().enumerate() {
        let path = accepted_chains.get(&idx);
        match path {
            None => expanded.plan.bindings.push(binding.clone()),
            Some(p) if p.steps.is_empty() => expanded.plan.bindings.push(binding.clone()),
            Some(p) => {
                let br = BindingRef::from_binding(binding);
                let base_mode = typed.mode_of(&br);
                let base_queue = typed.queue_of(&br).copied();
                let base_tag = typed.type_of(&br).cloned();

                let src_node = binding.provider_id.clone();
                let target_consumer = binding
                    .consumer_id
                    .clone()
                    .unwrap_or_else(|| root_id.clone());

                let mut current_node = src_node.clone();
                let mut current_port = binding.export_name.clone();

                for (step_i, step) in p.steps.iter().enumerate() {
                    let node_id = format!("{src_node}__adapter{idx}_{step_i}");
                    expanded.plan.components.push(ComponentSpec {
                        id: node_id.clone(),
                        digest: Vec::new(),
                        source: Some(step.component.clone()),
                    });
                    let new_binding = ImportBinding {
                        consumer_id: Some(node_id.clone()),
                        import_name: "in".to_string(),
                        provider_id: current_node.clone(),
                        export_name: current_port.clone(),
                        rename: None,
                    };
                    let new_br = BindingRef::from_binding(&new_binding);
                    expanded.plan.bindings.push(new_binding);
                    if let Some(tag) = &base_tag {
                        expanded.types.insert(new_br.clone(), step.from.clone());
                        let _ = tag; // suppress unused warning
                    }
                    expanded.modes.insert(new_br.clone(), base_mode);
                    if let Some(q) = base_queue {
                        expanded.queues.insert(new_br, q);
                    }
                    current_node = node_id;
                    current_port = "out".to_string();
                }
                let tail = ImportBinding {
                    consumer_id: Some(target_consumer),
                    import_name: binding.import_name.clone(),
                    provider_id: current_node,
                    export_name: current_port,
                    rename: binding.rename.clone(),
                };
                let tail_br = BindingRef::from_binding(&tail);
                expanded.plan.bindings.push(tail);
                if let Some(tag) = base_tag {
                    expanded.types.insert(tail_br.clone(), tag);
                }
                expanded.modes.insert(tail_br.clone(), base_mode);
                if let Some(q) = base_queue {
                    expanded.queues.insert(tail_br, q);
                }
            }
        }
    }

    expanded
}

/// Auto-select the cheapest adapter chain for every Adaptable
/// binding in a [`cognition_typed_plan::TypedPlan`].
///
/// For each binding in `plan.bindings`:
///
/// - Direct match on the plan's TypeTag side-table → not in
///   the map (no chain needed).
/// - Adaptable → registry ranked candidate chains under
///   `weights`; the cheapest goes into the map.
/// - Incompatible → not in the map.
///
/// The returned map is the `accepted_chains` argument
/// [`compile_with_chains_typed_plan`] consumes.  §12 requires
/// the user to explicitly accept adapter chains — this is an
/// opt-in call.
pub fn auto_accept_chains_typed_plan(
    plan: &cognition_typed_plan::TypedPlan,
    adapters: &AdapterRegistry,
    weights: &Weights,
) -> HashMap<usize, AdapterPath> {
    use cognition_typed_plan::BindingRef;
    let mut out = HashMap::new();
    for (idx, binding) in plan.plan.bindings.iter().enumerate() {
        let br = BindingRef::from_binding(binding);
        let Some(tag) = plan.type_of(&br) else {
            continue; // opaque edge — no compat decision
        };
        // Consumer / producer share the same TypeTag on cognition
        // graphs (the plan carries one tag per binding); the
        // compat engine's Adaptable branch fires when the
        // resolver-registered adapter list bridges the two.  In
        // the TypedPlan model we can only see one tag per
        // binding, so an intra-binding tag mismatch that would
        // fire under the PipelineGraph path is invisible here.
        // That's the intended shape: TypedPlan-side compat runs
        // at wac composition time, not at compile time.
        match tag.accepts_with_adapters(tag, adapters) {
            Compatibility::Direct | Compatibility::Incompatible { .. } => {}
            Compatibility::Adaptable { candidates: _ } => {
                let candidates = adapters.paths(tag, tag);
                let ranked = rank_paths(adapters, &candidates, weights);
                if let Some(cheapest) = ranked.into_iter().next() {
                    out.insert(idx, cheapest);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_component_registry::{
        ComponentDescriptor, ComponentMetadata, ImplementationMetadata,
        OperationDescriptor, PortDescriptor, WorldDescriptor,
    };
    use cognition_pipeline_types::{EdgeMode, TypeTag};
    use cognition_typed_plan::{BindingRef, TypedPlan};
    use wasmos_compose::plan::{
        ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy,
        ResourceLimits,
    };

    fn tag(name: &str) -> TypeTag {
        TypeTag::new("t", "types", name)
    }

    fn descriptor(id: &str, version: &str, digest: &str) -> ComponentDescriptor {
        ComponentDescriptor {
            id: id.into(),
            version: version.into(),
            digest: digest.into(),
            world: WorldDescriptor { imports: vec![], exports: vec![] },
            operations: vec![OperationDescriptor {
                name: "op".into(),
                inputs: vec![PortDescriptor { name: "in".into(), tag: tag("image") }],
                outputs: vec![PortDescriptor { name: "out".into(), tag: tag("image") }],
            }],
            metadata: ComponentMetadata::default(),
            capabilities: vec![],
            implementation: ImplementationMetadata::default(),
        trust: Default::default(),
        }
    }

    fn simple_plan() -> TypedPlan {
        let plan = PlanV1 {
            version: "1".into(),
            root: "a".into(),
            components: vec![
                ComponentSpec {
                    id: "a".into(),
                    digest: Vec::new(),
                    source: Some("cognition:decode".into()),
                },
                ComponentSpec {
                    id: "b".into(),
                    digest: Vec::new(),
                    source: Some("cognition:sink".into()),
                },
            ],
            bindings: vec![ImportBinding {
                consumer_id: Some("b".into()),
                import_name: "in".into(),
                provider_id: "a".into(),
                export_name: "out".into(),
                rename: None,
            }],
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
        let br = BindingRef::from_binding(&tp.plan.bindings[0]);
        tp = tp.with_type(br, tag("image"));
        tp
    }

    #[test]
    fn direct_plan_compiles_cleanly() {
        let tp = simple_plan();
        let result = compile_typed_plan(
            &tp,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
        )
        .unwrap();
        assert_eq!(result.plan.node_count(), 2);
        assert_eq!(result.plan.channel_count(), 1);
        assert!(result.diagnostics.is_empty());
        assert!(result.identity.bytes.len() > 0);
    }

    #[test]
    fn compile_emits_lockfile_with_one_pin_per_component() {
        let tp = simple_plan();
        let result = compile_typed_plan(
            &tp,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
        )
        .unwrap();
        assert_eq!(result.lockfile.component_count(), 2);
        assert_eq!(result.lockfile.pipeline_digest, result.identity.hex_id());
    }

    #[test]
    fn compile_populates_pins_from_registry() {
        let mut components = ComponentRegistry::new();
        components.insert(descriptor("cognition:decode", "1.2.3", "sha256:aaaa"));
        components.insert(descriptor("cognition:sink", "4.5.6", "sha256:bbbb"));
        let tp = simple_plan();
        let result = compile_typed_plan(&tp, &AdapterRegistry::new(), &components).unwrap();
        let pin_a = &result.lockfile.component_pins[0];
        assert_eq!(pin_a.node_id, "a");
        assert_eq!(pin_a.version, "1.2.3");
        assert_eq!(pin_a.digest, "sha256:aaaa");
    }

    #[test]
    fn cycle_aborts_at_plan_phase() {
        // Two-component plan with a back-edge — plan phase
        // rejects (compat engine sees no incompatibility since
        // TypedPlan carries only one tag per binding).
        let mut tp = simple_plan();
        tp.plan.bindings.push(ImportBinding {
            consumer_id: Some("a".into()),
            import_name: "in".into(),
            provider_id: "b".into(),
            export_name: "out".into(),
            rename: None,
        });
        let br = BindingRef::from_binding(&tp.plan.bindings[1]);
        tp = tp.with_type(br, tag("image"));
        let err = compile_typed_plan(
            &tp,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
        )
        .unwrap_err();
        assert!(matches!(err, CompileError::PlanFailed(_)));
    }

    #[test]
    fn compile_with_chains_expands_accepted_chain_in_plan() {
        use cognition_pipeline_types::AdapterStep;

        let tp = simple_plan();
        let chain = AdapterPath::from_steps(vec![AdapterStep {
            component: "cognition:image-to-tensor".into(),
            from: tag("image"),
            to: tag("image"),
        }]);
        let mut chains = HashMap::new();
        chains.insert(0, chain);

        let result = compile_with_chains_typed_plan(
            &tp,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &chains,
        )
        .unwrap();

        assert_eq!(result.plan.node_count(), 3, "2 original + 1 synthetic adapter");
        assert_eq!(result.plan.channel_count(), 2);
        assert_eq!(result.lockfile.adapter_count(), 1);
        assert_eq!(
            result.lockfile.adapter_pins[0].chain,
            vec!["cognition:image-to-tensor".to_string()],
        );
    }

    #[test]
    fn identity_is_stable_across_chain_choices() {
        use cognition_pipeline_types::AdapterStep;
        let tp = simple_plan();
        let chain = AdapterPath::from_steps(vec![AdapterStep {
            component: "cognition:image-to-tensor".into(),
            from: tag("image"),
            to: tag("image"),
        }]);
        let mut chains = HashMap::new();
        chains.insert(0, chain);

        let with_chain = compile_with_chains_typed_plan(
            &tp,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &chains,
        )
        .unwrap();
        let without = compile_typed_plan(
            &tp,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
        )
        .unwrap();
        assert_eq!(with_chain.identity, without.identity);
    }

    #[test]
    fn lockfile_digest_differs_across_chain_choices() {
        use cognition_pipeline_types::AdapterStep;
        let tp = simple_plan();
        let chain_a = AdapterPath::from_steps(vec![AdapterStep {
            component: "adapter-a".into(),
            from: tag("image"),
            to: tag("image"),
        }]);
        let chain_b = AdapterPath::from_steps(vec![AdapterStep {
            component: "adapter-b".into(),
            from: tag("image"),
            to: tag("image"),
        }]);
        let mut ca = HashMap::new();
        ca.insert(0, chain_a);
        let mut cb = HashMap::new();
        cb.insert(0, chain_b);
        let with_a = compile_with_chains_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new(), &ca).unwrap();
        let with_b = compile_with_chains_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new(), &cb).unwrap();
        assert_eq!(with_a.identity, with_b.identity, "identity is source-plan-only");
        assert_ne!(
            with_a.lockfile.digest().unwrap(),
            with_b.lockfile.digest().unwrap(),
            "different chains → different lockfiles",
        );
    }

    #[test]
    fn multi_step_chain_produces_multiple_synthetic_nodes() {
        use cognition_pipeline_types::AdapterStep;
        let tp = simple_plan();
        let chain = AdapterPath::from_steps(vec![
            AdapterStep { component: "resize".into(), from: tag("image"), to: tag("image") },
            AdapterStep { component: "normalize".into(), from: tag("image"), to: tag("image") },
            AdapterStep { component: "to-tensor".into(), from: tag("image"), to: tag("image") },
        ]);
        let mut chains = HashMap::new();
        chains.insert(0, chain);
        let result = compile_with_chains_typed_plan(
            &tp,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &chains,
        )
        .unwrap();
        assert_eq!(result.plan.node_count(), 5, "2 original + 3 adapter steps");
        assert_eq!(result.plan.channel_count(), 4);
        assert_eq!(result.lockfile.adapter_pins[0].chain.len(), 3);
    }

    #[test]
    fn empty_accepted_chains_matches_bare_compile() {
        let tp = simple_plan();
        let with_empty = compile_with_chains_typed_plan(
            &tp,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        let bare = compile_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new()).unwrap();
        assert_eq!(with_empty.plan.node_count(), bare.plan.node_count());
        assert_eq!(with_empty.lockfile.adapter_count(), 0);
    }

    #[test]
    fn warnings_pass_through_but_dont_abort() {
        // Warning-emitting plan: a value-mode binding with a
        // queue config → N1035.  Should compile; the warning is
        // threaded through result.diagnostics.
        let mut tp = simple_plan();
        let br = BindingRef::from_binding(&tp.plan.bindings[0]);
        tp = tp.with_queue(br, cognition_pipeline_types::QueueConfig::default());
        let result = compile_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new()).unwrap();
        assert!(!result.diagnostics.is_empty());
        assert!(result.diagnostics.iter().any(|d| d.code == "N1035"));
    }
}
