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
//! reports disagreements. A "disagreement" depends on the [`DiffMode`]:
//!
//! * [`DiffMode::Strict`] — every difference is a disagreement.
//!   Appropriate when both adapters should have identical
//!   capabilities (LTS vs Edge on the same wasmtime major).
//! * [`DiffMode::IntersectionOnly`] — a `Skipped` outcome on either
//!   side is treated as "not applicable to this pair"; only checks
//!   where both adapters ran (both Passed or both Failed) are
//!   diffed. Appropriate when comparing partial-capability adapters
//!   with deliberately different capability sets (wasmtime vs WAMR,
//!   full-runtime vs browser subset).
//!
//! Both-passed and both-skipped-with-the-same-reason are equivalent
//! in either mode — those aren't diffs.
//!
//! `run_differential` uses `DiffMode::Strict` for backward compat.
//! Callers who want the partial-adapter behaviour use
//! [`run_differential_with`].

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::collections::BTreeMap;
use std::fmt;

use wasmos_runtime_api::Runtime;
use wasmos_runtime_conformance::{ConformanceReport, Outcome, run_conformance};

/// How strictly to treat differences when diffing two conformance
/// reports.
///
/// See the crate-level docs for the intended use of each mode.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DiffMode {
    /// Every difference is a disagreement. LTS vs Edge, or any
    /// pair that should have identical capabilities.
    Strict,
    /// A `Skipped` outcome on either side is ignored — the pair's
    /// capability sets are deliberately different, and a check
    /// that requires a capability one side lacks is expected
    /// behaviour, not disagreement. The report's `agreements`
    /// counter includes checks skipped on one side (they count
    /// as agreement-by-inapplicability).
    IntersectionOnly,
}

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
    /// skipped with the same reason). Under
    /// [`DiffMode::IntersectionOnly`] this also includes checks
    /// where either side was skipped — those are agreements-by-
    /// inapplicability.
    pub agreements: usize,
    /// Which mode this report was produced under. Serialised into
    /// the Display output so a report file is self-describing.
    pub mode: DiffMode,
    /// Number of checks the mode excluded from strict diffing (only
    /// nonzero under [`DiffMode::IntersectionOnly`]). Included in
    /// `agreements` because they weren't disagreements; broken out
    /// so the Display can call the intersection-only nature out
    /// explicitly.
    pub excluded: usize,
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
            "Differential report — {} vs {} ({:?})",
            self.left_adapter, self.right_adapter, self.mode
        )?;
        if self.excluded == 0 {
            writeln!(
                f,
                "Agreements: {}   Disagreements: {}",
                self.agreements,
                self.disagreements.len()
            )?;
        } else {
            writeln!(
                f,
                "Agreements: {} (of which {} are inapplicable to one side)   Disagreements: {}",
                self.agreements,
                self.excluded,
                self.disagreements.len(),
            )?;
        }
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
/// a differential report in [`DiffMode::Strict`]. Callers
/// `assert!(report.is_equivalent())` to gate CI on the two adapters
/// staying in sync. Backward-compat wrapper over
/// [`run_differential_with`].
pub async fn run_differential<L: Runtime, R: Runtime>(left: &L, right: &R) -> DifferentialReport {
    run_differential_with(left, right, DiffMode::Strict).await
}

/// Run the conformance suite against `left` and `right` under the
/// specified [`DiffMode`]. See the crate-level docs for when each
/// mode is appropriate.
pub async fn run_differential_with<L: Runtime, R: Runtime>(
    left: &L,
    right: &R,
    mode: DiffMode,
) -> DifferentialReport {
    let left_report = run_conformance(left).await;
    let right_report = run_conformance(right).await;
    diff_with(left_report, right_report, mode)
}

/// The pure diff step — testable without spinning up a real runtime.
/// [`DiffMode::Strict`] variant; kept for backward compat.
pub fn diff(left: ConformanceReport, right: ConformanceReport) -> DifferentialReport {
    diff_with(left, right, DiffMode::Strict)
}

