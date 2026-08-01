//! Slice-S3 KV-backed [`SchedulerStore`].
//!
//! Wraps [`wasm_continuity_kv_backend::KvStore`] — the same substrate
//! `wasmos:host/kv` sits on today — so scheduler state (jobs +
//! firings) survives host restart through the same KV substrate
//! `wasmos-continuity-provider` already registers. Adds zero new host
//! primitives at ADR-0001 Layer 1, per ADR-0013 §Persistence.
//!
//! # Backend choice
//!
//! ADR-0013 §Persistence names a `KvStore<K: KvProvider>` shape — a
//! trait parameterised backend. The reality is that
//! `wasm-continuity-kv-backend` ships a **concrete** [`BackendStore`]
//! (no trait), because the Layer-2 continuity substrate on top of it
//! (`wasm-continuity-kv`) is also concrete. Rather than mint a
//! parallel trait that would have exactly one impl today, this
//! module wraps the concrete backend directly. A future
//! `GirderStore` (per ADR-0013 §Consequences) that promotes writes
//! to cluster-consistent placement would land as a **sibling struct
//! implementing [`SchedulerStore`]**, not as another `K` parameter —
//! the substitutability the ADR calls for is already provided by
//! the `SchedulerStore` trait, one level up.
//!
//! # Key scheme
//!
//! One namespace, [`KV_NAMESPACE`] (`wasmos-scheduler`):
//!
//! | Key                              | Contents                                                             |
//! |----------------------------------|----------------------------------------------------------------------|
//! | [`INDEX_JOBS_KEY`] (`sched/index/jobs`) | JSON `Vec<String>` — every job UUID the store owns.           |
//! | `sched/job/{uuid}`               | JSON [`Job`] blob — definition + firings history serialised inline.  |
//!
//! The ADR-0013 §Persistence spec lists `sched/job/{uuid}` +
//! `sched/idx/next-fire/{ts}/{uuid}` + `sched/firing/{uuid}/{op-id}`
//! as three separate key families. Slice S3 collapses the firing
//! keys into the job blob (Job.firings is already there) and adds a
//! flat `sched/index/jobs` list in lieu of the range-scan-based
//! `next-fire` index — the KV backend has no range scan, and the
//! driver rebuilds its heap from the full job list on startup
//! anyway. Slice S4 (`purge-history` semantics) or a future
//! range-scan-capable backend can hoist firings out to their own
//! keys without a schema break: the trait boundary is unchanged.
//!
//! # Memory cache
//!
//! Jobs are loaded into an in-process [`HashMap`] on
//! [`KvStore::new`] and every mutation is written **through** the
//! cache to the KV backend. Reads (`get_job`, `list_jobs`,
//! `list_firings`) answer from the cache. Rationale:
//!
//! - The KV backend has no range scan, so `list_jobs` would
//!   otherwise need to read the index + one `Get` per job on every
//!   call. Cache lets `list_jobs` be O(N) in memory.
//! - Every backend `apply(...)` writes a new journal entry (fresh
//!   op-id per op) — reading through cache also avoids inflating
//!   the journal on read-heavy paths.
//! - Slice S4 grows an `ArcSwap<Snapshot>` fast-read on top of the
//!   cache the procedure handlers already read from; that landing
//!   is a swap of the cache's read arm, not a store rewrite.
//!
//! Firings are cached alongside their job (via `Job.firings`) so
//! `list_firings` is also a cache read; the "loaded lazily"
//! phrasing in the S3 brief was an artefact of the pre-collapse
//! key scheme.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;
use wasm_continuity_kv_backend::{
    KvError as BackendError, KvOp, KvOpKind, KvOpOutcome, KvStore as BackendStore,
};

use crate::jobs::{Firing, Job, JobState};
use crate::store::{SchedulerStore, StoreError};

/// KV namespace every scheduler key lives under. Matches the shape
/// of the sibling `wasmos:host/kv` uses (a caller-declared
/// namespace); the scheduler declares its own so its state cannot
/// alias with an application-level namespace.
pub const KV_NAMESPACE: &str = "wasmos-scheduler";

/// Flat index-of-jobs key. Holds a JSON `Vec<String>` of every
/// stored job's UUID so [`KvStore::new`] can rebuild the memory
/// cache on restart without a KV range scan.
pub const INDEX_JOBS_KEY: &str = "sched/index/jobs";

/// Prefix for one-job blobs. Concatenated with the job UUID string
/// to form the final key (`sched/job/{uuid}` — matches ADR-0013
/// §Persistence).
pub const JOB_KEY_PREFIX: &str = "sched/job/";

