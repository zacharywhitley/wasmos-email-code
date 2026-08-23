//! `impl ChronosStore for SqliteStore`.
//!
//! The trait surface. All per-method row work delegates to the sibling
//! helper modules (`convert`, `error`, `execution_ops`, `job_ops`,
//! `row`, `tx`); this file holds only the query orchestration.

use sqlite_component_core::db::{StepResult, Value as SqliteValue};
use uuid::Uuid;

use super::convert::{dt_to_ns, from_blob, ns_to_dt, opt_dt_to_ns, to_blob};
use super::error::convert_err;
use super::execution_ops::{read_execution, read_execution_row};
use super::job_ops::{build_spec, build_summary, insert_job, insert_revision, read_job};
use super::row::{
    execution_state_str, occurrence_state_str, parse_execution_state, parse_job_state,
    parse_occurrence_state, read_blob, read_i64, read_i64_opt, read_text,
};
use super::store::SqliteStore;
use super::tx::Tx;
use crate::store::{ChronosStore, InsertResult, JobPage, JobsFilter, OccurrencePage};
use crate::types::{
    Datetime, Execution, ExecutionId, ExecutionResult, ExecutionState, Job, JobDetail, JobId,
    JobRevision, JobSpec, JobState, JobSummary, Occurrence, OccurrenceId, OccurrenceState,
    OccurrenceSummary, PageInfo, PageRequest, PrincipalRef, SchedulerError,
};

