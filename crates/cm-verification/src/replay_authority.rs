//! Phase 4 — abstract-state replay for the capability-authority
//! contract.
//!
//! Mirrors `tla/CapabilityAuthority.tla` as a Rust state machine so
//! canonical traces produced from a TLC counterexample replay
//! deterministically, and hand-authored authority scenarios have
//! executable coverage without requiring the live
//! `wasmos-authority-model` integration (which is a Phase 4.5
//! follow-on when a concrete authority-amplification question
//! surfaces).
//!
//! The state machine aligns one-to-one with the TLA+ transitions:
//! `GrantAuthority`, `DelegateAuthority`, `RevokeAuthority`,
//! `ExerciseAuthority`, `TransferAuthority`. Each transition's
//! guard is encoded as a `Rejected` outcome rather than a Rust
//! `assert!` so a trace step whose expectation is a specific trap
//! kind (e.g. `DelegateExceedsGrant`) can round-trip through
//! replay.

use std::collections::{BTreeMap, BTreeSet};

use crate::trace::{CanonicalTrace, ExpectedOutcome, TraceStep};

/// One component's authority over one capability — the set of ops
/// it is currently permitted to exercise + the ops the host-level
/// grant extended to it.
#[derive(Debug, Clone, Default)]
struct Cell {
    /// Ops the host granted (directly or by delegation).
    grant: BTreeSet<String>,
    /// Ops currently exercisable. Always `authority ⊆ grant`.
    authority: BTreeSet<String>,
    /// Delegation chain length — bounded by `max_delegation_depth`.
    delegation_depth: u32,
}

/// Full replay world for a capability-authority scenario.
#[derive(Debug)]
pub struct AuthorityWorld {
    cells: BTreeMap<(String, String), Cell>,
    revocable_caps: BTreeSet<String>,
    max_delegation_depth: u32,
}

