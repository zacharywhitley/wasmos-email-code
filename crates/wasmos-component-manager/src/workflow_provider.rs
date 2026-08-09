//! ADR-0014 §S3 — component-manager-side [`WorkflowProvider`] impl.
//!
//! Every `wasmos.components.start` CALL mints a `cm:<uuid>`
//! workflow-id and records a [`WorkflowRecord`] the substrate can
//! query. Closes the ADR-0010 §Slice E synthetic-terminal caveat —
//! `start` returns a real workflow-id backed by a real record whose
//! status transitions [`WorkflowStatus::Pending`] →
//! [`WorkflowStatus::Running`] → [`WorkflowStatus::Completed`] (or
//! [`WorkflowStatus::Failed`]) as the load / instantiate flow
//! resolves.
//!
//! # Scaffold posture (S3 first landing)
//!
//! The Slice-A fabrication path in `handle_start` is still what
//! produces the CM's component record — the ADR-0010 §Slice E
//! promise of real async load+instantiate lands with the workflow
//! substrate consumer, not here. What S3 changes is the *workflow
//! bookkeeping* around it: `start` records a Pending workflow,
//! runs the fabrication, transitions to Completed (or Failed),
//! and returns `cm:<uuid>`. The transitions today happen
//! synchronously inside `handle_start`; a later slice that lifts
//! real async load+instantiate can convert the synchronous
//! completion into a spawned worker without changing the substrate-
//! visible surface.
//!
//! # In-memory registry
//!
//! Workflows live in an `Arc<Mutex<HashMap<Uuid, WorkflowRecord>>>`
//! on the [`crate::ComponentManager`]. Durability follows in the
//! ADR-0010 Slice-E projection follow-up; the substrate itself
//! does not force it (see ADR-0014 §Persistence — delegate to
//! per-provider store).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;
use wasmos_workflow::{
    StepRecord, WorkflowDescriptor, WorkflowError, WorkflowId, WorkflowProvider,
    WorkflowStatus,
};

/// Prefix this provider claims. Matches ADR-0014 §Provider-prefix
/// convention — every CM-minted workflow-id is `cm:<uuid>`.
pub const CM_WORKFLOW_PREFIX: &str = "cm";

/// One workflow record the CM tracks. Same fields as
/// [`WorkflowDescriptor`] plus the step history the substrate
/// surfaces via `describe`.
///
/// Held under a shared `Mutex` inside [`WorkflowState`] so
/// `handle_start`'s progression through `Pending → Running →
/// Completed` transitions can be observed atomically by a
/// concurrent `wasmos.workflow.status(...)` reader.
#[derive(Debug, Clone)]
pub struct WorkflowRecord {
    /// UUIDv7 tail. The full wire-form id is `cm:<tail>`.
    pub id: Uuid,
    /// Fully-qualified CALL that spawned the workflow — always
    /// `"wasmos.components.start"` for S3.
    pub origin: String,
    /// Principal (ADR-0018) that spawned the workflow.
    pub principal: String,
    /// Current lifecycle state. Transitions monotonically toward a
    /// terminal state (`Completed` / `Failed`) — the S3 scaffold
    /// does the transitions synchronously inside `handle_start`.
    pub status: WorkflowStatus,
    /// Wall-clock nanoseconds at workflow start.
    pub started_at_ns: u64,
    /// Wall-clock nanoseconds at the most recent status change.
    pub updated_at_ns: u64,
    /// Wall-clock nanoseconds at terminal transition, or `None` if
    /// still non-terminal.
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
                provider: CM_WORKFLOW_PREFIX.to_string(),
                tail: self.id.to_string(),
            },
            origin: self.origin.clone(),
            principal: self.principal.clone(),
            status: self.status,
            started_at_ns: self.started_at_ns,
            updated_at_ns: self.updated_at_ns,
            completed_at_ns: self.completed_at_ns,
            // The CM does not track a numeric progress reading today
            // — the fabrication path is a single sync operation with
            // no intermediate progress checkpoints. When real async
            // load+instantiate lands, this grows to Some(0..=100).
            progress_pct: None,
        }
    }
}

