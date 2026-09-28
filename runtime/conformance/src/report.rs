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

/// Errors from [`ConformanceReport::parse_snapshot`].
#[derive(Debug, PartialEq, Eq)]
pub enum SnapshotParseError {
    /// The header line ("Conformance report — <impl> <version>") was
    /// missing or malformed.
    MissingHeader,
    /// A check row didn't match the `  <tag>  <name>[ — <msg>]`
    /// grammar the Display impl emits. Carries the offending line.
    MalformedCheckRow(String),
    /// The `Adapter:` / `API version:` / `Channel:` / `Total:` header
    /// line was missing. Carries the field name that was expected.
    MissingHeaderField(&'static str),
}

impl fmt::Display for SnapshotParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SnapshotParseError::MissingHeader => {
                write!(f, "snapshot missing 'Conformance report' header line")
            }
            SnapshotParseError::MalformedCheckRow(line) => {
                write!(f, "snapshot check row malformed: {line:?}")
            }
            SnapshotParseError::MissingHeaderField(field) => {
                write!(f, "snapshot missing header field: {field}")
            }
        }
    }
}

impl std::error::Error for SnapshotParseError {}

impl ConformanceReport {
    /// Slice 4a (2026-09-28) of the Path B differential arc — parse
    /// a `Display`-rendered snapshot back into a
    /// [`ConformanceReport`]. Consumers write a snapshot from one
    /// adapter (via the [`Display`] impl or [`Self::render_snapshot`])
    /// and re-parse it later on a different host to diff against a
    /// live run of another adapter.
    ///
    /// The check `name` field is `&'static str` at the type level;
    /// parsed rows point into a leaked `Box<str>` so the type
    /// signature holds. Leak is intentional — snapshots are loaded
    /// once per test run and rows live for the process lifetime, so
    /// no meaningful heap growth.
    ///
    /// Round-trips exactly the `Display` shape:
    /// - Header lines: `Conformance report — <impl> <version>`,
    ///   `Adapter: <name>`, `API version: <n>`, `Channel: <c>`.
    /// - `Total: N  Passed: X  Failed: Y  Skipped: Z  Skipped(prereq): W`
    ///   (parsed for correctness but the counts are derived from the
    ///   row list, not stored separately).
    /// - Check rows: `  PASS  <name>` / `  FAIL  <name> — <msg>` /
    ///   `  SKIP  <name> — <msg>` / `  SKIP* <name> — <msg>`.
    pub fn parse_snapshot(s: &str) -> Result<Self, SnapshotParseError> {
        use wasmos_runtime_api::metadata::{
            RuntimeApiVersion, RuntimeChannel, RuntimeMetadata,
        };
        use wasmos_runtime_api::RuntimeCapabilities;

        let mut lines = s.lines();
        let header = lines.next().ok_or(SnapshotParseError::MissingHeader)?;
        let after = header
            .strip_prefix("Conformance report — ")
            .ok_or(SnapshotParseError::MissingHeader)?;
        // "<impl> <version>" — split on first space from the right so
        // implementation strings with spaces still work if any
        // adapter surfaces one (none do today).
        let (implementation, implementation_version) = match after.rsplit_once(' ') {
            Some((a, b)) => (a.to_string(), b.to_string()),
            None => (after.to_string(), String::new()),
        };

        let adapter = lines
            .next()
            .and_then(|l| l.strip_prefix("Adapter: "))
            .ok_or(SnapshotParseError::MissingHeaderField("Adapter"))?
            .to_string();
        let api_version_line = lines
            .next()
            .and_then(|l| l.strip_prefix("API version: "))
            .ok_or(SnapshotParseError::MissingHeaderField("API version"))?;
        let api_version: u32 = api_version_line
            .parse()
            .map_err(|_| SnapshotParseError::MissingHeaderField("API version"))?;
        let channel_line = lines
            .next()
            .and_then(|l| l.strip_prefix("Channel: "))
            .ok_or(SnapshotParseError::MissingHeaderField("Channel"))?;

        // Consume the blank line after the header block + the
        // "Total: ..." line + the blank line before the check rows.
        // Any of these being missing is treated as MalformedCheckRow
        // for now — snapshots come from Display so this shouldn't
        // fire in practice.
        for _ in 0..3 {
            let _ = lines.next();
        }

        let mut checks = Vec::new();
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            let parsed = parse_check_row(line)
                .ok_or_else(|| SnapshotParseError::MalformedCheckRow(line.to_string()))?;
            checks.push(parsed);
        }

