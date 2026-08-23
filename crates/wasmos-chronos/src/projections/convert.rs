//! Pure Row/Value conversion helpers shared across the `scan_*`
//! functions. No store, no authority, no filter parsing — just typed
//! `Datetime` / state-enum / result-enum → [`Value`] plumbing.

use wasmos_sql_types::value::Value;

use crate::types::{Datetime, ExecutionResult, ExecutionState, OccurrenceState};

pub(super) fn dt_to_int_value(dt: Datetime) -> Value {
    let ns = dt
        .seconds
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(dt.nanoseconds));
    Value::S64(ns)
}

/// Kebab-case string matching the [`OccurrenceState`] serde
/// representation.
pub(super) fn occurrence_state_str(s: OccurrenceState) -> &'static str {
    match s {
        OccurrenceState::Pending => "pending",
        OccurrenceState::Eligible => "eligible",
        OccurrenceState::Claimed => "claimed",
        OccurrenceState::Running => "running",
        OccurrenceState::RetryWait => "retry-wait",
        OccurrenceState::Succeeded => "succeeded",
        OccurrenceState::Failed => "failed",
        OccurrenceState::Skipped => "skipped",
        OccurrenceState::Cancelled => "cancelled",
        OccurrenceState::Expired => "expired",
        OccurrenceState::Blocked => "blocked",
    }
}

/// Kebab-case string matching the [`ExecutionState`] serde
/// representation.
pub(super) fn execution_state_str(s: ExecutionState) -> &'static str {
    match s {
        ExecutionState::Pending => "pending",
        ExecutionState::Claimed => "claimed",
        ExecutionState::Running => "running",
        ExecutionState::Succeeded => "succeeded",
        ExecutionState::Failed => "failed",
        ExecutionState::Cancelled => "cancelled",
        ExecutionState::Expired => "expired",
    }
}

/// Discriminant for the terminal-result column. `None` before the
/// execution reaches a terminal state; otherwise `"success"` or
/// `"failure"` matching the [`ExecutionResult`] variant.
pub(super) fn result_kind_value(result: Option<&ExecutionResult>) -> Value {
    match result {
        Some(ExecutionResult::Success(_)) => Value::String("success".into()),
        Some(ExecutionResult::Failure(_)) => Value::String("failure".into()),
        None => Value::Null,
    }
}