/// Shared in-memory workflow registry. Held on
/// [`crate::ComponentManager`] behind an `Arc` so the
/// [`ComponentManagerWorkflowProvider`] the bootstrap installs on
/// the substrate reads from the same map `handle_start` mutates.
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

    /// Insert a fresh workflow record. Called at the start of
    /// `handle_start` with status = `Pending`.
    pub fn insert(&self, record: WorkflowRecord) {
        if let Ok(mut lock) = self.workflows.lock() {
            lock.insert(record.id, record);
        }
    }

    /// Atomically transition an existing workflow's status +
    /// timestamps + append a step record. Returns `true` on
    /// success, `false` if the workflow-id is not registered
    /// (should only happen on a mutation-after-lookup race, which
    /// the S3 scaffold's synchronous transitions do not permit).
    ///
    /// `terminal` is `Some(ns)` when this transition moves the
    /// workflow to a terminal state — stamps `completed_at_ns`.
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

    /// Append a step record to an existing workflow WITHOUT
    /// transitioning its status. Bumps `updated_at_ns` to `now_ns`
    /// so the substrate's status view reflects "something happened
    /// recently" without prematurely claiming completion.
    ///
    /// Named `_at_running` for symmetry with future variants
    /// (`_at_pending`, `_at_cancelling`) that might carry status
    /// preconditions. Today the method is status-agnostic —
    /// [`handle_start`]'s intermediate `loaded` / `instantiated`
    /// steps use it while the workflow is Running.
    ///
    /// Returns `true` on success, `false` if the workflow-id is not
    /// registered.
    ///
    /// [`handle_start`]: crate::procedures::handle_start
    pub fn append_step_at_running(
        &self,
        id: Uuid,
        now_ns: u64,
        step: StepRecord,
    ) -> bool {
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

    /// Snapshot every registered workflow-id — the substrate's
    /// `list_ids` fan-out consumes this.
    #[must_use]
    pub fn all_ids(&self) -> Vec<Uuid> {
        self.workflows
            .lock()
            .map(|lock| lock.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Look up a workflow by id. Returns a clone so the caller can
    /// drop the returned struct without holding the map lock.
    #[must_use]
    pub fn get(&self, id: Uuid) -> Option<WorkflowRecord> {
        self.workflows.lock().ok()?.get(&id).cloned()
    }
}

/// [`WorkflowProvider`] wrapping a shared [`WorkflowState`]. The
/// bootstrap constructs this alongside the `ComponentManager` and
/// registers it on the [`wasmos_workflow::WorkflowSubstrate`] via
/// `install_workflow`.
pub struct ComponentManagerWorkflowProvider {
    state: Arc<WorkflowState>,
}

impl std::fmt::Debug for ComponentManagerWorkflowProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComponentManagerWorkflowProvider")
            .field("state", &"<Arc<WorkflowState>>")
            .finish()
    }
}

impl ComponentManagerWorkflowProvider {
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

impl WorkflowProvider for ComponentManagerWorkflowProvider {
    fn provider_prefix(&self) -> &str {
        CM_WORKFLOW_PREFIX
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
        let uuid = parse_tail(&id.tail)?;
        let record = self.state.get(uuid).ok_or(WorkflowError::NotFound)?;
        // The S3 scaffold does the load+instantiate synchronously
        // inside handle_start — every workflow is already in a
        // terminal state by the time cancel could reach it. Report
        // AlreadyTerminal for known ids so the substrate's cancel
        // contract stays honest. When real async load+instantiate
        // lands (a future slice), this arm transitions non-terminal
        // workflows to Cancelling and returns Ok.
        if record.status.is_terminal() {
            Err(WorkflowError::AlreadyTerminal)
        } else {
            // Unreachable in the S3 scaffold (see above), but hedge
            // for a future async slice that leaves a Running
            // workflow live long enough for cancel to observe it.
            Err(WorkflowError::Internal(
                "cm workflow cancel not yet wired for non-terminal states \
                 — the S3 scaffold completes workflows synchronously"
                    .into(),
            ))
        }
    }

