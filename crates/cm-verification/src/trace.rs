//! Canonical trace schema.
//!
//! A trace is a tool-independent, versioned, serde-serializable
//! sequence of abstract operations that can be replayed against the
//! Rust implementation. The format is deliberately boring JSON — no
//! external schema registry, no bytecode, no tagged binary variant.
//!
//! The schema version is `1`. Future bumps are additive-only inside
//! a major; a breaking change bumps the major and requires an
//! explicit converter.
//!
//! Two origins for a trace:
//!
//! - **Hand-authored** — written under `fixtures/hand-authored/`. The
//!   author chose the scenario; this is a regression anchor.
//! - **Checker-emitted** — produced from a TLC counterexample. The
//!   trace adapter in `src/replay.rs` resolves the abstract model
//!   identifiers (r0, h0, c0, …) against concrete runtime values.
//!
//! Both share the same schema. A fixture does not carry its origin;
//! the containing directory is the only distinction we keep.

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

/// A full canonical trace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanonicalTrace {
    /// Schema version (currently always 1).
    pub schema_version: u32,
    /// The contract id this trace belongs to (`cm.resource-lifecycle`, …).
    pub model: String,
    /// Model version this trace was authored or extracted against.
    pub model_version: u32,
    /// Configuration name (small, medium, stress), or `"ad-hoc"` for
    /// hand-authored fixtures.
    pub configuration: String,
    /// How this trace terminates when the model checker emitted it.
    /// Hand-authored traces use [`TraceResult::Scenario`].
    pub result: TraceResult,
    /// The property that was violated when `result = Counterexample`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub violated_property: Option<String>,
    /// The step sequence.
    pub steps: Vec<TraceStep>,
}

/// What kind of trace this is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceResult {
    /// Checker-extracted counterexample.
    Counterexample,
    /// Model-generated valid behavior.
    Valid,
    /// Hand-authored scenario (positive or negative).
    Scenario,
}

/// One abstract operation in a trace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceStep {
    /// Zero-based position in the trace.
    pub index: u32,
    /// Operation name as the model defines it (`CreateResource`,
    /// `TransferOwnership`, `BorrowResource`, …).
    pub operation: String,
    /// Named abstract arguments. Values are abstract model identities
    /// (e.g. `"r0"`, `"c1"`, `"h2"`) or primitive literals.
    pub arguments: BTreeMap<String, serde_json::Value>,
    /// For negative scenarios: what the replay adapter should
    /// observe. `None` means "any success"; an explicit
    /// [`ExpectedOutcome::Rejected`] means the implementation must
    /// surface a specific trap kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<ExpectedOutcome>,
}

/// Expected observation for a step, written by the trace author or
/// extracted from the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExpectedOutcome {
    /// Operation must succeed.
    Succeeded,
    /// Operation must be rejected with a specific trap kind. The
    /// trap kind corresponds to a `ResourceError` variant for the
    /// resource contract, extensible per domain.
    Rejected {
        /// Trap-kind label (`StaleHandle`, `WrongOwner`, …).
        trap: String,
    },
}

/// Load a canonical trace from a JSON file.
///
/// # Errors
///
/// Returns [`TraceError::Io`] on file-read failure and
/// [`TraceError::Parse`] on JSON parse failure. Schema-version
/// mismatch returns [`TraceError::UnknownSchemaVersion`].
pub fn load(path: &Path) -> Result<CanonicalTrace, TraceError> {
    let text = std::fs::read_to_string(path).map_err(|e| TraceError::Io {
        path: path.to_path_buf(),
        source: e,
    })?;
    let trace: CanonicalTrace = serde_json::from_str(&text).map_err(|e| TraceError::Parse {
        path: path.to_path_buf(),
        source: e,
    })?;
    if trace.schema_version != 1 {
        return Err(TraceError::UnknownSchemaVersion {
            found: trace.schema_version,
            path: path.to_path_buf(),
        });
    }
    // Steps must be contiguously indexed from 0.
    for (i, step) in trace.steps.iter().enumerate() {
        if step.index as usize != i {
            return Err(TraceError::NonContiguousIndex {
                path: path.to_path_buf(),
                expected: i as u32,
                found: step.index,
            });
        }
    }
    // A counterexample must name the violated property; the inverse
    // (a non-counterexample must NOT) is enforced too so humans
    // writing fixtures don't paste an irrelevant property label.
    match (&trace.result, &trace.violated_property) {
        (TraceResult::Counterexample, None) => {
            return Err(TraceError::MissingViolatedProperty {
                path: path.to_path_buf(),
            });
        }
        (TraceResult::Valid | TraceResult::Scenario, Some(_)) => {
            return Err(TraceError::StrayViolatedProperty {
                path: path.to_path_buf(),
            });
        }
        _ => {}
    }
    Ok(trace)
}

