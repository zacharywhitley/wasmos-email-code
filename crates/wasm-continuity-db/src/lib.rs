//! DB session resource profile — bridges a workload's database sessions to
//! the WasmOS continuity [`ResourceProfile`] trait.
//!
//! Sessions are [`Disposition::Reconnect`] when idle: the destination
//! re-establishes a fresh session from the connection string the source
//! session was bound to. The socket does not survive; the connection
//! identity does.
//!
//! An open transaction is the interesting case. Transactions are
//! session-scoped: their uncommitted writes cannot be reconstructed on the
//! destination's fresh session. The workload declares, at freeze time,
//! what it wants to happen if freeze catches the session mid-transaction:
//!
//!   - [`InFlightTxnPolicy::RollbackAndReconnect`]: destination rebuilds a
//!     fresh session; the transaction is implicitly rolled back. The
//!     workload must be able to detect + retry after restore. Disposition
//!     stays [`Disposition::Reconnect`].
//!   - [`InFlightTxnPolicy::Reject`]: refuse migration. The
//!     [`ResourceState`] carries [`Disposition::Reject`]; the substrate's
//!     preflight is expected to surface that as a block to the caller
//!     before restoration proceeds. See the note on
//!     [`DbResourceProfile::restore_resource`] for the profile-vs-substrate
//!     split.
//!
//! Idle sessions always freeze as [`Disposition::Reconnect`] — no
//! transaction, no wrinkle.
//!
//! Effects don't live at this profile layer — transaction commits / aborts
//! are the application layer's concern — so
//! [`reconcile_effect`](DbResourceProfile::reconcile_effect) returns
//! [`ReconciliationOutcome::Ignored`].
//!
//! ## Serialization
//!
//! [`ResourceState::profile_state`] is opaque bytes at the envelope level;
//! this profile encodes [`SessionIntent`] as JSON, matching the KV / file
//! / timer profiles' convention and requiring no new dependencies.
//!
//! ## Backend
//!
//! [`InProcessSessionRegistry`] is a reference backend for tests: it
//! records session intents and, after restore, the resulting
//! [`RestoreAction`]. Production embedders wire this profile to a real DB
//! adapter (sqlx, diesel, rusqlite, ...) of the same shape.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use wasm_continuity::{
    CapabilityRequirement, Disposition, EffectState, ProfileError, ReconciliationOutcome,
    ResourceProfile, ResourceState, RestoreContext,
};

/// Profile name — matches [`ResourceState::profile`] and
/// [`EffectState::profile`] on any envelope this profile produces or
/// consumes. Source and destination must resolve this name to
/// compatible implementations for the migration to succeed.
pub const PROFILE_NAME: &str = "db";

/// The workload's declaration of what to do when freeze catches it
/// mid-transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InFlightTxnPolicy {
    /// Destination rebuilds a fresh session; the transaction is
    /// implicitly rolled back. Workload must be able to detect and
    /// retry after restore. Appropriate when the transaction was
    /// idempotent or when the workload has application-level retry.
    RollbackAndReconnect,
    /// Refuse migration. [`ResourceState`] carries
    /// [`Disposition::Reject`] so the substrate's preflight surfaces
    /// the block to the caller before restoration proceeds.
    /// Appropriate when the transaction holds semantically load-bearing
    /// writes that must not silently vanish.
    Reject,
}

/// The workload's declaration of a session's intent + state. Serialized
/// into [`ResourceState::profile_state`] on freeze; deserialized on
/// restore.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SessionIntent {
    /// Connection string / URL identifying the database. Opaque to the
    /// profile; the destination adapter uses it to establish a fresh
    /// session.
    pub connection_string: String,
    /// True if a transaction is currently open at freeze time.
    pub in_transaction: bool,
    /// What to do when [`Self::in_transaction`] is true.
    pub in_flight_txn_policy: InFlightTxnPolicy,
    /// Optional opaque per-session state the workload wants carried
    /// (e.g. isolation level, session variables the workload has SET).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_state: Vec<u8>,
}

