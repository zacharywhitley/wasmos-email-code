//! §63 deterministic replay harness.
//!
//! Given a saved [`Lockfile`] + the source graph + adapter +
//! component registries + accepted chains, [`replay`] runs
//! [`compile_with_chains`] fresh and compares the freshly-
//! produced lockfile against the saved one, surfacing any drift
//! via a structured [`ReplayReport`].
//!
//! Reproducibility test surface: CI runs [`replay`] against
//! known-good lockfiles to detect resolver regressions.  A
//! drift-free replay is a strong invariant — the compiler has
//! not silently changed a decision.
//!
//! ```no_run
//! use cognition_pipeline_lockfile::Lockfile;
//! use cognition_pipeline_replay::replay;
//! use cognition_typed_plan::TypedPlan;
//! use cognition_adapter_registry::AdapterRegistry;
//! use cognition_component_registry::ComponentRegistry;
//! use std::collections::HashMap;
//!
//! # let plan: TypedPlan = todo!();
//! let expected = Lockfile::new(""); // empty saved-lockfile
//! let report = replay(
//!     &expected,
//!     &plan,
//!     &AdapterRegistry::new(),
//!     &ComponentRegistry::new(),
//!     &HashMap::new(),
//! ).unwrap();
//! ```
//!
//! [`Lockfile`]: cognition_pipeline_lockfile::Lockfile
//! [`compile_with_chains_typed_plan`]:
//!     cognition_pipeline_compiler::compile_with_chains_typed_plan

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use cognition_adapter_registry::AdapterRegistry;
use cognition_component_registry::ComponentRegistry;
use cognition_pipeline_compiler::{compile_with_chains_typed_plan, CompileError};
use cognition_pipeline_lockfile::{AdapterPin, ComponentPin, Lockfile};
use cognition_pipeline_types::AdapterPath;
use cognition_typed_plan::TypedPlan;
use std::collections::HashMap;

/// Per-node drift in the replayed component pin set.
#[derive(Debug, Clone, PartialEq)]
pub enum ComponentDrift {
    /// A pin present in the SAVED lockfile is missing from the
    /// FRESH compile.
    Missing {
        /// Node id the saved lockfile pinned.
        node_id: String,
    },
    /// A pin present in the FRESH compile is missing from the
    /// SAVED lockfile.
    Extra {
        /// Node id the fresh compile emitted.
        node_id: String,
    },
    /// A pin differs — same node id, different component /
    /// version / digest.
    Mismatch {
        /// Node id.
        node_id: String,
        /// Saved pin.
        saved: ComponentPin,
        /// Fresh pin.
        fresh: ComponentPin,
    },
}

/// Per-edge drift in the replayed adapter pin set.
#[derive(Debug, Clone, PartialEq)]
pub enum AdapterDrift {
    /// A pin present in the SAVED lockfile is missing from the
    /// FRESH compile.
    Missing {
        /// Adapter pin the saved lockfile carried.
        saved: AdapterPin,
    },
    /// A pin present in the FRESH compile is missing from the
    /// SAVED lockfile.
    Extra {
        /// Adapter pin the fresh compile emitted.
        fresh: AdapterPin,
    },
    /// A pin differs — same endpoints, different chain.
    Mismatch {
        /// Saved adapter pin.
        saved: AdapterPin,
        /// Fresh adapter pin.
        fresh: AdapterPin,
    },
}

/// Aggregate replay result.
#[derive(Debug, Clone)]
pub struct ReplayReport {
    /// `true` iff the saved pipeline_digest matches the fresh
    /// one.
    pub pipeline_digest_matches: bool,
    /// Per-node component-pin drift entries.
    pub component_drift: Vec<ComponentDrift>,
    /// Per-edge adapter-pin drift entries.
    pub adapter_drift: Vec<AdapterDrift>,
    /// The fresh lockfile the compile produced — surfaced so
    /// callers can persist it as the new baseline if they
    /// accept the drift.
    pub fresh_lockfile: Lockfile,
}

impl ReplayReport {
    /// `true` iff every axis matches — no drift.
    pub fn is_clean(&self) -> bool {
        self.pipeline_digest_matches
            && self.component_drift.is_empty()
            && self.adapter_drift.is_empty()
    }
}

/// Failure modes for the replay harness.
#[derive(Debug)]
#[non_exhaustive]
pub enum ReplayError {
    /// The fresh compile itself failed (validation error,
    /// cycle, etc.).  A replay of an authoritative lockfile
    /// should never hit this — if it does, the source graph or
    /// registry changed structurally.
    CompileFailed(CompileError),
}

impl core::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ReplayError::CompileFailed(e) => write!(f, "fresh compile failed: {e}"),
        }
    }
}

impl std::error::Error for ReplayError {}

/// Compile the source TypedPlan fresh + diff its lockfile
/// against `expected`.
pub fn replay(
    expected: &Lockfile,
    plan: &TypedPlan,
    adapters: &AdapterRegistry,
    components: &ComponentRegistry,
    accepted_chains: &HashMap<usize, AdapterPath>,
) -> Result<ReplayReport, ReplayError> {
    let result = compile_with_chains_typed_plan(plan, adapters, components, accepted_chains)
        .map_err(ReplayError::CompileFailed)?;
    let fresh = result.lockfile;

    let pipeline_digest_matches = expected.pipeline_digest == fresh.pipeline_digest;

    let component_drift = diff_components(&expected.component_pins, &fresh.component_pins);
    let adapter_drift = diff_adapters(&expected.adapter_pins, &fresh.adapter_pins);

    Ok(ReplayReport {
        pipeline_digest_matches,
        component_drift,
        adapter_drift,
        fresh_lockfile: fresh,
    })
}