/// Trace-loading errors.
#[derive(Debug, thiserror::Error)]
pub enum TraceError {
    /// IO failure reading the file.
    #[error("io error on {path}: {source}")]
    Io {
        /// Path we failed to read.
        path: std::path::PathBuf,
        /// Underlying IO error.
        #[source]
        source: std::io::Error,
    },
    /// JSON parse failure.
    #[error("json parse error in {path}: {source}")]
    Parse {
        /// Trace file path.
        path: std::path::PathBuf,
        /// Underlying serde_json error.
        #[source]
        source: serde_json::Error,
    },
    /// Trace declared a schema_version this build doesn't understand.
    #[error("unknown trace schema_version {found} in {path}")]
    UnknownSchemaVersion {
        /// Version we found.
        found: u32,
        /// Trace file path.
        path: std::path::PathBuf,
    },
    /// Step indices are not 0,1,2,…
    #[error("trace step indices are not contiguous in {path}: expected {expected}, found {found}")]
    NonContiguousIndex {
        /// Trace file path.
        path: std::path::PathBuf,
        /// Expected index.
        expected: u32,
        /// Found index.
        found: u32,
    },
    /// `Counterexample` result but no `violated_property`.
    #[error("counterexample trace in {path} is missing `violated_property`")]
    MissingViolatedProperty {
        /// Trace file path.
        path: std::path::PathBuf,
    },
    /// Non-counterexample result with a stray `violated_property`.
    #[error("non-counterexample trace in {path} must not set `violated_property`")]
    StrayViolatedProperty {
        /// Trace file path.
        path: std::path::PathBuf,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let t = CanonicalTrace {
            schema_version: 1,
            model: "cm.resource-lifecycle".to_string(),
            model_version: 1,
            configuration: "ad-hoc".to_string(),
            result: TraceResult::Scenario,
            violated_property: None,
            steps: vec![TraceStep {
                index: 0,
                operation: "CreateResource".to_string(),
                arguments: BTreeMap::from([
                    ("resource".to_string(), serde_json::json!("r0")),
                    ("component".to_string(), serde_json::json!("c0")),
                    ("handle".to_string(), serde_json::json!("h0")),
                ]),
                expected: Some(ExpectedOutcome::Succeeded),
            }],
        };
        let json = serde_json::to_string(&t).unwrap();
        let back: CanonicalTrace = serde_json::from_str(&json).unwrap();
        assert_eq!(back.steps.len(), 1);
        assert_eq!(back.steps[0].operation, "CreateResource");
    }

    #[test]
    fn load_rejects_noncontiguous_indices() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let bad = r#"{
            "schema_version": 1,
            "model": "cm.resource-lifecycle",
            "model_version": 1,
            "configuration": "ad-hoc",
            "result": "scenario",
            "steps": [
              {"index": 0, "operation": "A", "arguments": {}},
              {"index": 2, "operation": "B", "arguments": {}}
            ]
        }"#;
        std::fs::write(tmp.path(), bad).unwrap();
        let err = load(tmp.path()).unwrap_err();
        assert!(
            matches!(err, TraceError::NonContiguousIndex { .. }),
            "err: {err:?}"
        );
    }

    #[test]
    fn load_rejects_counterexample_without_violated_property() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let bad = r#"{
            "schema_version": 1,
            "model": "cm.resource-lifecycle",
            "model_version": 1,
            "configuration": "small",
            "result": "counterexample",
            "steps": []
        }"#;
        std::fs::write(tmp.path(), bad).unwrap();
        let err = load(tmp.path()).unwrap_err();
        assert!(
            matches!(err, TraceError::MissingViolatedProperty { .. }),
            "err: {err:?}"
        );
    }
}
