//! ADR-0014 §S2 — scheduler-side [`WorkflowProvider`] impl.
//!
//! Registers under the `sched` prefix. Every firing the scheduler
//! has ever recorded is a workflow — its wire-form id is
//! `sched:<firing-uuid>` (the same string
//! `wasmos.scheduler.trigger-now` returns and the driver task mints
//! per fired occurrence). This provider walks the scheduler's
//! [`SchedulerStore`] to hydrate the substrate's typed vocabulary.
//!
//! # Terminal-by-construction
//!
//! Every firing recorded in the store is already terminal: the
//! scheduler only appends a firing after `dispatcher.dispatch(...)`
//! has returned (or errored) — see the [`crate::jobs::Firing`]
//! docstring for the guarantee. `status()` therefore always
//! returns [`WorkflowStatus::Completed`] or [`WorkflowStatus::Failed`];
//! `cancel()` returns [`WorkflowError::AlreadyTerminal`] for every
//! recorded firing.
//!
//! Cancelling a scheduled JOB (which may have future firings) still
//! flows through `wasmos.scheduler.cancel(job-id)` — a job is not
//! a workflow, it's a workflow-emitter. The substrate deals with
//! individual firings; the scheduler's admin CALLs deal with jobs.
//!
//! # Cost model
//!
//! `find_firing` scans every job's firing history for a matching
//! wire-form id. That is `O(jobs × firings-per-job)` per lookup —
//! bounded in practice by operator query patterns (few dashboard
//! reads per second, small firing counts per job). A firing-id →
//! job-id index is a straightforward follow-up if the substrate
//! sees heavy list-by-id traffic; for the §S1 acceptance criterion
//! the linear walk is sufficient.

use std::sync::Arc;

use wasmos_workflow::{
    StepRecord, WorkflowDescriptor, WorkflowError, WorkflowId, WorkflowProvider, WorkflowStatus,
};

use crate::jobs::{Firing, Job};
use crate::store::SchedulerStore;

/// Wire-format prefix this provider claims. Matches
/// [`crate::procedures::WORKFLOW_ID_PREFIX`] with the trailing `:`
/// stripped — the substrate reasons about the prefix half of the
/// wire form, the procedures module about the whole marker.
pub const SCHED_WORKFLOW_PREFIX: &str = "sched";

/// [`WorkflowProvider`] wrapping a shared [`SchedulerStore`].
/// Constructed by the runtime bootstrap alongside the scheduler
/// engine and registered on the [`wasmos_workflow::WorkflowSubstrate`]
/// via `install_workflow`.
pub struct SchedulerWorkflowProvider {
    store: Arc<dyn SchedulerStore>,
}

impl std::fmt::Debug for SchedulerWorkflowProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SchedulerWorkflowProvider")
            .field("store", &"<Arc<dyn SchedulerStore>>")
            .finish()
    }
}

impl SchedulerWorkflowProvider {
    /// Wrap `store` as a workflow provider.
    #[must_use]
    pub fn new(store: Arc<dyn SchedulerStore>) -> Self {
        Self { store }
    }

    /// Convenience — wrap the store in `Arc` for handing to
    /// `WorkflowSubstrate::install_workflow`.
    #[must_use]
    pub fn shared(store: Arc<dyn SchedulerStore>) -> Arc<dyn WorkflowProvider> {
        Arc::new(Self::new(store))
    }

    /// Locate the `(job, firing)` for a wire-form id. Scans every
    /// job's firing history. Returns `None` if no firing carries the
    /// exact wire-form id — either the tail is malformed or the
    /// firing was purged (or never recorded).
    fn find_firing(&self, wire_id: &str) -> Option<(Job, Firing)> {
        let jobs = self.store.list_jobs().ok()?;
        for job in jobs {
            if let Some(firing) = job
                .firings
                .iter()
                .find(|f| f.workflow_id == wire_id)
                .cloned()
            {
                return Some((job, firing));
            }
        }
        None
    }

