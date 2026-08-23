//! Row-level insert / read / projection helpers for the `chronos_jobs`
//! and `chronos_job_revisions` tables.
//!
//! Kept adjacent to the `ChronosStore` impl but factored out so the
//! long INSERT/SELECT statements live next to the row-shape logic.

use sqlite_component_core::db::{Connection, StepResult, Value as SqliteValue};

use super::convert::{dt_to_ns, from_blob, ns_to_dt, to_blob};
use super::error::convert_err;
use super::row::{parse_job_state, read_blob, read_i64, read_i64_opt, read_text};
use crate::types::{Job, JobId, JobPolicies, JobSpec, JobState, JobSummary, SchedulerError};

pub(super) fn insert_job(conn: &Connection, job: &Job) -> Result<(), SchedulerError> {
    let mut stmt = conn
        .prepare(
            "INSERT INTO chronos_jobs
              (job_id, namespace, name, revision, state,
               schedule_payload, target_payload, identity_payload,
               policy_payload, placement_payload, metadata_payload,
               created_at, created_by_payload,
               updated_at, updated_by_payload,
               next_fire_at)
             VALUES (?1, ?2, ?3, ?4, ?5,
                     ?6, ?7, ?8, ?9, ?10, ?11,
                     ?12, ?13, ?14, ?15, ?16)",
        )
        .map_err(convert_err)?;
    let id_str = job.id.to_string();
    let state_str = job.state.to_string();
    let schedule = to_blob(&job.schedule)?;
    let target = to_blob(&job.target)?;
    let identity = to_blob(&job.identity)?;
    let policy = to_blob(&job.policies)?;
    let placement = to_blob(&job.placement)?;
    let metadata = to_blob(&job.metadata)?;
    let created_by = to_blob(&job.created_by)?;
    let updated_by = to_blob(&job.updated_by)?;
    stmt.bind_text_ref(1, &id_str).map_err(convert_err)?;
    stmt.bind_text_ref(2, &job.namespace).map_err(convert_err)?;
    stmt.bind_text_ref(3, &job.name).map_err(convert_err)?;
    stmt.bind(4, &SqliteValue::Integer(job.revision as i64))
        .map_err(convert_err)?;
    stmt.bind_text_ref(5, &state_str).map_err(convert_err)?;
    stmt.bind_blob_ref(6, &schedule).map_err(convert_err)?;
    stmt.bind_blob_ref(7, &target).map_err(convert_err)?;
    stmt.bind_blob_ref(8, &identity).map_err(convert_err)?;
    stmt.bind_blob_ref(9, &policy).map_err(convert_err)?;
    stmt.bind_blob_ref(10, &placement).map_err(convert_err)?;
    stmt.bind_blob_ref(11, &metadata).map_err(convert_err)?;
    stmt.bind(12, &SqliteValue::Integer(dt_to_ns(job.created_at)))
        .map_err(convert_err)?;
    stmt.bind_blob_ref(13, &created_by).map_err(convert_err)?;
    stmt.bind(14, &SqliteValue::Integer(dt_to_ns(job.updated_at)))
        .map_err(convert_err)?;
    stmt.bind_blob_ref(15, &updated_by).map_err(convert_err)?;
    match job.next_fire_at {
        Some(dt) => stmt
            .bind(16, &SqliteValue::Integer(dt_to_ns(dt)))
            .map_err(convert_err)?,
        None => stmt.bind(16, &SqliteValue::Null).map_err(convert_err)?,
    }
    match stmt.step().map_err(convert_err)? {
        StepResult::Done => Ok(()),
        StepResult::Row => Err(SchedulerError::InternalError(
            "INSERT unexpectedly returned Row".into(),
        )),
    }
}

