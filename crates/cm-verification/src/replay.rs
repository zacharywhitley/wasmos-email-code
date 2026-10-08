//! Trace-replay adapter for the resource-lifecycle contract.
//!
//! The adapter maps abstract operations in a canonical trace onto
//! real calls into `wasmcm_resources::ResourceTable`. It does **not**
//! reimplement resource semantics — it drives the production
//! implementation and checks that the observed outcome matches what
//! the trace expected.
//!
//! The replay engine runs a per-instance table map:
//!
//! ```text
//! InstanceOwner → ResourceTable
//! ```
//!
//! so a multi-component transfer is modeled as `drop_own_by` on the
//! source table followed by `new_own` into the destination table.
//! This matches contracts/resources.md §3.
//!
//! # Expected outcomes
//!
//! For every step the trace carries an optional [`ExpectedOutcome`].
//! Three disposition classes:
//!
//! - `Succeeded` + implementation succeeds → ok.
//! - `Rejected { trap: T }` + implementation returns `ResourceError::T`
//!   → ok. This is how negative traces (use-after-drop, wrong-owner)
//!   assert that the implementation refuses the operation with the
//!   right trap kind.
//! - Anything else → `ImplementationMismatch` with step index,
//!   expectation, and actual outcome. The orchestrator does not try
//!   to repair the trace or continue past a mismatch.

use std::collections::HashMap;

use wasmcm_ir::CoreValType;
use wasmcm_resources::{InstanceOwner, MutationMode, ResourceError, ResourceHandle, ResourceTable};

use crate::trace::{CanonicalTrace, ExpectedOutcome, TraceStep};

/// A replay-time world: one `ResourceTable` per abstract instance,
/// plus two name resolvers that keep abstract model identities
/// (`"r0"`, `"c1"`, `"h2"`) separate from the concrete runtime values
/// they resolve to (`InstanceOwner`, `ResourceHandle`).
#[derive(Debug, Default)]
pub struct ReplayWorld {
    tables: HashMap<InstanceOwner, ResourceTable>,
    /// Abstract component id → runtime `InstanceOwner`.
    instances: HashMap<String, InstanceOwner>,
    /// Abstract handle id → (holder instance, concrete handle). The
    /// holder is tracked here because `ResourceHandle` alone cannot
    /// tell us which table to look up.
    handles: HashMap<String, (InstanceOwner, ResourceHandle)>,
    /// Abstract resource id → the rep value chosen when it was
    /// created. Trace replay carries no payload for resources beyond
    /// their identity; we synthesize distinct rep values per abstract
    /// resource so stale-handle vs wrong-resource mismatches surface
    /// cleanly during assertion.
    reps: HashMap<String, u64>,
    next_instance: u32,
    next_rep: u64,
    /// Implementation-mutation mode applied to every table this world
    /// mints. ADR-0037 FV-1 Phase 1b.4. Defaults to
    /// [`MutationMode::None`], which is equivalent to the production
    /// behavior; the mutation harness constructs worlds with a
    /// non-None mode to confirm the corresponding defect class is
    /// surfaced during replay.
    mutation: MutationMode,
}

impl ReplayWorld {
    /// Create an empty world with no implementation mutations enabled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty world that mints every per-instance resource
    /// table with the given [`MutationMode`] enabled. Dev-time only.
    #[must_use]
    pub fn with_mutation(mutation: MutationMode) -> Self {
        Self {
            mutation,
            ..Self::default()
        }
    }

    fn intern_instance(&mut self, name: &str) -> InstanceOwner {
        if let Some(owner) = self.instances.get(name) {
            return *owner;
        }
        let owner = InstanceOwner::new(self.next_instance);
        self.next_instance += 1;
        self.instances.insert(name.to_string(), owner);
        self.tables.insert(
            owner,
            ResourceTable::new_with_mutation(CoreValType::I32, owner, self.mutation),
        );
        owner
    }

    fn intern_rep(&mut self, resource: &str) -> u64 {
        if let Some(v) = self.reps.get(resource) {
            return *v;
        }
        // Start at 1 so a trace-emitted `rep == 0` catches an
        // uninitialized-handle read.
        self.next_rep += 1;
        self.reps.insert(resource.to_string(), self.next_rep);
        self.next_rep
    }

