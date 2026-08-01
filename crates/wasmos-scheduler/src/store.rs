//! Store trait + Slice-S1 in-memory impl.
//!
//! The [`SchedulerStore`] trait is the abstraction ADR-0013
//! §Persistence names. Slice S1 ships only the [`InMemoryStore`]
//! variant; Slice S3 will add `KvStore<K: KvProvider>` that writes
//! through `wasmos:host/kv` at the ADR-0013-defined keys
//! (`sched/job/{uuid}`, `sched/idx/next-fire/{ts}/{uuid}`,
//! `sched/firing/{uuid}/{op-id}`).
//!
//! Trait shape follows the pattern the `wasmos-*-provider` crates
//! already use: `Send + Sync`, per-method `Result<_, StoreError>`,
//! interior mutability behind a lock so the callers hold `&self`.
//! Both properties matter for the future `mpsc + oneshot` bridge
//! Slice S2 wires in — the driver task and the sync `invoke` path
//! both hold `Arc<dyn SchedulerStore>` and neither can require
//! exclusive `&mut` access.

use std::collections::HashMap;
use std::sync::Mutex;

use uuid::Uuid;

use crate::jobs::{Firing, Job, JobState};

/// Failure modes the store surfaces. Small enum so the procedure
/// handlers can map to `ProcedureError` variants at the API
/// boundary without a stringly-typed round-trip.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// Referenced job id is not present in the store.
    #[error("job not found: id={0}")]
    NotFound(Uuid),

    /// State transition rejected — the (`from`, `to`) pair is not in
    /// [`JobState::next_after`]'s legal transition set.
    #[error("illegal state transition: {from:?} -> {to:?}")]
    IllegalTransition {
        /// Current job state.
        from: JobState,
        /// Requested target state.
        to: JobState,
    },

    /// Underlying storage (Slice-S1: the in-memory Mutex) reported
    /// an internal error. Slice S3's `KvStore` will surface I/O
    /// failures through this variant.
    #[error("store internal error: {0}")]
    Internal(String),
}

/// The abstraction Slice S1 ships. Job records land here; firings
/// history (per ADR-0013 §Persistence) is stubbed for Slice S1 and
/// will grow the `FiringRecord` half of the API in Slice S2.
///
/// Every method takes `&self` and returns `Result<_, StoreError>`.
/// Impls MUST be `Send + Sync + Debug` so they can be shared between
/// the `ProcedureProvider::invoke` path (sync, on the caller's
/// thread) and the future Slice-S2 driver task (async, on the
/// ambient tokio runtime). `Debug` participates in
/// `#[derive(Debug)]` on the owning [`crate::SchedulerEngine`] +
/// [`crate::provider::SchedulerProcedureProvider`] structs so
/// tracing them at boot is a one-liner.
pub trait SchedulerStore: std::fmt::Debug + Send + Sync {
    /// Insert a fresh job. If a job with the same id already
    /// exists it is overwritten — the `schedule` handler picks
    /// fresh UUIDv7s, so a collision is a UUID-generator bug, not a
    /// caller-visible race.
    ///
    /// # Errors
    ///
    /// [`StoreError::Internal`] on lock poisoning or downstream
    /// I/O failure (Slice-S3 `KvStore`).
    fn put_job(&self, job: Job) -> Result<(), StoreError>;

    /// Fetch a clone of the stored job.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when `id` is not present;
    /// [`StoreError::Internal`] on lock poisoning.
    fn get_job(&self, id: Uuid) -> Result<Job, StoreError>;

    /// Remove a job outright. Slice S1 does not use this from the
    /// procedure surface (`cancel` transitions state rather than
    /// deleting so `describe` remains queryable), but the method
    /// exists for Slice S2's completed-job compaction and for
    /// tests that want a clean slate.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when `id` is not present;
    /// [`StoreError::Internal`] on lock poisoning.
    fn delete_job(&self, id: Uuid) -> Result<(), StoreError>;

    /// Enumerate every job. Order is not guaranteed; callers that
    /// need stable ordering sort downstream. Returns clones so the
    /// caller can drop the returned `Vec` without holding the
    /// backing lock.
    ///
    /// # Errors
    ///
    /// [`StoreError::Internal`] on lock poisoning.
    fn list_jobs(&self) -> Result<Vec<Job>, StoreError>;

