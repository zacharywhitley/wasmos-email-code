//! Abstract trace-replay for the component-instantiation contract.
//!
//! Unlike `replay::ReplayWorld` for the resource contract, this
//! adapter does **not** drive a production Rust implementation yet.
//! `wasmcm_runtime::Runtime::instantiate_with_imports` requires
//! compiled `.wasm` component fixtures; wiring that up is a Phase 2.5
//! follow-on. For this phase the replay is a Rust state machine that
//! textually mirrors `tla/ComponentInstantiation.tla`, so that:
//!
//! - Counterexamples extracted by `cm counterexample` replay against
//!   this machine and surface at the same step the model identified.
//! - Hand-authored fixtures exercise the operation vocabulary end-to-end.
//! - The adapter interface is in place for the Phase 2.5 wire-up to
//!   substitute the real runtime.
//!
//! Keeping the Rust state machine aligned with the TLA+ spec is the
//! author's responsibility. Any divergence between the two will
//! surface when the counterexample-extraction loop runs: an action
//! valid in TLA+ but rejected here (or vice versa) fails fv1-style
//! integration tests.

use std::collections::{BTreeMap, BTreeSet};

use crate::trace::{CanonicalTrace, ExpectedOutcome, TraceStep};

/// Observable state of one component instance.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum InstanceState {
    /// Instance identity exists; nothing resolved.
    Declared,
    /// Resource tables + runtime-instance allocated.
    Allocated,
    /// Initializer sequence ran.
    Initialized,
    /// Exports published, callable from outside.
    Ready,
    /// Instantiation failed; cleanup done.
    Failed,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum ImportState {
    Latent,
    Supplied,
    Resolved,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum ExportState {
    Latent,
    Published,
}

#[derive(Debug, Clone)]
struct ImportRecord {
    owner: String,
    name: String,
    ty: String,
    supplier: Option<String>,
    state: ImportState,
}

#[derive(Debug, Clone)]
struct ExportRecord {
    from: String,
    name: String,
    ty: String,
    state: ExportState,
}

/// State machine for one replay run.
#[derive(Debug, Default)]
pub struct InstantiationWorld {
    components: BTreeMap<String, String>, // instance id -> component id
    instances: BTreeMap<String, InstanceState>,
    imports: BTreeMap<String, ImportRecord>,
    exports: BTreeMap<String, ExportRecord>,
    pending: Option<String>,
}

/// Why a replay failed.
#[derive(Debug, thiserror::Error)]
pub enum InstantiationReplayFailure {
    /// Observed outcome disagrees with the trace's expectation.
    #[error("step {step_index}: expected {expected}, got {actual}")]
    Mismatch {
        /// Which step diverged.
        step_index: usize,
        /// What the trace said.
        expected: String,
        /// What the state machine did.
        actual: String,
    },
    /// Operation name not recognized.
    #[error("step {step_index}: unknown operation `{operation}`")]
    UnknownOperation {
        /// Which step the operation lives at.
        step_index: usize,
        /// The unknown operation.
        operation: String,
    },
    /// Required argument missing or wrong type.
    #[error("step {step_index}: argument `{name}` missing or not a string")]
    BadArgument {
        /// Which step.
        step_index: usize,
        /// Argument name.
        name: String,
    },
}

impl InstantiationWorld {
    /// Create an empty world.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replay a full trace.
    ///
    /// # Errors
    ///
    /// Returns [`InstantiationReplayFailure::Mismatch`] on expectation
    /// divergence and [`InstantiationReplayFailure::UnknownOperation`]
    /// for operations outside the contract's vocabulary.
    pub fn replay(&mut self, trace: &CanonicalTrace) -> Result<usize, InstantiationReplayFailure> {
        for step in &trace.steps {
            self.step(step)?;
        }
        Ok(trace.steps.len())
    }

    fn step(&mut self, step: &TraceStep) -> Result<(), InstantiationReplayFailure> {
        let outcome = match step.operation.as_str() {
            "DeclareInstance" => self.op_declare_instance(step),
            "DeclareImport" => self.op_declare_import(step),
            "DeclareExport" => self.op_declare_export(step),
            "SupplyImport" => self.op_supply_import(step),
            "BeginInstantiate" => self.op_begin_instantiate(step),
            "ResolveImport" => self.op_resolve_import(step),
            "AllocateInstance" => self.op_allocate(step),
            "InitializeInstance" => self.op_initialize(step),
            "PublishExport" => self.op_publish_export(step),
            "CompleteInstantiate" => self.op_complete(step),
            "FailInstantiate" => self.op_fail(step),
            other => {
                return Err(InstantiationReplayFailure::UnknownOperation {
                    step_index: step.index as usize,
                    operation: other.to_string(),
                });
            }
        }?;
        assert_expected(step, outcome)
    }

    fn op_declare_instance(
        &mut self,
        step: &TraceStep,
    ) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        let c = arg_str(step, "c")?;
        if self.components.contains_key(&i) {
            return Ok(Outcome::rejected("AlreadyDeclared"));
        }
        self.components.insert(i.clone(), c);
        self.instances.insert(i, InstanceState::Declared);
        Ok(Outcome::Succeeded)
    }

    fn op_declare_import(
        &mut self,
        step: &TraceStep,
    ) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        let im = arg_str(step, "im")?;
        let n = arg_str(step, "n")?;
        let t = arg_str(step, "t")?;
        if !self.components.contains_key(&i) {
            return Ok(Outcome::rejected("UnknownInstance"));
        }
        if self.imports.contains_key(&im) {
            return Ok(Outcome::rejected("AlreadyDeclared"));
        }
        self.imports.insert(
            im,
            ImportRecord {
                owner: i,
                name: n,
                ty: t,
                supplier: None,
                state: ImportState::Latent,
            },
        );
        Ok(Outcome::Succeeded)
    }

    fn op_declare_export(
        &mut self,
        step: &TraceStep,
    ) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        let e = arg_str(step, "e")?;
        let n = arg_str(step, "n")?;
        let t = arg_str(step, "t")?;
        if !self.components.contains_key(&i) {
            return Ok(Outcome::rejected("UnknownInstance"));
        }
        if self.exports.contains_key(&e) {
            return Ok(Outcome::rejected("AlreadyDeclared"));
        }
        self.exports.insert(
            e,
            ExportRecord {
                from: i,
                name: n,
                ty: t,
                state: ExportState::Latent,
            },
        );
        Ok(Outcome::Succeeded)
    }

    fn op_supply_import(
        &mut self,
        step: &TraceStep,
    ) -> Result<Outcome, InstantiationReplayFailure> {
        let im = arg_str(step, "im")?;
        let supplier = arg_str(step, "supplier")?;
        let record = match self.imports.get_mut(&im) {
            Some(r) => r,
            None => return Ok(Outcome::rejected("UnknownImport")),
        };
        if record.state != ImportState::Latent {
            return Ok(Outcome::rejected("ImportAlreadySupplied"));
        }
        if self.instances.get(&supplier).copied() != Some(InstanceState::Ready) {
            return Ok(Outcome::rejected("SupplierNotReady"));
        }
        if supplier == record.owner {
            return Ok(Outcome::rejected("SelfSupply"));
        }
        record.supplier = Some(supplier);
        record.state = ImportState::Supplied;
        Ok(Outcome::Succeeded)
    }

    fn op_begin_instantiate(
        &mut self,
        step: &TraceStep,
    ) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        if self.pending.is_some() {
            return Ok(Outcome::rejected("Reentrancy"));
        }
        if self.instances.get(&i).copied() != Some(InstanceState::Declared) {
            return Ok(Outcome::rejected("NotDeclared"));
        }
        self.pending = Some(i);
        Ok(Outcome::Succeeded)
    }

    fn op_resolve_import(
        &mut self,
        step: &TraceStep,
    ) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        let im = arg_str(step, "im")?;
        if self.pending.as_deref() != Some(i.as_str()) {
            return Ok(Outcome::rejected("NotPending"));
        }
        let record = match self.imports.get(&im) {
            Some(r) => r.clone(),
            None => return Ok(Outcome::rejected("UnknownImport")),
        };
        if record.owner != i {
            return Ok(Outcome::rejected("WrongOwner"));
        }
        if record.state != ImportState::Supplied {
            return Ok(Outcome::rejected("ImportNotSupplied"));
        }
        let supplier = match record.supplier {
            Some(s) => s,
            None => return Ok(Outcome::rejected("ImportNotSupplied")),
        };
        // The supplier must export the same name with a compatible
        // type (model: exact equality).
        let compatible = self.exports.values().any(|e| {
            e.from == supplier
                && e.name == record.name
                && e.ty == record.ty
                && e.state == ExportState::Published
        });
        if !compatible {
            return Ok(Outcome::rejected("ImportedExportMissing"));
        }
        self.imports.get_mut(&im).unwrap().state = ImportState::Resolved;
        Ok(Outcome::Succeeded)
    }

    fn op_allocate(&mut self, step: &TraceStep) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        if self.pending.as_deref() != Some(i.as_str()) {
            return Ok(Outcome::rejected("NotPending"));
        }
        if self.instances.get(&i).copied() != Some(InstanceState::Declared) {
            return Ok(Outcome::rejected("NotDeclared"));
        }
        let imports_of_i: BTreeSet<_> = self
            .imports
            .values()
            .filter(|r| r.owner == i)
            .map(|r| r.state)
            .collect();
        if imports_of_i.iter().any(|s| *s != ImportState::Resolved) {
            return Ok(Outcome::rejected("UnsatisfiedImport"));
        }
        self.instances.insert(i, InstanceState::Allocated);
        Ok(Outcome::Succeeded)
    }

    fn op_initialize(&mut self, step: &TraceStep) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        if self.pending.as_deref() != Some(i.as_str()) {
            return Ok(Outcome::rejected("NotPending"));
        }
        if self.instances.get(&i).copied() != Some(InstanceState::Allocated) {
            return Ok(Outcome::rejected("NotAllocated"));
        }
        self.instances.insert(i, InstanceState::Initialized);
        Ok(Outcome::Succeeded)
    }

    fn op_publish_export(
        &mut self,
        step: &TraceStep,
    ) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        let e = arg_str(step, "e")?;
        if self.pending.as_deref() != Some(i.as_str()) {
            return Ok(Outcome::rejected("NotPending"));
        }
        if self.instances.get(&i).copied() != Some(InstanceState::Initialized) {
            return Ok(Outcome::rejected("NotInitialized"));
        }
        let record = match self.exports.get_mut(&e) {
            Some(r) => r,
            None => return Ok(Outcome::rejected("UnknownExport")),
        };
        if record.from != i {
            return Ok(Outcome::rejected("WrongOwner"));
        }
        if record.state != ExportState::Latent {
            return Ok(Outcome::rejected("AlreadyPublished"));
        }
        record.state = ExportState::Published;
        Ok(Outcome::Succeeded)
    }

    fn op_complete(&mut self, step: &TraceStep) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        if self.pending.as_deref() != Some(i.as_str()) {
            return Ok(Outcome::rejected("NotPending"));
        }
        if self.instances.get(&i).copied() != Some(InstanceState::Initialized) {
            return Ok(Outcome::rejected("NotInitialized"));
        }
        let all_published = self
            .exports
            .values()
            .filter(|r| r.from == i)
            .all(|r| r.state == ExportState::Published);
        if !all_published {
            return Ok(Outcome::rejected("ExportsNotPublished"));
        }
        self.instances.insert(i, InstanceState::Ready);
        self.pending = None;
        Ok(Outcome::Succeeded)
    }

    fn op_fail(&mut self, step: &TraceStep) -> Result<Outcome, InstantiationReplayFailure> {
        let i = arg_str(step, "i")?;
        if self.pending.as_deref() != Some(i.as_str()) {
            return Ok(Outcome::rejected("NotPending"));
        }
        if !matches!(
            self.instances.get(&i).copied(),
            Some(InstanceState::Declared | InstanceState::Allocated | InstanceState::Initialized)
        ) {
            return Ok(Outcome::rejected("NotFailable"));
        }
        // Revert any exports this instance partially published.
        for export in self.exports.values_mut() {
            if export.from == i && export.state == ExportState::Published {
                export.state = ExportState::Latent;
            }
        }
        self.instances.insert(i, InstanceState::Failed);
        self.pending = None;
        Ok(Outcome::Succeeded)
    }

    /// Read-only view of a named instance's state.
    #[must_use]
    pub fn instance_state(&self, i: &str) -> Option<InstanceState> {
        self.instances.get(i).copied()
    }

    /// Ordered list of export names an instance has `Published` right
    /// now (model-level answer to "what does the instance expose").
    /// Used by the Phase 2.5 cross-adapter bridge to compare against
    /// the real runtime's `export_names`.
    #[must_use]
    pub fn published_exports_of(&self, i: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .exports
            .values()
            .filter(|r| r.from == i && r.state == ExportState::Published)
            .map(|r| r.name.clone())
            .collect();
        names.sort();
        names
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Succeeded,
    Rejected(&'static str),
}

impl Outcome {
    const fn rejected(label: &'static str) -> Self {
        Outcome::Rejected(label)
    }
}

fn arg_str(step: &TraceStep, name: &str) -> Result<String, InstantiationReplayFailure> {
    match step.arguments.get(name) {
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        _ => Err(InstantiationReplayFailure::BadArgument {
            step_index: step.index as usize,
            name: name.to_string(),
        }),
    }
}

fn assert_expected(step: &TraceStep, outcome: Outcome) -> Result<(), InstantiationReplayFailure> {
    match (&step.expected, &outcome) {
        (None, _) => Ok(()),
        (Some(ExpectedOutcome::Succeeded), Outcome::Succeeded) => Ok(()),
        (Some(ExpectedOutcome::Rejected { trap }), Outcome::Rejected(actual_trap))
            if trap == actual_trap =>
        {
            Ok(())
        }
        (Some(ExpectedOutcome::Succeeded), Outcome::Rejected(trap)) => {
            Err(InstantiationReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: "success".to_string(),
                actual: format!("rejected: {trap}"),
            })
        }
        (Some(ExpectedOutcome::Rejected { trap: expected }), Outcome::Rejected(actual)) => {
            Err(InstantiationReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: format!("rejected: {expected}"),
                actual: format!("rejected: {actual}"),
            })
        }
        (Some(ExpectedOutcome::Rejected { trap: expected }), Outcome::Succeeded) => {
            Err(InstantiationReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: format!("rejected: {expected}"),
                actual: "success".to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::{TraceResult, TraceStep};
    use std::collections::BTreeMap;

    fn step(
        index: u32,
        op: &str,
        args: &[(&str, &str)],
        expected: Option<ExpectedOutcome>,
    ) -> TraceStep {
        let mut m = BTreeMap::new();
        for (k, v) in args {
            m.insert((*k).to_string(), serde_json::json!(v));
        }
        TraceStep {
            index,
            operation: op.to_string(),
            arguments: m,
            expected,
        }
    }

    fn trace(steps: Vec<TraceStep>) -> CanonicalTrace {
        CanonicalTrace {
            schema_version: 1,
            model: "cm.component-instantiation".into(),
            model_version: 1,
            configuration: "ad-hoc".into(),
            result: TraceResult::Scenario,
            violated_property: None,
            steps,
        }
    }

    #[test]
    fn solo_instance_lifecycle() {
        // Declare i0, declare one export, instantiate, finish ready.
        let t = trace(vec![
            step(
                0,
                "DeclareInstance",
                &[("i", "i0"), ("c", "c0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "DeclareExport",
                &[("i", "i0"), ("e", "e0"), ("n", "n0"), ("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "BeginInstantiate",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                3,
                "AllocateInstance",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                4,
                "InitializeInstance",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                5,
                "PublishExport",
                &[("i", "i0"), ("e", "e0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                6,
                "CompleteInstantiate",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ),
        ]);
        let mut world = InstantiationWorld::new();
        world.replay(&t).expect("replay");
        assert_eq!(world.instance_state("i0"), Some(InstanceState::Ready));
    }

    #[test]
    fn allocate_rejects_unresolved_import() {
        let t = trace(vec![
            step(
                0,
                "DeclareInstance",
                &[("i", "i0"), ("c", "c0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "DeclareImport",
                &[("i", "i0"), ("im", "im0"), ("n", "n0"), ("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "BeginInstantiate",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                3,
                "AllocateInstance",
                &[("i", "i0")],
                Some(ExpectedOutcome::Rejected {
                    trap: "UnsatisfiedImport".to_string(),
                }),
            ),
        ]);
        let mut world = InstantiationWorld::new();
        world.replay(&t).expect("replay");
    }

    #[test]
    fn self_supply_is_rejected() {
        // i0 reaches Ready, then tries to supply its own import — the
        // model rejects. Build i0 with no imports first, then declare
        // an import after Ready (illegal in reality, but the trace
        // vocabulary allows it so we can exercise the self-supply
        // rejection path).
        let t = trace(vec![
            step(
                0,
                "DeclareInstance",
                &[("i", "i0"), ("c", "c0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "BeginInstantiate",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "AllocateInstance",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                3,
                "InitializeInstance",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                4,
                "CompleteInstantiate",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                5,
                "DeclareImport",
                &[("i", "i0"), ("im", "im0"), ("n", "n0"), ("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                6,
                "SupplyImport",
                &[("im", "im0"), ("supplier", "i0")],
                Some(ExpectedOutcome::Rejected {
                    trap: "SelfSupply".to_string(),
                }),
            ),
        ]);
        let mut world = InstantiationWorld::new();
        world.replay(&t).expect("replay");
    }
}