    /// Replay a full trace. Returns a [`ReplaySummary`] on complete
    /// agreement, or a [`ReplayFailure`] on the first divergence.
    ///
    /// # Errors
    ///
    /// Returns [`ReplayFailure::Mismatch`] when a step's observed
    /// outcome differs from the trace's expectation, and
    /// [`ReplayFailure::UnknownOperation`] when the trace names an
    /// operation this adapter does not implement.
    pub fn replay(&mut self, trace: &CanonicalTrace) -> Result<ReplaySummary, ReplayFailure> {
        for step in &trace.steps {
            self.step(step)?;
        }
        Ok(ReplaySummary {
            steps_replayed: trace.steps.len(),
        })
    }

    fn step(&mut self, step: &TraceStep) -> Result<(), ReplayFailure> {
        let actual = match step.operation.as_str() {
            "CreateResource" => self.op_create(step),
            "TransferOwnership" => self.op_transfer(step),
            "BorrowResource" => self.op_borrow(step),
            "ReleaseBorrow" => self.op_release_borrow(step),
            "DropOwnedHandle" => self.op_drop(step),
            "UseResource" => self.op_use(step),
            // Scopes are purely a model-level accounting mechanism;
            // the Rust layer tracks `num_lends` directly on the owned
            // handle, so BeginScope/EndScope have no replay effect.
            // We swallow them so model traces replay unchanged.
            "BeginScope" | "EndScope" => Ok(StepOutcome::Succeeded),
            other => {
                return Err(ReplayFailure::UnknownOperation {
                    step_index: step.index as usize,
                    operation: other.to_string(),
                });
            }
        };
        // Transform a `Result<StepOutcome, _>` into the discrete
        // outcome. An operation that succeeded or that produced a
        // trap we can label still passes through; a Rust panic or
        // adapter bug comes out as InfrastructureFailure higher up.
        let outcome = match actual {
            Ok(o) => o,
            Err(ReplayFailure::Mismatch { .. }) => unreachable!(
                "op_* helpers never return Mismatch directly; mismatches surface via the expected check"
            ),
            Err(other) => return Err(other),
        };
        assert_expected(step, outcome)
    }

    fn op_create(&mut self, step: &TraceStep) -> Result<StepOutcome, ReplayFailure> {
        let resource = arg_str(step, "resource")?;
        let component = arg_str(step, "component")?;
        let handle_id = arg_str(step, "handle")?;
        let owner = self.intern_instance(&component);
        let rep = self.intern_rep(&resource);
        let table = self
            .tables
            .get_mut(&owner)
            .expect("intern_instance populates the table");
        match table.new_own(rep) {
            Ok(h) => {
                self.handles.insert(handle_id, (owner, h));
                Ok(StepOutcome::Succeeded)
            }
            Err(e) => Ok(StepOutcome::Rejected(trap_name(&e))),
        }
    }