    /// Apply a state transition validated via
    /// [`JobState::next_after`]. Bundled here (rather than
    /// exposing raw mutation) so every store impl uniformly
    /// enforces the transition graph — the KV store in Slice S3
    /// gets the same rejection semantics for free.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when `id` is not present;
    /// [`StoreError::IllegalTransition`] when
    /// [`JobState::next_after`] rejects `(current, target)`;
    /// [`StoreError::Internal`] on lock poisoning.
    fn transition(&self, id: Uuid, target: JobState) -> Result<Job, StoreError>;

    /// Append a firing record to the job's history, and stamp
    /// [`Job::last_firing_at`] with the firing's `completed_at`.
    /// Slice-S2's driver task and the sync `trigger-now` path both
    /// route through this so `describe` sees a uniform history
    /// regardless of which fire path produced the record.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when `id` is not present;
    /// [`StoreError::Internal`] on lock poisoning.
    fn append_firing(&self, id: Uuid, firing: Firing) -> Result<(), StoreError>;

    /// List a job's firings history in insertion order. Convenience
    /// accessor over `get_job(...).firings` so callers that only
    /// need the history do not clone the entire job.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when `id` is not present;
    /// [`StoreError::Internal`] on lock poisoning.
    fn list_firings(&self, id: Uuid) -> Result<Vec<Firing>, StoreError>;
}

/// Slice-S1 store. Bare `HashMap` under a single [`Mutex`] — the
/// enclosing `ProcedureProvider` holds `Arc<dyn SchedulerStore>` and
/// takes `&self`, so interior mutability is required.
///
/// Chose `Mutex` over `RwLock` because every mutating procedure
/// takes the write path and the read procedures (`list`, `describe`)
/// are Slice-S1 rare; contention is not the driver. Slice S4 lands
/// an `ArcSwap<Snapshot>` fast-read path per ADR-0013 §Sync-invoke
/// step 3.
#[derive(Debug, Default)]
pub struct InMemoryStore {
    jobs: Mutex<HashMap<Uuid, Job>>,
}

impl InMemoryStore {
    /// Fresh store with zero jobs. Same shape as `Default`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of jobs currently stored. Test-facing.
    ///
    /// # Errors
    ///
    /// [`StoreError::Internal`] on lock poisoning.
    pub fn len(&self) -> Result<usize, StoreError> {
        let guard = self.jobs.lock().map_err(poisoned)?;
        Ok(guard.len())
    }

    /// True when zero jobs are stored. Test-facing.
    ///
    /// # Errors
    ///
    /// [`StoreError::Internal`] on lock poisoning.
    pub fn is_empty(&self) -> Result<bool, StoreError> {
        Ok(self.len()? == 0)
    }
}

impl SchedulerStore for InMemoryStore {
    fn put_job(&self, job: Job) -> Result<(), StoreError> {
        let mut guard = self.jobs.lock().map_err(poisoned)?;
        guard.insert(job.id, job);
        Ok(())
    }

    fn get_job(&self, id: Uuid) -> Result<Job, StoreError> {
        let guard = self.jobs.lock().map_err(poisoned)?;
        guard.get(&id).cloned().ok_or(StoreError::NotFound(id))
    }

    fn delete_job(&self, id: Uuid) -> Result<(), StoreError> {
        let mut guard = self.jobs.lock().map_err(poisoned)?;
        guard.remove(&id).ok_or(StoreError::NotFound(id))?;
        Ok(())
    }

    fn list_jobs(&self) -> Result<Vec<Job>, StoreError> {
        let guard = self.jobs.lock().map_err(poisoned)?;
        Ok(guard.values().cloned().collect())
    }

    fn transition(&self, id: Uuid, target: JobState) -> Result<Job, StoreError> {
        let mut guard = self.jobs.lock().map_err(poisoned)?;
        let job = guard.get_mut(&id).ok_or(StoreError::NotFound(id))?;
        let next = job
            .state
            .next_after(target)
            .map_err(|(from, to)| StoreError::IllegalTransition { from, to })?;
        job.state = next;
        Ok(job.clone())
    }