/// KV-backed [`SchedulerStore`] impl. Owns:
///
/// - `kv`: an [`Arc<BackendStore>`] shared with anything else that
///   needs to read the same namespace (test rig, future `describe`
///   reader). The Arc is what lets the restart-replay test drop the
///   store and reopen a fresh [`KvStore`] over the same underlying
///   backend without losing writes.
/// - `cache`: in-memory `HashMap<Uuid, Job>` reload-populated from
///   [`INDEX_JOBS_KEY`] + one `Get` per known UUID on construction.
///
/// Mutations go through the cache lock for serialisation and are
/// mirrored to the backend before the lock releases; a KV write
/// failure leaves the cache in the state it had before the caller
/// (the cache write happens **after** the KV write returns Ok).
pub struct KvStore {
    kv: Arc<BackendStore>,
    cache: Mutex<HashMap<Uuid, Job>>,
}

impl std::fmt::Debug for KvStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Match the sibling `InMemoryStore` Debug shape: report the
        // job count without dumping every record.
        let cached = self
            .cache
            .lock()
            .map_or(usize::MAX, |g| g.len());
        f.debug_struct("KvStore")
            .field("namespace", &KV_NAMESPACE)
            .field("cached_jobs", &cached)
            .finish_non_exhaustive()
    }
}

impl KvStore {
    /// Open a store over `kv`, reloading any existing job records
    /// into the memory cache.
    ///
    /// Creates the [`KV_NAMESPACE`] namespace on the backend
    /// (idempotent — the backend's `create_namespace` is a no-op if
    /// the namespace already exists). Then reads
    /// [`INDEX_JOBS_KEY`] and issues one `Get` per known UUID.
    /// Records the index references but that fail to deserialize
    /// are logged and skipped rather than failing the whole reload
    /// — a corrupted single-job blob should not brick the scheduler.
    ///
    /// # Errors
    ///
    /// [`StoreError::Internal`] if the backend rejects the
    /// index-read op (e.g. an `Uncertain` outcome). Individual
    /// per-job decode errors are logged and skipped.
    pub fn new(kv: Arc<BackendStore>) -> Result<Self, StoreError> {
        kv.create_namespace(KV_NAMESPACE);
        let ids = read_index(&kv)?;
        let mut cache: HashMap<Uuid, Job> = HashMap::new();
        for id_str in &ids {
            let id = match Uuid::parse_str(id_str) {
                Ok(id) => id,
                Err(e) => {
                    log::warn!(
                        "scheduler.KvStore: dropping bad UUID in index ({id_str}): {e}"
                    );
                    continue;
                }
            };
            match read_job(&kv, id) {
                Ok(Some(job)) => {
                    cache.insert(id, job);
                }
                Ok(None) => {
                    log::warn!(
                        "scheduler.KvStore: index references job {id} not present in KV; \
                         dropping from cache"
                    );
                }
                Err(e) => {
                    log::warn!(
                        "scheduler.KvStore: failed to decode job {id} on reload: {e}; \
                         skipping"
                    );
                }
            }
        }
        Ok(Self {
            kv,
            cache: Mutex::new(cache),
        })
    }

    /// Test-facing accessor for the underlying backend Arc. Used by
    /// the restart-replay integration test to drop this store and
    /// reopen a fresh [`KvStore`] over the same backend.
    #[must_use]
    pub fn backend(&self) -> &Arc<BackendStore> {
        &self.kv
    }

    /// Number of jobs currently in the memory cache. Test-facing.
    ///
    /// # Errors
    ///
    /// [`StoreError::Internal`] on cache-lock poisoning.
    pub fn len(&self) -> Result<usize, StoreError> {
        Ok(self.cache.lock().map_err(poisoned)?.len())
    }

    /// True when zero jobs are cached. Test-facing.
    ///
    /// # Errors
    ///
    /// [`StoreError::Internal`] on cache-lock poisoning.
    pub fn is_empty(&self) -> Result<bool, StoreError> {
        Ok(self.len()? == 0)
    }
}

