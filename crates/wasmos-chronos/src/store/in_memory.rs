//! `InMemoryStore` — `HashMap`-backed [`ChronosStore`] used by tests
//! and any code path that doesn't need durability. Extracted from
//! `store/mod.rs` unchanged.

use std::collections::HashMap;
use std::sync::Mutex;

use uuid::Uuid;

use crate::types::{
    Datetime, Execution, ExecutionId, ExecutionResult, ExecutionState, Job, JobDetail, JobId,
    JobPolicies, JobRevision, JobSpec, JobState, JobSummary, Occurrence, OccurrenceId,
    OccurrenceState, OccurrenceSummary, PageInfo, PageRequest, PrincipalRef, SchedulerError,
};

use super::{ChronosStore, InsertResult, JobPage, JobsFilter, OccurrencePage};

/// Thread-safe in-memory [`ChronosStore`]. HashMap-backed under one
/// [`Mutex`]; every method acquires the lock for the duration of the
/// call, which is what gives us the [atomicity
/// contract](self#atomicity-contract) for free.
///
/// Loses everything on drop. Use `SqliteStore` (S1b2) for anything
/// that needs to survive restart.
#[derive(Debug, Default)]
pub struct InMemoryStore {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    jobs: HashMap<JobId, Job>,
    /// `(namespace, name) -> job_id` uniqueness index.
    names: HashMap<(String, String), JobId>,
    /// `(job_id, revision) -> JobRevision`.
    revisions: HashMap<(JobId, u64), JobRevision>,
    occurrences: HashMap<OccurrenceId, Occurrence>,
    executions: HashMap<ExecutionId, Execution>,
}