    fn append_firing(&self, id: Uuid, firing: Firing) -> Result<(), StoreError> {
        let mut guard = self.jobs.lock().map_err(poisoned)?;
        let job = guard.get_mut(&id).ok_or(StoreError::NotFound(id))?;
        // Stamp last_firing_at first — a debugger inspecting the
        // record mid-append never sees a firing pushed onto the
        // history without the top-level cursor updated.
        job.last_firing_at = Some(firing.completed_at);
        job.firings.push(firing);
        Ok(())
    }

    fn list_firings(&self, id: Uuid) -> Result<Vec<Firing>, StoreError> {
        let guard = self.jobs.lock().map_err(poisoned)?;
        let job = guard.get(&id).ok_or(StoreError::NotFound(id))?;
        Ok(job.firings.clone())
    }
}

/// Lock poisoning translates to `StoreError::Internal`; a poisoned
/// mutex means an earlier `put_job`/`transition` panicked mid-write
/// and observing partial state is unsafe.
fn poisoned<T>(_e: std::sync::PoisonError<T>) -> StoreError {
    StoreError::Internal(
        "scheduler: store mutex poisoned (a prior invoke panicked)".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::Trigger;

    fn mk_job(name: &str) -> Job {
        Job::new(
            Uuid::now_v7(),
            name.into(),
            "wasmos.system.refresh".into(),
            "[]".into(),
            Trigger::OnceOnBoot,
            0,
        )
    }

    #[test]
    fn put_then_get_round_trips() {
        let s = InMemoryStore::new();
        let job = mk_job("a");
        let id = job.id;
        s.put_job(job.clone()).unwrap();
        let back = s.get_job(id).unwrap();
        assert_eq!(back.name, "a");
        assert_eq!(back.id, id);
    }

    #[test]
    fn get_missing_returns_not_found() {
        let s = InMemoryStore::new();
        let missing = Uuid::now_v7();
        assert_eq!(s.get_job(missing), Err(StoreError::NotFound(missing)));
    }

    #[test]
    fn list_returns_every_job() {
        let s = InMemoryStore::new();
        s.put_job(mk_job("a")).unwrap();
        s.put_job(mk_job("b")).unwrap();
        s.put_job(mk_job("c")).unwrap();
        assert_eq!(s.len().unwrap(), 3);
        let mut names: Vec<String> = s.list_jobs().unwrap().into_iter().map(|j| j.name).collect();
        names.sort();
        assert_eq!(names, vec!["a", "b", "c"]);
    }

    #[test]
    fn delete_removes_and_second_delete_not_found() {
        let s = InMemoryStore::new();
        let job = mk_job("x");
        let id = job.id;
        s.put_job(job).unwrap();
        s.delete_job(id).unwrap();
        assert!(s.is_empty().unwrap());
        assert_eq!(s.delete_job(id), Err(StoreError::NotFound(id)));
    }

    #[test]
    fn transition_enforces_state_graph() {
        let s = InMemoryStore::new();
        let job = mk_job("t");
        let id = job.id;
        s.put_job(job).unwrap();

        // Scheduled -> Paused OK
        let after = s.transition(id, JobState::Paused).unwrap();
        assert_eq!(after.state, JobState::Paused);
        // Paused -> Scheduled OK
        let after = s.transition(id, JobState::Scheduled).unwrap();
        assert_eq!(after.state, JobState::Scheduled);
        // Scheduled -> Cancelled OK
        let after = s.transition(id, JobState::Cancelled).unwrap();
        assert_eq!(after.state, JobState::Cancelled);
        // Cancelled is terminal — any further transition rejected.
        let err = s.transition(id, JobState::Scheduled).unwrap_err();
        assert_eq!(
            err,
            StoreError::IllegalTransition {
                from: JobState::Cancelled,
                to: JobState::Scheduled,
            }
        );
    }

    #[test]
    fn transition_on_missing_reports_not_found() {
        let s = InMemoryStore::new();
        let missing = Uuid::now_v7();
        assert_eq!(
            s.transition(missing, JobState::Paused),
            Err(StoreError::NotFound(missing))
        );
    }
}