    fn op_transfer(&mut self, step: &TraceStep) -> Result<StepOutcome, ReplayFailure> {
        let h_old = arg_str(step, "h_old")?;
        let h_new = arg_str(step, "h_new")?;
        let from = arg_str(step, "from")?;
        let to = arg_str(step, "to")?;
        let from_owner = self.intern_instance(&from);
        let to_owner = self.intern_instance(&to);
        let (holder_from, h) =
            self.handles
                .get(&h_old)
                .copied()
                .ok_or_else(|| ReplayFailure::UnknownHandle {
                    step_index: step.index as usize,
                    handle: h_old.clone(),
                })?;
        if holder_from != from_owner {
            // The trace names a "from" that disagrees with what the
            // adapter has recorded as the handle's holder. That is a
            // genuine model/replay disagreement — surface it rather
            // than silently masking the bug.
            return Err(ReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: format!("transfer from {from}"),
                actual: format!("adapter recorded holder as {}", holder_from.as_u32()),
            });
        }
        // Transfer = drop in source + new_own in destination.  First
        // step may fail (OutstandingBorrows, WrongOwner, StaleHandle);
        // we propagate the first trap we hit.
        //
        // On success the slot's generation gets bumped by drop_own_by,
        // so h_old becomes stale in the Rust table.  We deliberately
        // keep h_old in `self.handles` so any later trace step that
        // tries to reference it exercises the real StaleHandle check
        // rather than being caught by the adapter's own bookkeeping.
        let src = self.tables.get_mut(&from_owner).expect("source table");
        let rep = match src.drop_own_by(h, from_owner) {
            Ok(r) => r,
            Err(e) => return Ok(StepOutcome::Rejected(trap_name(&e))),
        };
        let dst = self.tables.get_mut(&to_owner).expect("dest table");
        match dst.new_own(rep) {
            Ok(h_new_concrete) => {
                self.handles.insert(h_new, (to_owner, h_new_concrete));
                Ok(StepOutcome::Succeeded)
            }
            Err(e) => Ok(StepOutcome::Rejected(trap_name(&e))),
        }
    }

    fn op_borrow(&mut self, step: &TraceStep) -> Result<StepOutcome, ReplayFailure> {
        let h_own = arg_str(step, "h_own")?;
        let h_bor = arg_str(step, "h_bor")?;
        let caller = arg_str(step, "caller")?;
        let caller_owner = self.intern_instance(&caller);
        let (holder, h) =
            self.handles
                .get(&h_own)
                .copied()
                .ok_or_else(|| ReplayFailure::UnknownHandle {
                    step_index: step.index as usize,
                    handle: h_own.clone(),
                })?;
        let table = self.tables.get_mut(&holder).expect("holder table");
        match table.begin_lend(h, caller_owner) {
            Ok(_) => {
                // Borrowed handles share the owning handle's slot in
                // this abstraction. The adapter stores a separate
                // name so trace references `h_bor` stay distinct from
                // `h_own`; ReleaseBorrow calls `end_lend` on the
                // underlying owned handle.
                self.handles.insert(h_bor, (holder, h));
                Ok(StepOutcome::Succeeded)
            }
            Err(e) => Ok(StepOutcome::Rejected(trap_name(&e))),
        }
    }

    fn op_release_borrow(&mut self, step: &TraceStep) -> Result<StepOutcome, ReplayFailure> {
        let h_bor = arg_str(step, "h_bor")?;
        let (holder, h) =
            self.handles
                .get(&h_bor)
                .copied()
                .ok_or_else(|| ReplayFailure::UnknownHandle {
                    step_index: step.index as usize,
                    handle: h_bor.clone(),
                })?;
        let table = self.tables.get_mut(&holder).expect("holder table");
        match table.end_lend(h) {
            Ok(()) => {
                // Leave h_bor in `self.handles` so a stray release
                // after a successful release surfaces as the real
                // BorrowUnderflow trap rather than as UnknownHandle.
                Ok(StepOutcome::Succeeded)
            }
            Err(e) => Ok(StepOutcome::Rejected(trap_name(&e))),
        }
    }

    fn op_drop(&mut self, step: &TraceStep) -> Result<StepOutcome, ReplayFailure> {
        let handle_id = arg_str(step, "handle")?;
        let caller = arg_str(step, "caller")?;
        let caller_owner = self.intern_instance(&caller);
        let (holder, h) =
            self.handles
                .get(&handle_id)
                .copied()
                .ok_or_else(|| ReplayFailure::UnknownHandle {
                    step_index: step.index as usize,
                    handle: handle_id.clone(),
                })?;
        let table = self.tables.get_mut(&holder).expect("holder table");
        match table.drop_own_by(h, caller_owner) {
            Ok(_) => {
                // The slot's generation is now bumped, so any later
                // trace step that tries to use handle_id hits the
                // real StaleHandle check in `wasmcm-resources` instead
                // of the adapter's own bookkeeping.
                Ok(StepOutcome::Succeeded)
            }
            Err(e) => Ok(StepOutcome::Rejected(trap_name(&e))),
        }
    }

    fn op_use(&mut self, step: &TraceStep) -> Result<StepOutcome, ReplayFailure> {
        let handle_id = arg_str(step, "handle")?;
        let (holder, h) =
            self.handles
                .get(&handle_id)
                .copied()
                .ok_or_else(|| ReplayFailure::UnknownHandle {
                    step_index: step.index as usize,
                    handle: handle_id.clone(),
                })?;
        let table = self.tables.get(&holder).expect("holder table");
        match table.rep(h) {
            Ok(_) => Ok(StepOutcome::Succeeded),
            Err(e) => Ok(StepOutcome::Rejected(trap_name(&e))),
        }
    }
}

/// Discrete outcome of a single step, pre-expectation-check.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StepOutcome {
    Succeeded,
    Rejected(&'static str),
}

/// Successful end-to-end replay.
#[derive(Debug, Clone)]
pub struct ReplaySummary {
    /// How many trace steps were applied.
    pub steps_replayed: usize,
}

