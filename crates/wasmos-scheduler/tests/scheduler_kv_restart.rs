//! Slice-S3 restart-replay integration.
//!
//! Proves the KV-backed `SchedulerStore` holds enough state on the
//! `wasm-continuity-kv-backend::KvStore` substrate to survive host
//! restart. The test flow simulates the restart shape ADR-0013
//! §Persistence commits to:
//!
//! 1. Construct a backend `KvStore`, wrap it in `wasmos_scheduler::KvStore`.
//! 2. Schedule a job (Trigger::After(60)) + append a firing on it.
//! 3. **Drop** the scheduler store.
//! 4. Reopen a **fresh** `wasmos_scheduler::KvStore` over the SAME
//!    backend Arc — this is the observable "same KV substrate, new
//!    process" shape.
//! 5. Assert `list()` sees the job; `describe()` sees the firing.
//!
//! The backend is in-memory so the test does not depend on any
//! on-disk persistence — the ADR-0013 §Persistence contract is about
//! reload semantics through the KV substrate, not durable storage.
//! A future filesystem-backed test would swap only the backend
//! construction; the assertions are identical.
//!
//! Slice-S2's `wasmos_runtime`-based `scheduler_sql.rs` integration
//! test covers the SQL surface end-to-end. This suite deliberately
//! stays below that surface — it drives `SchedulerStore` methods
//! directly so a KV-persistence regression fails one-hop from the
//! store implementation rather than through the whole CALL pipeline.

use std::sync::Arc;

use uuid::Uuid;
use wasm_continuity_kv_backend::KvStore as BackendStore;
use wasmos_scheduler::{Firing, Job, JobState, KvStore, SchedulerStore, Trigger};
use wasmos_sql_types::procedures::ProcedureError;

/// Schedule an `After(60)` job through the store, append one firing
/// on it, then drop the scheduler store. Returns the backend Arc so
/// the caller can reopen a fresh `KvStore` over the same state.
fn seed_and_drop(backend: Arc<BackendStore>) -> (Uuid, String) {
    let store = KvStore::new(backend).expect("open KV store");

    let id = Uuid::now_v7();
    let job = Job::new(
        id,
        "post-restart".into(),
        "wasmos.system.refresh".into(),
        "[]".into(),
        Trigger::After(60),
        // Explicit created_at so the After anchor is deterministic.
        1_700_000_000_u64 * 1_000_000_000,
    );
    store.put_job(job).expect("put_job");

    let wf = format!("sched:{}", Uuid::now_v7());
    let firing = Firing::new(
        id,
        wf.clone(),
        1_700_000_010_u64 * 1_000_000_000,
        1_700_000_011_u64 * 1_000_000_000,
        "ok:void".into(),
    );
    store.append_firing(id, firing).expect("append_firing");

    // Drop the wasmos scheduler store — the backend Arc lives on.
    drop(store);
    (id, wf)
}

#[test]
fn job_survives_scheduler_store_drop_and_reopen() {
    let backend: Arc<BackendStore> = Arc::new(BackendStore::new());
    let (id, _wf) = seed_and_drop(backend.clone());

    // Fresh KvStore over the same backend — this is the "host
    // restarted" shape.
    let reopened = KvStore::new(backend).expect("reopen KV store");

    let jobs = reopened.list_jobs().expect("list_jobs");
    assert_eq!(jobs.len(), 1, "reopen must see exactly the one seeded job");

    let job = reopened.get_job(id).expect("get_job");
    assert_eq!(job.id, id);
    assert_eq!(job.name, "post-restart");
    assert_eq!(job.target, "wasmos.system.refresh");
    assert_eq!(job.state, JobState::Scheduled);
    assert!(
        matches!(job.trigger, Trigger::After(60)),
        "trigger survived: {:?}",
        job.trigger
    );
}

