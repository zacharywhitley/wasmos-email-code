//! Row-level read helpers for the `chronos_executions` table.
//!
//! Kept adjacent to the `ChronosStore` impl but factored out so the
//! query text and the row-decoding shape live together.

use sqlite_component_core::db::{Connection, StepResult, Value as SqliteValue};
use uuid::Uuid;

use super::convert::{from_blob, ns_to_dt};
use super::error::convert_err;
use super::row::{parse_execution_state, read_i64, read_i64_opt, read_text};
use crate::types::{Execution, ExecutionId, ExecutionResult, SchedulerError};

pub(super) fn read_execution(
    conn: &Connection,
    id: ExecutionId,
) -> Result<Option<Execution>, SchedulerError> {
    let mut stmt = conn
        .prepare(
            "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                    started_at, completed_at, next_attempt_at, result_payload
             FROM chronos_executions WHERE execution_id = ?1",
        )
        .map_err(convert_err)?;
    stmt.bind_text_ref(1, &id.to_string())
        .map_err(convert_err)?;
    match stmt.step().map_err(convert_err)? {
        StepResult::Done => Ok(None),
        StepResult::Row => Ok(Some(read_execution_row(&stmt)?)),
    }
}

pub(super) fn read_execution_row(
    stmt: &sqlite_component_core::db::Statement<'_>,
) -> Result<Execution, SchedulerError> {
    let id_str = read_text(stmt.column_value(0))?;
    let id = Uuid::parse_str(&id_str)
        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
    let occ_id_str = read_text(stmt.column_value(1))?;
    let occurrence_id = Uuid::parse_str(&occ_id_str)
        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
    let job_id_str = read_text(stmt.column_value(2))?;
    let job_id = Uuid::parse_str(&job_id_str)
        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
    let state = parse_execution_state(&read_text(stmt.column_value(3))?)?;
    let attempt_count = u32::try_from(read_i64(stmt.column_value(4))?).unwrap_or(0);
    let started_at = read_i64_opt(stmt.column_value(5))?.map(ns_to_dt);
    let completed_at = read_i64_opt(stmt.column_value(6))?.map(ns_to_dt);
    let next_attempt_at = read_i64_opt(stmt.column_value(7))?.map(ns_to_dt);
    let result = match stmt.column_value(8) {
        SqliteValue::Null => None,
        SqliteValue::Blob(b) => Some(from_blob::<ExecutionResult>(&b)?),
        other => {
            return Err(SchedulerError::InternalError(format!(
                "expected nullable BLOB for result_payload, got {other:?}"
            )));
        }
    };
    Ok(Execution {
        id,
        occurrence_id,
        job_id,
        state,
        attempt_count,
        assigned_worker: None,
        claim_id: None,
        started_at,
        completed_at,
        next_attempt_at,
        result,
    })
}