/// What [`DbResourceProfile::restore_resource`] did with a given session.
/// Test-visible via [`InProcessSessionRegistry::get`] and
/// [`InProcessSessionRegistry::all`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreAction {
    /// Session reconnected cleanly — either it was idle at freeze, or
    /// it was in-transaction with
    /// [`InFlightTxnPolicy::RollbackAndReconnect`].
    Reconnected,
    /// Restoration refused because the session was in-transaction with
    /// [`InFlightTxnPolicy::Reject`] — the [`ResourceState`] carried
    /// [`Disposition::Reject`] and the destination flagged that up the
    /// call chain via substrate preflight (see
    /// [`DbResourceProfile::restore_resource`]).
    Rejected,
}

/// One row in the reference registry. `restore_action` is `None` until
/// [`DbResourceProfile::restore_resource`] runs against this session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegisteredSession {
    /// The workload's declared intent for this session (connection
    /// string, in-transaction flag, in-flight policy, opaque state).
    pub intent: SessionIntent,
    /// The outcome the profile recorded when
    /// [`DbResourceProfile::restore_resource`] ran against this session,
    /// or `None` if restoration has not run yet.
    pub restore_action: Option<RestoreAction>,
}

/// In-process reference backend. Records workload-declared session
/// intents and, after restore, the resulting [`RestoreAction`]. Does not
/// open real database connections — production embedders wire this
/// profile to a real DB adapter (sqlx, diesel, rusqlite, ...) in their
/// own profile impl or extend this one.
#[derive(Debug, Default)]
pub struct InProcessSessionRegistry {
    sessions: Mutex<HashMap<String, RegisteredSession>>,
}

impl InProcessSessionRegistry {
    /// Construct an empty registry. The workload wraps the returned
    /// value in an `Arc` and hands one clone to [`DbResourceProfile::new`]
    /// so freeze/restore see the same rows the workload records.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record (or overwrite) a workload-declared session intent. Any
    /// prior [`RestoreAction`] for the same id is cleared — recording a
    /// new intent means the session is being re-armed at the source.
    pub fn record(&self, logical_id: impl Into<String>, intent: SessionIntent) {
        let mut guard = self.sessions.lock().expect("db session registry poisoned");
        guard.insert(
            logical_id.into(),
            RegisteredSession {
                intent,
                restore_action: None,
            },
        );
    }

    /// Look up the [`RegisteredSession`] under `logical_id`, or `None`
    /// if the workload never recorded one. Tests read the post-restore
    /// [`RegisteredSession::restore_action`] through this method to
    /// verify the `Reconnect` vs `Reject` disposition path fired.
    #[must_use]
    pub fn get(&self, logical_id: &str) -> Option<RegisteredSession> {
        let guard = self.sessions.lock().expect("db session registry poisoned");
        guard.get(logical_id).cloned()
    }

    /// Snapshot every `(logical_id, session)` pair. Ordering is
    /// unspecified — the underlying storage is a `HashMap`. Intended
    /// for diagnostics and reconciliation tooling.
    #[must_use]
    pub fn all(&self) -> Vec<(String, RegisteredSession)> {
        let guard = self.sessions.lock().expect("db session registry poisoned");
        guard.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// Drop every registered session. Tests use this between scenarios
    /// to reset the reference backend without reconstructing the `Arc`.
    pub fn clear(&self) {
        let mut guard = self.sessions.lock().expect("db session registry poisoned");
        guard.clear();
    }

    fn install(&self, logical_id: &str, intent: SessionIntent, action: RestoreAction) {
        let mut guard = self.sessions.lock().expect("db session registry poisoned");
        guard.insert(
            logical_id.to_owned(),
            RegisteredSession {
                intent,
                restore_action: Some(action),
            },
        );
    }
}

/// Bridges an [`InProcessSessionRegistry`] to the [`ResourceProfile`]
/// trait. `Arc` shared so the workload and the profile see the same
/// registry.
pub struct DbResourceProfile {
    registry: Arc<InProcessSessionRegistry>,
}

impl DbResourceProfile {
    /// Construct a profile bound to `registry`. Register the returned
    /// value with the substrate's
    /// [`ProfileRegistry`](wasm_continuity::ProfileRegistry) under
    /// [`PROFILE_NAME`] on both source and destination when your workload
    /// holds live DB sessions across a continuity boundary. Sessions are
    /// [`Disposition::Reconnect`] when idle or on
    /// [`InFlightTxnPolicy::RollbackAndReconnect`], and
    /// [`Disposition::Reject`] when a mid-transaction session set
    /// [`InFlightTxnPolicy::Reject`].
    #[must_use]
    pub fn new(registry: Arc<InProcessSessionRegistry>) -> Self {
        Self { registry }
    }

