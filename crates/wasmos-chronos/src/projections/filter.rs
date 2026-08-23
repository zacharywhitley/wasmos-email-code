//! WHERE-clause parsing shared across the `scan_*` functions.
//!
//! `parse_filter_clauses` parses the small subset of SQL WHERE
//! syntax the projection surface accepts (`key = 'value'`,
//! `key = <int>`, chained with `AND`). The `parse_*` helpers convert
//! parsed values into the typed store/dispatcher enums the scan
//! functions consume, and `parse_uuid` validates row-identifier
//! values. Every failure path returns
//! [`ProjectionError::UnsupportedFilter`] so operators surface
//! filter-shape mistakes with a single error variant.

use uuid::Uuid;
use wasmos_sql_types::projections::ProjectionError;

use crate::types::{AttemptOutcome, ExecutionState, JobState, OccurrenceState};

/// Parse the supported subset of SQL WHERE clauses:
///
/// - `key = 'value'`
/// - `key='value'`
/// - `key = <integer>` (unquoted non-negative decimal literal)
/// - `key = 'x' AND key = 'y'` (chain of `AND`)
///
/// Case-insensitive on the `AND` keyword; values are single-quoted
/// strings, or bare non-negative decimal integer literals. In both
/// cases the value is returned as an owned `String` — callers that
/// need a typed value (e.g. `u64` for `revision`) parse it themselves.
/// Malformed input yields [`ProjectionError::UnsupportedFilter`].
pub(super) fn parse_filter_clauses(
    filter: &str,
) -> Result<Vec<(String, String)>, ProjectionError> {
    let bytes = filter.as_bytes();
    let mut pos = 0usize;
    let mut clauses = Vec::new();

    loop {
        pos = skip_ws(bytes, pos);
        if pos >= bytes.len() {
            break;
        }

        // Identifier
        let ident_start = pos;
        while pos < bytes.len() {
            let c = bytes[pos];
            if c.is_ascii_alphanumeric() || c == b'_' {
                pos += 1;
            } else {
                break;
            }
        }
        if pos == ident_start {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected identifier at position {ident_start}"
            )));
        }
        let key = filter[ident_start..pos].to_ascii_lowercase();

        pos = skip_ws(bytes, pos);

        // '='
        if pos >= bytes.len() || bytes[pos] != b'=' {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected '=' after '{key}'"
            )));
        }
        pos += 1;
        pos = skip_ws(bytes, pos);

        // Value: quoted string or bare non-negative integer literal.
        let value = if pos < bytes.len() && bytes[pos] == b'\'' {
            pos += 1;
            let value_start = pos;
            while pos < bytes.len() && bytes[pos] != b'\'' {
                pos += 1;
            }
            if pos >= bytes.len() {
                return Err(ProjectionError::UnsupportedFilter(format!(
                    "unterminated quoted string for '{key}'"
                )));
            }
            let v = filter[value_start..pos].to_string();
            pos += 1; // consume closing quote
            v
        } else if pos < bytes.len() && bytes[pos].is_ascii_digit() {
            let value_start = pos;
            while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                pos += 1;
            }
            filter[value_start..pos].to_string()
        } else {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected quoted string or integer literal for '{key}'"
            )));
        };

        clauses.push((key, value));

        pos = skip_ws(bytes, pos);
        if pos >= bytes.len() {
            break;
        }

        // 'AND' (case-insensitive), followed by whitespace or EOI.
        let and_end = pos + 3;
        if and_end > bytes.len() || !filter[pos..and_end].eq_ignore_ascii_case("AND") {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected 'AND' at position {pos}"
            )));
        }
        // Must be followed by whitespace to form a word boundary.
        if and_end < bytes.len() && !bytes[and_end].is_ascii_whitespace() {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected whitespace after 'AND' at position {pos}"
            )));
        }
        pos = and_end;
    }

    Ok(clauses)
}

fn skip_ws(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

pub(super) fn parse_job_state(s: &str) -> Result<JobState, ProjectionError> {
    match s {
        "enabled" => Ok(JobState::Enabled),
        "paused" => Ok(JobState::Paused),
        "blocked" => Ok(JobState::Blocked),
        "exhausted" => Ok(JobState::Exhausted),
        "completed" => Ok(JobState::Completed),
        "failed" => Ok(JobState::Failed),
        "deleted" => Ok(JobState::Deleted),
        other => Err(ProjectionError::UnsupportedFilter(format!(
            "unknown job state '{other}'"
        ))),
    }
}

pub(super) fn parse_occurrence_state(s: &str) -> Result<OccurrenceState, ProjectionError> {
    match s {
        "pending" => Ok(OccurrenceState::Pending),
        "eligible" => Ok(OccurrenceState::Eligible),
        "claimed" => Ok(OccurrenceState::Claimed),
        "running" => Ok(OccurrenceState::Running),
        "retry-wait" => Ok(OccurrenceState::RetryWait),
        "succeeded" => Ok(OccurrenceState::Succeeded),
        "failed" => Ok(OccurrenceState::Failed),
        "skipped" => Ok(OccurrenceState::Skipped),
        "cancelled" => Ok(OccurrenceState::Cancelled),
        "expired" => Ok(OccurrenceState::Expired),
        "blocked" => Ok(OccurrenceState::Blocked),
        other => Err(ProjectionError::UnsupportedFilter(format!(
            "unknown occurrence state '{other}'"
        ))),
    }
}

pub(super) fn parse_execution_state(s: &str) -> Result<ExecutionState, ProjectionError> {
    match s {
        "pending" => Ok(ExecutionState::Pending),
        "claimed" => Ok(ExecutionState::Claimed),
        "running" => Ok(ExecutionState::Running),
        "succeeded" => Ok(ExecutionState::Succeeded),
        "failed" => Ok(ExecutionState::Failed),
        "cancelled" => Ok(ExecutionState::Cancelled),
        "expired" => Ok(ExecutionState::Expired),
        other => Err(ProjectionError::UnsupportedFilter(format!(
            "unknown execution state '{other}'"
        ))),
    }
}

pub(super) fn parse_attempt_outcome(s: &str) -> Result<AttemptOutcome, ProjectionError> {
    match s {
        "success" => Ok(AttemptOutcome::Success),
        "retryable-failure" => Ok(AttemptOutcome::RetryableFailure),
        "permanent-failure" => Ok(AttemptOutcome::PermanentFailure),
        "cancelled" => Ok(AttemptOutcome::Cancelled),
        "timeout" => Ok(AttemptOutcome::Timeout),
        other => Err(ProjectionError::UnsupportedFilter(format!(
            "unknown attempt outcome '{other}'"
        ))),
    }
}

pub(super) fn parse_uuid(s: &str) -> Result<Uuid, ProjectionError> {
    Uuid::parse_str(s).map_err(|e| {
        ProjectionError::UnsupportedFilter(format!("invalid UUID '{s}': {e}"))
    })
}