/// The pure diff step under an explicit mode. Public so callers can
/// pre-compute reports and diff later, or serialise a report + diff
/// off-line.
pub fn diff_with(
    left: ConformanceReport,
    right: ConformanceReport,
    mode: DiffMode,
) -> DifferentialReport {
    let left_adapter = left.runtime.adapter.to_string();
    let right_adapter = right.runtime.adapter.to_string();

    // Index checks by name for O(1) lookup during the merge.
    let left_by_name: BTreeMap<&str, &Outcome> =
        left.checks.iter().map(|c| (c.name, &c.outcome)).collect();
    let right_by_name: BTreeMap<&str, &Outcome> =
        right.checks.iter().map(|c| (c.name, &c.outcome)).collect();

    let mut disagreements = Vec::new();
    let mut agreements = 0;
    let mut excluded = 0;

    // Union of all check names — a check present on one side but not
    // the other is a disagreement (typically means the suite was
    // extended after one adapter was built) in Strict mode; under
    // IntersectionOnly it's treated the same as a Skipped
    // outcome (not applicable).
    let all_names: std::collections::BTreeSet<&str> = left_by_name
        .keys()
        .chain(right_by_name.keys())
        .copied()
        .collect();

    for name in all_names {
        match (left_by_name.get(name), right_by_name.get(name)) {
            (Some(l), Some(r)) => {
                if outcomes_equivalent(l, r) {
                    agreements += 1;
                } else if mode == DiffMode::IntersectionOnly
                    && (matches!(l, Outcome::Skipped(_) | Outcome::SkippedPrerequisite(_))
                        || matches!(r, Outcome::Skipped(_) | Outcome::SkippedPrerequisite(_)))
                {
                    // Under IntersectionOnly, either-side-Skipped
                    // (regression-relevant OR prerequisite-missing)
                    // is agreement-by-inapplicability — the adapters
                    // just have different capabilities or one workstation
                    // hasn't built a fixture the other has.
                    agreements += 1;
                    excluded += 1;
                } else {
                    disagreements.push(Disagreement {
                        check: name.to_string(),
                        left: (*l).clone(),
                        right: (*r).clone(),
                    });
                }
            }
            (Some(l), None) => {
                let synthesized_right =
                    Outcome::Skipped("check absent on right adapter".to_string());
                if mode == DiffMode::IntersectionOnly {
                    // Absent-on-one-side = inapplicable; not a
                    // disagreement in intersection mode.
                    agreements += 1;
                    excluded += 1;
                } else {
                    disagreements.push(Disagreement {
                        check: name.to_string(),
                        left: (*l).clone(),
                        right: synthesized_right,
                    });
                }
            }
            (None, Some(r)) => {
                let synthesized_left = Outcome::Skipped("check absent on left adapter".to_string());
                if mode == DiffMode::IntersectionOnly {
                    agreements += 1;
                    excluded += 1;
                } else {
                    disagreements.push(Disagreement {
                        check: name.to_string(),
                        left: synthesized_left,
                        right: (*r).clone(),
                    });
                }
            }
            (None, None) => unreachable!(),
        }
    }

    DifferentialReport {
        left_adapter,
        right_adapter,
        disagreements,
        agreements,
        mode,
        excluded,
    }
}

/// True when two outcomes are "the same" for differential purposes.
/// Passed matches Passed. Failed matches Failed with the same message
/// (differing messages are a diff). Skipped matches Skipped with the
/// same message (differing reasons are a diff). SkippedPrerequisite
/// is treated symmetrically — two adapters both waiting on the same
/// external fixture is not a divergence between them.
fn outcomes_equivalent(l: &Outcome, r: &Outcome) -> bool {
    match (l, r) {
        (Outcome::Passed, Outcome::Passed) => true,
        (Outcome::Failed(lm), Outcome::Failed(rm)) => lm == rm,
        (Outcome::Skipped(lm), Outcome::Skipped(rm)) => lm == rm,
        (Outcome::SkippedPrerequisite(lm), Outcome::SkippedPrerequisite(rm)) => lm == rm,
        _ => false,
    }
}

