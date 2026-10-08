//! `Pass` trait — the unit of IR transformation.
//!
//! A pass declares:
//!   - a stable `name()` for logging and `--explain` output
//!   - which analyses it invalidates (via [`crate::Analysis::invalidated_by`])
//!   - a `run()` that transforms `&mut Program` and reports what it did
//!
//! Passes are idempotent: running one twice yields byte-identical IR
//! the second time. The pipeline verifies this invariant under
//! `--verify-each` mode and in unit tests.

use component_ir::Program;

use crate::analysis::AnalysisManager;
use crate::explain::RemarkLog;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassOutcome {
    /// Pass found nothing to change.
    NoChange,
    /// Pass rewrote the program.
    Changed,
}

pub struct PassContext<'a> {
    pub analyses: &'a mut AnalysisManager,
    pub remarks: &'a mut RemarkLog,
}

#[derive(Debug, thiserror::Error)]
pub enum PassResult {
    #[error("pass {name} failed: {detail}")]
    Error { name: &'static str, detail: String },
}

pub trait Pass: std::fmt::Debug {
    fn name(&self) -> &'static str;

    /// One-line description of what this pass does. Default: empty.
    /// Overridden per pass to feed the `wasmos-componentc passes`
    /// listing and `--explain` remarks.
    fn doc(&self) -> &'static str {
        ""
    }

    /// Pure-metadata verification contract: the semantic obligations
    /// this pass claims to preserve. Returned by value so no code
    /// dependency on the orchestrator is introduced (ADR-0037 §FV-009).
    /// Default: the empty contract — the pass declares no formal
    /// obligations. The formal-verification orchestrator
    /// (`cm-verification`) reads these contracts to decide which
    /// cross-pass checks apply at pipeline-verify time.
    ///
    /// Populate on any pass that touches resource ownership, canonical
    /// ABI representations, or authority propagation. The empty
    /// contract is appropriate for passes that only move / rename
    /// identifiers.
    fn verification_contract(&self) -> VerificationContract {
        VerificationContract::default()
    }

    fn run(
        &self,
        program: &mut Program,
        ctx: &mut PassContext<'_>,
    ) -> Result<PassOutcome, PassResult>;
}

/// Pure-metadata contract describing which semantic properties a pass
/// preserves and how its correctness should be checked.  See
/// `docs/adr/ADR-0038-component-opt-verification-contracts.md`.
///
/// A pass is NOT required to populate this struct — the default is
/// the empty contract (no obligations, no verification strategy).
/// Passes that touch resource ownership, canonical ABI
/// representations, or authority propagation SHOULD populate the
/// relevant fields; the orchestrator uses them to pick which
/// pipeline-level checks apply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerificationContract {
    /// Stable identifier matching `Pass::name()`; used by the
    /// orchestrator to key per-pass evidence bundles.
    pub pass_id: &'static str,
    /// Monotonic version. Bumping triggers re-verification of any
    /// cached equivalence proofs.
    pub version: u32,
    /// Semantic domains this pass could possibly touch. Used as a
    /// coarse filter — a pass that only touches `Structural` does
    /// not need resource-level checks.
    pub semantic_domains: &'static [SemanticDomain],
    /// Named preconditions this pass requires. Resolved against the
    /// predicate registry; a missing name is a loud error at
    /// orchestrator load time.
    pub preconditions: &'static [&'static str],
    /// Named properties this pass CLAIMS to preserve. The
    /// orchestrator checks each claim with the chosen strategy.
    pub preserved_properties: &'static [&'static str],
    /// How to verify the pass. `Structural` is the cheap default;
    /// `SmtEquivalence` opens the Z3 backend.
    pub verification_strategy: VerificationStrategy,
}

/// Coarse semantic domain a pass touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SemanticDomain {
    /// IR layout, naming, ordering. Does not change observable
    /// behavior under the design's observation envelope.
    Structural,
    /// Canonical ABI lift/lower + memory lifecycle.
    Abi,
    /// Resource ownership, borrow lifetime, destructor dispatch.
    Resources,
    /// Instantiation, linking, dependency resolution.
    Linking,
    /// Capability authority flows.
    Authority,
    /// Scheduling, ordering, concurrency.
    Scheduling,
}

/// Verification strategy. Metadata only — the orchestrator picks the
/// concrete backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VerificationStrategy {
    /// Cheap structural + IR-invariant checks. The default.
    #[default]
    Structural,
    /// SMT-encoded equivalence between before + after IR.
    SmtEquivalence,
    /// Differential execution against a reference adapter.
    DifferentialExecution,
    /// Full TLA+ model checking against a declared contract.
    ModelChecked,
}