pub(super) fn insert_revision(conn: &Connection, job: &Job) -> Result<(), SchedulerError> {
    let mut stmt = conn
        .prepare(
            "INSERT INTO chronos_job_revisions
              (job_id, revision, schedule_payload, target_payload,
               identity_payload, policy_payload, placement_payload,
               effective_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .map_err(convert_err)?;
    let id_str = job.id.to_string();
    let schedule = to_blob(&job.schedule)?;
    let target = to_blob(&job.target)?;
    let identity = to_blob(&job.identity)?;
    let policy = to_blob(&job.policies)?;
    let placement = to_blob(&job.placement)?;
    stmt.bind_text_ref(1, &id_str).map_err(convert_err)?;
    stmt.bind(2, &SqliteValue::Integer(job.revision as i64))
        .map_err(convert_err)?;
    stmt.bind_blob_ref(3, &schedule).map_err(convert_err)?;
    stmt.bind_blob_ref(4, &target).map_err(convert_err)?;
    stmt.bind_blob_ref(5, &identity).map_err(convert_err)?;
    stmt.bind_blob_ref(6, &policy).map_err(convert_err)?;
    stmt.bind_blob_ref(7, &placement).map_err(convert_err)?;
    stmt.bind(8, &SqliteValue::Integer(dt_to_ns(job.updated_at)))
        .map_err(convert_err)?;
    match stmt.step().map_err(convert_err)? {
        StepResult::Done => Ok(()),
        StepResult::Row => Err(SchedulerError::InternalError(
            "revision INSERT returned Row".into(),
        )),
    }
}

pub(super) fn read_job(conn: &Connection, id: JobId) -> Result<Option<Job>, SchedulerError> {
    let mut stmt = conn
        .prepare(
            "SELECT namespace, name, revision, state,
                    schedule_payload, target_payload, identity_payload,
                    policy_payload, placement_payload, metadata_payload,
                    created_at, created_by_payload,
                    updated_at, updated_by_payload,
                    next_fire_at
             FROM chronos_jobs WHERE job_id = ?1",
        )
        .map_err(convert_err)?;
    let id_str = id.to_string();
    stmt.bind_text_ref(1, &id_str).map_err(convert_err)?;
    match stmt.step().map_err(convert_err)? {
        StepResult::Done => Ok(None),
        StepResult::Row => {
            let namespace = read_text(stmt.column_value(0))?;
            let name = read_text(stmt.column_value(1))?;
            let revision = read_i64(stmt.column_value(2))? as u64;
            let state_str = read_text(stmt.column_value(3))?;
            let state = parse_job_state(&state_str)?;
            let schedule = from_blob(&read_blob(stmt.column_value(4))?)?;
            let target = from_blob(&read_blob(stmt.column_value(5))?)?;
            let identity = from_blob(&read_blob(stmt.column_value(6))?)?;
            let policies: JobPolicies = from_blob(&read_blob(stmt.column_value(7))?)?;
            let placement = from_blob(&read_blob(stmt.column_value(8))?)?;
            let metadata = from_blob(&read_blob(stmt.column_value(9))?)?;
            let created_at = ns_to_dt(read_i64(stmt.column_value(10))?);
            let created_by = from_blob(&read_blob(stmt.column_value(11))?)?;
            let updated_at = ns_to_dt(read_i64(stmt.column_value(12))?);
            let updated_by = from_blob(&read_blob(stmt.column_value(13))?)?;
            let next_fire_at = read_i64_opt(stmt.column_value(14))?.map(ns_to_dt);
            Ok(Some(Job {
                id,
                namespace,
                name,
                revision,
                state,
                schedule,
                target,
                identity,
                policies,
                placement,
                metadata,
                created_at,
                created_by,
                updated_at,
                updated_by,
                next_fire_at,
            }))
        }
    }
}

pub(super) fn build_summary(job: &Job) -> JobSummary {
    JobSummary {
        id: job.id,
        namespace: job.namespace.clone(),
        name: job.name.clone(),
        revision: job.revision,
        state: job.state,
        next_fire_at: job.next_fire_at,
        created_at: job.created_at,
        updated_at: job.updated_at,
    }
}

pub(super) fn build_spec(job: &Job) -> JobSpec {
    JobSpec {
        namespace: job.namespace.clone(),
        name: job.name.clone(),
        schedule: job.schedule.clone(),
        target: job.target.clone(),
        identity: job.identity.clone(),
        policies: job.policies.clone(),
        placement: job.placement.clone(),
        metadata: job.metadata.clone(),
        enabled: matches!(job.state, JobState::Enabled),
    }
}