    /// Classify a scheduler [`Firing`] into a substrate
    /// [`WorkflowStatus`]. Result summaries the scheduler mints
    /// today follow the stringly-typed shape: `"ok:void"`,
    /// `"ok:rows[N]"`, `"ok:workflow-id"`, `"err:<variant>"` (see
    /// [`crate::jobs::Firing::result_summary`]).
    fn classify_status(result_summary: &str) -> WorkflowStatus {
        if result_summary.starts_with("err:") {
            WorkflowStatus::Failed
        } else {
            WorkflowStatus::Completed
        }
    }
}

impl WorkflowProvider for SchedulerWorkflowProvider {
    fn provider_prefix(&self) -> &str {
        SCHED_WORKFLOW_PREFIX
    }

    fn status(&self, id: &WorkflowId) -> Result<WorkflowDescriptor, WorkflowError> {
        let wire_id = id.wire_form();
        let (job, firing) = self.find_firing(&wire_id).ok_or(WorkflowError::NotFound)?;
        let status = Self::classify_status(&firing.result_summary);
        Ok(WorkflowDescriptor {
            id: id.clone(),
            // Origin traces the scheduler CALL surface — every
            // firing came in via either the timer-driver's
            // `dispatch_and_record` (job) or an operator's
            // `wasmos.scheduler.trigger-now(job_id)`. Use the
            // job_id to make the linkage explicit; a downstream
            // JOIN against wasmos.scheduler.jobs.jobs surfaces the
            // full trigger + target.
            origin: format!("wasmos.scheduler.job:{}", job.id),
            // Scheduler firings do not carry the invocation
            // principal today — the workflow CALL that spawned
            // them (`trigger-now` or the driver task) recorded
            // audit fields upstream but the firing itself is a
            // system-side record. Empty string signals "system"
            // per the substrate's convention.
            principal: String::new(),
            status,
            started_at_ns: firing.started_at,
            updated_at_ns: firing.completed_at,
            completed_at_ns: Some(firing.completed_at),
            // Firings run to completion in a single dispatch call;
            // there is no partial progress to report. `Some(100)`
            // for terminal states matches the "workflow is done"
            // reading operators expect.
            progress_pct: Some(100),
        })
    }

    fn describe(&self, id: &WorkflowId) -> Result<Vec<StepRecord>, WorkflowError> {
        let wire_id = id.wire_form();
        let (_job, firing) = self.find_firing(&wire_id).ok_or(WorkflowError::NotFound)?;
        let terminal_kind = if firing.result_summary.starts_with("err:") {
            "failed"
        } else {
            "completed"
        };
        // Two-step history — started + terminal — until the
        // scheduler grows mid-dispatch progress reporting (see
        // ADR-0013 §Consequences). The result_summary rides on the
        // terminal step's payload so operators can see the outcome
        // without a second CALL.
        let payload = serde_json::json!({
            "result_summary": firing.result_summary,
            "job_id": firing.job_id.to_string(),
        })
        .to_string();
        Ok(vec![
            StepRecord {
                seq: 0,
                timestamp_ns: firing.started_at,
                kind: "started".into(),
                payload: None,
                correlation_id: None,
            },
            StepRecord {
                seq: 1,
                timestamp_ns: firing.completed_at,
                kind: terminal_kind.into(),
                payload: Some(payload),
                correlation_id: None,
            },
        ])
    }

    fn cancel(&self, id: &WorkflowId, _reason: &str) -> Result<(), WorkflowError> {
        // Every recorded firing is already-terminal by construction
        // (see Firing docstring). Report AlreadyTerminal for known
        // firings; NotFound for unknown ones. Operators wanting to
        // cancel a scheduled JOB (which may have future firings)
        // use wasmos.scheduler.cancel(job_id) — a job is a
        // workflow-emitter, not a workflow.
        let wire_id = id.wire_form();
        if self.find_firing(&wire_id).is_some() {
            Err(WorkflowError::AlreadyTerminal)
        } else {
            Err(WorkflowError::NotFound)
        }
    }

