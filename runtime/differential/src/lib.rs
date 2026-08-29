//! `wasmos-runtime-differential` — ADR-0029 §30 differential-testing
//! harness.
//!
//! Runs the conformance suite against two adapters and diffs their
//! results check-by-check. Failure surfaces the specific check where
//! two adapters disagree — exactly the signal needed when validating
//! a wasmtime major upgrade (ADR §34) or promoting the edge adapter
//! to LTS (ADR §35).
//!
//! ## Usage
//!
//! ```ignore
//! use wasmos_runtime_differential::run_differential;
//!
//! let lts = WasmtimeV48Runtime::new(cfg.clone())?;
//! let edge = WasmtimeEdgeRuntime::new(cfg)?;
//! let diff = run_differential(&lts, &edge).await;
//! assert!(diff.is_equivalent(), "{diff}");
//! ```
//!
//! The harness runs both suites, aligns rows by check name, and
//! reports disagreements. A "disagreement" is:
//!
//! - Left passed, right failed / skipped.
//! - Left failed / skipped, right passed.
//! - Both failed with different messages (indicates the same
//!   underlying issue may not be identical between adapters).
//!
//! Both-passed and both-skipped-with-the-same-reason are equivalent
//! — those aren't diffs.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::collections::BTreeMap;
use std::fmt;

use wasmos_runtime_api::Runtime;
use wasmos_runtime_conformance::{ConformanceReport, Outcome, run_conformance};

/// Result of running the same conformance suite against two adapters
/// and diffing check-by-check.
pub struct DifferentialReport {
    /// Left-hand adapter identity — typically the LTS adapter.
    pub left_adapter: String,
    /// Right-hand adapter identity — typically the edge adapter.
    pub right_adapter: String,
    /// Per-check disagreement records. Empty when
    /// [`Self::is_equivalent`] returns true.
    pub disagreements: Vec<Disagreement>,
    /// Number of checks that agreed (either both passed, or both
    /// skipped with the same reason).
    pub agreements: usize,
}

/// One row where the two adapters gave different outcomes.
pub struct Disagreement {
    /// Check name (dotted category.name shape from the conformance
    /// suite).
    pub check: String,
    /// The left adapter's outcome.
    pub left: Outcome,
    /// The right adapter's outcome.
    pub right: Outcome,
}

impl DifferentialReport {
    /// True when both adapters gave the same outcome for every
    /// check. This is the assertion callers use in tests.
    pub fn is_equivalent(&self) -> bool {
        self.disagreements.is_empty()
    }
}

impl fmt::Display for DifferentialReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Differential report — {} vs {}",
            self.left_adapter, self.right_adapter
        )?;
        writeln!(
            f,
            "Agreements: {}   Disagreements: {}",
            self.agreements,
            self.disagreements.len()
        )?;
        if !self.disagreements.is_empty() {
            writeln!(f)?;
            writeln!(f, "Disagreements:")?;
            for d in &self.disagreements {
                writeln!(f, "  {}", d.check)?;
                writeln!(f, "    left  ({}): {:?}", self.left_adapter, d.left)?;
                writeln!(f, "    right ({}): {:?}", self.right_adapter, d.right)?;
            }
        }
        Ok(())
    }
}

/// Run the conformance suite against `left` and `right` and produce
/// a differential report. Callers `assert!(report.is_equivalent())`
/// to gate CI on the two adapters staying in sync.
pub async fn run_differential<L: Runtime, R: Runtime>(
    left: &L,
    right: &R,
) -> DifferentialReport {
    let left_report = run_conformance(left).await;
    let right_report = run_conformance(right).await;
    diff(left_report, right_report)
}

/// The pure diff step — testable without spinning up a real runtime.
/// Public so callers can pre-compute reports and diff later, or
/// serialise a report + diff off-line.
pub fn diff(left: ConformanceReport, right: ConformanceReport) -> DifferentialReport {
    let left_adapter = left.runtime.adapter.to_string();
    let right_adapter = right.runtime.adapter.to_string();

    // Index checks by name for O(1) lookup during the merge.
    let left_by_name: BTreeMap<&str, &Outcome> =
        left.checks.iter().map(|c| (c.name, &c.outcome)).collect();
    let right_by_name: BTreeMap<&str, &Outcome> =
        right.checks.iter().map(|c| (c.name, &c.outcome)).collect();

    let mut disagreements = Vec::new();
    let mut agreements = 0;

    // Union of all check names — a check present on one side but not
    // the other is a disagreement (typically means the suite was
    // extended after one adapter was built).
    let all_names: std::collections::BTreeSet<&str> =
        left_by_name.keys().chain(right_by_name.keys()).copied().collect();

    for name in all_names {
        match (left_by_name.get(name), right_by_name.get(name)) {
            (Some(l), Some(r)) => {
                if outcomes_equivalent(l, r) {
                    agreements += 1;
                } else {
                    disagreements.push(Disagreement {
                        check: name.to_string(),
                        left: (*l).clone(),
                        right: (*r).clone(),
                    });
                }
            }
            (Some(l), None) => disagreements.push(Disagreement {
                check: name.to_string(),
                left: (*l).clone(),
                right: Outcome::Skipped("check absent on right adapter".to_string()),
            }),
            (None, Some(r)) => disagreements.push(Disagreement {
                check: name.to_string(),
                left: Outcome::Skipped("check absent on left adapter".to_string()),
                right: (*r).clone(),
            }),
            (None, None) => unreachable!(),
        }
    }

    DifferentialReport { left_adapter, right_adapter, disagreements, agreements }
}

/// True when two outcomes are "the same" for differential purposes.
/// Passed matches Passed. Failed matches Failed with the same message
/// (differing messages are a diff). Skipped matches Skipped with the
/// same message (differing reasons are a diff).
fn outcomes_equivalent(l: &Outcome, r: &Outcome) -> bool {
    match (l, r) {
        (Outcome::Passed, Outcome::Passed) => true,
        (Outcome::Failed(lm), Outcome::Failed(rm)) => lm == rm,
        (Outcome::Skipped(lm), Outcome::Skipped(rm)) => lm == rm,
        _ => false,
    }
}
