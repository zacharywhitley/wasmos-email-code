//! Suite runner + [`SuiteReport`].
//!
//! [`run_suite`] walks a fixture directory via [`crate::load_fixtures`],
//! drives every fixture through the caller-supplied
//! [`crate::ConformanceRuntime`], and returns a [`SuiteReport`] with
//! pass / fail rows. The runner never returns an error itself — a
//! misbehaving runtime lands on `failed` with a human-readable diff,
//! and loader-level errors (missing side-cars, malformed TOML) are
//! surfaced as failures against a synthetic fixture entry so a single
//! call to `run_suite` cannot lose diagnostic detail.

use std::io::Write;
use std::path::Path;

use crate::diff::compare;
use crate::loader::load_fixtures;
use crate::ConformanceRuntime;

/// The fixture-authored `now` timestamp the runner passes to every
/// [`crate::ConformanceRuntime::verify`] call.
///
/// FC-0023's shared convention pins fixtures to `issued = 1_700_000_000`,
/// `expires = 1_800_000_000` unless the fixture is a timing test. The
/// runner picks a wall clock a few minutes past `issued` so every
/// non-timing fixture is comfortably inside its validity window.
pub const CONFORMANCE_NOW: i64 = 1_700_000_600;

/// Per-fixture pass/fail summary emitted by [`run_suite`].
///
/// The fields are public so callers can slice the report — e.g. a CI
/// script may want to fail on any non-empty [`failed`](Self::failed).
#[derive(Debug, Default)]
pub struct SuiteReport {
    /// Qualified fixture names (e.g. `"verify/allow"`) that matched
    /// their expected outcome.
    pub passed: Vec<String>,
    /// `(qualified_name, diff)` for every fixture that didn't match.
    /// The diff is one field-path line per divergence, joined with
    /// newlines. Loader errors surface here too, using the malformed
    /// file's stem as the qualified name.
    pub failed: Vec<(String, String)>,
}

impl SuiteReport {
    /// `true` iff [`failed`](Self::failed) is empty.
    pub fn all_passed(&self) -> bool {
        self.failed.is_empty()
    }

    /// Total fixture count (passed + failed).
    pub fn total(&self) -> usize {
        self.passed.len() + self.failed.len()
    }

    /// Print a per-fixture summary followed by a header line to `w`.
    ///
    /// Format:
    ///
    /// ```text
    /// PASS  verify/allow
    /// FAIL  delegation/expires-widens
    ///     verification.decision: expected "Deny", observed "Allow"
    ///
    /// summary: 1 passed, 1 failed (2 total)
    /// ```
    pub fn print_summary(&self, w: &mut impl Write) {
        for name in &self.passed {
            let _ = writeln!(w, "PASS  {name}");
        }
        for (name, diff) in &self.failed {
            let _ = writeln!(w, "FAIL  {name}");
            for line in diff.lines() {
                let _ = writeln!(w, "    {line}");
            }
        }
        let _ = writeln!(
            w,
            "\nsummary: {} passed, {} failed ({} total)",
            self.passed.len(),
            self.failed.len(),
            self.total()
        );
    }
}

/// Drive `runtime` through every fixture under `fixtures_dir`.
///
/// The runner reads fixtures via [`crate::load_fixtures`]. When the
/// loader itself fails, the returned [`SuiteReport`] records a single
/// synthetic failure row named `"<loader>"` carrying the loader
/// error's Display rendering. This keeps the signature of
/// [`run_suite`] `-> SuiteReport` — callers never juggle two error
/// channels for "the fixture didn't verify" vs "the fixture bytes
/// weren't there".
pub fn run_suite<R: ConformanceRuntime>(runtime: &R, fixtures_dir: &Path) -> SuiteReport {
    let mut report = SuiteReport::default();
    let fixtures = match load_fixtures(fixtures_dir) {
        Ok(f) => f,
        Err(e) => {
            report
                .failed
                .push(("<loader>".to_string(), e.to_string()));
            return report;
        }
    };
    for fixture in fixtures {
        let observed = runtime.verify(&fixture.envelope, CONFORMANCE_NOW, &fixture.trust_store);
        let diffs = compare(&fixture.expected, &observed);
        let qualified = fixture.qualified_name();
        if diffs.is_empty() {
            report.passed.push(qualified);
        } else {
            let mut message = format!("path: {}\n", fixture.envelope_path.display());
            for line in diffs {
                message.push_str(&line);
                message.push('\n');
            }
            // Trim the trailing newline so `print_summary`'s
            // `for line in diff.lines()` does not emit a phantom
            // empty tail line.
            let trimmed = message.trim_end_matches('\n').to_string();
            report.failed.push((qualified, trimmed));
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observed::{ConformanceOutcome, OutcomeKind};
    use crate::TrustStoreSnapshot;

    struct ConstantRuntime(ConformanceOutcome);
    impl ConformanceRuntime for ConstantRuntime {
        fn verify(
            &self,
            _envelope: &[u8],
            _now: i64,
            _trust_store: &TrustStoreSnapshot,
        ) -> ConformanceOutcome {
            self.0.clone()
        }
    }

    #[test]
    fn all_passed_is_true_when_failed_empty() {
        let report = SuiteReport {
            passed: vec!["a".into()],
            failed: vec![],
        };
        assert!(report.all_passed());
        assert_eq!(report.total(), 1);
    }

    #[test]
    fn missing_fixtures_dir_records_loader_row() {
        let runtime = ConstantRuntime(ConformanceOutcome {
            outcome: OutcomeKind::Verification {
                decision: "Allow".into(),
                trusted_signature_count: 0,
                verified_signature_count: 0,
            },
            signatures: vec![],
            grants: vec![],
            produced_attributes: vec![],

            explanations: vec![],
            delegations: vec![],
        });
        let report = run_suite(&runtime, Path::new("/definitely/does/not/exist"));
        assert!(!report.all_passed());
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].0, "<loader>");
    }
}