/// Path B differential arc — Slice 4a (2026-09-28). Diff a
/// live `ConformanceReport` against a text-format snapshot of
/// another adapter's report. The snapshot format is exactly
/// what [`ConformanceReport`]'s `Display` impl emits and
/// [`ConformanceReport::parse_snapshot`][pspot] reads back.
///
/// The Path B use case: `runtime/browser`'s wasm_bindgen_test
/// harness produces a live `ConformanceReport` from
/// `BrowserRuntime` in-browser; that report diffs against a
/// pre-generated wasmtime-v48 snapshot (bundled via
/// `include_str!` because the browser context can't do
/// filesystem reads). Same shape supports offline
/// differential across ANY two adapters that can each
/// produce a `ConformanceReport`.
///
/// [pspot]: wasmos_runtime_conformance::ConformanceReport::parse_snapshot
pub fn diff_against_snapshot(
    live: ConformanceReport,
    snapshot: &str,
    mode: DiffMode,
) -> Result<DifferentialReport, wasmos_runtime_conformance::SnapshotParseError> {
    let baseline = ConformanceReport::parse_snapshot(snapshot)?;
    Ok(diff_with(live, baseline, mode))
}

#[cfg(test)]
mod snapshot_diff_tests {
    use super::*;
    use wasmos_runtime_api::RuntimeCapabilities;
    use wasmos_runtime_api::metadata::{
        RuntimeApiVersion, RuntimeChannel, RuntimeMetadata,
    };

    fn stub_metadata(adapter: &'static str) -> RuntimeMetadata {
        RuntimeMetadata {
            api_version: RuntimeApiVersion::new(1),
            implementation: std::borrow::Cow::Borrowed("stub"),
            implementation_version: std::borrow::Cow::Borrowed("0.1.0"),
            adapter: std::borrow::Cow::Borrowed(adapter),
            channel: RuntimeChannel::Lts,
            capabilities: RuntimeCapabilities::new(),
        }
    }

    #[test]
    fn diff_against_snapshot_agrees_when_identical() {
        let mut baseline = ConformanceReport::new(stub_metadata("v48"));
        baseline.record("cat.a", Outcome::Passed);
        baseline.record("cat.b", Outcome::Passed);
        let snapshot = baseline.render_snapshot();

        let mut live = ConformanceReport::new(stub_metadata("browser"));
        live.record("cat.a", Outcome::Passed);
        live.record("cat.b", Outcome::Passed);

        let report =
            diff_against_snapshot(live, &snapshot, DiffMode::Strict).expect("parse ok");
        assert!(report.is_equivalent(), "expected agreement: {report}");
        assert_eq!(report.agreements, 2);
    }

    #[test]
    fn diff_against_snapshot_flags_divergent_outcome() {
        let mut baseline = ConformanceReport::new(stub_metadata("v48"));
        baseline.record("cat.a", Outcome::Passed);
        let snapshot = baseline.render_snapshot();

        let mut live = ConformanceReport::new(stub_metadata("browser"));
        live.record("cat.a", Outcome::Failed("regression".to_string()));

        let report =
            diff_against_snapshot(live, &snapshot, DiffMode::Strict).expect("parse ok");
        assert!(!report.is_equivalent());
        assert_eq!(report.disagreements.len(), 1);
        assert_eq!(report.disagreements[0].check, "cat.a");
    }

    #[test]
    fn diff_against_snapshot_intersection_treats_skips_as_agreement() {
        let mut baseline = ConformanceReport::new(stub_metadata("v48"));
        baseline.record("cat.a", Outcome::Passed);
        baseline.record("cat.b", Outcome::Passed);
        let snapshot = baseline.render_snapshot();

        let mut live = ConformanceReport::new(stub_metadata("browser"));
        live.record("cat.a", Outcome::Passed);
        live.record("cat.b", Outcome::Skipped("no wasi in browser".to_string()));

        let report = diff_against_snapshot(live, &snapshot, DiffMode::IntersectionOnly)
            .expect("parse ok");
        assert!(report.is_equivalent(), "IntersectionOnly excused skip");
        assert_eq!(report.excluded, 1);
    }

    #[test]
    fn diff_against_snapshot_surfaces_parse_errors() {
        let live = ConformanceReport::new(stub_metadata("browser"));
        match diff_against_snapshot(live, "not a snapshot", DiffMode::Strict) {
            Ok(_) => panic!("bad snapshot must Err"),
            Err(e) => assert_eq!(
                e,
                wasmos_runtime_conformance::SnapshotParseError::MissingHeader
            ),
        }
    }
}