    fn list_ids(&self, _principal_filter: Option<&str>) -> Vec<WorkflowId> {
        // Flatten all firings across all jobs. `principal_filter`
        // is ignored because scheduler firings do not carry the
        // invocation principal today (see `status()` docstring for
        // the rationale). Malformed wire-form ids in the store are
        // silently dropped — a store-side invariant violation, not
        // a query-time error.
        let Ok(jobs) = self.store.list_jobs() else {
            return Vec::new();
        };
        jobs.iter()
            .flat_map(|j| j.firings.iter())
            .filter_map(|f| WorkflowId::parse(&f.workflow_id).ok())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{Job, JobState, Trigger};
    use crate::store::InMemoryStore;
    use uuid::Uuid;

    fn fresh_store_with_two_firings() -> (Arc<dyn SchedulerStore>, Uuid, String, String) {
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let job_id = Uuid::now_v7();
        let job = Job {
            id: job_id,
            name: "test-job".into(),
            target: "wasmos.test.echo".into(),
            arguments_json: "[]".into(),
            trigger: Trigger::OnceOnBoot,
            state: JobState::Scheduled,
            created_at: 0,
            last_firing_at: None,
            firings: Vec::new(),
        };
        store.put_job(job).expect("put job");
        // Two firings — one success, one failure — same job.
        let ok_id = format!("sched:{}", Uuid::now_v7());
        let err_id = format!("sched:{}", Uuid::now_v7());
        store
            .append_firing(
                job_id,
                Firing::new(job_id, ok_id.clone(), 100, 200, "ok:void".into()),
            )
            .expect("append ok firing");
        store
            .append_firing(
                job_id,
                Firing::new(job_id, err_id.clone(), 300, 400, "err:trap".into()),
            )
            .expect("append err firing");
        (store, job_id, ok_id, err_id)
    }

    #[test]
    fn provider_prefix_is_sched() {
        let provider = SchedulerWorkflowProvider::new(Arc::new(InMemoryStore::new()));
        assert_eq!(provider.provider_prefix(), "sched");
    }

    #[test]
    fn status_returns_completed_for_ok_firing() {
        let (store, _job_id, ok_id, _err_id) = fresh_store_with_two_firings();
        let provider = SchedulerWorkflowProvider::new(store);
        let id = WorkflowId::parse(&ok_id).expect("parseable");
        let desc = provider.status(&id).expect("status on known firing");
        assert_eq!(desc.status, WorkflowStatus::Completed);
        assert_eq!(desc.started_at_ns, 100);
        assert_eq!(desc.updated_at_ns, 200);
        assert_eq!(desc.completed_at_ns, Some(200));
        assert_eq!(desc.progress_pct, Some(100));
        assert!(desc.origin.starts_with("wasmos.scheduler.job:"));
    }

    #[test]
    fn status_returns_failed_for_err_firing() {
        let (store, _job_id, _ok_id, err_id) = fresh_store_with_two_firings();
        let provider = SchedulerWorkflowProvider::new(store);
        let id = WorkflowId::parse(&err_id).expect("parseable");
        let desc = provider.status(&id).expect("status");
        assert_eq!(desc.status, WorkflowStatus::Failed);
    }

    #[test]
    fn status_on_unknown_firing_returns_not_found() {
        let (store, _job_id, _ok_id, _err_id) = fresh_store_with_two_firings();
        let provider = SchedulerWorkflowProvider::new(store);
        let unknown = WorkflowId {
            provider: "sched".into(),
            tail: Uuid::now_v7().to_string(),
        };
        assert_eq!(provider.status(&unknown), Err(WorkflowError::NotFound));
    }

    #[test]
    fn describe_returns_two_step_history_for_ok_firing() {
        let (store, _job_id, ok_id, _err_id) = fresh_store_with_two_firings();
        let provider = SchedulerWorkflowProvider::new(store);
        let id = WorkflowId::parse(&ok_id).expect("parseable");
        let steps = provider.describe(&id).expect("describe");
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].seq, 0);
        assert_eq!(steps[0].kind, "started");
        assert_eq!(steps[0].timestamp_ns, 100);
        assert!(steps[0].payload.is_none());
        assert_eq!(steps[1].seq, 1);
        assert_eq!(steps[1].kind, "completed");
        assert_eq!(steps[1].timestamp_ns, 200);
        let payload = steps[1].payload.as_deref().expect("payload");
        assert!(payload.contains("ok:void"));
    }

    #[test]
    fn describe_terminal_kind_reflects_result_prefix() {
        let (store, _job_id, _ok_id, err_id) = fresh_store_with_two_firings();
        let provider = SchedulerWorkflowProvider::new(store);
        let id = WorkflowId::parse(&err_id).expect("parseable");
        let steps = provider.describe(&id).expect("describe");
        assert_eq!(steps[1].kind, "failed");
        assert!(steps[1].payload.as_deref().unwrap().contains("err:trap"));
    }

    #[test]
    fn cancel_recorded_firing_returns_already_terminal() {
        let (store, _job_id, ok_id, _err_id) = fresh_store_with_two_firings();
        let provider = SchedulerWorkflowProvider::new(store);
        let id = WorkflowId::parse(&ok_id).expect("parseable");
        // Firing is already terminal by construction. Cancel must
        // surface that shape rather than pretending it did work.
        assert_eq!(
            provider.cancel(&id, "operator-abort"),
            Err(WorkflowError::AlreadyTerminal)
        );
    }

    #[test]
    fn cancel_unknown_firing_returns_not_found() {
        let (store, _job_id, _ok_id, _err_id) = fresh_store_with_two_firings();
        let provider = SchedulerWorkflowProvider::new(store);
        let unknown = WorkflowId {
            provider: "sched".into(),
            tail: Uuid::now_v7().to_string(),
        };
        assert_eq!(
            provider.cancel(&unknown, "any"),
            Err(WorkflowError::NotFound)
        );
    }

    #[test]
    fn list_ids_flattens_firings_across_jobs() {
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let job_a = Uuid::now_v7();
        let job_b = Uuid::now_v7();
        store
            .put_job(Job {
                id: job_a,
                name: "a".into(),
                target: "wasmos.test.a".into(),
                arguments_json: "[]".into(),
                trigger: Trigger::OnceOnBoot,
                state: JobState::Scheduled,
                created_at: 0,
                last_firing_at: None,
                firings: Vec::new(),
            })
            .expect("put a");
        store
            .put_job(Job {
                id: job_b,
                name: "b".into(),
                target: "wasmos.test.b".into(),
                arguments_json: "[]".into(),
                trigger: Trigger::OnceOnBoot,
                state: JobState::Scheduled,
                created_at: 0,
                last_firing_at: None,
                firings: Vec::new(),
            })
            .expect("put b");
        let a1 = format!("sched:{}", Uuid::now_v7());
        let a2 = format!("sched:{}", Uuid::now_v7());
        let b1 = format!("sched:{}", Uuid::now_v7());
        store
            .append_firing(
                job_a,
                Firing::new(job_a, a1.clone(), 1, 2, "ok:void".into()),
            )
            .unwrap();
        store
            .append_firing(
                job_a,
                Firing::new(job_a, a2.clone(), 3, 4, "ok:void".into()),
            )
            .unwrap();
        store
            .append_firing(
                job_b,
                Firing::new(job_b, b1.clone(), 5, 6, "ok:void".into()),
            )
            .unwrap();
        let provider = SchedulerWorkflowProvider::new(store);
        let ids: Vec<String> = provider
            .list_ids(None)
            .into_iter()
            .map(|id| id.wire_form())
            .collect();
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&a1));
        assert!(ids.contains(&a2));
        assert!(ids.contains(&b1));
    }

    #[test]
    fn list_ids_empty_store_returns_empty_vec() {
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let provider = SchedulerWorkflowProvider::new(store);
        assert!(provider.list_ids(None).is_empty());
        // Principal filter ignored — same empty result.
        assert!(provider.list_ids(Some("any")).is_empty());
    }
}
