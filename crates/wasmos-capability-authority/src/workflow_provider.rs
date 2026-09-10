//! ADR-0014 §S4 — authority-side [`WorkflowProvider`] impl.
//!
//! Every `wasmos.capabilities.bulk-grant` CALL mints an
//! `auth:<uuid>` workflow-id and records a [`WorkflowRecord`] the
//! substrate can query. `bulk-grant` is the authority's first
//! workflow-class CALL — the ADR-0011 shape is set-of-grants-in-one-
//! call, which is naturally long-running and naturally reports per-
//! grant progress through the substrate's `describe` step history.
//!
//! # Scaffold posture (S4 first landing)
//!
//! Like the CM's §S3 landing, `bulk-grant` performs its work
//! synchronously inside the sync `ProcedureProvider::invoke`
//! contract. The `Pending → Running → Completed` transitions all
//! happen before `bulk-grant` returns. A later slice that lifts a
//! real async worker (via a tokio Handle attached to the
//! [`crate::CapabilityAuthority`]) can convert the synchronous
//! completion without changing the substrate-visible surface.
//!
//! # Terminal-outcome policy
//!
//! `bulk-grant`'s terminal status reflects the aggregate outcome:
//!
//! - Every grant succeeded → [`WorkflowStatus::Completed`].
//! - At least one grant failed → [`WorkflowStatus::Failed`]. The
//!   substrate's step history carries per-grant success/failure
//!   detail (via [`StepRecord::payload`]) so operators can identify
//!   the exact failure without a second CALL.
//!
//! Partial-success semantics are deliberate — collapsing "5 of 100
//! grants failed" to Completed would hide policy violations in the
//! aggregate view.
//!
//! # In-memory registry
//!
//! Workflows live in an `Arc<Mutex<HashMap<Uuid, WorkflowRecord>>>`
//! on the [`crate::CapabilityAuthority`]. Durability follows in an
//! ADR-0011 Slice-S9+ projection follow-up; the substrate itself
//! does not force it (see ADR-0014 §Persistence — delegate to
//! per-provider store).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;
use wasmos_workflow::{
    StepRecord, WorkflowDescriptor, WorkflowError, WorkflowId, WorkflowProvider, WorkflowStatus,
};

/// Prefix this provider claims. Matches ADR-0014 §Provider-prefix
/// convention — every authority-minted workflow-id is `auth:<uuid>`.
pub const AUTH_WORKFLOW_PREFIX: &str = "auth";

/// One workflow record the authority tracks. Shape mirrors the CM's
/// [`wasmos_component_manager::WorkflowRecord`] for consistency
/// (the pattern is likely to promote up into `wasmos-workflow`
/// itself once §S4 lands and there are three parallel copies).
#[derive(Debug, Clone)]
pub struct WorkflowRecord {
    /// UUIDv7 tail. Full wire-form is `auth:<tail>`.
    pub id: Uuid,
    /// Fully-qualified CALL that spawned the workflow — always
    /// `"wasmos.capabilities.bulk-grant"` for S4's single
    /// workflow-class CALL.
    pub origin: String,
    /// Principal (ADR-0018) that spawned the workflow.
    pub principal: String,
    /// Current lifecycle state.
    pub status: WorkflowStatus,
    /// Wall-clock nanoseconds at workflow start.
    pub started_at_ns: u64,
    /// Wall-clock nanoseconds at the most recent status change.
    pub updated_at_ns: u64,
    /// Wall-clock nanoseconds at terminal transition, or `None`.
    pub completed_at_ns: Option<u64>,
    /// Step history the substrate's `describe` surfaces.
    pub steps: Vec<StepRecord>,
}

impl WorkflowRecord {
    /// Convert to the substrate's descriptor shape.
    #[must_use]
    pub fn to_descriptor(&self) -> WorkflowDescriptor {
        WorkflowDescriptor {
            id: WorkflowId {
                provider: AUTH_WORKFLOW_PREFIX.to_string(),
                tail: self.id.to_string(),
            },
            origin: self.origin.clone(),
            principal: self.principal.clone(),
            status: self.status,
            started_at_ns: self.started_at_ns,
            updated_at_ns: self.updated_at_ns,
            completed_at_ns: self.completed_at_ns,
            // Progress reporting could reasonably surface as
            // "grants-completed / grants-total" — reserved for a
            // follow-up that promotes numeric progress into the
            // substrate descriptor. For S4, the step history's
            // per-grant records already carry the information.
            progress_pct: None,
        }
    }
}

/// Shared in-memory workflow registry.
#[derive(Debug, Default)]
pub struct WorkflowState {
    workflows: Mutex<HashMap<Uuid, WorkflowRecord>>,
}

impl WorkflowState {
    /// Fresh empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a fresh workflow record.
    pub fn insert(&self, record: WorkflowRecord) {
        if let Ok(mut lock) = self.workflows.lock() {
            lock.insert(record.id, record);
        }
    }