impl ChronosStore for SqliteStore {
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        let id = Uuid::now_v7();
        let job_state = if spec.enabled {
            JobState::Enabled
        } else {
            JobState::Paused
        };
        let job = Job {
            id,
            namespace: spec.namespace,
            name: spec.name,
            revision: 1,
            state: job_state,
            schedule: spec.schedule,
            target: spec.target,
            identity: spec.identity,
            policies: spec.policies,
            placement: spec.placement,
            metadata: spec.metadata,
            created_at: now,
            created_by: created_by.clone(),
            updated_at: now,
            updated_by: created_by,
            next_fire_at: None,
        };
        insert_job(&conn, &job)?;
        insert_revision(&conn, &job)?;
        tx.commit()?;
        Ok(job)
    }

    fn update_job(
        &self,
        id: JobId,
        expected_revision: u64,
        spec: JobSpec,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        let existing = read_job(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        if matches!(
            existing.state,
            JobState::Completed | JobState::Failed | JobState::Deleted
        ) {
            return Err(SchedulerError::Conflict(format!(
                "job {} is in terminal state {} and cannot be updated",
                id, existing.state
            )));
        }
        let new_state = if spec.enabled {
            JobState::Enabled
        } else {
            JobState::Paused
        };
        let new_revision = existing.revision + 1;
        let new_job = Job {
            id,
            namespace: spec.namespace,
            name: spec.name,
            revision: new_revision,
            state: new_state,
            schedule: spec.schedule,
            target: spec.target,
            identity: spec.identity,
            policies: spec.policies,
            placement: spec.placement,
            metadata: spec.metadata,
            created_at: existing.created_at,
            created_by: existing.created_by,
            updated_at: now,
            updated_by,
            next_fire_at: existing.next_fire_at,
        };
        // DELETE + INSERT is simpler than the full UPDATE with 16
        // SET clauses; SQLite handles it just as fast on a small
        // table and the (namespace, name) UNIQUE constraint check
        // happens on the INSERT side.
        let mut del = conn
            .prepare("DELETE FROM chronos_jobs WHERE job_id = ?1")
            .map_err(convert_err)?;
        del.bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        let _ = del.step().map_err(convert_err)?;
        insert_job(&conn, &new_job)?;
        insert_revision(&conn, &new_job)?;
        tx.commit()?;
        Ok(new_job)
    }

    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        let conn = self.lock()?;
        read_job(&conn, id)
    }

    fn get_job_detail(&self, id: JobId) -> Result<Option<JobDetail>, SchedulerError> {
        let conn = self.lock()?;
        let Some(job) = read_job(&conn, id)? else {
            return Ok(None);
        };
        Ok(Some(JobDetail {
            summary: build_summary(&job),
            spec: build_spec(&job),
            blocked_reason: None,
        }))
    }

    fn set_job_state(
        &self,
        id: JobId,
        expected_revision: u64,
        new_state: JobState,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        let existing = read_job(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        let updated = Job {
            state: new_state,
            revision: existing.revision + 1,
            updated_at: now,
            updated_by,
            ..existing
        };
        let mut stmt = conn
            .prepare(
                "UPDATE chronos_jobs
                 SET state = ?1, revision = ?2,
                     updated_at = ?3, updated_by_payload = ?4
                 WHERE job_id = ?5",
            )
            .map_err(convert_err)?;
        let state_str = new_state.to_string();
        let updated_by_blob = to_blob(&updated.updated_by)?;
        let id_str = id.to_string();
        stmt.bind_text_ref(1, &state_str).map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(updated.revision as i64))
            .map_err(convert_err)?;
        stmt.bind(3, &SqliteValue::Integer(dt_to_ns(now)))
            .map_err(convert_err)?;
        stmt.bind_blob_ref(4, &updated_by_blob).map_err(convert_err)?;
        stmt.bind_text_ref(5, &id_str).map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        insert_revision(&conn, &updated)?;
        tx.commit()?;
        Ok(updated)
    }

    fn delete_job(&self, id: JobId, expected_revision: u64) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        let existing = read_job(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        let mut stmt = conn
            .prepare("DELETE FROM chronos_jobs WHERE job_id = ?1")
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        // Revisions + occurrences intentionally retained — retention
        // policy compactor governs their eventual deletion.
        tx.commit()?;
        Ok(())
    }

    fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        let conn = self.lock()?;
        // Simple: pull the whole set matching filter, then page in
        // Rust. Acceptable for S1b2; large-namespace pagination lives
        // in a future optimization when we know the caller shapes.
        let mut sql = String::from(
            "SELECT job_id, namespace, name, revision, state,
                    created_at, updated_at, next_fire_at
             FROM chronos_jobs WHERE 1=1",
        );
        if filter.namespace.is_some() {
            sql.push_str(" AND namespace = ?1");
        }
        if filter.state.is_some() {
            sql.push_str(if filter.namespace.is_some() {
                " AND state = ?2"
            } else {
                " AND state = ?1"
            });
        }
        sql.push_str(" ORDER BY namespace, name");
        let mut stmt = conn.prepare(&sql).map_err(convert_err)?;
        let mut idx = 1;
        if let Some(ns) = &filter.namespace {
            stmt.bind_text_ref(idx, ns).map_err(convert_err)?;
            idx += 1;
        }
        if let Some(state) = filter.state {
            let s = state.to_string();
            stmt.bind_text_ref(idx, &s).map_err(convert_err)?;
        }
        let mut all: Vec<JobSummary> = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                    let namespace = read_text(stmt.column_value(1))?;
                    let name = read_text(stmt.column_value(2))?;
                    let revision = read_i64(stmt.column_value(3))? as u64;
                    let state = parse_job_state(&read_text(stmt.column_value(4))?)?;
                    let created_at = ns_to_dt(read_i64(stmt.column_value(5))?);
                    let updated_at = ns_to_dt(read_i64(stmt.column_value(6))?);
                    let next_fire_at = read_i64_opt(stmt.column_value(7))?.map(ns_to_dt);
                    all.push(JobSummary {
                        id,
                        namespace,
                        name,
                        revision,
                        state,
                        next_fire_at,
                        created_at,
                        updated_at,
                    });
                }
                StepResult::Done => break,
            }
        }
        let page = filter.page.unwrap_or(PageRequest {
            cursor: None,
            limit: 50,
        });
        let start = page
            .cursor
            .as_ref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0);
        let limit = usize::try_from(page.limit).unwrap_or(usize::MAX);
        let end = start.saturating_add(limit).min(all.len());
        let slice = &all[start.min(all.len())..end];
        let next_cursor = if end < all.len() {
            Some(end.to_string())
        } else {
            None
        };
        Ok(JobPage {
            jobs: slice.to_vec(),
            page: PageInfo { next_cursor },
        })
    }

    fn scan_due_jobs(&self, before: Datetime, limit: u32) -> Result<Vec<Job>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT job_id
                 FROM chronos_jobs
                 WHERE state = 'enabled' AND next_fire_at IS NOT NULL
                       AND next_fire_at <= ?1
                 ORDER BY next_fire_at ASC LIMIT ?2",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(dt_to_ns(before)))
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut ids: Vec<JobId> = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                    ids.push(id);
                }
                StepResult::Done => break,
            }
        }
        drop(stmt);
        let mut jobs = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(job) = read_job(&conn, id)? {
                jobs.push(job);
            }
        }
        Ok(jobs)
    }

    fn get_revision(
        &self,
        job_id: JobId,
        revision: u64,
    ) -> Result<Option<JobRevision>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT schedule_payload, target_payload, identity_payload,
                        policy_payload, placement_payload, effective_at
                 FROM chronos_job_revisions
                 WHERE job_id = ?1 AND revision = ?2",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(revision as i64))
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Done => Ok(None),
            StepResult::Row => Ok(Some(JobRevision {
                job_id,
                revision,
                schedule: from_blob(&read_blob(stmt.column_value(0))?)?,
                target: from_blob(&read_blob(stmt.column_value(1))?)?,
                identity: from_blob(&read_blob(stmt.column_value(2))?)?,
                policies: from_blob(&read_blob(stmt.column_value(3))?)?,
                placement: from_blob(&read_blob(stmt.column_value(4))?)?,
                effective_at: ns_to_dt(read_i64(stmt.column_value(5))?),
            })),
        }
    }

    fn materialize_occurrences(
        &self,
        job_id: JobId,
        expected_revision: u64,
        occurrences: Vec<Occurrence>,
        new_next_fire: Option<Datetime>,
    ) -> Result<Vec<InsertResult>, SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        let existing = read_job(&conn, job_id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {job_id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {} (planner cursor stale)",
                job_id, existing.revision, expected_revision
            )));
        }
        let mut results = Vec::with_capacity(occurrences.len());
        for occ in &occurrences {
            let mut stmt = conn
                .prepare(
                    "INSERT OR IGNORE INTO chronos_occurrences
                      (occurrence_id, job_id, job_revision,
                       scheduled_at, eligible_at, deadline_at,
                       state, coalesced_count, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .map_err(convert_err)?;
            let occ_id = occ.id.to_string();
            let job_id_str = occ.job_id.to_string();
            let state_str = occurrence_state_str(occ.state);
            stmt.bind_text_ref(1, &occ_id).map_err(convert_err)?;
            stmt.bind_text_ref(2, &job_id_str).map_err(convert_err)?;
            stmt.bind(3, &SqliteValue::Integer(occ.job_revision as i64))
                .map_err(convert_err)?;
            stmt.bind(4, &SqliteValue::Integer(dt_to_ns(occ.scheduled_at)))
                .map_err(convert_err)?;
            stmt.bind(5, &SqliteValue::Integer(dt_to_ns(occ.eligible_at)))
                .map_err(convert_err)?;
            match occ.deadline_at {
                Some(dt) => stmt
                    .bind(6, &SqliteValue::Integer(dt_to_ns(dt)))
                    .map_err(convert_err)?,
                None => stmt.bind(6, &SqliteValue::Null).map_err(convert_err)?,
            }
            stmt.bind_text_ref(7, state_str).map_err(convert_err)?;
            stmt.bind(8, &SqliteValue::Integer(occ.coalesced_count as i64))
                .map_err(convert_err)?;
            stmt.bind(9, &SqliteValue::Integer(dt_to_ns(occ.created_at)))
                .map_err(convert_err)?;
            let _ = stmt.step().map_err(convert_err)?;
            let inserted = conn.changes() == 1;
            results.push(if inserted {
                InsertResult::Inserted
            } else {
                InsertResult::AlreadyExists
            });
        }
        // Advance the cursor. Do NOT bump revision — same as
        // InMemoryStore semantics.
        let mut stmt = conn
            .prepare("UPDATE chronos_jobs SET next_fire_at = ?1 WHERE job_id = ?2")
            .map_err(convert_err)?;
        match opt_dt_to_ns(new_next_fire) {
            Some(v) => stmt.bind(1, &SqliteValue::Integer(v)).map_err(convert_err)?,
            None => stmt.bind(1, &SqliteValue::Null).map_err(convert_err)?,
        }
        stmt.bind_text_ref(2, &job_id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        tx.commit()?;
        Ok(results)
    }

    fn get_occurrence(&self, id: OccurrenceId) -> Result<Option<Occurrence>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT job_id, job_revision, scheduled_at, eligible_at,
                        deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences WHERE occurrence_id = ?1",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Done => Ok(None),
            StepResult::Row => {
                let job_id_str = read_text(stmt.column_value(0))?;
                let job_id = Uuid::parse_str(&job_id_str)
                    .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                let job_revision = read_i64(stmt.column_value(1))? as u64;
                let scheduled_at = ns_to_dt(read_i64(stmt.column_value(2))?);
                let eligible_at = ns_to_dt(read_i64(stmt.column_value(3))?);
                let deadline_at = read_i64_opt(stmt.column_value(4))?.map(ns_to_dt);
                let state = parse_occurrence_state(&read_text(stmt.column_value(5))?)?;
                let coalesced_count = read_i64(stmt.column_value(6))? as u64;
                let created_at = ns_to_dt(read_i64(stmt.column_value(7))?);
                Ok(Some(Occurrence {
                    id,
                    job_id,
                    job_revision,
                    scheduled_at,
                    eligible_at,
                    deadline_at,
                    state,
                    coalesced_count,
                    created_at,
                }))
            }
        }
    }

    fn list_occurrences(
        &self,
        job_id: JobId,
        page: PageRequest,
    ) -> Result<OccurrencePage, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT occurrence_id, job_revision, scheduled_at, eligible_at,
                        state, coalesced_count
                 FROM chronos_occurrences
                 WHERE job_id = ?1
                 ORDER BY scheduled_at DESC",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        let mut all: Vec<OccurrenceSummary> = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                    let job_revision = read_i64(stmt.column_value(1))? as u64;
                    let scheduled_at = ns_to_dt(read_i64(stmt.column_value(2))?);
                    let eligible_at = ns_to_dt(read_i64(stmt.column_value(3))?);
                    let state = parse_occurrence_state(&read_text(stmt.column_value(4))?)?;
                    let coalesced_count = read_i64(stmt.column_value(5))? as u64;
                    all.push(OccurrenceSummary {
                        id,
                        job_id,
                        job_revision,
                        scheduled_at,
                        eligible_at,
                        state,
                        coalesced_count,
                    });
                }
                StepResult::Done => break,
            }
        }
        let start = page
            .cursor
            .as_ref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0);
        let limit = usize::try_from(page.limit).unwrap_or(usize::MAX);
        let end = start.saturating_add(limit).min(all.len());
        let slice = &all[start.min(all.len())..end];
        let next_cursor = if end < all.len() {
            Some(end.to_string())
        } else {
            None
        };
        Ok(OccurrencePage {
            occurrences: slice.to_vec(),
            page: PageInfo { next_cursor },
        })
    }

    fn set_occurrence_state(
        &self,
        id: OccurrenceId,
        state: OccurrenceState,
    ) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("UPDATE chronos_occurrences SET state = ?1 WHERE occurrence_id = ?2")
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, occurrence_state_str(state))
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        if conn.changes() == 0 {
            return Err(SchedulerError::NotFound(format!("occurrence {id}")));
        }
        Ok(())
    }

    fn coalesce_occurrence(
        &self,
        id: OccurrenceId,
        count_delta: u64,
    ) -> Result<Occurrence, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "UPDATE chronos_occurrences
                 SET coalesced_count = coalesced_count + ?1
                 WHERE occurrence_id = ?2",
            )
            .map_err(convert_err)?;
        // `count_delta` is a `u64` from the domain layer but SQLite
        // integers are signed 64-bit; the realistic operational range
        // (missed firings on one queued occurrence) is far below
        // `i64::MAX`, so a saturating conversion is safe and avoids a
        // spurious InternalError on absurd inputs.
        let delta_i64 = i64::try_from(count_delta).unwrap_or(i64::MAX);
        stmt.bind(1, &SqliteValue::Integer(delta_i64))
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        if conn.changes() == 0 {
            return Err(SchedulerError::NotFound(format!("occurrence {id}")));
        }
        drop(stmt);
        // Read back the updated row. Inlining the SELECT here (rather
        // than releasing + reacquiring the lock via `self.get_occurrence`)
        // keeps the bump + read atomic under the connection mutex.
        let mut read = conn
            .prepare(
                "SELECT job_id, job_revision, scheduled_at, eligible_at,
                        deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences WHERE occurrence_id = ?1",
            )
            .map_err(convert_err)?;
        read.bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        match read.step().map_err(convert_err)? {
            StepResult::Done => Err(SchedulerError::NotFound(format!(
                "occurrence {id} after coalesce"
            ))),
            StepResult::Row => {
                let job_id_str = read_text(read.column_value(0))?;
                let job_id = Uuid::parse_str(&job_id_str)
                    .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                let job_revision = read_i64(read.column_value(1))? as u64;
                let scheduled_at = ns_to_dt(read_i64(read.column_value(2))?);
                let eligible_at = ns_to_dt(read_i64(read.column_value(3))?);
                let deadline_at = read_i64_opt(read.column_value(4))?.map(ns_to_dt);
                let state = parse_occurrence_state(&read_text(read.column_value(5))?)?;
                let coalesced_count = read_i64(read.column_value(6))? as u64;
                let created_at = ns_to_dt(read_i64(read.column_value(7))?);
                Ok(Occurrence {
                    id,
                    job_id,
                    job_revision,
                    scheduled_at,
                    eligible_at,
                    deadline_at,
                    state,
                    coalesced_count,
                    created_at,
                })
            }
        }
    }

    fn scan_eligible_occurrences(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT occurrence_id, job_id, job_revision, scheduled_at,
                        eligible_at, deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences
                 WHERE state = 'pending' AND eligible_at <= ?1
                 ORDER BY eligible_at ASC LIMIT ?2",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(dt_to_ns(before)))
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let occ_id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&occ_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let job_id_str = read_text(stmt.column_value(1))?;
                    let job_id = Uuid::parse_str(&job_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let job_revision = read_i64(stmt.column_value(2))? as u64;
                    let scheduled_at = ns_to_dt(read_i64(stmt.column_value(3))?);
                    let eligible_at = ns_to_dt(read_i64(stmt.column_value(4))?);
                    let deadline_at = read_i64_opt(stmt.column_value(5))?.map(ns_to_dt);
                    let state = parse_occurrence_state(&read_text(stmt.column_value(6))?)?;
                    let coalesced_count = read_i64(stmt.column_value(7))? as u64;
                    let created_at = ns_to_dt(read_i64(stmt.column_value(8))?);
                    out.push(Occurrence {
                        id,
                        job_id,
                        job_revision,
                        scheduled_at,
                        eligible_at,
                        deadline_at,
                        state,
                        coalesced_count,
                        created_at,
                    });
                }
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn create_execution(
        &self,
        occurrence_id: OccurrenceId,
        job_id: JobId,
        attempt_count: u32,
        next_attempt_at: Option<Datetime>,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        let conn = self.lock()?;
        let exec = Execution {
            id: Uuid::now_v7(),
            occurrence_id,
            job_id,
            state: ExecutionState::Pending,
            attempt_count,
            assigned_worker: None,
            claim_id: None,
            started_at: None,
            completed_at: None,
            next_attempt_at,
            result: None,
        };
        let mut stmt = conn
            .prepare(
                "INSERT INTO chronos_executions
                  (execution_id, occurrence_id, job_id, state, attempt_count,
                   started_at, completed_at, next_attempt_at, result_payload,
                   created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, NULL, ?7)",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &exec.id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &occurrence_id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(3, &job_id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(4, execution_state_str(ExecutionState::Pending))
            .map_err(convert_err)?;
        stmt.bind(5, &SqliteValue::Integer(i64::from(attempt_count)))
            .map_err(convert_err)?;
        match next_attempt_at {
            Some(dt) => stmt
                .bind(6, &SqliteValue::Integer(dt_to_ns(dt)))
                .map_err(convert_err)?,
            None => stmt.bind(6, &SqliteValue::Null).map_err(convert_err)?,
        }
        stmt.bind(7, &SqliteValue::Integer(dt_to_ns(now)))
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Done => Ok(exec),
            StepResult::Row => Err(SchedulerError::InternalError(
                "execution INSERT returned Row".into(),
            )),
        }
    }

    fn insert_execution(&self, exec: Execution) -> Result<InsertResult, SchedulerError> {
        // ADR-0015 §S7 accept-path INSERT — the row's `id`,
        // `attempt_count`, and every other field are honoured as
        // supplied so a migrated Execution lands on the destination
        // under the SAME UUID the source assigned. Idempotent on
        // duplicate delivery: a second INSERT with the same
        // `execution_id` PK returns `InsertResult::AlreadyExists`
        // without mutating the existing row.
        //
        // Fields dropped on write (matching `create_execution`'s
        // shape): `assigned_worker` + `claim_id` — the S1 schema does
        // not carry columns for them; `read_execution_row` always
        // rehydrates them as `None`. Per Chronos §S1 both fields are
        // Phase-3/4 concerns and reliably `None` on the source too.
        let conn = self.lock()?;
        // The `created_at` column is required but the `Execution`
        // struct doesn't carry a distinct `created_at`; use
        // `started_at` when set (mid-flight migration) so the row's
        // creation timestamp matches when the source began running,
        // otherwise fall through to `next_attempt_at` (Pending retry)
        // and finally to the epoch. The column is never rehydrated
        // into an `Execution`, so exact fidelity is not load-bearing.
        let created_at = exec
            .started_at
            .or(exec.next_attempt_at)
            .unwrap_or(Datetime::from_unix_secs(0));
        let mut stmt = conn
            .prepare(
                "INSERT INTO chronos_executions
                  (execution_id, occurrence_id, job_id, state, attempt_count,
                   started_at, completed_at, next_attempt_at, result_payload,
                   created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &exec.id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &exec.occurrence_id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(3, &exec.job_id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(4, execution_state_str(exec.state))
            .map_err(convert_err)?;
        stmt.bind(5, &SqliteValue::Integer(i64::from(exec.attempt_count)))
            .map_err(convert_err)?;
        match exec.started_at {
            Some(dt) => stmt
                .bind(6, &SqliteValue::Integer(dt_to_ns(dt)))
                .map_err(convert_err)?,
            None => stmt.bind(6, &SqliteValue::Null).map_err(convert_err)?,
        }
        match exec.completed_at {
            Some(dt) => stmt
                .bind(7, &SqliteValue::Integer(dt_to_ns(dt)))
                .map_err(convert_err)?,
            None => stmt.bind(7, &SqliteValue::Null).map_err(convert_err)?,
        }
        match exec.next_attempt_at {
            Some(dt) => stmt
                .bind(8, &SqliteValue::Integer(dt_to_ns(dt)))
                .map_err(convert_err)?,
            None => stmt.bind(8, &SqliteValue::Null).map_err(convert_err)?,
        }
        match &exec.result {
            Some(r) => {
                let blob = to_blob(r)?;
                stmt.bind_blob_ref(9, &blob).map_err(convert_err)?;
            }
            None => stmt.bind(9, &SqliteValue::Null).map_err(convert_err)?,
        }
        stmt.bind(10, &SqliteValue::Integer(dt_to_ns(created_at)))
            .map_err(convert_err)?;
        match stmt.step() {
            Ok(StepResult::Done) => Ok(InsertResult::Inserted),
            Ok(StepResult::Row) => Err(SchedulerError::InternalError(
                "insert_execution INSERT returned Row".into(),
            )),
            Err(e) => match convert_err(e) {
                // PK collision → idempotent no-op per the trait's
                // contract (duplicate migration delivery).
                SchedulerError::Conflict(_) => Ok(InsertResult::AlreadyExists),
                other => Err(other),
            },
        }
    }

    fn get_execution(&self, id: ExecutionId) -> Result<Option<Execution>, SchedulerError> {
        let conn = self.lock()?;
        read_execution(&conn, id)
    }

    fn mark_execution_running(
        &self,
        id: ExecutionId,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "UPDATE chronos_executions
                 SET state = 'running', started_at = ?1
                 WHERE execution_id = ?2",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(dt_to_ns(now)))
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        if conn.changes() == 0 {
            return Err(SchedulerError::NotFound(format!("execution {id}")));
        }
        drop(stmt);
        read_execution(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id} after mark_running")))
    }

    fn complete_execution(
        &self,
        id: ExecutionId,
        state_val: ExecutionState,
        result: ExecutionResult,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        if !matches!(
            state_val,
            ExecutionState::Succeeded
                | ExecutionState::Failed
                | ExecutionState::Cancelled
                | ExecutionState::Expired
        ) {
            return Err(SchedulerError::InvalidPolicy(format!(
                "complete_execution requires a terminal state, got {state_val:?}"
            )));
        }
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "UPDATE chronos_executions
                 SET state = ?1, completed_at = ?2, result_payload = ?3
                 WHERE execution_id = ?4",
            )
            .map_err(convert_err)?;
        let result_blob = to_blob(&result)?;
        stmt.bind_text_ref(1, execution_state_str(state_val))
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(dt_to_ns(now)))
            .map_err(convert_err)?;
        stmt.bind_blob_ref(3, &result_blob).map_err(convert_err)?;
        stmt.bind_text_ref(4, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        if conn.changes() == 0 {
            return Err(SchedulerError::NotFound(format!("execution {id}")));
        }
        drop(stmt);
        read_execution(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id} after complete")))
    }

    fn scan_ready_executions(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 WHERE state = 'pending'
                       AND (next_attempt_at IS NULL OR next_attempt_at <= ?1)
                 ORDER BY next_attempt_at ASC NULLS FIRST
                 LIMIT ?2",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(dt_to_ns(before)))
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => out.push(read_execution_row(&stmt)?),
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn list_executions_for_occurrence(
        &self,
        occurrence_id: OccurrenceId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 WHERE occurrence_id = ?1
                 ORDER BY attempt_count ASC",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &occurrence_id.to_string())
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => out.push(read_execution_row(&stmt)?),
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn has_active_execution_for_job(
        &self,
        job_id: JobId,
    ) -> Result<bool, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT 1 FROM chronos_executions
                 WHERE job_id = ?1
                       AND state IN ('pending', 'claimed', 'running')
                 LIMIT 1",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Row => Ok(true),
            StepResult::Done => Ok(false),
        }
    }

    fn list_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 WHERE job_id = ?1
                       AND state IN ('pending', 'claimed', 'running')",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => out.push(read_execution_row(&stmt)?),
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn count_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<usize, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT COUNT(*) FROM chronos_executions
                 WHERE job_id = ?1
                       AND state IN ('pending', 'claimed', 'running')",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Row => {
                let n = read_i64(stmt.column_value(0))?;
                Ok(usize::try_from(n).unwrap_or(0))
            }
            StepResult::Done => Ok(0),
        }
    }

    fn scan_all_occurrences(
        &self,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT occurrence_id, job_id, job_revision, scheduled_at,
                        eligible_at, deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences
                 ORDER BY scheduled_at DESC LIMIT ?1",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let occ_id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&occ_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let job_id_str = read_text(stmt.column_value(1))?;
                    let job_id = Uuid::parse_str(&job_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let job_revision = read_i64(stmt.column_value(2))? as u64;
                    let scheduled_at = ns_to_dt(read_i64(stmt.column_value(3))?);
                    let eligible_at = ns_to_dt(read_i64(stmt.column_value(4))?);
                    let deadline_at = read_i64_opt(stmt.column_value(5))?.map(ns_to_dt);
                    let state = parse_occurrence_state(&read_text(stmt.column_value(6))?)?;
                    let coalesced_count = read_i64(stmt.column_value(7))? as u64;
                    let created_at = ns_to_dt(read_i64(stmt.column_value(8))?);
                    out.push(Occurrence {
                        id,
                        job_id,
                        job_revision,
                        scheduled_at,
                        eligible_at,
                        deadline_at,
                        state,
                        coalesced_count,
                        created_at,
                    });
                }
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn scan_all_executions(
        &self,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 ORDER BY started_at DESC NULLS LAST, created_at DESC
                 LIMIT ?1",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => out.push(read_execution_row(&stmt)?),
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn delete_execution(&self, id: ExecutionId) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        // Precondition check: refuse to delete an active execution.
        let mut stmt = conn
            .prepare("SELECT state FROM chronos_executions WHERE execution_id = ?1")
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &id.to_string()).map_err(convert_err)?;
        let state = match stmt.step().map_err(convert_err)? {
            StepResult::Done => {
                return Err(SchedulerError::NotFound(format!("execution {id}")));
            }
            StepResult::Row => parse_execution_state(&read_text(stmt.column_value(0))?)?,
        };
        drop(stmt);
        if matches!(
            state,
            ExecutionState::Pending | ExecutionState::Claimed | ExecutionState::Running
        ) {
            return Err(SchedulerError::Conflict(format!(
                "execution {id} is in active state {state:?}; retention refuses to delete live work"
            )));
        }
        let mut del = conn
            .prepare("DELETE FROM chronos_executions WHERE execution_id = ?1")
            .map_err(convert_err)?;
        del.bind_text_ref(1, &id.to_string()).map_err(convert_err)?;
        let _ = del.step().map_err(convert_err)?;
        tx.commit()?;
        Ok(())
    }

    fn delete_occurrence(&self, id: OccurrenceId) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        // Precondition check: refuse to delete an active occurrence.
        let mut stmt = conn
            .prepare("SELECT state FROM chronos_occurrences WHERE occurrence_id = ?1")
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &id.to_string()).map_err(convert_err)?;
        let state = match stmt.step().map_err(convert_err)? {
            StepResult::Done => {
                return Err(SchedulerError::NotFound(format!("occurrence {id}")));
            }
            StepResult::Row => parse_occurrence_state(&read_text(stmt.column_value(0))?)?,
        };
        drop(stmt);
        if matches!(
            state,
            OccurrenceState::Pending
                | OccurrenceState::Eligible
                | OccurrenceState::Claimed
                | OccurrenceState::Running
                | OccurrenceState::RetryWait
        ) {
            return Err(SchedulerError::Conflict(format!(
                "occurrence {id} is in active state {state:?}; retention refuses to delete live work"
            )));
        }
        // Cascade to executions.
        let mut del_execs = conn
            .prepare("DELETE FROM chronos_executions WHERE occurrence_id = ?1")
            .map_err(convert_err)?;
        del_execs
            .bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        let _ = del_execs.step().map_err(convert_err)?;
        drop(del_execs);
        let mut del_occ = conn
            .prepare("DELETE FROM chronos_occurrences WHERE occurrence_id = ?1")
            .map_err(convert_err)?;
        del_occ
            .bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        let _ = del_occ.step().map_err(convert_err)?;
        tx.commit()?;
        Ok(())
    }

    fn scan_all_job_revisions(
        &self,
        limit: u32,
    ) -> Result<Vec<JobRevision>, SchedulerError> {
        let conn = self.lock()?;
        // Same decode as `get_revision`, but cross-job and ordered by
        // `effective_at DESC`. Tiebreak on `(job_id, revision)` DESC
        // for stable ordering when two revisions share a timestamp.
        let mut stmt = conn
            .prepare(
                "SELECT job_id, revision, schedule_payload, target_payload,
                        identity_payload, policy_payload, placement_payload,
                        effective_at
                 FROM chronos_job_revisions
                 ORDER BY effective_at DESC, job_id DESC, revision DESC
                 LIMIT ?1",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let job_id_str = read_text(stmt.column_value(0))?;
                    let job_id = Uuid::parse_str(&job_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let revision = read_i64(stmt.column_value(1))? as u64;
                    let schedule = from_blob(&read_blob(stmt.column_value(2))?)?;
                    let target = from_blob(&read_blob(stmt.column_value(3))?)?;
                    let identity = from_blob(&read_blob(stmt.column_value(4))?)?;
                    let policies = from_blob(&read_blob(stmt.column_value(5))?)?;
                    let placement = from_blob(&read_blob(stmt.column_value(6))?)?;
                    let effective_at = ns_to_dt(read_i64(stmt.column_value(7))?);
                    out.push(JobRevision {
                        job_id,
                        revision,
                        schedule,
                        target,
                        identity,
                        policies,
                        placement,
                        effective_at,
                    });
                }
                StepResult::Done => break,
            }
        }
        Ok(out)
    }
}