impl SchedulerStore for KvStore {
    fn put_job(&self, job: Job) -> Result<(), StoreError> {
        let mut cache = self.cache.lock().map_err(poisoned)?;
        let is_new = !cache.contains_key(&job.id);
        // Write-through: KV write MUST succeed before we mutate the
        // cache, so a failed backend leaves the store in the state
        // the caller saw before the call. For a new job, the index
        // is updated first — a partial write where the index lands
        // but the job blob does not is benign (the reload path
        // drops orphan index entries), whereas the reverse would
        // leak a persisted blob the reload cannot find.
        if is_new {
            let mut ids: Vec<String> = cache.keys().map(Uuid::to_string).collect();
            ids.push(job.id.to_string());
            write_index(&self.kv, &ids)?;
        }
        write_job(&self.kv, &job)?;
        cache.insert(job.id, job);
        Ok(())
    }

    fn get_job(&self, id: Uuid) -> Result<Job, StoreError> {
        let cache = self.cache.lock().map_err(poisoned)?;
        cache.get(&id).cloned().ok_or(StoreError::NotFound(id))
    }

    fn delete_job(&self, id: Uuid) -> Result<(), StoreError> {
        let mut cache = self.cache.lock().map_err(poisoned)?;
        if !cache.contains_key(&id) {
            return Err(StoreError::NotFound(id));
        }
        // Write-through order mirrors `put_job`: KV first, cache
        // last. Delete-blob before index-update — an orphan blob
        // (deleted from index, present in KV) is worse than an
        // orphan index entry (which the reload path drops as
        // "not present") because the reload would resurrect the
        // deleted job.
        kv_delete(&self.kv, &job_key(id))?;
        let ids: Vec<String> = cache
            .keys()
            .filter(|k| **k != id)
            .map(Uuid::to_string)
            .collect();
        write_index(&self.kv, &ids)?;
        cache.remove(&id);
        Ok(())
    }

    fn list_jobs(&self) -> Result<Vec<Job>, StoreError> {
        let cache = self.cache.lock().map_err(poisoned)?;
        Ok(cache.values().cloned().collect())
    }

    fn transition(&self, id: Uuid, target: JobState) -> Result<Job, StoreError> {
        let mut cache = self.cache.lock().map_err(poisoned)?;
        // Clone-then-mutate-then-write-then-commit: if the KV write
        // fails, the cached record is unchanged (mutation happens
        // on the clone). Only after write_job returns Ok do we
        // insert the mutated clone back into the cache.
        let mut updated = cache
            .get(&id)
            .cloned()
            .ok_or(StoreError::NotFound(id))?;
        let next = updated
            .state
            .next_after(target)
            .map_err(|(from, to)| StoreError::IllegalTransition { from, to })?;
        updated.state = next;
        write_job(&self.kv, &updated)?;
        cache.insert(id, updated.clone());
        Ok(updated)
    }

    fn append_firing(&self, id: Uuid, firing: Firing) -> Result<(), StoreError> {
        let mut cache = self.cache.lock().map_err(poisoned)?;
        let mut updated = cache
            .get(&id)
            .cloned()
            .ok_or(StoreError::NotFound(id))?;
        // Same ordering as InMemoryStore — stamp last_firing_at
        // first so a debugger inspecting the record mid-append never
        // sees a firing pushed onto the history without the
        // top-level cursor updated.
        updated.last_firing_at = Some(firing.completed_at);
        updated.firings.push(firing);
        write_job(&self.kv, &updated)?;
        cache.insert(id, updated);
        Ok(())
    }

    fn list_firings(&self, id: Uuid) -> Result<Vec<Firing>, StoreError> {
        let cache = self.cache.lock().map_err(poisoned)?;
        let job = cache.get(&id).ok_or(StoreError::NotFound(id))?;
        Ok(job.firings.clone())
    }
}

// ---------------------------------------------------------------------
// KV envelope helpers.
// ---------------------------------------------------------------------

/// One fresh op-id per KV write. The backend's journal is keyed on
/// op-id — a replayed id returns the recorded outcome without
/// re-mutating — so scheduler writes MUST NOT reuse ids across calls.
fn fresh_op_id() -> String {
    Uuid::now_v7().to_string()
}

fn job_key(id: Uuid) -> String {
    format!("{JOB_KEY_PREFIX}{id}")
}

fn kv_get(kv: &BackendStore, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
    let outcome = kv
        .apply(KvOp {
            id: fresh_op_id(),
            idempotency_key: None,
            kind: KvOpKind::Get {
                namespace: KV_NAMESPACE.into(),
                key: key.into(),
            },
        })
        .map_err(backend_err)?;
    match outcome {
        KvOpOutcome::Committed { previous } => Ok(previous),
        KvOpOutcome::Rejected { reason } => Err(StoreError::Internal(format!(
            "scheduler.KvStore: kv rejected get({key}): {reason}"
        ))),
        KvOpOutcome::Uncertain => Err(StoreError::Internal(format!(
            "scheduler.KvStore: kv outcome uncertain on get({key})"
        ))),
    }
}