    fn list_ids(&self, _principal_filter: Option<&str>) -> Vec<WorkflowId> {
        // principal_filter ignored in S3: the ADR reserves it for
        // per-provider filtering but the fabrication path today
        // stamps `principal` from the InvocationContext without a
        // stable filter grammar. When start's real async path lands,
        // this walk can respect the filter.
        self.state
            .all_ids()
            .into_iter()
            .map(|id| WorkflowId {
                provider: CM_WORKFLOW_PREFIX.to_string(),
                tail: id.to_string(),
            })
            .collect()
    }
}

/// Parse the tail half of a `cm:<uuid>` id back to a [`Uuid`].
/// Returns [`WorkflowError::WrongProvider`] on parse failure —
/// operators typically hit this when they paste a malformed id.
fn parse_tail(tail: &str) -> Result<Uuid, WorkflowError> {
    Uuid::parse_str(tail).map_err(|e| {
        WorkflowError::WrongProvider(format!(
            "cm workflow tail must be a UUIDv7: {e}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_record(id: Uuid, status: WorkflowStatus) -> WorkflowRecord {
        WorkflowRecord {
            id,
            origin: "wasmos.components.start".into(),
            principal: "test:principal".into(),
            status,
            started_at_ns: 100,
            updated_at_ns: 200,
            completed_at_ns: if status.is_terminal() { Some(200) } else { None },
            steps: Vec::new(),
        }
    }

    #[test]
    fn prefix_is_cm() {
        let provider = ComponentManagerWorkflowProvider::new(Arc::new(WorkflowState::new()));
        assert_eq!(provider.provider_prefix(), "cm");
    }

    #[test]
    fn status_on_known_workflow_returns_descriptor() {
        let state = Arc::new(WorkflowState::new());
        let id = Uuid::now_v7();
        state.insert(a_record(id, WorkflowStatus::Completed));
        let provider = ComponentManagerWorkflowProvider::new(Arc::clone(&state));
        let workflow_id = WorkflowId {
            provider: "cm".into(),
            tail: id.to_string(),
        };
        let desc = provider.status(&workflow_id).expect("known workflow");
        assert_eq!(desc.status, WorkflowStatus::Completed);
        assert_eq!(desc.origin, "wasmos.components.start");
        assert_eq!(desc.principal, "test:principal");
        assert_eq!(desc.started_at_ns, 100);
        assert_eq!(desc.updated_at_ns, 200);
        assert_eq!(desc.completed_at_ns, Some(200));
        assert!(desc.progress_pct.is_none());
    }

    #[test]
    fn status_on_unknown_workflow_returns_not_found() {
        let state = Arc::new(WorkflowState::new());
        let provider = ComponentManagerWorkflowProvider::new(state);
        let workflow_id = WorkflowId {
            provider: "cm".into(),
            tail: Uuid::now_v7().to_string(),
        };
        assert_eq!(provider.status(&workflow_id), Err(WorkflowError::NotFound));
    }

    #[test]
    fn status_on_malformed_tail_returns_wrong_provider() {
        let state = Arc::new(WorkflowState::new());
        let provider = ComponentManagerWorkflowProvider::new(state);
        let workflow_id = WorkflowId {
            provider: "cm".into(),
            tail: "not-a-uuid".into(),
        };
        let err = provider.status(&workflow_id).expect_err("malformed");
        assert!(matches!(err, WorkflowError::WrongProvider(_)));
    }

    #[test]
    fn describe_returns_step_history() {
        let state = Arc::new(WorkflowState::new());
        let id = Uuid::now_v7();
        let mut record = a_record(id, WorkflowStatus::Completed);
        record.steps.push(StepRecord {
            seq: 0,
            timestamp_ns: 100,
            kind: "pending".into(),
            payload: None,
            correlation_id: None,
        });
        record.steps.push(StepRecord {
            seq: 1,
            timestamp_ns: 150,
            kind: "running".into(),
            payload: None,
            correlation_id: None,
        });
        record.steps.push(StepRecord {
            seq: 2,
            timestamp_ns: 200,
            kind: "completed".into(),
            payload: Some(r#"{"component_id":"..."}"#.into()),
            correlation_id: None,
        });
        state.insert(record);
        let provider = ComponentManagerWorkflowProvider::new(state);
        let workflow_id = WorkflowId {
            provider: "cm".into(),
            tail: id.to_string(),
        };
        let steps = provider.describe(&workflow_id).expect("describe");
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].kind, "pending");
        assert_eq!(steps[1].kind, "running");
        assert_eq!(steps[2].kind, "completed");
    }

    #[test]
    fn cancel_terminal_workflow_returns_already_terminal() {
        let state = Arc::new(WorkflowState::new());
        let id = Uuid::now_v7();
        state.insert(a_record(id, WorkflowStatus::Completed));
        let provider = ComponentManagerWorkflowProvider::new(state);
        let workflow_id = WorkflowId {
            provider: "cm".into(),
            tail: id.to_string(),
        };
        assert_eq!(
            provider.cancel(&workflow_id, "any"),
            Err(WorkflowError::AlreadyTerminal)
        );
    }

    #[test]
    fn cancel_unknown_workflow_returns_not_found() {
        let state = Arc::new(WorkflowState::new());
        let provider = ComponentManagerWorkflowProvider::new(state);
        let workflow_id = WorkflowId {
            provider: "cm".into(),
            tail: Uuid::now_v7().to_string(),
        };
        assert_eq!(
            provider.cancel(&workflow_id, "any"),
            Err(WorkflowError::NotFound)
        );
    }

    #[test]
    fn list_ids_returns_every_registered_workflow() {
        let state = Arc::new(WorkflowState::new());
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        let c = Uuid::now_v7();
        state.insert(a_record(a, WorkflowStatus::Completed));
        state.insert(a_record(b, WorkflowStatus::Failed));
        state.insert(a_record(c, WorkflowStatus::Completed));
        let provider = ComponentManagerWorkflowProvider::new(state);
        let ids: Vec<Uuid> = provider
            .list_ids(None)
            .into_iter()
            .filter_map(|id| Uuid::parse_str(&id.tail).ok())
            .collect();
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&a));
        assert!(ids.contains(&b));
        assert!(ids.contains(&c));
    }

    #[test]
    fn list_ids_empty_state_returns_empty_vec() {
        let state = Arc::new(WorkflowState::new());
        let provider = ComponentManagerWorkflowProvider::new(state);
        assert!(provider.list_ids(None).is_empty());
    }

    #[test]
    fn transition_advances_status_and_appends_step() {
        let state = WorkflowState::new();
        let id = Uuid::now_v7();
        state.insert(a_record(id, WorkflowStatus::Pending));
        // Pending → Running.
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
        let record = state.get(id).expect("still registered");
        assert_eq!(record.status, WorkflowStatus::Running);
        assert_eq!(record.updated_at_ns, 250);
        assert!(record.completed_at_ns.is_none());
        assert_eq!(record.steps.len(), 1);
        // Running → Completed (terminal).
        assert!(state.transition(
            id,
            WorkflowStatus::Completed,
            300,
            true,
            StepRecord {
                seq: 1,
                timestamp_ns: 300,
                kind: "completed".into(),
                payload: None,
                correlation_id: None,
            }
        ));
        let record = state.get(id).expect("still registered");
        assert_eq!(record.status, WorkflowStatus::Completed);
        assert_eq!(record.completed_at_ns, Some(300));
        assert_eq!(record.steps.len(), 2);
    }

    #[test]
    fn transition_on_unknown_id_returns_false() {
        let state = WorkflowState::new();
        let missing_id = Uuid::now_v7();
        let ok = state.transition(
            missing_id,
            WorkflowStatus::Running,
            100,
            false,
            StepRecord {
                seq: 0,
                timestamp_ns: 100,
                kind: "running".into(),
                payload: None,
                correlation_id: None,
            },
        );
        assert!(!ok);
    }
}
