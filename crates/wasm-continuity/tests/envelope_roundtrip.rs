//! End-to-end exercises for the Phase 1 semantic model.
//!
//! Each test corresponds to a claim in the design brief:
//! * envelopes survive a JSON round-trip (transport-independence);
//! * integrity detects tampering;
//! * `indeterminate` effect state is first-class;
//! * generation increments on restore;
//! * a resource declared `reject` is a legitimate continuity outcome.

use wasm_continuity::{
    CapabilityRequirement, ComponentDigest, ComponentIdentity, ContinuityEnvelope, ContinuityEvent,
    Disposition, EffectState, EffectStatus, EnvelopeBody, EnvelopeError, Generation,
    LogicalEncoding, LogicalState, ReconciliationOutcome, ReplayPolicy, ResourceState, WorkloadId,
};

fn kv_body(workload_id: WorkloadId, gen: Generation) -> EnvelopeBody {
    EnvelopeBody::new(
        workload_id,
        gen,
        ComponentIdentity {
            name: "kv-counter".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"component-bytes"),
        },
        LogicalState::new(
            LogicalEncoding::Json,
            br#"{"counter":172,"pending":"op-9481"}"#.to_vec(),
        ),
    )
    .with_resource_state(vec![ResourceState {
        profile: "kv".into(),
        logical_id: "demo".into(),
        disposition: Disposition::Reconnect,
        profile_state: vec![],
    }])
    .with_effect_state(vec![EffectState {
        operation_id: "op-9481".into(),
        profile: "kv".into(),
        resource: "demo".into(),
        status: EffectStatus::Indeterminate,
        idempotency_key: Some("counter:172".into()),
        replay_policy: ReplayPolicy::Query,
        payload: br#"{"op":"increment","by":1}"#.to_vec(),
    }])
    .with_capability_requirements(vec![CapabilityRequirement {
        name: "kv:demo".into(),
        scope: Some("read-write".into()),
        claims: serde_json::json!({"namespace": "demo"}),
    }])
}

#[test]
fn envelope_roundtrips_through_json() {
    let sealed = kv_body(WorkloadId::new(), Generation::new(3))
        .seal()
        .unwrap();
    let json = serde_json::to_string(&sealed).unwrap();
    let back: ContinuityEnvelope = serde_json::from_str(&json).unwrap();
    assert_eq!(sealed, back);
    back.verify_integrity().unwrap();
}

#[test]
fn integrity_catches_tampering_in_transit() {
    let sealed = kv_body(WorkloadId::new(), Generation::new(3))
        .seal()
        .unwrap();
    let mut json: serde_json::Value = serde_json::to_value(&sealed).unwrap();

    // Tamper: bump the counter without recomputing integrity.
    json["body"]["logical_state"]["bytes"] =
        serde_json::json!(br#"{"counter":9999,"pending":"op-9481"}"#.to_vec());

    let tampered: ContinuityEnvelope = serde_json::from_value(json).unwrap();
    let err = tampered.verify_integrity().unwrap_err();
    assert!(matches!(err, EnvelopeError::IntegrityMismatch));
}

#[test]
fn generation_advance_on_restore_is_well_defined() {
    let g = Generation::new(41);
    let next = g.next().unwrap();
    assert_eq!(next.get(), 42);

    // Simulate destination stamping the activated generation.
    let sealed = kv_body(WorkloadId::new(), g).seal().unwrap();
    let activated = sealed.body.source_generation.next().unwrap();
    assert_eq!(activated.get(), g.get() + 1);
}

#[test]
fn indeterminate_effect_is_first_class() {
    let sealed = kv_body(WorkloadId::new(), Generation::new(1))
        .seal()
        .unwrap();
    assert!(matches!(
        sealed.body.effect_state[0].status,
        EffectStatus::Indeterminate
    ));

    // And downstream reconciliation outcomes can carry it too.
    let ev = ContinuityEvent::EffectReconciled {
        workload_id: sealed.body.workload_id,
        operation_id: "op-9481".into(),
        outcome: ReconciliationOutcome::Indeterminate,
    };
    let json = serde_json::to_string(&ev).unwrap();
    assert!(json.contains("indeterminate"));
}

#[test]
fn reject_is_a_valid_resource_disposition() {
    let mut body = kv_body(WorkloadId::new(), Generation::new(1));
    body.resource_state.push(ResourceState {
        profile: "socket".into(),
        logical_id: "s-1".into(),
        disposition: Disposition::Reject,
        profile_state: vec![],
    });
    let sealed = body.seal().unwrap();
    sealed.verify_integrity().unwrap();
    assert!(sealed
        .body
        .resource_state
        .iter()
        .any(|r| matches!(r.disposition, Disposition::Reject)));
}
