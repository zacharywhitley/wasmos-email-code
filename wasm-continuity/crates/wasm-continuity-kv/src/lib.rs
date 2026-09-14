//! KV resource profile — bridges the in-memory KV backend to the WasmOS
//! continuity [`ResourceProfile`] trait.
//!
//! [`freeze_resource`](KvResourceProfile::freeze_resource) snapshots the
//! store state into an envelope-carriable form.
//! [`restore_resource`](KvResourceProfile::restore_resource) rehydrates the
//! store on the destination.
//! [`reconcile_effect`](KvResourceProfile::reconcile_effect) consults the op
//! journal via [`KvStore::lookup_op`] to answer "did this write actually
//! happen?" for effects whose ack the source lost, mapping
//! `Committed → Succeeded`, `Rejected → Failed`, `Uncertain` or `None →
//! Indeterminate`.
//!
//! ## Serialization
//!
//! [`ResourceState::profile_state`] is opaque bytes at the envelope level,
//! so any serde format works; JSON is the least-effort choice, matches the
//! envelope's own canonical-JSON hashing scheme, and pulls in no new
//! dependencies. A future switch to a compact binary format is a
//! profile-local change with no envelope-schema impact.

#![forbid(unsafe_code)]

use std::sync::RwLock;

use wasm_continuity::{
    CapabilityRequirement, Disposition, EffectState, EffectStatus, ProfileError,
    ReconciliationOutcome, ReplayPolicy, ResourceProfile, ResourceState, RestoreContext,
};
use wasm_continuity_kv_backend::{KvError, KvFailurePoint, KvOp, KvOpOutcome, KvSnapshot, KvStore};

/// Profile name — matches [`ResourceState::profile`] and
/// [`EffectState::profile`] on any envelope this profile produces or
/// consumes.
pub const PROFILE_NAME: &str = "kv";

/// Bridges a [`KvStore`] to the [`ResourceProfile`] trait.
///
/// The trait's methods take `&self`, but
/// [`restore_resource`](ResourceProfile::restore_resource) must be able to
/// replace the store's contents from an incoming snapshot. An interior
/// [`RwLock`] gives that atomic swap while leaving all other operations
/// concurrent.
#[derive(Debug, Default)]
pub struct KvResourceProfile {
    store: RwLock<KvStore>,
}

impl KvResourceProfile {
    /// Construct a profile backed by a fresh (empty) store. Used on the
    /// destination — [`restore_resource`](ResourceProfile::restore_resource)
    /// populates it from the envelope.
    #[must_use]
    pub fn new() -> Self {
        Self {
            store: RwLock::new(KvStore::new()),
        }
    }

    /// Construct a profile backed by a caller-supplied store. Used on the
    /// source when the workload has already been writing to a store.
    #[must_use]
    pub fn with_store(store: KvStore) -> Self {
        Self {
            store: RwLock::new(store),
        }
    }

    /// Escape hatch for the workload to apply operations. Delegates
    /// straight through to [`KvStore::apply`], returning the outcome
    /// unchanged. Idempotency and failure injection semantics are
    /// inherited.
    pub fn apply(&self, op: KvOp) -> Result<KvOpOutcome, KvError> {
        let guard = self.store.read().expect("kv profile store poisoned");
        guard.apply(op)
    }

    /// Escape hatch matching [`KvStore::inject_failure`]. Tests use this.
    pub fn inject_failure(&self, point: KvFailurePoint) {
        let guard = self.store.read().expect("kv profile store poisoned");
        guard.inject_failure(point);
    }

    /// Escape hatch matching [`KvStore::create_namespace`].
    pub fn create_namespace(&self, namespace: impl Into<String>) {
        let guard = self.store.read().expect("kv profile store poisoned");
        guard.create_namespace(namespace);
    }

    /// Escape hatch matching [`KvStore::lookup_op`]. Callers reaching this
    /// profile through a WIT host binding (i.e. from a Wasm guest) need a
    /// public entry point to reconcile an effect's outcome — `reconcile_effect`
    /// is the trait-facing consumer, but external substrates driving their
    /// own reconciliation loop (or the WIT `wasmos:continuity/kv.lookup-op`
    /// host impl) need direct access to the underlying journal.
    #[must_use]
    pub fn lookup_op(&self, op_id: &str) -> Option<KvOpOutcome> {
        let guard = self.store.read().expect("kv profile store poisoned");
        guard.lookup_op(op_id)
    }

