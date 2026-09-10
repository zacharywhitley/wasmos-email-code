//! Structured output for a conformance run.
//!
//! Every check emits a [`Check`] entry; the accumulated
//! [`ConformanceReport`] carries them all plus the runtime identity
//! the report is *of*. This is what CI + operator-facing diagnostics
//! consume (ADR section 30 differential testing needs a structured
//! diff surface).

use std::fmt;

use wasmos_runtime_api::RuntimeMetadata;

/// One check's outcome. Deliberately simple — the diff surface
/// between LTS and edge (ADR section 30) is at the check-name +
/// outcome level, not inside a specific check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// The check ran and confirmed the expected behaviour.
    Passed,
    /// The check ran and observed unexpected behaviour. Carries a
    /// human-readable message.
    Failed(String),
    /// Skipped because a REGRESSION-relevant precondition failed:
    /// the runtime doesn't declare a capability the check needs,
    /// a `compile_component` inside the check setup blew up, etc.
    /// These count against the suite-health skip-ratio guard —
    /// a spike here usually means a capability declaration got
    /// dropped or a runtime primitive regressed.
    Skipped(String),
    /// Skipped because an EXTERNAL prerequisite isn't in place:
    /// typically a fixture wasm that must be built out-of-band via
    /// `cargo component build -p <fixture>` or a `just` recipe.
    /// Not a regression signal — the code is fine, the workstation
    /// or CI just hasn't run the fixture build yet. Reported so
    /// coverage gaps are visible, but the suite-health skip-ratio
    /// guard does NOT count these.
    SkippedPrerequisite(String),
}

impl Outcome {
    /// Whether this outcome contributes to the "did the suite pass"
    /// determination. Passed = yes, Failed = no, Skipped = no
    /// (missing coverage is not a pass).
    pub fn is_pass(&self) -> bool {
        matches!(self, Outcome::Passed)
    }
}

/// One row of the report: a check name (dotted category.name shape)
/// plus its outcome.
#[derive(Clone, Debug)]
pub struct Check {
    /// Dotted name: `<category>.<check>` — for grep-friendliness in
    /// CI logs (e.g. `capabilities.constructor_rejects_missing`).
    pub name: &'static str,
    /// What happened.
    pub outcome: Outcome,
}

/// The accumulated report from one conformance run. Carries the
/// runtime metadata so differential-testing consumers can attribute
/// each row to a specific adapter build.
#[derive(Clone, Debug)]
pub struct ConformanceReport {
    /// The runtime this report is of. Carries adapter + wasmtime
    /// version + capability set — everything a bug reporter needs.
    pub runtime: RuntimeMetadata,
    /// The check rows.
    pub checks: Vec<Check>,
}

impl ConformanceReport {
    /// Construct a fresh empty report tagged with the runtime under
    /// test.
    pub fn new(runtime: RuntimeMetadata) -> Self {
        Self {
            runtime,
            checks: Vec::new(),
        }
    }

    /// Record a check outcome. Called from every `checks::*::run`
    /// module.
    pub fn record(&mut self, name: &'static str, outcome: Outcome) {
        self.checks.push(Check { name, outcome });
    }

    /// Count of checks that passed.
    pub fn passed_count(&self) -> usize {
        self.checks.iter().filter(|c| c.outcome.is_pass()).count()
    }

    /// Count of checks that failed.
    pub fn failed_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| matches!(c.outcome, Outcome::Failed(_)))
            .count()
    }

    /// Count of checks skipped for a REGRESSION-relevant reason
    /// (missing capability, setup failure, etc.). Excludes
    /// environmental skips — the skip-ratio guard in adapter
    /// conformance tests reads this to catch declaration
    /// regressions without tripping on a missing fixture wasm.
    pub fn skipped_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| matches!(c.outcome, Outcome::Skipped(_)))
            .count()
    }

    /// Count of checks skipped because an external prerequisite
    /// wasn't in place (fixture wasm not built, `just` recipe not
    /// run). Reported for coverage visibility but not counted as
    /// a suite-health regression.
    pub fn skipped_prerequisite_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| matches!(c.outcome, Outcome::SkippedPrerequisite(_)))
            .count()
    }

    /// The suite-level pass verdict: every check passed AND
    /// nothing was skipped in EITHER category. A skipped check —
    /// regression-relevant or prerequisite-missing — is treated
    /// as a failure at suite level even though it doesn't emit a
    /// per-check failure; silent coverage-drop is a bigger risk
    /// than a loud test failure.
    pub fn all_passed(&self) -> bool {
        self.failed_count() == 0
            && self.skipped_count() == 0
            && self.skipped_prerequisite_count() == 0
    }

    /// Iterator over the failed checks. Useful for CI to print only
    /// the interesting rows.
    pub fn failures(&self) -> impl Iterator<Item = &Check> {
        self.checks
            .iter()
            .filter(|c| matches!(c.outcome, Outcome::Failed(_)))
    }
}

impl fmt::Display for ConformanceReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Conformance report — {} {}",
            self.runtime.implementation, self.runtime.implementation_version
        )?;
        writeln!(f, "Adapter: {}", self.runtime.adapter)?;
        writeln!(f, "API version: {}", self.runtime.api_version)?;
        writeln!(f, "Channel: {}", self.runtime.channel)?;
        writeln!(f)?;
        writeln!(
            f,
            "Total: {}  Passed: {}  Failed: {}  Skipped: {}  Skipped(prereq): {}",
            self.checks.len(),
            self.passed_count(),
            self.failed_count(),
            self.skipped_count(),
            self.skipped_prerequisite_count(),
        )?;
        writeln!(f)?;
        for check in &self.checks {
            match &check.outcome {
                Outcome::Passed => writeln!(f, "  PASS  {}", check.name)?,
                Outcome::Failed(msg) => writeln!(f, "  FAIL  {} — {}", check.name, msg)?,
                Outcome::Skipped(msg) => writeln!(f, "  SKIP  {} — {}", check.name, msg)?,
                Outcome::SkippedPrerequisite(msg) => {
                    writeln!(f, "  SKIP* {} — {}", check.name, msg)?
                }
            }
        }
        Ok(())
    }
}
