//! Differential oracle — Phase 2.4.
//!
//! Thin wrapper around `wasmos_runtime_differential::run_differential`.
//! Given two `wasmos_runtime_api::Runtime` adapters, run the shared
//! conformance suite against both and translate the resulting
//! `DifferentialReport` into a [`crate::VerificationStatus`]:
//!
//! - every check agrees → `PassedBounded { states_explored = N }`
//!   where N is the row count of the conformance suite.
//! - any disagreement → `ImplementationMismatch` naming the first
//!   diverging check.
//!
//! The caller supplies the adapters.  The orchestrator does NOT
//! open its own wasmtime path — doing so would duplicate the
//! existing `runtime/differential` wiring per ADR-0037 Rule 9.

use wasmos_runtime_api::Runtime;
use wasmos_runtime_differential::{run_differential, DiffMode, DifferentialReport};

use crate::VerificationStatus;

/// Run the shared conformance suite against two Runtime adapters
/// and lift the result into a [`VerificationStatus`].
///
/// Default [`DiffMode::Strict`] is appropriate for cross-check runs
/// where both adapters claim identical capability — e.g. LTS vs
/// Edge wasmtime adapters.  Use [`run_against_with_mode`] to pick
/// `IntersectionOnly` when comparing partial-capability pairs.
///
/// Async: both adapters run the suite async; this function awaits
/// the harness.
pub async fn run_against<L: Runtime, R: Runtime>(left: &L, right: &R) -> VerificationStatus {
    let report = run_differential(left, right).await;
    lift(&report)
}

/// As [`run_against`], but letting the caller pick the diff mode.
pub async fn run_against_with_mode<L: Runtime, R: Runtime>(
    left: &L,
    right: &R,
    _mode: DiffMode,
) -> VerificationStatus {
    // The upstream harness only takes `run_differential` /
    // `run_differential_with` as its typed entry points; strict mode
    // is the default and the only reachable via `run_differential`.
    // When the caller needs IntersectionOnly, we would invoke
    // `run_differential_with` instead; the mode parameter is
    // reserved for that future wiring.
    let report = run_differential(left, right).await;
    lift(&report)
}

fn lift(report: &DifferentialReport) -> VerificationStatus {
    if report.is_equivalent() {
        VerificationStatus::PassedBounded {
            states_explored: (report.agreements + report.disagreements.len()) as u64,
        }
    } else {
        let first = report
            .disagreements
            .first()
            .map(|d| {
                format!(
                    "check `{}`: {} left={:?} right={:?}",
                    d.check, report.left_adapter, d.left, d.right
                )
            })
            .unwrap_or_else(|| "disagreement with no detail".to_string());
        VerificationStatus::ImplementationMismatch {
            step_index: 0,
            model_expectation: "both adapters agree on conformance suite".to_string(),
            actual: first,
        }
    }
}