impl Default for AuthorityWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthorityWorld {
    /// Build a world with no grants + default policy knobs.
    ///
    /// Default: no capabilities are revocable; max delegation depth
    /// is 2. Call [`Self::set_revocable`] / [`Self::set_max_delegation_depth`]
    /// to tune.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cells: BTreeMap::new(),
            revocable_caps: BTreeSet::new(),
            max_delegation_depth: 2,
        }
    }

    /// Mark a capability as revocable.
    pub fn set_revocable(&mut self, cap: impl Into<String>) {
        self.revocable_caps.insert(cap.into());
    }

    /// Bound the delegation chain depth. Default is 2.
    pub fn set_max_delegation_depth(&mut self, n: u32) {
        self.max_delegation_depth = n;
    }

    /// Read a component's current authority set over a capability.
    #[must_use]
    pub fn authority_of(&self, component: &str, capability: &str) -> BTreeSet<String> {
        self.cells
            .get(&(component.to_string(), capability.to_string()))
            .map(|c| c.authority.clone())
            .unwrap_or_default()
    }

    /// Replay a trace.
    ///
    /// # Errors
    ///
    /// Returns [`AuthorityReplayFailure`] on the first expectation
    /// mismatch or unknown operation.
    pub fn replay(&mut self, trace: &CanonicalTrace) -> Result<usize, AuthorityReplayFailure> {
        for step in &trace.steps {
            self.step(step)?;
        }
        Ok(trace.steps.len())
    }

    fn step(&mut self, step: &TraceStep) -> Result<(), AuthorityReplayFailure> {
        let outcome = match step.operation.as_str() {
            "GrantAuthority" => self.op_grant(step),
            "DelegateAuthority" => self.op_delegate(step),
            "RevokeAuthority" => self.op_revoke(step),
            "ExerciseAuthority" => self.op_exercise(step),
            "TransferAuthority" => self.op_transfer(step),
            other => {
                return Err(AuthorityReplayFailure::UnknownOperation {
                    step_index: step.index as usize,
                    operation: other.to_string(),
                });
            }
        }?;
        assert_expected(step, outcome)
    }

    fn op_grant(&mut self, step: &TraceStep) -> Result<Outcome, AuthorityReplayFailure> {
        let c = arg_str(step, "c")?;
        let cap = arg_str(step, "cap")?;
        let op = arg_str(step, "op")?;
        let cell = self.cells.entry((c, cap)).or_default();
        if cell.grant.contains(&op) {
            return Ok(Outcome::Rejected("AlreadyGranted"));
        }
        cell.grant.insert(op.clone());
        cell.authority.insert(op);
        Ok(Outcome::Succeeded)
    }

    fn op_delegate(&mut self, step: &TraceStep) -> Result<Outcome, AuthorityReplayFailure> {
        let from = arg_str(step, "from")?;
        let to = arg_str(step, "to")?;
        let cap = arg_str(step, "cap")?;
        let op = arg_str(step, "op")?;
        if from == to {
            return Ok(Outcome::Rejected("SelfDelegation"));
        }
        let from_depth: u32;
        {
            let from_cell = self
                .cells
                .get(&(from.clone(), cap.clone()))
                .cloned()
                .unwrap_or_default();
            if !from_cell.grant.contains(&op) {
                return Ok(Outcome::Rejected("DelegateExceedsGrant"));
            }
            if from_cell.delegation_depth >= self.max_delegation_depth {
                return Ok(Outcome::Rejected("DelegationDepthExceeded"));
            }
            from_depth = from_cell.delegation_depth;
        }
        let to_cell = self.cells.entry((to, cap)).or_default();
        if to_cell.grant.contains(&op) {
            return Ok(Outcome::Rejected("AlreadyGranted"));
        }
        to_cell.grant.insert(op.clone());
        to_cell.authority.insert(op);
        to_cell.delegation_depth = to_cell.delegation_depth.max(from_depth + 1);
        Ok(Outcome::Succeeded)
    }

    fn op_revoke(&mut self, step: &TraceStep) -> Result<Outcome, AuthorityReplayFailure> {
        let c = arg_str(step, "c")?;
        let cap = arg_str(step, "cap")?;
        let op = arg_str(step, "op")?;
        if !self.revocable_caps.contains(&cap) {
            return Ok(Outcome::Rejected("NotRevocable"));
        }
        let cell = match self.cells.get_mut(&(c, cap)) {
            Some(c) => c,
            None => return Ok(Outcome::Rejected("NotGranted")),
        };
        if !cell.grant.contains(&op) {
            return Ok(Outcome::Rejected("NotGranted"));
        }
        cell.grant.remove(&op);
        cell.authority.remove(&op);
        Ok(Outcome::Succeeded)
    }

    fn op_exercise(&mut self, step: &TraceStep) -> Result<Outcome, AuthorityReplayFailure> {
        let c = arg_str(step, "c")?;
        let cap = arg_str(step, "cap")?;
        let op = arg_str(step, "op")?;
        let cell = self.cells.get(&(c, cap)).cloned().unwrap_or_default();
        if cell.authority.contains(&op) {
            Ok(Outcome::Succeeded)
        } else {
            Ok(Outcome::Rejected("Unauthorized"))
        }
    }

    fn op_transfer(&mut self, step: &TraceStep) -> Result<Outcome, AuthorityReplayFailure> {
        let from = arg_str(step, "from")?;
        let to = arg_str(step, "to")?;
        let cap = arg_str(step, "cap")?;
        let op = arg_str(step, "op")?;
        if from == to {
            return Ok(Outcome::Rejected("SelfTransfer"));
        }
        {
            let from_cell = match self.cells.get_mut(&(from.clone(), cap.clone())) {
                Some(c) => c,
                None => return Ok(Outcome::Rejected("NotHeld")),
            };
            if !from_cell.authority.contains(&op) {
                return Ok(Outcome::Rejected("NotHeld"));
            }
            from_cell.authority.remove(&op);
            from_cell.grant.remove(&op);
        }
        let to_cell = self.cells.entry((to, cap)).or_default();
        to_cell.grant.insert(op.clone());
        to_cell.authority.insert(op);
        Ok(Outcome::Succeeded)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Succeeded,
    Rejected(&'static str),
}

/// Why a replay failed.
#[derive(Debug, thiserror::Error)]
pub enum AuthorityReplayFailure {
    /// Observed outcome disagrees with the trace's expectation.
    #[error("step {step_index}: expected {expected}, got {actual}")]
    Mismatch {
        /// Step index.
        step_index: usize,
        /// What the trace expected.
        expected: String,
        /// What the replay produced.
        actual: String,
    },
    /// Operation not in the authority replay vocabulary.
    #[error("step {step_index}: unknown operation `{operation}`")]
    UnknownOperation {
        /// Step index.
        step_index: usize,
        /// Operation name.
        operation: String,
    },
    /// Required argument missing or wrong type.
    #[error("step {step_index}: argument `{name}` missing or not a string")]
    BadArgument {
        /// Step index.
        step_index: usize,
        /// Argument name.
        name: String,
    },
}

fn arg_str(step: &TraceStep, name: &str) -> Result<String, AuthorityReplayFailure> {
    match step.arguments.get(name) {
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        _ => Err(AuthorityReplayFailure::BadArgument {
            step_index: step.index as usize,
            name: name.to_string(),
        }),
    }
}

fn assert_expected(step: &TraceStep, outcome: Outcome) -> Result<(), AuthorityReplayFailure> {
    match (&step.expected, &outcome) {
        (None, _) => Ok(()),
        (Some(ExpectedOutcome::Succeeded), Outcome::Succeeded) => Ok(()),
        (Some(ExpectedOutcome::Rejected { trap }), Outcome::Rejected(actual)) if trap == actual => {
            Ok(())
        }
        (Some(ExpectedOutcome::Succeeded), Outcome::Rejected(trap)) => {
            Err(AuthorityReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: "success".to_string(),
                actual: format!("rejected: {trap}"),
            })
        }
        (Some(ExpectedOutcome::Rejected { trap: e }), Outcome::Rejected(a)) => {
            Err(AuthorityReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: format!("rejected: {e}"),
                actual: format!("rejected: {a}"),
            })
        }
        (Some(ExpectedOutcome::Rejected { trap: e }), Outcome::Succeeded) => {
            Err(AuthorityReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: format!("rejected: {e}"),
                actual: "success".to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::{CanonicalTrace, TraceResult, TraceStep};
    use std::collections::BTreeMap;

    fn step(i: u32, op: &str, args: &[(&str, &str)], e: Option<ExpectedOutcome>) -> TraceStep {
        let mut m = BTreeMap::new();
        for (k, v) in args {
            m.insert((*k).to_string(), serde_json::json!(v));
        }
        TraceStep {
            index: i,
            operation: op.to_string(),
            arguments: m,
            expected: e,
        }
    }

    fn trace(steps: Vec<TraceStep>) -> CanonicalTrace {
        CanonicalTrace {
            schema_version: 1,
            model: "cm.capability-authority".into(),
            model_version: 1,
            configuration: "ad-hoc".into(),
            result: TraceResult::Scenario,
            violated_property: None,
            steps,
        }
    }

    #[test]
    fn grant_exercise_round_trip() {
        let t = trace(vec![
            step(
                0,
                "GrantAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "ExerciseAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "ExerciseAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op1")],
                Some(ExpectedOutcome::Rejected {
                    trap: "Unauthorized".to_string(),
                }),
            ),
        ]);
        AuthorityWorld::new().replay(&t).expect("replay");
    }

    #[test]
    fn delegate_cannot_amplify() {
        // c0 has op0; c0 cannot delegate op1 (not in its grant).
        let t = trace(vec![
            step(
                0,
                "GrantAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "DelegateAuthority",
                &[("from", "c0"), ("to", "c1"), ("cap", "cap0"), ("op", "op1")],
                Some(ExpectedOutcome::Rejected {
                    trap: "DelegateExceedsGrant".to_string(),
                }),
            ),
        ]);
        AuthorityWorld::new().replay(&t).expect("replay");
    }

    #[test]
    fn delegate_chain_bounded_by_max_depth() {
        // depth 1 → c0 → c1 → c2 (two delegations), second is rejected.
        let t = trace(vec![
            step(
                0,
                "GrantAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "DelegateAuthority",
                &[("from", "c0"), ("to", "c1"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "DelegateAuthority",
                &[("from", "c1"), ("to", "c2"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Rejected {
                    trap: "DelegationDepthExceeded".to_string(),
                }),
            ),
        ]);
        let mut w = AuthorityWorld::new();
        w.set_max_delegation_depth(1);
        w.replay(&t).expect("replay");
    }

    #[test]
    fn revoke_only_fires_on_revocable_caps() {
        let t = trace(vec![
            step(
                0,
                "GrantAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "RevokeAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Rejected {
                    trap: "NotRevocable".to_string(),
                }),
            ),
        ]);
        AuthorityWorld::new().replay(&t).expect("replay");

        let t = trace(vec![
            step(
                0,
                "GrantAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "RevokeAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "ExerciseAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Rejected {
                    trap: "Unauthorized".to_string(),
                }),
            ),
        ]);
        let mut w = AuthorityWorld::new();
        w.set_revocable("cap0");
        w.replay(&t).expect("replay");
    }

    #[test]
    fn transfer_moves_authority_strictly() {
        // c0 has op0; transfers to c1; now c0 cannot exercise, c1 can.
        let t = trace(vec![
            step(
                0,
                "GrantAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "TransferAuthority",
                &[("from", "c0"), ("to", "c1"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "ExerciseAuthority",
                &[("c", "c0"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Rejected {
                    trap: "Unauthorized".to_string(),
                }),
            ),
            step(
                3,
                "ExerciseAuthority",
                &[("c", "c1"), ("cap", "cap0"), ("op", "op0")],
                Some(ExpectedOutcome::Succeeded),
            ),
        ]);
        AuthorityWorld::new().replay(&t).expect("replay");
    }
}
