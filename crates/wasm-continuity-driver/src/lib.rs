//! Substrate coordinator for the WasmOS continuity model.
//!
//! This crate is the piece a substrate embeds locally to drive the two
//! phases of a continuity handoff:
//!
//! * **freeze** — a caller-supplied [`FenceGuard`](wasm_continuity_fencing::FenceGuard)
//!   pairs with a three-step protocol.
//!   [`Substrate::begin_freeze`](substrate::Substrate::begin_freeze) walks
//!   the workload's resource handles, invokes each
//!   [`ResourceProfile`](wasm_continuity::ResourceProfile) to snapshot,
//!   seals an [`EnvelopeBody`](wasm_continuity::EnvelopeBody) into a
//!   [`ContinuityEnvelope`](wasm_continuity::ContinuityEnvelope), and
//!   drives the fence `Active → Quiescing`. On receipt of the destination's
//!   ack the caller invokes either
//!   [`Substrate::commit_fence`](substrate::Substrate::commit_fence)
//!   (`Quiescing → Fenced`) or
//!   [`Substrate::abort_freeze`](substrate::Substrate::abort_freeze)
//!   (`Quiescing → Active`).
//! * **restore** — three phases against the destination's registry:
//!   preflight (integrity, generation, compatibility, profile lookup),
//!   resource rebinding, and effect reconciliation. The destination may
//!   optionally hand its own pre-constructed
//!   [`FenceGuard`](wasm_continuity_fencing::FenceGuard) to
//!   [`Substrate::restore`](substrate::Substrate::restore); the driver
//!   verifies the guard is `Active` at the expected activated generation.
//!
//! Both flows emit [`ContinuityEvent`](wasm_continuity::ContinuityEvent)
//! traffic through an [`AuditSink`] so downstream audit logs can observe the
//! transition sequence. The driver itself is synchronous, in-process, and
//! runtime-agnostic — no Wasmtime, WAMR, or browser dependency. Distribution
//! over a network is a later concern handled by a transport layer that wraps
//! this driver.
//!
//! What the driver deliberately does *not* do:
//!
//! * verify that the workload has reached a
//!   [`SafePoint`](wasm_continuity::SafePoint) — the caller must do this
//!   before invoking [`Substrate::begin_freeze`](substrate::Substrate::begin_freeze),
//!   and the emitted
//!   [`SafePointReached`](wasm_continuity::ContinuityEvent::SafePointReached)
//!   event exists for audit continuity only;
//! * roll back partially rebound resources on failure — Phase 2 MVP assumes
//!   the destination substrate handles cleanup on abort;
//! * reconstruct the workload from
//!   [`LogicalState`](wasm_continuity::LogicalState) — that is the caller's
//!   responsibility because the driver has no idea what shape the workload
//!   takes.

#![forbid(unsafe_code)]

pub mod audit;
pub mod substrate;
pub mod yield_handler;

