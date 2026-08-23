//! Row / column read helpers for the Chronos SQLite backend.
//!
//! Two categories:
//!
//! - Typed column extractors ([`read_text`], [`read_i64`],
//!   [`read_i64_opt`], [`read_blob`]) that unwrap a [`SqliteValue`]
//!   into a Rust type and produce a well-typed [`SchedulerError`] on
//!   shape mismatch.
//! - String <-> enum converters for the `state` columns
//!   ([`parse_job_state`], [`parse_occurrence_state`],
//!   [`occurrence_state_str`], [`parse_execution_state`],
//!   [`execution_state_str`]).

use sqlite_component_core::db::Value as SqliteValue;

use crate::types::{ExecutionState, JobState, OccurrenceState, SchedulerError};

pub(super) fn read_text(v: SqliteValue) -> Result<String, SchedulerError> {
    match v {
        SqliteValue::Text(s) => Ok(s),
        other => Err(SchedulerError::InternalError(format!(
            "expected TEXT column, got {other:?}"
        ))),
    }
}

pub(super) fn read_i64(v: SqliteValue) -> Result<i64, SchedulerError> {
    match v {
        SqliteValue::Integer(i) => Ok(i),
        other => Err(SchedulerError::InternalError(format!(
            "expected INTEGER column, got {other:?}"
        ))),
    }
}

pub(super) fn read_i64_opt(v: SqliteValue) -> Result<Option<i64>, SchedulerError> {
    match v {
        SqliteValue::Null => Ok(None),
        SqliteValue::Integer(i) => Ok(Some(i)),
        other => Err(SchedulerError::InternalError(format!(
            "expected nullable INTEGER, got {other:?}"
        ))),
    }
}

pub(super) fn read_blob(v: SqliteValue) -> Result<Vec<u8>, SchedulerError> {
    match v {
        SqliteValue::Blob(b) => Ok(b),
        other => Err(SchedulerError::InternalError(format!(
            "expected BLOB column, got {other:?}"
        ))),
    }
}

pub(super) fn parse_job_state(s: &str) -> Result<JobState, SchedulerError> {
    match s {
        "enabled" => Ok(JobState::Enabled),
        "paused" => Ok(JobState::Paused),
        "blocked" => Ok(JobState::Blocked),
        "exhausted" => Ok(JobState::Exhausted),
        "completed" => Ok(JobState::Completed),
        "failed" => Ok(JobState::Failed),
        "deleted" => Ok(JobState::Deleted),
        _ => Err(SchedulerError::InternalError(format!(
            "unknown job state '{s}'"
        ))),
    }
}

pub(super) fn parse_occurrence_state(s: &str) -> Result<OccurrenceState, SchedulerError> {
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
        _ => Err(SchedulerError::InternalError(format!(
            "unknown occurrence state '{s}'"
        ))),
    }
}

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

pub(super) fn parse_execution_state(s: &str) -> Result<ExecutionState, SchedulerError> {
    match s {
        "pending" => Ok(ExecutionState::Pending),
        "claimed" => Ok(ExecutionState::Claimed),
        "running" => Ok(ExecutionState::Running),
        "succeeded" => Ok(ExecutionState::Succeeded),
        "failed" => Ok(ExecutionState::Failed),
        "cancelled" => Ok(ExecutionState::Cancelled),
        "expired" => Ok(ExecutionState::Expired),
        _ => Err(SchedulerError::InternalError(format!(
            "unknown execution state '{s}'"
        ))),
    }
}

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