fn kv_put(kv: &BackendStore, key: &str, value: Vec<u8>) -> Result<(), StoreError> {
    let outcome = kv
        .apply(KvOp {
            id: fresh_op_id(),
            idempotency_key: None,
            kind: KvOpKind::Put {
                namespace: KV_NAMESPACE.into(),
                key: key.into(),
                value,
            },
        })
        .map_err(backend_err)?;
    match outcome {
        KvOpOutcome::Committed { .. } => Ok(()),
        KvOpOutcome::Rejected { reason } => Err(StoreError::Internal(format!(
            "scheduler.KvStore: kv rejected put({key}): {reason}"
        ))),
        KvOpOutcome::Uncertain => Err(StoreError::Internal(format!(
            "scheduler.KvStore: kv outcome uncertain on put({key})"
        ))),
    }
}

fn kv_delete(kv: &BackendStore, key: &str) -> Result<(), StoreError> {
    let outcome = kv
        .apply(KvOp {
            id: fresh_op_id(),
            idempotency_key: None,
            kind: KvOpKind::Delete {
                namespace: KV_NAMESPACE.into(),
                key: key.into(),
            },
        })
        .map_err(backend_err)?;
    match outcome {
        KvOpOutcome::Committed { .. } => Ok(()),
        KvOpOutcome::Rejected { reason } => Err(StoreError::Internal(format!(
            "scheduler.KvStore: kv rejected delete({key}): {reason}"
        ))),
        KvOpOutcome::Uncertain => Err(StoreError::Internal(format!(
            "scheduler.KvStore: kv outcome uncertain on delete({key})"
        ))),
    }
}

fn read_index(kv: &BackendStore) -> Result<Vec<String>, StoreError> {
    match kv_get(kv, INDEX_JOBS_KEY)? {
        None => Ok(Vec::new()),
        Some(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            StoreError::Internal(format!("scheduler.KvStore: index decode: {e}"))
        }),
    }
}

fn write_index(kv: &BackendStore, ids: &[String]) -> Result<(), StoreError> {
    let bytes = serde_json::to_vec(ids).map_err(|e| {
        StoreError::Internal(format!("scheduler.KvStore: index encode: {e}"))
    })?;
    kv_put(kv, INDEX_JOBS_KEY, bytes)
}

fn read_job(kv: &BackendStore, id: Uuid) -> Result<Option<Job>, StoreError> {
    match kv_get(kv, &job_key(id))? {
        None => Ok(None),
        Some(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| {
                StoreError::Internal(format!("scheduler.KvStore: job {id} decode: {e}"))
            }),
    }
}

fn write_job(kv: &BackendStore, job: &Job) -> Result<(), StoreError> {
    let bytes = serde_json::to_vec(job).map_err(|e| {
        StoreError::Internal(format!("scheduler.KvStore: job {} encode: {e}", job.id))
    })?;
    kv_put(kv, &job_key(job.id), bytes)
}

fn backend_err(e: BackendError) -> StoreError {
    // `UnknownNamespace` should be unreachable — `KvStore::new`
    // creates our namespace on construction — but map it defensively.
    // `InjectedBeforeCommit` only fires in test injections and is
    // still an internal-error for our callers.
    StoreError::Internal(format!("scheduler.KvStore: backend error: {e}"))
}