pub use audit::{AuditSink, JsonlAuditSink, NoopAuditSink, VecAuditSink};
pub use substrate::{DriverError, FreezeHandle, FreezeRequest, RestoreOutcome, Substrate};
pub use yield_handler::{
    NoOpYieldHandler, PeriodicYieldHandler, SubstrateYieldHandler, YieldDecision,
    YieldPreemptionContext, YieldPreemptionTrap, YIELD_TRAP_REASON,
};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use wasm_continuity::{
        CapabilityRequirement, CompatibilityRequirement, ComponentDigest, ComponentIdentity,
        ContinuityEvent, Disposition, EffectState, EffectStatus, EnvelopeBody, EnvelopeError,
        Generation, LogicalEncoding, LogicalState, ProfileError, ProfileRegistry,
        ReconciliationOutcome, ReplayPolicy, ResourceProfile, ResourceState,
        RestoreContext, WorkloadId,
    };
    use wasm_continuity_fencing::{FenceGuard, FenceState};

    use super::*;

    /// Trivial in-test profile: a shared Mutex-guarded HashMap<logical_id, blob>.
    /// The store is behind an Arc so a test can hold a handle to inspect what
    /// was rebound after a restore.
    #[derive(Debug)]
    struct TestProfile {
        name: String,
        store: Arc<Mutex<HashMap<String, Vec<u8>>>>,
        effect_outcome: ReconciliationOutcome,
    }

    impl TestProfile {
        fn new(name: &str) -> Self {
            Self {
                name: name.into(),
                store: Arc::new(Mutex::new(HashMap::new())),
                effect_outcome: ReconciliationOutcome::Succeeded,
            }
        }

        fn with_effect_outcome(mut self, outcome: ReconciliationOutcome) -> Self {
            self.effect_outcome = outcome;
            self
        }

        fn store_handle(&self) -> Arc<Mutex<HashMap<String, Vec<u8>>>> {
            Arc::clone(&self.store)
        }

        fn seed(&self, logical_id: &str, blob: &[u8]) {
            self.store
                .lock()
                .unwrap()
                .insert(logical_id.into(), blob.to_vec());
        }
    }

    impl ResourceProfile for TestProfile {
        fn name(&self) -> &str {
            &self.name
        }

        fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
            let blob = self
                .store
                .lock()
                .unwrap()
                .get(logical_id)
                .cloned()
                .ok_or_else(|| ProfileError::NotFound(logical_id.into()))?;
            Ok(ResourceState {
                profile: self.name.clone(),
                logical_id: logical_id.into(),
                disposition: Disposition::Reconnect,
                profile_state: blob,
            })
        }

        fn restore_resource(
            &self,
            state: &ResourceState,
            _ctx: &RestoreContext,
        ) -> Result<(), ProfileError> {
            self.store
                .lock()
                .unwrap()
                .insert(state.logical_id.clone(), state.profile_state.clone());
            Ok(())
        }

        fn reconcile_effect(
            &self,
            _effect: &EffectState,
        ) -> Result<ReconciliationOutcome, ProfileError> {
            Ok(self.effect_outcome)
        }

        fn capability_requirements(&self, _logical_id: &str) -> Vec<CapabilityRequirement> {
            Vec::new()
        }
    }

    fn sample_component() -> ComponentIdentity {
        ComponentIdentity {
            name: "counter".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"fake-component-bytes"),
        }
    }

    fn sample_logical() -> LogicalState {
        LogicalState::new(LogicalEncoding::Json, b"{\"n\":1}".to_vec())
    }

    fn event_kinds(events: &[ContinuityEvent]) -> Vec<&'static str> {
        events
            .iter()
            .map(|e| match e {
                ContinuityEvent::FreezeRequested { .. } => "freeze-requested",
                ContinuityEvent::SafePointReached { .. } => "safe-point-reached",
                ContinuityEvent::SnapshotGenerated { .. } => "snapshot-generated",
                ContinuityEvent::HandoffInitiated { .. } => "handoff-initiated",
                ContinuityEvent::DestinationAccepted { .. } => "destination-accepted",
                ContinuityEvent::SourceFenced { .. } => "source-fenced",
                ContinuityEvent::DestinationActivated { .. } => "destination-activated",
                ContinuityEvent::ResourceRebound { .. } => "resource-rebound",
                ContinuityEvent::EffectReconciled { .. } => "effect-reconciled",
                ContinuityEvent::MigrationRejected { .. } => "migration-rejected",
                _ => panic!("unhandled ContinuityEvent variant"),
            })
            .collect()
    }

    #[test]
    fn freeze_and_restore_roundtrip_rebinds_the_resource() {
        // Source substrate + profile with a seeded blob.
        let mut src_registry = ProfileRegistry::new();
        let src_profile = TestProfile::new("kv-test");
        src_profile.seed("session-1", b"hello-continuity");
        src_registry.register(Box::new(src_profile));

        let src_audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let src_sink: Arc<dyn AuditSink> = src_audit.clone();
        let source = Substrate::new(src_registry).with_audit(src_sink);

        let workload_id = WorkloadId::new();
        let source_fence = FenceGuard::new(workload_id, Generation::new(1));
        let (envelope, handle) = source
            .begin_freeze(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::new(1),
                    component: sample_component(),
                    logical_state: sample_logical(),
                    resource_handles: vec![("kv-test".into(), "session-1".into())],
                    effects: vec![],
                    reason: Some("test-roundtrip".into()),
                },
                &source_fence,
            )
            .expect("begin_freeze should succeed");

        envelope.verify_integrity().expect("integrity should hold");

        // Destination substrate with an empty profile of the same name;
        // grab a handle to its store so we can inspect what was rebound.
        let dst_profile = TestProfile::new("kv-test");
        let dst_store = dst_profile.store_handle();
        let mut dst_registry = ProfileRegistry::new();
        dst_registry.register(Box::new(dst_profile));

        let dst_audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let dst_sink: Arc<dyn AuditSink> = dst_audit.clone();
        let destination = Substrate::new(dst_registry).with_audit(dst_sink);

        let outcome = destination
            .restore(&envelope, Generation::new(1), None)
            .expect("restore should succeed");
        assert_eq!(outcome.activated_generation, Generation::new(2));
        assert!(outcome.reconciliations.is_empty());

        source
            .commit_fence(handle, &source_fence)
            .expect("commit_fence on ack");
        assert!(matches!(source_fence.state(), FenceState::Fenced { .. }));

        let restored = dst_store.lock().unwrap();
        assert_eq!(
            restored.get("session-1").map(Vec::as_slice),
            Some(b"hello-continuity".as_ref())
        );

        let dst_kinds = event_kinds(&dst_audit.events());
        assert!(dst_kinds.contains(&"resource-rebound"));
        assert!(dst_kinds.contains(&"destination-activated"));
    }

    #[test]
    fn preflight_rejects_tampered_body() {
        let mut registry = ProfileRegistry::new();
        let profile = TestProfile::new("kv-test");
        profile.seed("r", b"blob");
        registry.register(Box::new(profile));

        let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let sink: Arc<dyn AuditSink> = audit.clone();
        let substrate = Substrate::new(registry).with_audit(sink);

        let workload_id = WorkloadId::new();
        let source_fence = FenceGuard::new(workload_id, Generation::new(1));
        let mut envelope = substrate
            .freeze_and_commit(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::new(1),
                    component: sample_component(),
                    logical_state: sample_logical(),
                    resource_handles: vec![("kv-test".into(), "r".into())],
                    effects: vec![],
                    reason: None,
                },
                &source_fence,
            )
            .unwrap();

        envelope.body.logical_state.bytes = b"{\"n\":999}".to_vec();
        audit.clear();

        let err = substrate
            .preflight_restore(&envelope, Generation::new(1))
            .unwrap_err();
        assert!(matches!(
            err,
            DriverError::Envelope(EnvelopeError::IntegrityMismatch)
        ));
        assert!(audit
            .events()
            .iter()
            .any(|e| matches!(e, ContinuityEvent::MigrationRejected { .. })));
    }

    #[test]
    fn preflight_rejects_generation_regression() {
        let mut registry = ProfileRegistry::new();
        registry.register(Box::new(TestProfile::new("kv-test")));
        let substrate = Substrate::new(registry);

        let envelope = EnvelopeBody::new(
            WorkloadId::new(),
            Generation::new(3),
            sample_component(),
            sample_logical(),
        )
        .seal()
        .unwrap();

        // Destination already at generation 4 (>= 3.next() == 4) — regression.
        let err = substrate
            .preflight_restore(&envelope, Generation::new(4))
            .unwrap_err();
        match err {
            DriverError::GenerationRegression {
                envelope,
                destination,
            } => {
                assert_eq!(envelope, Generation::new(3));
                assert_eq!(destination, Generation::new(4));
            }
            other => panic!("expected GenerationRegression, got {other:?}"),
        }
    }

    #[test]
    fn freeze_rejects_unknown_profile_in_request() {
        let registry = ProfileRegistry::new();
        let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let sink: Arc<dyn AuditSink> = audit.clone();
        let substrate = Substrate::new(registry).with_audit(sink);

        let workload_id = WorkloadId::new();
        let fence = FenceGuard::new(workload_id, Generation::new(1));
        let err = substrate
            .begin_freeze(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::new(1),
                    component: sample_component(),
                    logical_state: sample_logical(),
                    resource_handles: vec![("missing".into(), "r".into())],
                    effects: vec![],
                    reason: None,
                },
                &fence,
            )
            .unwrap_err();
        assert!(matches!(err, DriverError::UnknownProfile(ref n) if n == "missing"));
        assert!(audit
            .events()
            .iter()
            .any(|e| matches!(e, ContinuityEvent::MigrationRejected { .. })));
        // begin_freeze must roll the fence back to Active on failure so the
        // workload can keep mutating.
        assert!(matches!(fence.state(), FenceState::Active { .. }));
    }

    #[test]
    fn preflight_rejects_unknown_profile_in_envelope_resource() {
        // Craft an envelope whose resource_state references a profile the
        // destination does not have.
        let envelope = EnvelopeBody::new(
            WorkloadId::new(),
            Generation::new(1),
            sample_component(),
            sample_logical(),
        )
        .with_resource_state(vec![ResourceState {
            profile: "not-registered".into(),
            logical_id: "r".into(),
            disposition: Disposition::Reconnect,
            profile_state: vec![],
        }])
        .seal()
        .unwrap();

        let registry = ProfileRegistry::new();
        let substrate = Substrate::new(registry);
        let err = substrate
            .preflight_restore(&envelope, Generation::new(1))
            .unwrap_err();
        assert!(matches!(err, DriverError::UnknownProfile(ref n) if n == "not-registered"));
    }

    #[test]
    fn preflight_rejects_any_compatibility_requirement() {
        let envelope = EnvelopeBody::new(
            WorkloadId::new(),
            Generation::new(1),
            sample_component(),
            sample_logical(),
        )
        .with_compatibility_requirements(vec![CompatibilityRequirement {
            feature: "wasi:sockets/tls".into(),
            minimum_version: Some("0.2".into()),
            reason: Some("future work".into()),
        }])
        .seal()
        .unwrap();

        let registry = ProfileRegistry::new();
        let substrate = Substrate::new(registry);
        let err = substrate
            .preflight_restore(&envelope, Generation::new(1))
            .unwrap_err();
        match err {
            DriverError::CompatibilityUnsatisfied { feature } => {
                assert_eq!(feature, "wasi:sockets/tls");
            }
            other => panic!("expected CompatibilityUnsatisfied, got {other:?}"),
        }
    }

    #[test]
    fn effect_reconciliation_dispatches_to_profile_and_returns_outcomes() {
        let mut registry = ProfileRegistry::new();
        registry.register(Box::new(
            TestProfile::new("kv-test").with_effect_outcome(ReconciliationOutcome::Compensated),
        ));

        let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let sink: Arc<dyn AuditSink> = audit.clone();
        let substrate = Substrate::new(registry).with_audit(sink);

        let envelope = EnvelopeBody::new(
            WorkloadId::new(),
            Generation::new(1),
            sample_component(),
            sample_logical(),
        )
        .with_effect_state(vec![
            EffectState {
                operation_id: "op-A".into(),
                profile: "kv-test".into(),
                resource: "r".into(),
                status: EffectStatus::Indeterminate,
                idempotency_key: None,
                replay_policy: ReplayPolicy::Never,
                payload: vec![],
            },
            EffectState {
                operation_id: "op-B".into(),
                profile: "kv-test".into(),
                resource: "r".into(),
                status: EffectStatus::InFlight,
                idempotency_key: None,
                replay_policy: ReplayPolicy::Idempotent,
                payload: vec![],
            },
        ])
        .seal()
        .unwrap();

        let outcomes = substrate.reconcile_effects(&envelope).unwrap();
        assert_eq!(
            outcomes,
            vec![
                ("op-A".into(), ReconciliationOutcome::Compensated),
                ("op-B".into(), ReconciliationOutcome::Compensated),
            ]
        );

        let emitted: Vec<_> = audit
            .events()
            .into_iter()
            .filter_map(|e| match e {
                ContinuityEvent::EffectReconciled {
                    operation_id,
                    outcome,
                    ..
                } => Some((operation_id, outcome)),
                _ => None,
            })
            .collect();
        assert_eq!(
            emitted,
            vec![
                ("op-A".into(), ReconciliationOutcome::Compensated),
                ("op-B".into(), ReconciliationOutcome::Compensated),
            ]
        );
    }

    #[test]
    fn happy_path_freeze_emits_exact_event_sequence() {
        let mut registry = ProfileRegistry::new();
        let profile = TestProfile::new("kv-test");
        profile.seed("r", b"payload");
        registry.register(Box::new(profile));

        let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let sink: Arc<dyn AuditSink> = audit.clone();
        let substrate = Substrate::new(registry).with_audit(sink);

        let workload_id = WorkloadId::new();
        let fence = FenceGuard::new(workload_id, Generation::new(1));
        substrate
            .freeze_and_commit(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::new(1),
                    component: sample_component(),
                    logical_state: sample_logical(),
                    resource_handles: vec![("kv-test".into(), "r".into())],
                    effects: vec![],
                    reason: Some("happy path".into()),
                },
                &fence,
            )
            .unwrap();

        // SourceFenced now fires from commit_fence, not begin_freeze, so
        // the sequence remains the same for the freeze_and_commit
        // shortcut. The distinguishing case (an explicit abort_freeze
        // between begin_freeze and commit_fence) is covered by the
        // fence-invariant tests in higher-level crates.
        assert_eq!(
            event_kinds(&audit.events()),
            vec![
                "freeze-requested",
                "safe-point-reached",
                "snapshot-generated",
                "source-fenced",
            ]
        );
    }

    #[test]
    fn begin_freeze_rejects_mismatched_fence_workload() {
        let mut registry = ProfileRegistry::new();
        registry.register(Box::new(TestProfile::new("kv-test")));
        let substrate = Substrate::new(registry);

        let workload_id = WorkloadId::new();
        let other_id = WorkloadId::new();
        let fence = FenceGuard::new(other_id, Generation::new(1));
        let err = substrate
            .begin_freeze(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::new(1),
                    component: sample_component(),
                    logical_state: sample_logical(),
                    resource_handles: vec![],
                    effects: vec![],
                    reason: None,
                },
                &fence,
            )
            .unwrap_err();
        assert!(matches!(err, DriverError::FenceRejected(_)));
        // The mismatched guard must be untouched — it belongs to a
        // different workload and we have no license to mutate it.
        assert!(matches!(fence.state(), FenceState::Active { .. }));
    }

    #[test]
    fn commit_fence_rejects_handle_from_a_different_freeze() {
        let mut registry = ProfileRegistry::new();
        let profile = TestProfile::new("kv-test");
        profile.seed("r", b"blob");
        registry.register(Box::new(profile));
        let substrate = Substrate::new(registry);

        let workload_a = WorkloadId::new();
        let workload_b = WorkloadId::new();
        let fence_a = FenceGuard::new(workload_a, Generation::new(1));
        let fence_b = FenceGuard::new(workload_b, Generation::new(1));

        let (_env_a, handle_a) = substrate
            .begin_freeze(
                FreezeRequest {
                    workload_id: workload_a,
                    source_generation: Generation::new(1),
                    component: sample_component(),
                    logical_state: sample_logical(),
                    resource_handles: vec![("kv-test".into(), "r".into())],
                    effects: vec![],
                    reason: None,
                },
                &fence_a,
            )
            .unwrap();

        // Try to commit A's handle against B's fence.
        let err = substrate.commit_fence(handle_a, &fence_b).unwrap_err();
        assert!(matches!(err, DriverError::FenceRejected(_)));
        // fence_b was Active and stays Active — we never called anything
        // that could mutate it. fence_a is still Quiescing waiting for a
        // real commit or abort.
        assert!(matches!(fence_b.state(), FenceState::Active { .. }));
        assert!(matches!(fence_a.state(), FenceState::Quiescing { .. }));
    }

    #[test]
    fn abort_freeze_returns_fence_to_active_and_emits_rejection() {
        let mut registry = ProfileRegistry::new();
        let profile = TestProfile::new("kv-test");
        profile.seed("r", b"blob");
        registry.register(Box::new(profile));

        let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let sink: Arc<dyn AuditSink> = audit.clone();
        let substrate = Substrate::new(registry).with_audit(sink);

        let workload_id = WorkloadId::new();
        let fence = FenceGuard::new(workload_id, Generation::new(1));
        let (_env, handle) = substrate
            .begin_freeze(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::new(1),
                    component: sample_component(),
                    logical_state: sample_logical(),
                    resource_handles: vec![("kv-test".into(), "r".into())],
                    effects: vec![],
                    reason: None,
                },
                &fence,
            )
            .unwrap();

        substrate
            .abort_freeze(handle, &fence, "destination-rejected-us".into())
            .expect("abort_freeze");
        assert!(matches!(fence.state(), FenceState::Active { .. }));
        assert!(audit.events().iter().any(|e| matches!(
            e,
            ContinuityEvent::MigrationRejected { reason, .. } if reason == "destination-rejected-us"
        )));
        // And the abort must NOT emit SourceFenced.
        assert!(!audit
            .events()
            .iter()
            .any(|e| matches!(e, ContinuityEvent::SourceFenced { .. })));
    }

    // ---------------------------------------------------------------
    // Split-method behaviour tests: `checkpoint` (in-place) keeps the
    // fence Active; `freeze_for_migration` commits it. Pinned so a
    // future refactor cannot silently swap the two shapes back.
    // ---------------------------------------------------------------

    #[derive(serde::Serialize, serde::Deserialize)]
    struct MiniWorkload {
        v: u32,
    }

    impl wasm_continuity::Snapshotable for MiniWorkload {
        fn workload_identity() -> ComponentIdentity {
            sample_component()
        }

        fn encoding() -> LogicalEncoding {
            LogicalEncoding::Json
        }

        fn snapshot_state(&self) -> LogicalState {
            LogicalState::new(
                LogicalEncoding::Json,
                serde_json::to_vec(self).expect("mini workload serialises"),
            )
        }

        fn hydrate(
            state: &LogicalState,
        ) -> Result<Self, wasm_continuity::WorkloadDecodeError> {
            serde_json::from_slice(&state.bytes).map_err(|e| {
                wasm_continuity::WorkloadDecodeError::Decode(format!("{e}"))
            })
        }
    }

    #[test]
    fn checkpoint_in_place_leaves_fence_active_and_emits_migration_rejected_reason() {
        let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let sink: Arc<dyn AuditSink> = audit.clone();
        let substrate = Substrate::new(ProfileRegistry::new()).with_audit(sink);

        let workload_id = WorkloadId::new();
        let fence = FenceGuard::new(workload_id, Generation::new(1));

        let envelope = substrate
            .checkpoint(&fence, &MiniWorkload { v: 7 })
            .expect("checkpoint-in-place succeeds");

        // Fence remains Active at the same generation — the workload
        // may keep serving mutations after the snapshot.
        assert!(matches!(
            fence.state(),
            FenceState::Active { generation } if generation == Generation::new(1)
        ));
        assert_eq!(envelope.body.source_generation, Generation::new(1));

        // Audit trail records the checkpoint-in-place abort explicitly.
        let events = audit.events();
        assert!(
            events.iter().any(|e| matches!(
                e,
                ContinuityEvent::MigrationRejected { reason, .. }
                    if reason == "checkpoint-in-place"
            )),
            "expected a MigrationRejected event with the checkpoint-in-place reason; got {events:?}"
        );
        // No SourceFenced — checkpoint-in-place never commits the fence.
        assert!(!events
            .iter()
            .any(|e| matches!(e, ContinuityEvent::SourceFenced { .. })));
    }

    #[test]
    fn freeze_for_migration_commits_fence_and_emits_source_fenced() {
        let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let sink: Arc<dyn AuditSink> = audit.clone();
        let substrate = Substrate::new(ProfileRegistry::new()).with_audit(sink);

        let workload_id = WorkloadId::new();
        let fence = FenceGuard::new(workload_id, Generation::new(1));

        let _envelope = substrate
            .freeze_for_migration(&fence, &MiniWorkload { v: 42 })
            .expect("freeze_for_migration succeeds");

        // Fence is committed — the source has released authority.
        assert!(matches!(
            fence.state(),
            FenceState::Fenced { at_generation, .. } if at_generation == Generation::new(1)
        ));

        let events = audit.events();
        assert!(events
            .iter()
            .any(|e| matches!(e, ContinuityEvent::SourceFenced { .. })));
        // No migration-rejected "checkpoint-in-place" record either —
        // this is a real migration, not an autosave.
        assert!(!events.iter().any(|e| matches!(
            e,
            ContinuityEvent::MigrationRejected { reason, .. }
                if reason == "checkpoint-in-place"
        )));
    }

    #[test]
    fn restore_with_mismatched_activated_fence_is_rejected() {
        let mut registry = ProfileRegistry::new();
        let profile = TestProfile::new("kv-test");
        profile.seed("r", b"blob");
        registry.register(Box::new(profile));
        let substrate = Substrate::new(registry);

        let workload_id = WorkloadId::new();
        let source_fence = FenceGuard::new(workload_id, Generation::new(1));
        let (envelope, _handle) = substrate
            .begin_freeze(
                FreezeRequest {
                    workload_id,
                    source_generation: Generation::new(1),
                    component: sample_component(),
                    logical_state: sample_logical(),
                    resource_handles: vec![("kv-test".into(), "r".into())],
                    effects: vec![],
                    reason: None,
                },
                &source_fence,
            )
            .unwrap();

        // Destination fence at the wrong generation — envelope is at 1
        // so the activated generation should be 2, not 5.
        let dest_fence = FenceGuard::new(workload_id, Generation::new(5));
        let err = substrate
            .restore(&envelope, Generation::new(1), Some(&dest_fence))
            .unwrap_err();
        assert!(matches!(err, DriverError::FenceRejected(_)));
    }
}