impl InMemoryStore {
    /// Construct an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn snapshot_revision(job: &Job) -> JobRevision {
        JobRevision {
            job_id: job.id,
            revision: job.revision,
            schedule: job.schedule.clone(),
            target: job.target.clone(),
            identity: job.identity.clone(),
            policies: job.policies.clone(),
            placement: job.placement.clone(),
            effective_at: job.updated_at,
        }
    }

    fn build_job(
        id: JobId,
        revision: u64,
        spec: JobSpec,
        state: JobState,
        created_at: Datetime,
        created_by: PrincipalRef,
        updated_at: Datetime,
        updated_by: PrincipalRef,
        next_fire_at: Option<Datetime>,
    ) -> Job {
        Job {
            id,
            namespace: spec.namespace,
            name: spec.name,
            revision,
            state,
            schedule: spec.schedule,
            target: spec.target,
            identity: spec.identity,
            policies: spec.policies,
            placement: spec.placement,
            metadata: spec.metadata,
            created_at,
            created_by,
            updated_at,
            updated_by,
            next_fire_at,
        }
    }

    fn to_summary(job: &Job) -> JobSummary {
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

    fn to_occurrence_summary(occ: &Occurrence) -> OccurrenceSummary {
        OccurrenceSummary {
            id: occ.id,
            job_id: occ.job_id,
            job_revision: occ.job_revision,
            scheduled_at: occ.scheduled_at,
            eligible_at: occ.eligible_at,
            state: occ.state,
            coalesced_count: occ.coalesced_count,
        }
    }

    fn spec_from_job(job: &Job) -> JobSpec {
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
}

impl ChronosStore for InMemoryStore {
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let key = (spec.namespace.clone(), spec.name.clone());
        if state.names.contains_key(&key) {
            return Err(SchedulerError::Conflict(format!(
                "job {}.{} already exists",
                spec.namespace, spec.name
            )));
        }
        let id = Uuid::now_v7();
        let job_state = if spec.enabled {
            JobState::Enabled
        } else {
            JobState::Paused
        };
        let job = Self::build_job(
            id,
            1,
            spec,
            job_state,
            now,
            created_by.clone(),
            now,
            created_by,
            None,
        );
        state.revisions.insert((id, 1), Self::snapshot_revision(&job));
        state.names.insert(key, id);
        state.jobs.insert(id, job.clone());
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
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .jobs
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?
            .clone();
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        // Rename check: if (namespace, name) is changing, verify the
        // new key is free.
        let old_key = (existing.namespace.clone(), existing.name.clone());
        let new_key = (spec.namespace.clone(), spec.name.clone());
        if new_key != old_key && state.names.contains_key(&new_key) {
            return Err(SchedulerError::Conflict(format!(
                "job {}.{} already exists",
                spec.namespace, spec.name
            )));
        }
        let new_revision = existing.revision + 1;
        // Enabled → keep state; Paused → keep Paused. Terminal states
        // (Completed, Failed, Deleted) refuse updates.
        let new_state = match existing.state {
            JobState::Enabled | JobState::Paused | JobState::Blocked | JobState::Exhausted => {
                if spec.enabled {
                    JobState::Enabled
                } else {
                    JobState::Paused
                }
            }
            JobState::Completed | JobState::Failed | JobState::Deleted => {
                return Err(SchedulerError::Conflict(format!(
                    "job {} is in terminal state {} and cannot be updated",
                    id, existing.state
                )));
            }
        };
        let job = Self::build_job(
            id,
            new_revision,
            spec,
            new_state,
            existing.created_at,
            existing.created_by,
            now,
            updated_by,
            existing.next_fire_at,
        );
        state.revisions.insert((id, new_revision), Self::snapshot_revision(&job));
        if new_key != old_key {
            state.names.remove(&old_key);
            state.names.insert(new_key, id);
        }
        state.jobs.insert(id, job.clone());
        Ok(job)
    }

    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.jobs.get(&id).cloned())
    }

    fn get_job_detail(&self, id: JobId) -> Result<Option<JobDetail>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let Some(job) = state.jobs.get(&id) else {
            return Ok(None);
        };
        Ok(Some(JobDetail {
            summary: Self::to_summary(job),
            spec: Self::spec_from_job(job),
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
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .jobs
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?
            .clone();
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        let mut updated = existing.clone();
        updated.state = new_state;
        updated.revision = existing.revision + 1;
        updated.updated_at = now;
        updated.updated_by = updated_by;
        state
            .revisions
            .insert((id, updated.revision), Self::snapshot_revision(&updated));
        state.jobs.insert(id, updated.clone());
        Ok(updated)
    }

    fn delete_job(&self, id: JobId, expected_revision: u64) -> Result<(), SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .jobs
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?
            .clone();
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        state.names.remove(&(existing.namespace, existing.name));
        state.jobs.remove(&id);
        // Occurrences and revisions retained for retention policy.
        // A separate compactor removes them per JobPolicies.retention.
        Ok(())
    }

    fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<&Job> = state
            .jobs
            .values()
            .filter(|j| {
                filter
                    .namespace
                    .as_ref()
                    .is_none_or(|ns| ns == &j.namespace)
                    && filter.state.is_none_or(|s| s == j.state)
            })
            .collect();
        matching.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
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
        let end = start.saturating_add(limit).min(matching.len());
        let slice = &matching[start.min(matching.len())..end];
        let next_cursor = if end < matching.len() {
            Some(end.to_string())
        } else {
            None
        };
        Ok(JobPage {
            jobs: slice.iter().map(|j| Self::to_summary(j)).collect(),
            page: PageInfo { next_cursor },
        })
    }

    fn scan_due_jobs(&self, before: Datetime, limit: u32) -> Result<Vec<Job>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut due: Vec<&Job> = state
            .jobs
            .values()
            .filter(|j| j.state == JobState::Enabled)
            .filter(|j| {
                j.next_fire_at
                    .is_some_and(|t| datetime_le(t, before))
            })
            .collect();
        due.sort_by(|a, b| a.next_fire_at.cmp(&b.next_fire_at));
        Ok(due
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    fn get_revision(
        &self,
        job_id: JobId,
        revision: u64,
    ) -> Result<Option<JobRevision>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.revisions.get(&(job_id, revision)).cloned())
    }

    fn materialize_occurrences(
        &self,
        job_id: JobId,
        expected_revision: u64,
        occurrences: Vec<Occurrence>,
        new_next_fire: Option<Datetime>,
    ) -> Result<Vec<InsertResult>, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .jobs
            .get(&job_id)
            .ok_or_else(|| SchedulerError::NotFound(format!("job {job_id}")))?
            .clone();
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {} (planner cursor stale)",
                job_id, existing.revision, expected_revision
            )));
        }
        let mut results = Vec::with_capacity(occurrences.len());
        for occ in occurrences {
            if state.occurrences.contains_key(&occ.id) {
                results.push(InsertResult::AlreadyExists);
            } else {
                state.occurrences.insert(occ.id, occ);
                results.push(InsertResult::Inserted);
            }
        }
        // Advance the cursor. Note: we do NOT bump the job revision
        // here — advancing next_fire_at is a planner-owned field
        // whose changes shouldn't be visible as a revision bump to
        // callers.
        let mut updated = existing;
        updated.next_fire_at = new_next_fire;
        state.jobs.insert(job_id, updated);
        Ok(results)
    }

    fn get_occurrence(&self, id: OccurrenceId) -> Result<Option<Occurrence>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.occurrences.get(&id).cloned())
    }

    fn list_occurrences(
        &self,
        job_id: JobId,
        page: PageRequest,
    ) -> Result<OccurrencePage, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<&Occurrence> = state
            .occurrences
            .values()
            .filter(|o| o.job_id == job_id)
            .collect();
        matching.sort_by(|a, b| b.scheduled_at.seconds.cmp(&a.scheduled_at.seconds)
            .then(b.scheduled_at.nanoseconds.cmp(&a.scheduled_at.nanoseconds)));
        let start = page
            .cursor
            .as_ref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0);
        let limit = usize::try_from(page.limit).unwrap_or(usize::MAX);
        let end = start.saturating_add(limit).min(matching.len());
        let slice = &matching[start.min(matching.len())..end];
        let next_cursor = if end < matching.len() {
            Some(end.to_string())
        } else {
            None
        };
        Ok(OccurrencePage {
            occurrences: slice.iter().map(|o| Self::to_occurrence_summary(o)).collect(),
            page: PageInfo { next_cursor },
        })
    }

    fn set_occurrence_state(
        &self,
        id: OccurrenceId,
        state_val: OccurrenceState,
    ) -> Result<(), SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let occ = state
            .occurrences
            .get_mut(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("occurrence {id}")))?;
        occ.state = state_val;
        Ok(())
    }

    fn coalesce_occurrence(
        &self,
        id: OccurrenceId,
        count_delta: u64,
    ) -> Result<Occurrence, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let occ = state
            .occurrences
            .get_mut(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("occurrence {id}")))?;
        occ.coalesced_count = occ.coalesced_count.saturating_add(count_delta);
        Ok(occ.clone())
    }

    fn scan_eligible_occurrences(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<&Occurrence> = state
            .occurrences
            .values()
            .filter(|o| o.state == OccurrenceState::Pending)
            .filter(|o| datetime_le(o.eligible_at, before))
            .collect();
        matching.sort_by(|a, b| a.eligible_at.cmp(&b.eligible_at));
        Ok(matching
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    fn create_execution(
        &self,
        occurrence_id: OccurrenceId,
        job_id: JobId,
        attempt_count: u32,
        next_attempt_at: Option<Datetime>,
        _now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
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
        state.executions.insert(exec.id, exec.clone());
        Ok(exec)
    }

    fn insert_execution(&self, exec: Execution) -> Result<InsertResult, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        if state.executions.contains_key(&exec.id) {
            return Ok(InsertResult::AlreadyExists);
        }
        state.executions.insert(exec.id, exec);
        Ok(InsertResult::Inserted)
    }

    fn get_execution(&self, id: ExecutionId) -> Result<Option<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.executions.get(&id).cloned())
    }

    fn mark_execution_running(
        &self,
        id: ExecutionId,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let exec = state
            .executions
            .get_mut(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id}")))?;
        exec.state = ExecutionState::Running;
        exec.started_at = Some(now);
        Ok(exec.clone())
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
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let exec = state
            .executions
            .get_mut(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id}")))?;
        exec.state = state_val;
        exec.completed_at = Some(now);
        exec.result = Some(result);
        Ok(exec.clone())
    }

    fn scan_ready_executions(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<&Execution> = state
            .executions
            .values()
            .filter(|e| e.state == ExecutionState::Pending)
            .filter(|e| {
                e.next_attempt_at
                    .is_none_or(|t| datetime_le(t, before))
            })
            .collect();
        // Sort by next_attempt_at (None first — ready immediately).
        matching.sort_by(|a, b| a.next_attempt_at.cmp(&b.next_attempt_at));
        Ok(matching
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    fn list_executions_for_occurrence(
        &self,
        occurrence_id: OccurrenceId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<Execution> = state
            .executions
            .values()
            .filter(|e| e.occurrence_id == occurrence_id)
            .cloned()
            .collect();
        matching.sort_by_key(|e| e.attempt_count);
        Ok(matching)
    }

    fn has_active_execution_for_job(
        &self,
        job_id: JobId,
    ) -> Result<bool, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.executions.values().any(|e| {
            e.job_id == job_id
                && matches!(
                    e.state,
                    ExecutionState::Pending
                        | ExecutionState::Claimed
                        | ExecutionState::Running
                )
        }))
    }

    fn list_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state
            .executions
            .values()
            .filter(|e| {
                e.job_id == job_id
                    && matches!(
                        e.state,
                        ExecutionState::Pending
                            | ExecutionState::Claimed
                            | ExecutionState::Running
                    )
            })
            .cloned()
            .collect())
    }

    fn count_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<usize, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state
            .executions
            .values()
            .filter(|e| {
                e.job_id == job_id
                    && matches!(
                        e.state,
                        ExecutionState::Pending
                            | ExecutionState::Claimed
                            | ExecutionState::Running
                    )
            })
            .count())
    }

    fn scan_all_occurrences(
        &self,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut all: Vec<Occurrence> = state.occurrences.values().cloned().collect();
        all.sort_by(|a, b| b.scheduled_at.cmp(&a.scheduled_at));
        all.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(all)
    }

    fn scan_all_executions(
        &self,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut all: Vec<Execution> = state.executions.values().cloned().collect();
        // Sort by started_at DESC NULLS LAST; break ties by execution
        // id DESC (UUIDv7 is time-ordered, so id ordering mirrors the
        // SQLite `created_at DESC` tiebreaker).
        all.sort_by(|a, b| match (a.started_at, b.started_at) {
            (Some(av), Some(bv)) => bv.cmp(&av).then_with(|| b.id.cmp(&a.id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => b.id.cmp(&a.id),
        });
        all.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(all)
    }

    fn scan_all_job_revisions(
        &self,
        limit: u32,
    ) -> Result<Vec<JobRevision>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut all: Vec<JobRevision> = state.revisions.values().cloned().collect();
        // Descending effective_at; tiebreak on (job_id, revision) DESC
        // for stable ordering when two revisions share a timestamp.
        all.sort_by(|a, b| {
            b.effective_at
                .cmp(&a.effective_at)
                .then_with(|| b.job_id.cmp(&a.job_id))
                .then_with(|| b.revision.cmp(&a.revision))
        });
        all.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(all)
    }

    fn delete_execution(&self, id: ExecutionId) -> Result<(), SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .executions
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id}")))?;
        if matches!(
            existing.state,
            ExecutionState::Pending | ExecutionState::Claimed | ExecutionState::Running
        ) {
            return Err(SchedulerError::Conflict(format!(
                "execution {id} is in active state {:?}; retention refuses to delete live work",
                existing.state
            )));
        }
        state.executions.remove(&id);
        Ok(())
    }

    fn delete_occurrence(&self, id: OccurrenceId) -> Result<(), SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .occurrences
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("occurrence {id}")))?;
        if matches!(
            existing.state,
            OccurrenceState::Pending
                | OccurrenceState::Eligible
                | OccurrenceState::Claimed
                | OccurrenceState::Running
                | OccurrenceState::RetryWait
        ) {
            return Err(SchedulerError::Conflict(format!(
                "occurrence {id} is in active state {:?}; retention refuses to delete live work",
                existing.state
            )));
        }
        state.executions.retain(|_, e| e.occurrence_id != id);
        state.occurrences.remove(&id);
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

fn poisoned() -> SchedulerError {
    SchedulerError::InternalError("in-memory store mutex poisoned".to_string())
}

fn datetime_le(a: Datetime, b: Datetime) -> bool {
    (a.seconds, a.nanoseconds) <= (b.seconds, b.nanoseconds)
}

// Unused-import-suppressor for JobPolicies until it's referenced in a
// helper that the S1b3 dispatcher slice will add. The type is used by
// callers (via the JobSpec / Job records) but not by any store method
// signature directly — keeping the import documented so a later
// refactor doesn't remove it and then re-add it.
#[allow(dead_code)]
type _KeepPoliciesImport = JobPolicies;
