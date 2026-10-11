//! [`ValidationReport`] — the container the validator returns.
//!
//! Aggregates every diagnostic across every edge (and every
//! node-level diagnostic surfaced by the component-registry
//! cross-check) into a single value.  Provides convenience
//! predicates for CLI verbs to switch on:
//!
//! - [`ValidationReport::is_clean`] — no diagnostics at all.
//! - [`ValidationReport::has_errors`] — at least one severity
//!   Error diagnostic.  Failing this is the "reject the
//!   pipeline" signal.
//! - [`ValidationReport::has_warnings`] — at least one severity
//!   Warning diagnostic.  Adapter-chain acceptance prompt.

use cognition_pipeline_diagnostics::{Diagnostic, Severity};

/// The validator's output.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ValidationReport {
    /// Every diagnostic emitted, in walk order (nodes first,
    /// then edges in the graph's declaration order).
    pub diagnostics: Vec<Diagnostic>,
}

impl ValidationReport {
    /// Every diagnostic — cheap read-only accessor.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// No diagnostics of any severity.
    pub fn is_clean(&self) -> bool {
        self.diagnostics.is_empty()
    }

    /// At least one severity-Error diagnostic present.
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    /// At least one severity-Warning diagnostic present.
    pub fn has_warnings(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Warning)
    }

    /// Every diagnostic matching a specific severity.
    pub fn by_severity(&self, severity: Severity) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics.iter().filter(move |d| d.severity == severity)
    }

    /// The count of diagnostics at a given severity — for
    /// summary lines like "3 errors, 1 warning."
    pub fn count_by_severity(&self, severity: Severity) -> usize {
        self.by_severity(severity).count()
    }
}