fn poisoned<T>(_e: std::sync::PoisonError<T>) -> StoreError {
    StoreError::Internal(
        "scheduler.KvStore: cache mutex poisoned (a prior write panicked)".into(),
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

    fn fresh_store() -> KvStore {
        let backend: Arc<BackendStore> = Arc::new(BackendStore::new());
        KvStore::new(backend).expect("open store")
    }

    #[test]
    fn put_then_get_round_trips_through_cache() {
        let s = fresh_store();
        let job = mk_job("a");
        let id = job.id;
        s.put_job(job.clone()).unwrap();
        let back = s.get_job(id).unwrap();
        assert_eq!(back.name, "a");
        assert_eq!(back.id, id);
        assert_eq!(s.len().unwrap(), 1);
    }

    #[test]
    fn get_missing_returns_not_found() {
        let s = fresh_store();
        let missing = Uuid::now_v7();
        assert_eq!(s.get_job(missing), Err(StoreError::NotFound(missing)));
    }

    #[test]
    fn list_returns_every_job() {
        let s = fresh_store();
        s.put_job(mk_job("a")).unwrap();
        s.put_job(mk_job("b")).unwrap();
        s.put_job(mk_job("c")).unwrap();
        assert_eq!(s.len().unwrap(), 3);
        let mut names: Vec<String> =
            s.list_jobs().unwrap().into_iter().map(|j| j.name).collect();
        names.sort();
        assert_eq!(names, vec!["a", "b", "c"]);
    }

    #[test]
    fn delete_removes_from_cache_and_kv() {
        let s = fresh_store();
        let job = mk_job("x");
        let id = job.id;
        s.put_job(job).unwrap();
        s.delete_job(id).unwrap();
        assert!(s.is_empty().unwrap());
        assert_eq!(s.delete_job(id), Err(StoreError::NotFound(id)));
    }

    #[test]
    fn transition_enforces_state_graph_and_persists() {
        let s = fresh_store();
        let job = mk_job("t");
        let id = job.id;
        s.put_job(job).unwrap();

        let after = s.transition(id, JobState::Paused).unwrap();
        assert_eq!(after.state, JobState::Paused);
        // Re-read via get_job to confirm the cache landed too.
        assert_eq!(s.get_job(id).unwrap().state, JobState::Paused);

        let err = s.transition(id, JobState::Paused).unwrap_err();
        assert!(matches!(
            err,
            StoreError::IllegalTransition {
                from: JobState::Paused,
                to: JobState::Paused
            }
        ));
    }

    #[test]
    fn append_firing_updates_last_firing_at_and_persists() {
        let s = fresh_store();
        let job = mk_job("f");
        let id = job.id;
        s.put_job(job).unwrap();

        let firing = Firing::new(id, "sched:test".into(), 100, 200, "ok:void".into());
        s.append_firing(id, firing.clone()).unwrap();

        let after = s.get_job(id).unwrap();
        assert_eq!(after.last_firing_at, Some(200));
        assert_eq!(after.firings.len(), 1);

        let firings = s.list_firings(id).unwrap();
        assert_eq!(firings, vec![firing]);
    }

    #[test]
    fn reopen_recovers_jobs_from_kv() {
        let backend: Arc<BackendStore> = Arc::new(BackendStore::new());
        // Scope so the first store drops without dropping the backend.
        let (id_a, id_b) = {
            let s = KvStore::new(backend.clone()).unwrap();
            let a = mk_job("first");
            let b = mk_job("second");
            let ids = (a.id, b.id);
            s.put_job(a).unwrap();
            s.put_job(b).unwrap();
            ids
        };
        // Reopen — cache must repopulate from the KV index.
        let s2 = KvStore::new(backend).unwrap();
        assert_eq!(s2.len().unwrap(), 2);
        assert_eq!(s2.get_job(id_a).unwrap().name, "first");
        assert_eq!(s2.get_job(id_b).unwrap().name, "second");
    }

    #[test]
    fn reopen_preserves_firings_history() {
        let backend: Arc<BackendStore> = Arc::new(BackendStore::new());
        let id = {
            let s = KvStore::new(backend.clone()).unwrap();
            let job = mk_job("history");
            let id = job.id;
            s.put_job(job).unwrap();
            s.append_firing(
                id,
                Firing::new(id, "sched:one".into(), 10, 20, "ok:void".into()),
            )
            .unwrap();
            s.append_firing(
                id,
                Firing::new(id, "sched:two".into(), 30, 40, "ok:rows[1]".into()),
            )
            .unwrap();
            id
        };
        let s2 = KvStore::new(backend).unwrap();
        let firings = s2.list_firings(id).unwrap();
        assert_eq!(firings.len(), 2);
        assert_eq!(firings[0].workflow_id, "sched:one");
        assert_eq!(firings[1].workflow_id, "sched:two");
        assert_eq!(s2.get_job(id).unwrap().last_firing_at, Some(40));
    }

    #[test]
    fn reopen_after_delete_does_not_resurrect_job() {
        let backend: Arc<BackendStore> = Arc::new(BackendStore::new());
        let id = {
            let s = KvStore::new(backend.clone()).unwrap();
            let job = mk_job("gone");
            let id = job.id;
            s.put_job(job).unwrap();
            s.delete_job(id).unwrap();
            id
        };
        let s2 = KvStore::new(backend).unwrap();
        assert!(s2.is_empty().unwrap());
        assert_eq!(s2.get_job(id), Err(StoreError::NotFound(id)));
    }
}
