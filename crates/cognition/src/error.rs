//! [`CognitionError`] — one top-level enum every verb's
//! `.run()` returns.  Chosen shape per roadmap v4 §3 #4
//! decision.

use cognition_pipeline_diagnostics::Diagnostic;
use cognition_pipeline_error::RuntimeError;

/// Every verb's error surface.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CognitionError {
    /// The `.model("...")` string didn't resolve through the
    /// configured [`ModelResolver`](crate::ModelResolver).
    ///
    /// Carries the model name the caller asked for + the
    /// resolver's own message so the developer sees both.
    #[error("model `{name}` not found: {reason}")]
    ModelNotFound {
        /// The model name the caller passed to `.model()`.
        name: String,
        /// The resolver's explanation.
        reason: String,
    },
    /// Runtime execution failed — the underlying wasmos /
    /// native lane surfaced a [`RuntimeError`].
    #[error("runtime failed")]
    RuntimeFailed(#[source] RuntimeError),
    /// Validation rejected the constructed pipeline —
    /// typically a pipeline the verb built internally that
    /// fails the §11-§13 compat engine or one of the §22 /
    /// §25 / §56 / §57 / §65 validator rules.  Carries the
    /// first offending [`Diagnostic`].
    #[error("pipeline validation failed: {}", .0.message)]
    Validation(Diagnostic),
    /// The caller cancelled the operation (stream closed,
    /// session dropped, timeout).
    #[error("cancelled: {reason}")]
    Cancelled {
        /// Free-form reason string.
        reason: String,
    },
    /// A required builder field was missing at `.run()` /
    /// `.session()` time.
    #[error("missing builder field: {field}")]
    MissingField {
        /// The field name that wasn't set.
        field: &'static str,
    },
    /// Verb's delegation target isn't wired yet.  Present
    /// in this initial-skeleton slice; removed as each verb
    /// lands its A.2.x follow-on.
    #[error("verb `{verb}` not yet implemented; see roadmap Track A.2.{sub_track}")]
    NotImplemented {
        /// Verb name (e.g. `"classify"`).
        verb: &'static str,
        /// Roadmap sub-track number (e.g. `1` for `classify`).
        sub_track: u8,
    },
    /// Escape hatch for verb-specific errors that don't yet
    /// fit a variant.
    #[error("{0}")]
    Custom(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_not_found_displays_name_and_reason() {
        let e = CognitionError::ModelNotFound {
            name: "vit-base".into(),
            reason: "not in registry".into(),
        };
        let s = format!("{e}");
        assert!(s.contains("vit-base"));
        assert!(s.contains("not in registry"));
    }

    #[test]
    fn not_implemented_names_verb_and_subtrack() {
        let e = CognitionError::NotImplemented {
            verb: "classify",
            sub_track: 1,
        };
        let s = format!("{e}");
        assert!(s.contains("classify"));
        assert!(s.contains("A.2.1"));
    }

    #[test]
    fn missing_field_names_field() {
        let e = CognitionError::MissingField { field: "model" };
        assert!(format!("{e}").contains("model"));
    }

    #[test]
    fn error_boxable_as_std_error() {
        let e: Box<dyn std::error::Error> =
            Box::new(CognitionError::Custom("boom".into()));
        assert_eq!(format!("{e}"), "boom");
    }
}