    /// Atomically transition status + timestamps + append a step.
    /// Returns `true` on success. See
    /// [`wasmos_component_manager::WorkflowState::transition`] for
    /// the CM-side sibling of this API.
    pub fn transition(
        &self,
        id: Uuid,
        new_status: WorkflowStatus,
        now_ns: u64,
        terminal: bool,
        step: StepRecord,
    ) -> bool {
        let Ok(mut lock) = self.workflows.lock() else {
            return false;
        };
        let Some(record) = lock.get_mut(&id) else {
            return false;
        };
        record.status = new_status;
        record.updated_at_ns = now_ns;
        if terminal {
            record.completed_at_ns = Some(now_ns);
        }
        record.steps.push(step);
        true
    }

    /// Append a step to an existing workflow WITHOUT changing its
    /// status. Used by `bulk-grant`'s per-grant loop to record the
    /// success/failure of each individual grant while the
    /// workflow-level status stays `Running` until the loop
    /// terminates.
    pub fn append_step(&self, id: Uuid, now_ns: u64, step: StepRecord) -> bool {
        let Ok(mut lock) = self.workflows.lock() else {
            return false;
        };
        let Some(record) = lock.get_mut(&id) else {
            return false;
        };
        record.updated_at_ns = now_ns;
        record.steps.push(step);
        true
    }

    /// Snapshot every registered workflow-id.
    #[must_use]
    pub fn all_ids(&self) -> Vec<Uuid> {
        self.workflows
            .lock()
            .map(|lock| lock.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Look up a workflow by id.
    #[must_use]
    pub fn get(&self, id: Uuid) -> Option<WorkflowRecord> {
        self.workflows.lock().ok()?.get(&id).cloned()
    }
}

/// [`WorkflowProvider`] wrapping a shared [`WorkflowState`].
pub struct AuthorityWorkflowProvider {
    state: Arc<WorkflowState>,
}

impl std::fmt::Debug for AuthorityWorkflowProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorityWorkflowProvider")
            .field("state", &"<Arc<WorkflowState>>")
            .finish()
    }
}

impl AuthorityWorkflowProvider {
    /// Wrap `state` as a workflow provider.
    #[must_use]
    pub fn new(state: Arc<WorkflowState>) -> Self {
        Self { state }
    }

    /// Convenience — wrap in `Arc` for handing to
    /// `WorkflowSubstrate::install_workflow`.
    #[must_use]
    pub fn shared(state: Arc<WorkflowState>) -> Arc<dyn WorkflowProvider> {
        Arc::new(Self::new(state))
    }
}

impl WorkflowProvider for AuthorityWorkflowProvider {
    fn provider_prefix(&self) -> &str {
        AUTH_WORKFLOW_PREFIX
    }

    fn status(&self, id: &WorkflowId) -> Result<WorkflowDescriptor, WorkflowError> {
        let uuid = parse_tail(&id.tail)?;
        self.state
            .get(uuid)
            .map(|r| r.to_descriptor())
            .ok_or(WorkflowError::NotFound)
    }

    fn describe(&self, id: &WorkflowId) -> Result<Vec<StepRecord>, WorkflowError> {
        let uuid = parse_tail(&id.tail)?;
        self.state
            .get(uuid)
            .map(|r| r.steps.clone())
            .ok_or(WorkflowError::NotFound)
    }

    fn cancel(&self, id: &WorkflowId, _reason: &str) -> Result<(), WorkflowError> {
        // S4 scaffold — bulk-grant completes synchronously inside
        // the CALL. Every recorded workflow is already terminal by
        // the time cancel could reach it. Same guardrail as the
        // CM §S3 landing.
        let uuid = parse_tail(&id.tail)?;
        let record = self.state.get(uuid).ok_or(WorkflowError::NotFound)?;
        if record.status.is_terminal() {
            Err(WorkflowError::AlreadyTerminal)
        } else {
            Err(WorkflowError::Internal(
                "authority workflow cancel not yet wired for non-terminal \
                 states — the S4 scaffold completes bulk-grant synchronously"
                    .into(),
            ))
        }
    }

    fn list_ids(&self, _principal_filter: Option<&str>) -> Vec<WorkflowId> {
        self.state
            .all_ids()
            .into_iter()
            .map(|id| WorkflowId {
                provider: AUTH_WORKFLOW_PREFIX.to_string(),
                tail: id.to_string(),
            })
            .collect()
    }
}

