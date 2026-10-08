//! Component IR equivalence checking (Phase 3 — ADR-0038).
//!
//! Two concerns in this module:
//!
//! 1. **Reading pass metadata.** [`PassContract`] mirrors the shape
//!    of `component_opt::VerificationContract` for the orchestrator's
//!    side. The two types stay structurally equivalent (checked by
//!    the companion test in `tests/pass_contract_e2e.rs`); the
//!    orchestrator reads them to decide which pipeline-level checks
//!    apply when a pass runs.
//!
//! 2. **Z3 equivalence trait.** [`EquivalenceChecker`] is the
//!    production interface for before/after IR equivalence proofs.
//!    The default [`NoopChecker`] always returns `Unsupported` — a
//!    real Z3 backend lands in a follow-on when the sibling
//!    `component-opt-z3-wasmos` crate is wired through.
//!
//! See docs/adr/ADR-0038-component-opt-verification-contracts.md.

use serde::{Deserialize, Serialize};

/// Serializable mirror of `component_opt::VerificationContract`.
///
/// The orchestrator stores a snapshot of a pass's contract alongside
/// its before/after IR hashes so each verification run's evidence
/// bundle records exactly which obligations the pass declared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassContract {
    /// Pass stable identifier (= `Pass::name()`).
    pub pass_id: String,
    /// Monotonic version.
    pub version: u32,
    /// Semantic domains the pass could touch (serialized as strings).
    pub semantic_domains: Vec<String>,
    /// Named preconditions the pass requires.
    pub preconditions: Vec<String>,
    /// Properties the pass claims to preserve.
    pub preserved_properties: Vec<String>,
    /// Strategy label.
    pub verification_strategy: String,
}

/// Snapshot a `component_opt::VerificationContract` into the
/// orchestrator's serializable form.
///
/// Kept as a free function (not a `From` impl) because the two types
/// live in different crates and we want the mapping to be explicit —
/// adding a new `SemanticDomain` variant in `component-opt` fails
/// this file at compile time, not silently.
#[must_use]
pub fn snapshot(c: &component_opt::VerificationContract) -> PassContract {
    PassContract {
        pass_id: c.pass_id.to_string(),
        version: c.version,
        semantic_domains: c
            .semantic_domains
            .iter()
            .map(|d| match d {
                component_opt::SemanticDomain::Structural => "structural",
                component_opt::SemanticDomain::Abi => "abi",
                component_opt::SemanticDomain::Resources => "resources",
                component_opt::SemanticDomain::Linking => "linking",
                component_opt::SemanticDomain::Authority => "authority",
                component_opt::SemanticDomain::Scheduling => "scheduling",
            })
            .map(str::to_string)
            .collect(),
        preconditions: c.preconditions.iter().map(|s| (*s).to_string()).collect(),
        preserved_properties: c
            .preserved_properties
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        verification_strategy: match c.verification_strategy {
            component_opt::VerificationStrategy::Structural => "structural",
            component_opt::VerificationStrategy::SmtEquivalence => "smt-equivalence",
            component_opt::VerificationStrategy::DifferentialExecution => "differential-execution",
            component_opt::VerificationStrategy::ModelChecked => "model-checked",
        }
        .to_string(),
    }
}

/// Equivalence-check interface for optimizer passes.
///
/// The orchestrator calls [`EquivalenceChecker::check`] with the
/// before and after IR plus a pass's declared contract. Backends
/// are:
///
/// - [`NoopChecker`] — always returns `Unsupported`. The ambient
///   default when no Z3 backend is wired.
/// - A future `Z3Checker` using `component-opt-z3-wasmos` — lands
///   when the sibling crate's `z3-wasm` plumbing is production-ready.
pub trait EquivalenceChecker {
    /// Attempt to prove the two programs are equivalent under the
    /// pass's declared contract.
    fn check(
        &self,
        before_ir_hash: &str,
        after_ir_hash: &str,
        contract: &PassContract,
    ) -> EquivalenceResult;
}

/// Outcome of one equivalence check.
///
/// `Proven` is strictly stronger than `PassedBounded` from
/// [`crate::VerificationStatus`]: a proven equivalence under the
/// encoded semantics holds for every input the semantics admits.
/// `Unsupported` is the correct default — a solver that times out,
/// a semantics gap, or a missing backend all surface here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EquivalenceResult {
    /// Proven equivalent within the pass's declared encoding.
    Proven {
        /// Human-readable encoding label (e.g. `"bit-vector-32"`).
        encoding: String,
    },
    /// Counterexample: concrete input where before + after differ.
    Counterexample {
        /// Opaque evidence payload. Format is encoding-specific.
        witness: String,
    },
    /// Backend ran but the question could not be settled.
    Inconclusive {
        /// Why.
        reason: String,
    },
    /// The question is outside the current backend's scope.
    Unsupported {
        /// Why (missing feature, no backend, etc).
        reason: String,
    },
}

/// Default checker. Always returns `Unsupported`.
///
/// The orchestrator installs this when no Z3 backend is available.
/// It is NOT a silent pass — the surrounding verification status
/// reports `Unsupported`, which CI treats as "block or waiver" per
/// ADR-0037 §Verification status.
#[derive(Debug, Clone, Default)]
pub struct NoopChecker;

impl EquivalenceChecker for NoopChecker {
    fn check(
        &self,
        _before_ir_hash: &str,
        _after_ir_hash: &str,
        _contract: &PassContract,
    ) -> EquivalenceResult {
        EquivalenceResult::Unsupported {
            reason: "no SMT backend installed; configure Z3 or run with --skip-equivalence"
                .to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trips_dead_port_contract() {
        let c = component_opt::VerificationContract {
            pass_id: "dead-port-elim",
            version: 1,
            semantic_domains: &[
                component_opt::SemanticDomain::Structural,
                component_opt::SemanticDomain::Linking,
            ],
            preconditions: &[],
            preserved_properties: &["cm.component-instantiation:NoPartialPublish"],
            verification_strategy: component_opt::VerificationStrategy::Structural,
        };
        let s = snapshot(&c);
        assert_eq!(s.pass_id, "dead-port-elim");
        assert_eq!(s.semantic_domains, vec!["structural", "linking"]);
        assert_eq!(s.verification_strategy, "structural");
        let json = serde_json::to_string(&s).unwrap();
        let back: PassContract = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pass_id, s.pass_id);
    }

    #[test]
    fn noop_checker_returns_unsupported() {
        let c = PassContract {
            pass_id: "x".into(),
            version: 1,
            semantic_domains: vec![],
            preconditions: vec![],
            preserved_properties: vec![],
            verification_strategy: "structural".into(),
        };
        let r = NoopChecker.check("hash-a", "hash-b", &c);
        assert!(matches!(r, EquivalenceResult::Unsupported { .. }));
    }
}