/// Why a replay failed.
#[derive(Debug, thiserror::Error)]
pub enum ReplayFailure {
    /// Observed outcome disagrees with the trace's expectation.
    #[error("step {step_index}: expected {expected}, got {actual}")]
    Mismatch {
        /// Which step diverged.
        step_index: usize,
        /// What the trace said.
        expected: String,
        /// What the implementation did.
        actual: String,
    },
    /// Operation name not recognized by this adapter.
    #[error("step {step_index}: unknown operation `{operation}`")]
    UnknownOperation {
        /// Which step the operation lives at.
        step_index: usize,
        /// The unknown operation name.
        operation: String,
    },
    /// A step referenced a handle that this adapter never recorded.
    #[error("step {step_index}: handle `{handle}` has not been created")]
    UnknownHandle {
        /// Which step tried to use the handle.
        step_index: usize,
        /// Abstract handle id as it appeared in the trace.
        handle: String,
    },
    /// A step is missing a required argument.
    #[error("step {step_index}: missing argument `{name}`")]
    MissingArgument {
        /// Which step.
        step_index: usize,
        /// Missing argument name.
        name: String,
    },
    /// A step's argument has the wrong type.
    #[error("step {step_index}: argument `{name}` must be a string")]
    ArgumentType {
        /// Which step.
        step_index: usize,
        /// Argument name.
        name: String,
    },
}

fn arg_str(step: &TraceStep, name: &str) -> Result<String, ReplayFailure> {
    match step.arguments.get(name) {
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(ReplayFailure::ArgumentType {
            step_index: step.index as usize,
            name: name.to_string(),
        }),
        None => Err(ReplayFailure::MissingArgument {
            step_index: step.index as usize,
            name: name.to_string(),
        }),
    }
}

fn assert_expected(step: &TraceStep, outcome: StepOutcome) -> Result<(), ReplayFailure> {
    match (&step.expected, &outcome) {
        (None, _) => Ok(()),
        (Some(ExpectedOutcome::Succeeded), StepOutcome::Succeeded) => Ok(()),
        (Some(ExpectedOutcome::Rejected { trap }), StepOutcome::Rejected(actual_trap))
            if trap == actual_trap =>
        {
            Ok(())
        }
        (Some(ExpectedOutcome::Succeeded), StepOutcome::Rejected(trap)) => {
            Err(ReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: "success".to_string(),
                actual: format!("rejected: {trap}"),
            })
        }
        (Some(ExpectedOutcome::Rejected { trap: expected }), StepOutcome::Rejected(actual)) => {
            Err(ReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: format!("rejected: {expected}"),
                actual: format!("rejected: {actual}"),
            })
        }
        (Some(ExpectedOutcome::Rejected { trap: expected }), StepOutcome::Succeeded) => {
            Err(ReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: format!("rejected: {expected}"),
                actual: "success".to_string(),
            })
        }
    }
}