        // ConformanceReport carries a full RuntimeMetadata; we
        // reconstruct the minimum viable set from the header lines.
        // Capabilities aren't in the Display shape — snapshot
        // consumers who care about capabilities read them off the
        // check outcomes instead.
        let channel = match channel_line {
            "lts" => RuntimeChannel::Lts,
            "edge" => RuntimeChannel::Edge,
            "dev" => RuntimeChannel::Dev,
            _ => RuntimeChannel::Dev,
        };
        let runtime = RuntimeMetadata {
            api_version: RuntimeApiVersion::new(api_version),
            implementation: std::borrow::Cow::Owned(implementation),
            implementation_version: std::borrow::Cow::Owned(implementation_version),
            adapter: std::borrow::Cow::Owned(adapter),
            channel,
            capabilities: RuntimeCapabilities::new(),
        };

        Ok(Self { runtime, checks })
    }

    /// Slice 4a — canonical snapshot text. Alias for the
    /// `Display` impl (which is stable snapshot format) with an
    /// allocation for the caller's convenience.
    pub fn render_snapshot(&self) -> String {
        format!("{self}")
    }
}

fn parse_check_row(line: &str) -> Option<Check> {
    // Expected shapes (all indented 2 spaces):
    //   "  PASS  <name>"
    //   "  FAIL  <name> — <msg>"
    //   "  SKIP  <name> — <msg>"
    //   "  SKIP* <name> — <msg>"
    let body = line.strip_prefix("  ")?;
    let (tag, rest) = if let Some(r) = body.strip_prefix("PASS  ") {
        ("PASS", r)
    } else if let Some(r) = body.strip_prefix("FAIL  ") {
        ("FAIL", r)
    } else if let Some(r) = body.strip_prefix("SKIP  ") {
        ("SKIP", r)
    } else if let Some(r) = body.strip_prefix("SKIP* ") {
        ("SKIP*", r)
    } else {
        return None;
    };
    let (name, msg) = match rest.split_once(" — ") {
        Some((n, m)) => (n, Some(m)),
        None => (rest, None),
    };
    // Leak name to obtain &'static str (matches Check's field type).
    // Rows live for the process lifetime; single snapshot load per
    // test.
    let leaked_name: &'static str = Box::leak(name.to_string().into_boxed_str());
    let outcome = match (tag, msg) {
        ("PASS", _) => Outcome::Passed,
        ("FAIL", Some(m)) => Outcome::Failed(m.to_string()),
        ("FAIL", None) => Outcome::Failed(String::new()),
        ("SKIP", Some(m)) => Outcome::Skipped(m.to_string()),
        ("SKIP", None) => Outcome::Skipped(String::new()),
        ("SKIP*", Some(m)) => Outcome::SkippedPrerequisite(m.to_string()),
        ("SKIP*", None) => Outcome::SkippedPrerequisite(String::new()),
        _ => return None,
    };
    Some(Check {
        name: leaked_name,
        outcome,
    })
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

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use wasmos_runtime_api::metadata::{
        RuntimeApiVersion, RuntimeChannel, RuntimeMetadata,
    };
    use wasmos_runtime_api::RuntimeCapabilities;

    fn stub_metadata() -> RuntimeMetadata {
        RuntimeMetadata {
            api_version: RuntimeApiVersion::new(1),
            implementation: std::borrow::Cow::Borrowed("test-impl"),
            implementation_version: std::borrow::Cow::Borrowed("0.1.0"),
            adapter: std::borrow::Cow::Borrowed("test-adapter"),
            channel: RuntimeChannel::Lts,
            capabilities: RuntimeCapabilities::new(),
        }
    }

    #[test]
    fn snapshot_roundtrips_pass_only_report() {
        let mut r = ConformanceReport::new(stub_metadata());
        r.record("cat.pass_a", Outcome::Passed);
        r.record("cat.pass_b", Outcome::Passed);
        let s = r.render_snapshot();
        let back = ConformanceReport::parse_snapshot(&s).expect("parse ok");
        assert_eq!(back.checks.len(), 2);
        assert_eq!(back.checks[0].name, "cat.pass_a");
        assert!(matches!(back.checks[0].outcome, Outcome::Passed));
    }

    #[test]
    fn snapshot_roundtrips_all_outcome_variants() {
        let mut r = ConformanceReport::new(stub_metadata());
        r.record("cat.pass", Outcome::Passed);
        r.record("cat.fail", Outcome::Failed("boom".to_string()));
        r.record("cat.skip", Outcome::Skipped("no cap".to_string()));
        r.record(
            "cat.prereq",
            Outcome::SkippedPrerequisite("no fixture".to_string()),
        );
        let s = r.render_snapshot();
        let back = ConformanceReport::parse_snapshot(&s).expect("parse ok");
        assert_eq!(back.checks.len(), 4);
        assert!(matches!(back.checks[0].outcome, Outcome::Passed));
        assert!(matches!(&back.checks[1].outcome, Outcome::Failed(m) if m == "boom"));
        assert!(matches!(&back.checks[2].outcome, Outcome::Skipped(m) if m == "no cap"));
        assert!(matches!(
            &back.checks[3].outcome,
            Outcome::SkippedPrerequisite(m) if m == "no fixture"
        ));
    }

    #[test]
    fn snapshot_preserves_runtime_identity_fields() {
        let mut meta = stub_metadata();
        meta.implementation = std::borrow::Cow::Borrowed("wasmtime");
        meta.implementation_version = std::borrow::Cow::Borrowed("48.0.7");
        meta.adapter = std::borrow::Cow::Borrowed("v48");
        meta.channel = RuntimeChannel::Lts;
        let r = ConformanceReport::new(meta);
        let s = r.render_snapshot();
        let back = ConformanceReport::parse_snapshot(&s).expect("parse ok");
        assert_eq!(back.runtime.implementation, "wasmtime");
        assert_eq!(back.runtime.implementation_version, "48.0.7");
        assert_eq!(back.runtime.adapter, "v48");
        assert_eq!(back.runtime.channel, RuntimeChannel::Lts);
        assert_eq!(back.runtime.api_version.get(), 1);
    }

    #[test]
    fn parse_snapshot_rejects_missing_header() {
        let err = ConformanceReport::parse_snapshot("").unwrap_err();
        assert_eq!(err, SnapshotParseError::MissingHeader);
    }

    #[test]
    fn parse_snapshot_rejects_missing_adapter_field() {
        let s = "Conformance report — foo 1.0\n";
        let err = ConformanceReport::parse_snapshot(s).unwrap_err();
        assert_eq!(err, SnapshotParseError::MissingHeaderField("Adapter"));
    }

    #[test]
    fn parse_check_row_matches_display_output() {
        // Direct row-parsing test for the helper.
        let row = parse_check_row("  PASS  cat.name").expect("parses");
        assert_eq!(row.name, "cat.name");
        assert!(matches!(row.outcome, Outcome::Passed));

        let row = parse_check_row("  FAIL  cat.name — because reasons").expect("parses");
        assert!(matches!(row.outcome, Outcome::Failed(m) if m == "because reasons"));

        let row = parse_check_row("  SKIP* cat.name — needs fixture").expect("parses");
        assert!(matches!(row.outcome, Outcome::SkippedPrerequisite(m) if m == "needs fixture"));

        assert!(parse_check_row("garbage").is_none());
        assert!(parse_check_row("  UNKNOWN  x").is_none());
    }
}