#[test]
fn firing_history_survives_scheduler_store_drop_and_reopen() {
    let backend: Arc<BackendStore> = Arc::new(BackendStore::new());
    let (id, wf) = seed_and_drop(backend.clone());

    let reopened = KvStore::new(backend).expect("reopen KV store");

    let firings = reopened
        .list_firings(id)
        .expect("list_firings post-restart");
    assert_eq!(firings.len(), 1, "one firing seeded before restart");
    let f = &firings[0];
    assert_eq!(f.job_id, id);
    assert_eq!(f.workflow_id, wf);
    assert_eq!(f.result_summary, "ok:void");

    // `describe`-equivalent view: get_job returns the job with its
    // firings vector populated inline (that's how S2 stores them and
    // how S3 reloads them).
    let job = reopened.get_job(id).expect("get_job post-restart");
    assert_eq!(job.firings.len(), 1);
    assert_eq!(
        job.last_firing_at,
        Some(1_700_000_011_u64 * 1_000_000_000),
        "last_firing_at survived the drop"
    );
}

/// A `cancel`/transition performed before drop must remain observable
/// after reopen — proves state-mutations flow through the KV write
/// path, not just the memory cache.
#[test]
fn state_transition_survives_reopen() {
    let backend: Arc<BackendStore> = Arc::new(BackendStore::new());
    let store = KvStore::new(backend.clone()).unwrap();
    let id = Uuid::now_v7();
    let job = Job::new(
        id,
        "will-be-cancelled".into(),
        "wasmos.system.refresh".into(),
        "[]".into(),
        Trigger::OnceOnBoot,
        0,
    );
    store.put_job(job).unwrap();
    store.transition(id, JobState::Cancelled).unwrap();
    drop(store);

    let reopened = KvStore::new(backend).unwrap();
    assert_eq!(
        reopened.get_job(id).unwrap().state,
        JobState::Cancelled,
        "Cancelled state survived reopen"
    );
}

/// Multi-job reopen — every job survives, every job's firings survive.
#[test]
fn many_jobs_survive_reopen_in_full() {
    let backend: Arc<BackendStore> = Arc::new(BackendStore::new());
    let mut ids = Vec::new();
    {
        let store = KvStore::new(backend.clone()).unwrap();
        for i in 0..5 {
            let id = Uuid::now_v7();
            let job = Job::new(
                id,
                format!("job-{i}"),
                "wasmos.system.refresh".into(),
                "[]".into(),
                Trigger::OnceOnBoot,
                0,
            );
            store.put_job(job).unwrap();
            for k in 0..3 {
                store
                    .append_firing(
                        id,
                        Firing::new(
                            id,
                            format!("sched:{i}-{k}"),
                            10 + k,
                            20 + k,
                            "ok:void".into(),
                        ),
                    )
                    .unwrap();
            }
            ids.push(id);
        }
    }

    let reopened = KvStore::new(backend).unwrap();
    assert_eq!(reopened.list_jobs().unwrap().len(), 5);
    for (i, id) in ids.iter().enumerate() {
        let job = reopened.get_job(*id).unwrap();
        assert_eq!(job.name, format!("job-{i}"));
        assert_eq!(job.firings.len(), 3, "3 firings for job-{i}");
        for (k, f) in job.firings.iter().enumerate() {
            assert_eq!(f.workflow_id, format!("sched:{i}-{k}"));
        }
    }
}

/// Cron parse failure at store time: sanity-check that an invalid
/// cron string never reaches the store via the `schedule` procedure
/// path. This is a store-adjacent regression: the store itself
/// happily accepts any string — the parser gate lives in
/// `procedures::handle_schedule`, exercised end-to-end elsewhere,
/// and we surface an equivalent unit assertion here so a future
/// change to the parser gate that skipped the KV store's test
/// suite would still trip a KV-flavored failure.
#[test]
fn cron_parse_gate_still_rejects_garbage() {
    // We reach the same public parser handle_schedule uses.
    let err = wasmos_scheduler::cron_parse::parse_cron("this is not cron")
        .expect_err("garbage cron must reject");
    assert!(
        matches!(err, ProcedureError::InvalidArgument(_)),
        "want InvalidArgument, got {err:?}"
    );
}
