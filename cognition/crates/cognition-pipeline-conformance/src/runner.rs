//! [`run_suite`] — runs a suite against a caller-supplied
//! runner + oracle, returning a [`SuiteReport`] with per-case
//! pass/fail plus aggregate stats.

use crate::case::Suite;
use crate::oracle::Oracle;

/// Per-case result.
#[derive(Debug, Clone, PartialEq)]
pub struct CaseResult {
    /// Case name — copied from the suite.
    pub name: String,
    /// `true` iff the oracle accepted the actual output.
    pub passed: bool,
    /// Oracle's explanation of the mismatch — `None` when
    /// [`passed`] is `true`.
    ///
    /// [`passed`]: Self::passed
    pub message: Option<String>,
}

/// Suite-level aggregate report.
#[derive(Debug, Clone, PartialEq)]
pub struct SuiteReport {
    /// Interface the suite covers.
    pub interface: String,
    /// Suite version.
    pub version: String,
    /// Per-case results, in case declaration order.
    pub cases: Vec<CaseResult>,
}

impl SuiteReport {
    /// How many cases passed.
    pub fn passed(&self) -> usize {
        self.cases.iter().filter(|c| c.passed).count()
    }

    /// How many cases failed.
    pub fn failed(&self) -> usize {
        self.cases.iter().filter(|c| !c.passed).count()
    }

    /// Total case count.
    pub fn total(&self) -> usize {
        self.cases.len()
    }

    /// `true` iff every case passed.
    pub fn all_passed(&self) -> bool {
        self.cases.iter().all(|c| c.passed)
    }

    /// Pass-rate as a fraction in `[0.0, 1.0]` — `0.0` for an
    /// empty suite.
    pub fn pass_rate(&self) -> f32 {
        if self.cases.is_empty() {
            0.0
        } else {
            self.passed() as f32 / self.total() as f32
        }
    }
}

/// Run a suite: for each case, invoke `runner(&case.input)`,
/// compare against `case.expected` via the oracle, and record a
/// [`CaseResult`].  Returns the aggregate [`SuiteReport`].
///
/// The runner is a `FnMut` so it may hold state (a runtime
/// handle, a cached model, a counter for observability) across
/// cases.
pub fn run_suite<Input, Output, R, O>(
    suite: &Suite<Input, Output>,
    mut runner: R,
    oracle: &O,
) -> SuiteReport
where
    R: FnMut(&Input) -> Output,
    O: Oracle<Output>,
{
    let cases: Vec<CaseResult> = suite
        .cases
        .iter()
        .map(|c| {
            let actual = runner(&c.input);
            if oracle.matches(&c.expected, &actual, c.tolerance) {
                CaseResult {
                    name: c.name.clone(),
                    passed: true,
                    message: None,
                }
            } else {
                CaseResult {
                    name: c.name.clone(),
                    passed: false,
                    message: Some(oracle.describe_mismatch(&c.expected, &actual)),
                }
            }
        })
        .collect();
    SuiteReport {
        interface: suite.interface.clone(),
        version: suite.version.clone(),
        cases,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::case::ConformanceCase;
    use crate::oracle::{ExactMatch, FloatTolerance};

    #[test]
    fn empty_suite_produces_empty_report() {
        let suite: Suite<u32, u32> = Suite::new("test:iface", "1.0.0");
        let report = run_suite(&suite, |&x| x, &ExactMatch);
        assert_eq!(report.total(), 0);
        assert!(report.all_passed());
        assert_eq!(report.pass_rate(), 0.0);
    }

    #[test]
    fn identity_runner_passes_exact_match_suite() {
        let suite = Suite::new("test:iface", "1.0.0")
            .with_case(ConformanceCase::new("zero", 0u32, 0u32))
            .with_case(ConformanceCase::new("seven", 7u32, 7u32));
        let report = run_suite(&suite, |&x| x, &ExactMatch);
        assert_eq!(report.total(), 2);
        assert_eq!(report.passed(), 2);
        assert_eq!(report.failed(), 0);
        assert!(report.all_passed());
        assert_eq!(report.pass_rate(), 1.0);
    }

    #[test]
    fn wrong_runner_fails_every_case() {
        let suite = Suite::new("test:iface", "1.0.0")
            .with_case(ConformanceCase::new("zero", 0u32, 0u32))
            .with_case(ConformanceCase::new("seven", 7u32, 7u32));
        let report = run_suite(&suite, |&x| x + 1, &ExactMatch);
        assert_eq!(report.passed(), 0);
        assert_eq!(report.failed(), 2);
        assert_eq!(report.cases[0].message.as_deref(), Some("structural equality failed"));
    }

    #[test]
    fn float_tolerance_accepts_within_epsilon() {
        let suite: Suite<f32, f32> = Suite::new("test:iface", "1.0.0")
            .with_case(ConformanceCase::new("near", 1.0f32, 1.0f32))
            .with_case(ConformanceCase::new("almost", 1.0f32, 1.0001f32));
        // Runner: return f = expected + 0.00005 → within 1e-3
        // tolerance but not exact.
        let report = run_suite(
            &suite,
            |&x| x + 0.00005,
            &FloatTolerance::new(1e-3),
        );
        assert_eq!(report.passed(), 2, "|Δ| < 1e-3 → pass");
    }

    #[test]
    fn per_case_tolerance_overrides_suite_default() {
        // Suite has one strict + one loose case.
        let suite: Suite<f32, f32> = Suite::new("test:iface", "1.0.0")
            .with_case(ConformanceCase::new("strict", 1.0f32, 1.0f32).with_tolerance(1e-6))
            .with_case(ConformanceCase::new("loose", 1.0f32, 1.0f32).with_tolerance(1.0));
        // Runner drifts by 0.5.
        let report = run_suite(
            &suite,
            |&x| x + 0.5,
            &FloatTolerance::new(0.0), // suite default = zero tolerance
        );
        assert!(!report.cases[0].passed, "strict case rejects |Δ|=0.5");
        assert!(report.cases[1].passed, "loose case accepts |Δ|=0.5");
    }

    #[test]
    fn stateful_runner_is_accepted() {
        let mut invocations = 0;
        let suite = Suite::new("test:iface", "1.0.0")
            .with_case(ConformanceCase::new("a", 0u32, 0u32))
            .with_case(ConformanceCase::new("b", 0u32, 0u32));
        let _report = run_suite(
            &suite,
            |&x| {
                invocations += 1;
                x
            },
            &ExactMatch,
        );
        assert_eq!(invocations, 2);
    }

    #[test]
    fn vector_float_tolerance_reports_length_mismatch() {
        let suite: Suite<Vec<f32>, Vec<f32>> = Suite::new("test:iface", "1.0.0")
            .with_case(ConformanceCase::new(
                "shrink",
                vec![1.0, 2.0, 3.0],
                vec![1.0, 2.0, 3.0],
            ));
        // Runner produces a wrong-length vector.
        let report = run_suite(
            &suite,
            |input| input[..2].to_vec(),
            &FloatTolerance::new(1e-3),
        );
        assert!(!report.cases[0].passed);
        assert!(report.cases[0]
            .message
            .as_deref()
            .unwrap()
            .contains("length mismatch"));
    }
}