fn parse_tail(tail: &str) -> Result<Uuid, WorkflowError> {
    Uuid::parse_str(tail).map_err(|e| {
        WorkflowError::WrongProvider(format!("authority workflow tail must be a UUIDv7: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_record(id: Uuid, status: WorkflowStatus) -> WorkflowRecord {
        WorkflowRecord {
            id,
            origin: "wasmos.capabilities.bulk-grant".into(),
            principal: "test:principal".into(),
            status,
            started_at_ns: 100,
            updated_at_ns: 200,
            completed_at_ns: if status.is_terminal() {
                Some(200)
            } else {
                None
            },
            steps: Vec::new(),
        }
    }

    #[test]
    fn prefix_is_auth() {
        let provider = AuthorityWorkflowProvider::new(Arc::new(WorkflowState::new()));
        assert_eq!(provider.provider_prefix(), "auth");
    }

    #[test]
    fn status_on_known_workflow_returns_descriptor() {
        let state = Arc::new(WorkflowState::new());
        let id = Uuid::now_v7();
        state.insert(a_record(id, WorkflowStatus::Completed));
        let provider = AuthorityWorkflowProvider::new(Arc::clone(&state));
        let desc = provider
            .status(&WorkflowId {
                provider: "auth".into(),
                tail: id.to_string(),
            })
            .expect("known workflow");
        assert_eq!(desc.status, WorkflowStatus::Completed);
        assert_eq!(desc.origin, "wasmos.capabilities.bulk-grant");
    }

    #[test]
    fn status_on_unknown_returns_not_found() {
        let state = Arc::new(WorkflowState::new());
        let provider = AuthorityWorkflowProvider::new(state);
        let err = provider
            .status(&WorkflowId {
                provider: "auth".into(),
                tail: Uuid::now_v7().to_string(),
            })
            .expect_err("unknown");
        assert_eq!(err, WorkflowError::NotFound);
    }

    #[test]
    fn status_on_malformed_tail_returns_wrong_provider() {
        let state = Arc::new(WorkflowState::new());
        let provider = AuthorityWorkflowProvider::new(state);
        let err = provider
            .status(&WorkflowId {
                provider: "auth".into(),
                tail: "not-a-uuid".into(),
            })
            .expect_err("malformed");
        assert!(matches!(err, WorkflowError::WrongProvider(_)));
    }

    #[test]
    fn cancel_on_terminal_returns_already_terminal() {
        let state = Arc::new(WorkflowState::new());
        let id = Uuid::now_v7();
        state.insert(a_record(id, WorkflowStatus::Completed));
        let provider = AuthorityWorkflowProvider::new(state);
        assert_eq!(
            provider.cancel(
                &WorkflowId {
                    provider: "auth".into(),
                    tail: id.to_string(),
                },
                "any"
            ),
            Err(WorkflowError::AlreadyTerminal)
        );
    }

    #[test]
    fn cancel_on_unknown_returns_not_found() {
        let state = Arc::new(WorkflowState::new());
        let provider = AuthorityWorkflowProvider::new(state);
        assert_eq!(
            provider.cancel(
                &WorkflowId {
                    provider: "auth".into(),
                    tail: Uuid::now_v7().to_string(),
                },
                "any"
            ),
            Err(WorkflowError::NotFound)
        );
    }

    #[test]
    fn list_ids_returns_all_registered() {
        let state = Arc::new(WorkflowState::new());
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        state.insert(a_record(a, WorkflowStatus::Completed));
        state.insert(a_record(b, WorkflowStatus::Failed));
        let provider = AuthorityWorkflowProvider::new(state);
        let ids: Vec<Uuid> = provider
            .list_ids(None)
            .into_iter()
            .filter_map(|id| Uuid::parse_str(&id.tail).ok())
            .collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&a));
        assert!(ids.contains(&b));
    }

    #[test]
    fn transition_advances_status_and_appends_step() {
        let state = WorkflowState::new();
        let id = Uuid::now_v7();
        state.insert(a_record(id, WorkflowStatus::Pending));
        assert!(state.transition(
            id,
            WorkflowStatus::Running,
            250,
            false,
            StepRecord {
                seq: 0,
                timestamp_ns: 250,
                kind: "running".into(),
                payload: None,
                correlation_id: None,
            }
        ));
        let r = state.get(id).expect("still there");
        assert_eq!(r.status, WorkflowStatus::Running);
        assert!(r.completed_at_ns.is_none());
        assert_eq!(r.steps.len(), 1);
    }

    #[test]
    fn append_step_records_progress_without_changing_status() {
        let state = WorkflowState::new();
        let id = Uuid::now_v7();
        state.insert(a_record(id, WorkflowStatus::Running));
        // Append two per-grant steps.
        assert!(state.append_step(
            id,
            300,
            StepRecord {
                seq: 1,
                timestamp_ns: 300,
                kind: "grant-applied".into(),
                payload: Some(r#"{"grant_id":"..."}"#.into()),
                correlation_id: None,
            }
        ));
        assert!(state.append_step(
            id,
            310,
            StepRecord {
                seq: 2,
                timestamp_ns: 310,
                kind: "grant-applied".into(),
                payload: Some(r#"{"grant_id":"..."}"#.into()),
                correlation_id: None,
            }
        ));
        let r = state.get(id).expect("still there");
        assert_eq!(r.status, WorkflowStatus::Running, "status must not change");
        assert_eq!(r.updated_at_ns, 310);
        assert_eq!(r.steps.len(), 2);
    }
}