    /// Borrow the shared `Arc<InProcessSessionRegistry>` so the workload
    /// can keep recording and inspecting sessions through the same
    /// backend the profile freezes from.
    #[must_use]
    pub fn registry(&self) -> &Arc<InProcessSessionRegistry> {
        &self.registry
    }
}

impl Default for DbResourceProfile {
    fn default() -> Self {
        Self::new(Arc::new(InProcessSessionRegistry::new()))
    }
}

impl std::fmt::Debug for DbResourceProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbResourceProfile")
            .field("registry", &self.registry)
            .finish_non_exhaustive()
    }
}

impl ResourceProfile for DbResourceProfile {
    fn name(&self) -> &str {
        PROFILE_NAME
    }

    /// Looks the session up by `logical_id` in the registry, decides the
    /// disposition per the workload's declared intent, and serializes
    /// the intent into [`ResourceState::profile_state`] as JSON.
    /// Disposition table:
    ///
    /// | in_transaction | in_flight_txn_policy | disposition |
    /// |----------------|----------------------|-------------|
    /// | false          | (any)                | Reconnect   |
    /// | true           | RollbackAndReconnect | Reconnect   |
    /// | true           | Reject               | Reject      |
    ///
    /// Returns [`ProfileError::NotFound`] if the workload never recorded
    /// a session under that id.
    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        let session = self
            .registry
            .get(logical_id)
            .ok_or_else(|| ProfileError::NotFound(format!("db session {logical_id}")))?;
        let disposition = match (
            session.intent.in_transaction,
            session.intent.in_flight_txn_policy,
        ) {
            (false, _) | (true, InFlightTxnPolicy::RollbackAndReconnect) => Disposition::Reconnect,
            (true, InFlightTxnPolicy::Reject) => Disposition::Reject,
        };
        let profile_state = serde_json::to_vec(&session.intent)
            .map_err(|e| ProfileError::Internal(format!("session intent serialize: {e}")))?;
        Ok(ResourceState {
            profile: PROFILE_NAME.to_owned(),
            logical_id: logical_id.to_owned(),
            disposition,
            profile_state,
        })
    }

    /// Deserializes the [`SessionIntent`] and records the outcome of
    /// restoration on the reference registry.
    ///
    /// ## `Reject` disposition — profile vs substrate split
    ///
    /// [`ResourceProfile`]'s trait contract does not specify that the
    /// substrate short-circuits before invoking `restore_resource` on a
    /// `Reject`-flagged state — indeed the trait's own tests exercise
    /// exactly that path (see `wasm_continuity::profile::tests`). A
    /// `Reject` disposition means "the workload declared this can't
    /// move", not "restoration itself failed"; making the profile
    /// synthesise a [`ProfileError`] here would misattribute the block.
    ///
    /// So this profile records [`RestoreAction::Rejected`] and returns
    /// `Ok(())`. The substrate is the layer that surfaces the block to
    /// the caller (typically via preflight before ever reaching this
    /// method); the profile's job is only to leave a truthful record of
    /// what it saw.
    ///
    /// Returns [`ProfileError::Incompatible`] if
    /// [`ResourceState::profile`] does not match [`PROFILE_NAME`] or if
    /// the disposition is neither [`Disposition::Reconnect`] nor
    /// [`Disposition::Reject`] — this profile does not know how to
    /// restore any other disposition kind. [`RestoreContext`] is
    /// currently unused.
    fn restore_resource(
        &self,
        state: &ResourceState,
        _ctx: &RestoreContext,
    ) -> Result<(), ProfileError> {
        if state.profile != PROFILE_NAME {
            return Err(ProfileError::Incompatible(format!(
                "expected profile {PROFILE_NAME}, got {}",
                state.profile
            )));
        }
        let intent: SessionIntent = serde_json::from_slice(&state.profile_state)
            .map_err(|e| ProfileError::Internal(format!("session intent deserialize: {e}")))?;
        let action = match state.disposition {
            Disposition::Reconnect => RestoreAction::Reconnected,
            Disposition::Reject => RestoreAction::Rejected,
            other => {
                return Err(ProfileError::Incompatible(format!(
                    "db profile only accepts Reconnect or Reject disposition, got {other:?}"
                )));
            }
        };
        self.registry.install(&state.logical_id, intent, action);
        Ok(())
    }

    /// DB sessions don't carry effect state at this profile layer —
    /// transaction commits / aborts happen at the application layer —
    /// so an effect from this profile reconciles to
    /// [`ReconciliationOutcome::Ignored`]. An effect from another
    /// profile is still rejected with [`ProfileError::Incompatible`]
    /// (the trait's provenance invariant: profiles must not silently
    /// accept effects tagged for someone else).
    fn reconcile_effect(
        &self,
        effect: &EffectState,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        if effect.profile != PROFILE_NAME {
            return Err(ProfileError::Incompatible(format!(
                "expected profile {PROFILE_NAME}, got {}",
                effect.profile
            )));
        }
        Ok(ReconciliationOutcome::Ignored)
    }

    /// One capability requirement per session, keyed by connection
    /// string. When the session has been recorded, its
    /// [`SessionIntent::connection_string`] is used; otherwise the
    /// `logical_id` is echoed so the requirement still names *some*
    /// stable identifier destination policy can key off.
    fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement> {
        let connection_string = self
            .registry
            .get(logical_id)
            .map_or_else(|| logical_id.to_owned(), |s| s.intent.connection_string);
        vec![CapabilityRequirement {
            name: format!("db:{connection_string}"),
            scope: Some("connect".into()),
            claims: serde_json::json!({ "connection_string": connection_string }),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::{EffectStatus, Generation, ReplayPolicy, WorkloadId};

    fn ctx() -> RestoreContext {
        RestoreContext::new(WorkloadId::new(), Generation::new(2))
    }

    fn idle_intent() -> SessionIntent {
        SessionIntent {
            connection_string: "postgres://db.example/app".into(),
            in_transaction: false,
            in_flight_txn_policy: InFlightTxnPolicy::RollbackAndReconnect,
            session_state: Vec::new(),
        }
    }

    fn in_txn_intent(policy: InFlightTxnPolicy) -> SessionIntent {
        SessionIntent {
            connection_string: "postgres://db.example/app".into(),
            in_transaction: true,
            in_flight_txn_policy: policy,
            session_state: b"SET search_path=app".to_vec(),
        }
    }

    #[test]
    fn freeze_idle_session_yields_reconnect_disposition() {
        let registry = Arc::new(InProcessSessionRegistry::new());
        registry.record("s-1", idle_intent());
        let profile = DbResourceProfile::new(registry);

        let frozen = profile.freeze_resource("s-1").unwrap();
        assert_eq!(frozen.profile, PROFILE_NAME);
        assert_eq!(frozen.logical_id, "s-1");
        assert_eq!(frozen.disposition, Disposition::Reconnect);

        let round_tripped: SessionIntent = serde_json::from_slice(&frozen.profile_state).unwrap();
        assert_eq!(round_tripped, idle_intent());
    }

    #[test]
    fn freeze_in_txn_with_rollback_and_reconnect_yields_reconnect_disposition() {
        let registry = Arc::new(InProcessSessionRegistry::new());
        registry.record(
            "s-1",
            in_txn_intent(InFlightTxnPolicy::RollbackAndReconnect),
        );
        let profile = DbResourceProfile::new(registry);

        let frozen = profile.freeze_resource("s-1").unwrap();
        assert_eq!(frozen.disposition, Disposition::Reconnect);

        let round_tripped: SessionIntent = serde_json::from_slice(&frozen.profile_state).unwrap();
        assert!(round_tripped.in_transaction);
        assert_eq!(
            round_tripped.in_flight_txn_policy,
            InFlightTxnPolicy::RollbackAndReconnect
        );
    }

    #[test]
    fn freeze_in_txn_with_reject_yields_reject_disposition() {
        let registry = Arc::new(InProcessSessionRegistry::new());
        registry.record("s-1", in_txn_intent(InFlightTxnPolicy::Reject));
        let profile = DbResourceProfile::new(registry);

        let frozen = profile.freeze_resource("s-1").unwrap();
        assert_eq!(frozen.disposition, Disposition::Reject);

        let round_tripped: SessionIntent = serde_json::from_slice(&frozen.profile_state).unwrap();
        assert!(round_tripped.in_transaction);
        assert_eq!(
            round_tripped.in_flight_txn_policy,
            InFlightTxnPolicy::Reject
        );
    }

    #[test]
    fn restore_idle_session_records_reconnected() {
        let src_registry = Arc::new(InProcessSessionRegistry::new());
        src_registry.record("s-1", idle_intent());
        let src = DbResourceProfile::new(src_registry);
        let frozen = src.freeze_resource("s-1").unwrap();

        let dst_registry = Arc::new(InProcessSessionRegistry::new());
        let dst = DbResourceProfile::new(Arc::clone(&dst_registry));
        dst.restore_resource(&frozen, &ctx()).unwrap();

        let installed = dst_registry.get("s-1").expect("session was installed");
        assert_eq!(installed.restore_action, Some(RestoreAction::Reconnected));
        assert_eq!(installed.intent, idle_intent());
    }

    #[test]
    fn restore_reject_flagged_state_records_rejected_and_returns_ok() {
        // See `restore_resource` doc: the trait contract does not
        // short-circuit substrate → profile on Reject dispositions, so
        // this profile treats a Reject-flagged state as "record the fact
        // and let the substrate be the one that raises it to the caller."
        // restore_resource itself returns Ok(()).
        let src_registry = Arc::new(InProcessSessionRegistry::new());
        src_registry.record("s-1", in_txn_intent(InFlightTxnPolicy::Reject));
        let src = DbResourceProfile::new(src_registry);
        let frozen = src.freeze_resource("s-1").unwrap();
        assert_eq!(frozen.disposition, Disposition::Reject);

        let dst_registry = Arc::new(InProcessSessionRegistry::new());
        let dst = DbResourceProfile::new(Arc::clone(&dst_registry));
        dst.restore_resource(&frozen, &ctx())
            .expect("Reject disposition is a workload declaration, not a restore failure");

        let installed = dst_registry.get("s-1").expect("session was installed");
        assert_eq!(installed.restore_action, Some(RestoreAction::Rejected));
        assert!(installed.intent.in_transaction);
        assert_eq!(
            installed.intent.in_flight_txn_policy,
            InFlightTxnPolicy::Reject
        );
    }

    #[test]
    fn freeze_of_unknown_session_is_not_found() {
        let profile = DbResourceProfile::default();
        let err = profile.freeze_resource("does-not-exist").unwrap_err();
        assert!(matches!(err, ProfileError::NotFound(_)));
    }

    #[test]
    fn restore_rejects_profile_name_mismatch() {
        let profile = DbResourceProfile::default();
        let bogus = ResourceState {
            profile: "not-db".into(),
            logical_id: "s-1".into(),
            disposition: Disposition::Reconnect,
            profile_state: Vec::new(),
        };
        let err = profile.restore_resource(&bogus, &ctx()).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn reconcile_effect_returns_ignored_for_own_profile() {
        let profile = DbResourceProfile::default();
        let effect = EffectState {
            operation_id: "op-1".into(),
            profile: PROFILE_NAME.into(),
            resource: "s-1".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Never,
            payload: Vec::new(),
        };
        assert_eq!(
            profile.reconcile_effect(&effect).unwrap(),
            ReconciliationOutcome::Ignored
        );
    }

    #[test]
    fn reconcile_effect_rejects_profile_mismatch() {
        let profile = DbResourceProfile::default();
        let foreign = EffectState {
            operation_id: "op-1".into(),
            profile: "not-db".into(),
            resource: "s-1".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Never,
            payload: Vec::new(),
        };
        let err = profile.reconcile_effect(&foreign).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn profile_is_object_safe_and_dispatches_via_trait() {
        let profile: Box<dyn ResourceProfile + Send + Sync> =
            Box::new(DbResourceProfile::default());
        assert_eq!(profile.name(), PROFILE_NAME);
    }

    #[test]
    fn capability_requirements_shape_uses_registered_connection_string() {
        let registry = Arc::new(InProcessSessionRegistry::new());
        registry.record("s-1", idle_intent());
        let profile = DbResourceProfile::new(registry);

        let reqs = profile.capability_requirements("s-1");
        assert_eq!(reqs.len(), 1);
        let req = &reqs[0];
        assert_eq!(req.name, "db:postgres://db.example/app");
        assert_eq!(req.scope.as_deref(), Some("connect"));
        assert_eq!(
            req.claims,
            serde_json::json!({ "connection_string": "postgres://db.example/app" })
        );
    }
}