    /// Build the [`EffectState`] the workload should include in the freeze
    /// request after [`apply`](Self::apply) returned
    /// [`KvOpOutcome::Uncertain`]. `namespace` is the logical KV namespace
    /// so the destination can resolve it. The resulting effect has status
    /// [`EffectStatus::Indeterminate`], replay policy
    /// [`ReplayPolicy::Query`], `operation_id = op.id`, and the
    /// `idempotency_key` echoed.
    #[must_use]
    pub fn indeterminate_effect(op: &KvOp, namespace: &str) -> EffectState {
        EffectState {
            operation_id: op.id.clone(),
            profile: PROFILE_NAME.to_owned(),
            resource: namespace.to_owned(),
            status: EffectStatus::Indeterminate,
            idempotency_key: op.idempotency_key.clone(),
            replay_policy: ReplayPolicy::Query,
            payload: Vec::new(),
        }
    }
}

impl ResourceProfile for KvResourceProfile {
    fn name(&self) -> &str {
        PROFILE_NAME
    }

    /// Snapshots the entire [`KvStore`] — including the op journal, so
    /// [`reconcile_effect`](Self::reconcile_effect) on the destination can
    /// look up ops via [`KvStore::lookup_op`] — and serializes the
    /// [`KvSnapshot`] into [`ResourceState::profile_state`] as JSON.
    /// Returns [`Disposition::Reconnect`]: KV is a live-session profile,
    /// even though this reference backend is in-memory.
    ///
    /// `logical_id` must name a namespace that has been declared via
    /// [`create_namespace`](Self::create_namespace) (or that arrived over a
    /// prior [`restore_resource`](Self::restore_resource)); otherwise
    /// returns [`ProfileError::NotFound`]. Snapshotting an unnamed
    /// namespace has no well-defined meaning — the workload is asking to
    /// freeze a resource it never holds — and the destination has no way
    /// to reconcile references to it.
    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        let guard = self.store.read().expect("kv profile store poisoned");
        if !guard.contains_namespace(logical_id) {
            return Err(ProfileError::NotFound(logical_id.to_owned()));
        }
        let snapshot = guard.snapshot();
        let bytes = serde_json::to_vec(&snapshot)
            .map_err(|e| ProfileError::Internal(format!("snapshot serialize: {e}")))?;
        Ok(ResourceState {
            profile: PROFILE_NAME.to_owned(),
            logical_id: logical_id.to_owned(),
            disposition: Disposition::Reconnect,
            profile_state: bytes,
        })
    }

    /// Deserializes the snapshot from [`ResourceState::profile_state`] and
    /// installs it into the profile's store, overwriting any existing
    /// contents. For MVP the destination profile is expected to be empty
    /// (constructed via [`KvResourceProfile::new`]); any pre-existing
    /// state is discarded. Returns [`ProfileError::Incompatible`] if
    /// [`ResourceState::profile`] does not match [`PROFILE_NAME`].
    /// [`RestoreContext`] is currently unused.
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
        let snapshot: KvSnapshot = serde_json::from_slice(&state.profile_state)
            .map_err(|e| ProfileError::Internal(format!("snapshot deserialize: {e}")))?;
        let new_store = KvStore::restore(snapshot);
        let mut guard = self.store.write().expect("kv profile store poisoned");
        *guard = new_store;
        Ok(())
    }

    /// Consults [`KvStore::lookup_op`] for the effect's `operation_id` and
    /// maps the outcome to a [`ReconciliationOutcome`]. See the crate-level
    /// docs for the exact mapping. Returns [`ProfileError::Incompatible`]
    /// if the effect's profile does not match [`PROFILE_NAME`].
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
        let guard = self.store.read().expect("kv profile store poisoned");
        Ok(match guard.lookup_op(&effect.operation_id) {
            Some(KvOpOutcome::Committed { .. }) => ReconciliationOutcome::Succeeded,
            Some(KvOpOutcome::Rejected { .. }) => ReconciliationOutcome::Failed,
            Some(KvOpOutcome::Uncertain) | None => ReconciliationOutcome::Indeterminate,
        })
    }

    fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement> {
        vec![CapabilityRequirement {
            name: format!("kv:{logical_id}"),
            scope: Some("read-write".into()),
            claims: serde_json::json!({ "namespace": logical_id }),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::{Generation, WorkloadId};
    use wasm_continuity_kv_backend::KvOpKind;

    fn ctx() -> RestoreContext {
        RestoreContext::new(WorkloadId::new(), Generation::new(2))
    }

    fn put_op(id: &str, ns: &str, key: &str, value: &[u8]) -> KvOp {
        KvOp {
            id: id.into(),
            idempotency_key: Some(format!("idem-{id}")),
            kind: KvOpKind::Put {
                namespace: ns.into(),
                key: key.into(),
                value: value.to_vec(),
            },
        }
    }

    fn get_op(id: &str, ns: &str, key: &str) -> KvOp {
        KvOp {
            id: id.into(),
            idempotency_key: None,
            kind: KvOpKind::Get {
                namespace: ns.into(),
                key: key.into(),
            },
        }
    }

    #[test]
    fn freeze_resource_rejects_unknown_namespace() {
        let profile = KvResourceProfile::new();
        let err = profile
            .freeze_resource("namespace-never-created")
            .unwrap_err();
        match err {
            ProfileError::NotFound(id) => assert_eq!(id, "namespace-never-created"),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn round_trip_freeze_restore_preserves_store_contents() {
        let src = KvResourceProfile::new();
        src.create_namespace("ns");
        src.apply(put_op("op-1", "ns", "k", b"hello")).unwrap();

        let frozen = src.freeze_resource("ns").unwrap();
        assert_eq!(frozen.profile, PROFILE_NAME);
        assert_eq!(frozen.logical_id, "ns");
        assert_eq!(frozen.disposition, Disposition::Reconnect);

        let dst = KvResourceProfile::new();
        dst.restore_resource(&frozen, &ctx()).unwrap();

        let read = dst.apply(get_op("op-read", "ns", "k")).unwrap();
        assert_eq!(
            read,
            KvOpOutcome::Committed {
                previous: Some(b"hello".to_vec()),
            }
        );
    }

    #[test]
    fn round_trip_preserves_op_journal_so_replays_are_idempotent() {
        let src = KvResourceProfile::new();
        src.create_namespace("ns");
        src.apply(put_op("op-1", "ns", "k", b"v1")).unwrap();

        let frozen = src.freeze_resource("ns").unwrap();
        let dst = KvResourceProfile::new();
        dst.restore_resource(&frozen, &ctx()).unwrap();

        // Replaying the same op-id on the destination returns the recorded
        // outcome verbatim, which is the property `reconcile_effect` relies
        // on via `lookup_op`.
        let replay = dst.apply(put_op("op-1", "ns", "k", b"ignored")).unwrap();
        assert_eq!(replay, KvOpOutcome::Committed { previous: None });
    }

    #[test]
    fn reconcile_effect_maps_outcomes_correctly() {
        let profile = KvResourceProfile::new();
        profile.create_namespace("ns");
        profile.apply(put_op("op-known", "ns", "k", b"v")).unwrap();

        let known_effect = EffectState {
            operation_id: "op-known".into(),
            profile: PROFILE_NAME.into(),
            resource: "ns".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: Some("idem-op-known".into()),
            replay_policy: ReplayPolicy::Query,
            payload: Vec::new(),
        };
        assert_eq!(
            profile.reconcile_effect(&known_effect).unwrap(),
            ReconciliationOutcome::Succeeded
        );

        let unknown_effect = EffectState {
            operation_id: "op-never-seen".into(),
            profile: PROFILE_NAME.into(),
            resource: "ns".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Query,
            payload: Vec::new(),
        };
        assert_eq!(
            profile.reconcile_effect(&unknown_effect).unwrap(),
            ReconciliationOutcome::Indeterminate
        );
    }

    #[test]
    fn indeterminate_flow_end_to_end() {
        let src = KvResourceProfile::new();
        src.create_namespace("ns");

        src.inject_failure(KvFailurePoint::AfterCommitBeforeAck);
        let uncertain_op = put_op("op-uncertain", "ns", "k", b"applied");
        let outcome = src.apply(uncertain_op.clone()).unwrap();
        assert_eq!(outcome, KvOpOutcome::Uncertain);

        let effect = KvResourceProfile::indeterminate_effect(&uncertain_op, "ns");
        let frozen = src.freeze_resource("ns").unwrap();

        // Simulate transport: the profile_state is opaque bytes at the
        // envelope layer; round-trip through JSON to prove it survives
        // real serialization.
        let wire = serde_json::to_vec(&frozen).unwrap();
        let arrived: ResourceState = serde_json::from_slice(&wire).unwrap();
        let effect_wire = serde_json::to_vec(&effect).unwrap();
        let arrived_effect: EffectState = serde_json::from_slice(&effect_wire).unwrap();

        let dst = KvResourceProfile::new();
        dst.restore_resource(&arrived, &ctx()).unwrap();

        assert_eq!(
            dst.reconcile_effect(&arrived_effect).unwrap(),
            ReconciliationOutcome::Succeeded
        );

        let read = dst.apply(get_op("op-read", "ns", "k")).unwrap();
        assert_eq!(
            read,
            KvOpOutcome::Committed {
                previous: Some(b"applied".to_vec()),
            }
        );
    }

    #[test]
    fn restore_resource_rejects_profile_mismatch() {
        let profile = KvResourceProfile::new();
        let bogus = ResourceState {
            profile: "not-kv".into(),
            logical_id: "ns".into(),
            disposition: Disposition::Reconnect,
            profile_state: Vec::new(),
        };
        let err = profile.restore_resource(&bogus, &ctx()).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn reconcile_effect_rejects_profile_mismatch() {
        let profile = KvResourceProfile::new();
        let bogus = EffectState {
            operation_id: "op-x".into(),
            profile: "not-kv".into(),
            resource: "ns".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Query,
            payload: Vec::new(),
        };
        let err = profile.reconcile_effect(&bogus).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn indeterminate_effect_produces_expected_shape() {
        let op = put_op("op-42", "ns", "k", b"v");
        let effect = KvResourceProfile::indeterminate_effect(&op, "ns");
        assert_eq!(effect.operation_id, "op-42");
        assert_eq!(effect.profile, PROFILE_NAME);
        assert_eq!(effect.resource, "ns");
        assert_eq!(effect.status, EffectStatus::Indeterminate);
        assert_eq!(effect.replay_policy, ReplayPolicy::Query);
        assert_eq!(effect.idempotency_key.as_deref(), Some("idem-op-42"));
        assert!(effect.payload.is_empty());
    }

    #[test]
    fn capability_requirements_shape_matches_spec() {
        let profile = KvResourceProfile::new();
        let reqs = profile.capability_requirements("demo");
        assert_eq!(reqs.len(), 1);
        let req = &reqs[0];
        assert_eq!(req.name, "kv:demo");
        assert_eq!(req.scope.as_deref(), Some("read-write"));
        assert_eq!(req.claims, serde_json::json!({ "namespace": "demo" }));
    }

    #[test]
    fn profile_is_object_safe_and_dispatches_via_trait() {
        let profile: Box<dyn ResourceProfile + Send + Sync> = Box::new(KvResourceProfile::new());
        assert_eq!(profile.name(), PROFILE_NAME);
    }

    #[test]
    fn public_lookup_op_surfaces_committed_and_uncertain_outcomes() {
        let profile = KvResourceProfile::new();
        profile.create_namespace("demo");

        let put = put_op("op-1", "demo", "k", b"v");
        assert!(matches!(
            profile.apply(put).unwrap(),
            KvOpOutcome::Committed { .. }
        ));
        assert!(matches!(
            profile.lookup_op("op-1"),
            Some(KvOpOutcome::Committed { .. })
        ));

        profile.inject_failure(KvFailurePoint::AfterCommitBeforeAck);
        let put2 = put_op("op-2", "demo", "k", b"v2");
        assert!(matches!(
            profile.apply(put2).unwrap(),
            KvOpOutcome::Uncertain
        ));
        assert!(
            matches!(profile.lookup_op("op-2"), Some(KvOpOutcome::Committed { .. })),
            "AfterCommitBeforeAck: journal knows the write committed even though caller saw Uncertain"
        );

        assert!(profile.lookup_op("op-never-seen").is_none());
    }
}