fn diff_components(saved: &[ComponentPin], fresh: &[ComponentPin]) -> Vec<ComponentDrift> {
    let mut drift = Vec::new();
    let saved_by_id: std::collections::HashMap<&str, &ComponentPin> =
        saved.iter().map(|p| (p.node_id.as_str(), p)).collect();
    let fresh_by_id: std::collections::HashMap<&str, &ComponentPin> =
        fresh.iter().map(|p| (p.node_id.as_str(), p)).collect();

    for (id, s) in &saved_by_id {
        match fresh_by_id.get(id) {
            None => drift.push(ComponentDrift::Missing {
                node_id: id.to_string(),
            }),
            Some(f) if *s != *f => drift.push(ComponentDrift::Mismatch {
                node_id: id.to_string(),
                saved: (*s).clone(),
                fresh: (*f).clone(),
            }),
            _ => {}
        }
    }
    for (id, f) in &fresh_by_id {
        if !saved_by_id.contains_key(id) {
            drift.push(ComponentDrift::Extra {
                node_id: id.to_string(),
            });
        }
    }
    drift
}

fn adapter_key(pin: &AdapterPin) -> String {
    format!(
        "{}.{}→{}.{}",
        pin.source_node, pin.source_port, pin.target_node, pin.target_port,
    )
}

fn diff_adapters(saved: &[AdapterPin], fresh: &[AdapterPin]) -> Vec<AdapterDrift> {
    let mut drift = Vec::new();
    let saved_by_key: std::collections::HashMap<String, &AdapterPin> =
        saved.iter().map(|p| (adapter_key(p), p)).collect();
    let fresh_by_key: std::collections::HashMap<String, &AdapterPin> =
        fresh.iter().map(|p| (adapter_key(p), p)).collect();

    for (k, s) in &saved_by_key {
        match fresh_by_key.get(k) {
            None => drift.push(AdapterDrift::Missing { saved: (*s).clone() }),
            Some(f) if *s != *f => drift.push(AdapterDrift::Mismatch {
                saved: (*s).clone(),
                fresh: (*f).clone(),
            }),
            _ => {}
        }
    }
    for (k, f) in &fresh_by_key {
        if !saved_by_key.contains_key(k) {
            drift.push(AdapterDrift::Extra { fresh: (*f).clone() });
        }
    }
    drift
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_typed_plan::{BindingRef, TypedPlan};
    use wasmos_compose::plan::{
        ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy,
        ResourceLimits,
    };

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
        tp = tp.with_type(
            br,
            cognition_pipeline_types::TypeTag::new("t", "types", "x"),
        );
        tp
    }

    #[test]
    fn matching_lockfile_reports_clean() {
        let plan = simple_plan();
        let first = compile_with_chains_typed_plan(
            &plan,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        let saved = first.lockfile.clone();

        let report = replay(
            &saved,
            &plan,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(report.is_clean(), "no drift expected: {:?}", report);
    }

    #[test]
    fn mutated_plan_flags_pipeline_digest_drift() {
        let plan = simple_plan();
        let first = compile_with_chains_typed_plan(
            &plan,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        let saved = first.lockfile.clone();

        // Mutate one component → pipeline_digest differs.
        let mut mutated = plan.clone();
        mutated.plan.components[0].source = Some("cognition:different".into());
        let report = replay(
            &saved,
            &mutated,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(!report.pipeline_digest_matches);
    }

    #[test]
    fn component_pin_mismatch_reports_drift() {
        let plan = simple_plan();
        let first = compile_with_chains_typed_plan(
            &plan,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        let mut saved = first.lockfile.clone();
        // Poison one of the saved pins.
        saved.component_pins[0].version = "fake-old-version".into();

        let report = replay(
            &saved,
            &plan,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(!report.is_clean());
        assert_eq!(report.component_drift.len(), 1);
        assert!(matches!(
            report.component_drift[0],
            ComponentDrift::Mismatch { .. }
        ));
    }

    #[test]
    fn missing_pin_in_fresh_reports_missing_drift() {
        let plan = simple_plan();
        let first = compile_with_chains_typed_plan(
            &plan,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        let mut saved = first.lockfile.clone();
        // Add a spurious pin to the saved lockfile.
        saved.pin_component(ComponentPin::new(
            "ghost-node",
            "cognition:ghost",
            "1",
            "sha256:zero",
        ));
        let report = replay(
            &saved,
            &plan,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(report
            .component_drift
            .iter()
            .any(|d| matches!(d, ComponentDrift::Missing { node_id } if node_id == "ghost-node")));
    }

    #[test]
    fn adapter_drift_flags_chain_change() {
        use cognition_pipeline_types::AdapterStep;
        let plan = simple_plan();
        let tag = cognition_pipeline_types::TypeTag::new("t", "types", "x");
        let chain = AdapterPath::from_steps(vec![AdapterStep {
            component: "cognition:permute".into(),
            from: tag.clone(),
            to: tag,
        }]);
        let mut chains = HashMap::new();
        chains.insert(0, chain);

        // Compile with the chain — that's our saved lockfile.
        let first = compile_with_chains_typed_plan(
            &plan,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &chains,
        )
        .unwrap();
        let saved = first.lockfile.clone();

        // Replay WITHOUT the chain — adapter pin is missing.
        let report = replay(
            &saved,
            &plan,
            &AdapterRegistry::new(),
            &ComponentRegistry::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(!report.is_clean());
        assert_eq!(report.adapter_drift.len(), 1);
        assert!(matches!(report.adapter_drift[0], AdapterDrift::Missing { .. }));
    }
}