fn trap_name(e: &ResourceError) -> &'static str {
    match e {
        ResourceError::StaleHandle { .. } => "StaleHandle",
        ResourceError::SlotOutOfBounds { .. } => "SlotOutOfBounds",
        ResourceError::TableFull(_) => "TableFull",
        ResourceError::OutstandingBorrows { .. } => "OutstandingBorrows",
        ResourceError::WrongOwner { .. } => "WrongOwner",
        ResourceError::BorrowUnderflow { .. } => "BorrowUnderflow",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::{CanonicalTrace, TraceResult, TraceStep};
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

    #[test]
    fn create_transfer_drop_round_trip() {
        let trace = CanonicalTrace {
            schema_version: 1,
            model: "cm.resource-lifecycle".into(),
            model_version: 1,
            configuration: "ad-hoc".into(),
            result: TraceResult::Scenario,
            violated_property: None,
            steps: vec![
                step(
                    0,
                    "CreateResource",
                    &[("resource", "r0"), ("component", "c0"), ("handle", "h0")],
                    Some(ExpectedOutcome::Succeeded),
                ),
                step(
                    1,
                    "TransferOwnership",
                    &[
                        ("h_old", "h0"),
                        ("h_new", "h1"),
                        ("from", "c0"),
                        ("to", "c1"),
                    ],
                    Some(ExpectedOutcome::Succeeded),
                ),
                step(
                    2,
                    "DropOwnedHandle",
                    &[("handle", "h1"), ("caller", "c1")],
                    Some(ExpectedOutcome::Succeeded),
                ),
            ],
        };
        let mut world = ReplayWorld::new();
        let summary = world.replay(&trace).expect("replay");
        assert_eq!(summary.steps_replayed, 3);
    }

    #[test]
    fn use_after_drop_is_rejected_as_stale_handle() {
        // The adapter deliberately keeps h0 in its map after the
        // drop so that step 2 feeds the now-stale ResourceHandle
        // through to wasmcm-resources.  The generation bump that
        // drop_own_by applied inside the Rust table turns the lookup
        // into a StaleHandle trap, which the trace's expectation
        // asserts.
        let trace = CanonicalTrace {
            schema_version: 1,
            model: "cm.resource-lifecycle".into(),
            model_version: 1,
            configuration: "ad-hoc".into(),
            result: TraceResult::Scenario,
            violated_property: None,
            steps: vec![
                step(
                    0,
                    "CreateResource",
                    &[("resource", "r0"), ("component", "c0"), ("handle", "h0")],
                    Some(ExpectedOutcome::Succeeded),
                ),
                step(
                    1,
                    "DropOwnedHandle",
                    &[("handle", "h0"), ("caller", "c0")],
                    Some(ExpectedOutcome::Succeeded),
                ),
                step(
                    2,
                    "UseResource",
                    &[("handle", "h0"), ("caller", "c0")],
                    Some(ExpectedOutcome::Rejected {
                        trap: "StaleHandle".to_string(),
                    }),
                ),
            ],
        };
        let mut world = ReplayWorld::new();
        let summary = world.replay(&trace).expect("replay");
        assert_eq!(summary.steps_replayed, 3);
    }

    #[test]
    fn borrow_release_balances() {
        let trace = CanonicalTrace {
            schema_version: 1,
            model: "cm.resource-lifecycle".into(),
            model_version: 1,
            configuration: "ad-hoc".into(),
            result: TraceResult::Scenario,
            violated_property: None,
            steps: vec![
                step(
                    0,
                    "CreateResource",
                    &[("resource", "r0"), ("component", "c0"), ("handle", "h0")],
                    Some(ExpectedOutcome::Succeeded),
                ),
                step(
                    1,
                    "BorrowResource",
                    &[
                        ("h_own", "h0"),
                        ("h_bor", "b0"),
                        ("caller", "c0"),
                        ("resource", "r0"),
                        ("s", "s0"),
                    ],
                    Some(ExpectedOutcome::Succeeded),
                ),
                step(
                    2,
                    "ReleaseBorrow",
                    &[("h_bor", "b0")],
                    Some(ExpectedOutcome::Succeeded),
                ),
                step(
                    3,
                    "DropOwnedHandle",
                    &[("handle", "h0"), ("caller", "c0")],
                    Some(ExpectedOutcome::Succeeded),
                ),
            ],
        };
        let mut world = ReplayWorld::new();
        let summary = world.replay(&trace).expect("replay");
        assert_eq!(summary.steps_replayed, 4);
    }

    #[test]
    fn drop_with_outstanding_borrow_is_rejected() {
        let trace = CanonicalTrace {
            schema_version: 1,
            model: "cm.resource-lifecycle".into(),
            model_version: 1,
            configuration: "ad-hoc".into(),
            result: TraceResult::Scenario,
            violated_property: None,
            steps: vec![
                step(
                    0,
                    "CreateResource",
                    &[("resource", "r0"), ("component", "c0"), ("handle", "h0")],
                    Some(ExpectedOutcome::Succeeded),
                ),
                step(
                    1,
                    "BorrowResource",
                    &[
                        ("h_own", "h0"),
                        ("h_bor", "b0"),
                        ("caller", "c0"),
                        ("resource", "r0"),
                        ("s", "s0"),
                    ],
                    Some(ExpectedOutcome::Succeeded),
                ),
                step(
                    2,
                    "DropOwnedHandle",
                    &[("handle", "h0"), ("caller", "c0")],
                    Some(ExpectedOutcome::Rejected {
                        trap: "OutstandingBorrows".to_string(),
                    }),
                ),
            ],
        };
        let mut world = ReplayWorld::new();
        let summary = world.replay(&trace).expect("replay");
        assert_eq!(summary.steps_replayed, 3);
    }
}
