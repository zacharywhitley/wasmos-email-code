//! Cross-profile continuity proof.
//!
//! Composes KV + Timer + HTTP under one workload, freezes on a source
//! substrate, transports the envelope, and restores on an
//! independently-constructed destination substrate. Asserts every
//! profile's state landed coherently on the far side.

use std::sync::Arc;

use wasm_continuity::{
    ContinuityEnvelope, Generation, ProfileRegistry, ReconciliationOutcome, SharedProfile,
    WorkloadId,
};
use wasm_continuity_driver::{FreezeRequest, Substrate, VecAuditSink};
use wasm_continuity_example_mixed_workload::{
    component_identity, MixedWorkload, MixedWorkloadState,
};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_http::{
    HttpFailurePoint, HttpMethod, HttpOpOutcome, HttpRequest, HttpResourceProfile, HttpResponse,
    PROFILE_NAME as HTTP_PROFILE,
};
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME as KV_PROFILE};
use wasm_continuity_timer::{
    InProcessTimerScheduler, TimerResourceProfile, WallClock, PROFILE_NAME as TIMER_PROFILE,
};

/// Fixed clock — chosen so a 10-second-out timer deadline is
/// comfortably in the future for both source and destination.
struct FixedClock(u64);

impl WallClock for FixedClock {
    fn now_unix_secs(&self) -> u64 {
        self.0
    }
}

/// Bundle the three per-profile handles and register them all with a
/// fresh substrate.
struct Site {
    kv: Arc<KvResourceProfile>,
    timer: Arc<TimerResourceProfile>,
    http: Arc<HttpResourceProfile>,
    substrate: Substrate,
    audit: Arc<VecAuditSink>,
}

fn make_site(now: u64) -> Site {
    let kv = Arc::new(KvResourceProfile::new());
    let scheduler = Arc::new(InProcessTimerScheduler::new());
    let timer = Arc::new(TimerResourceProfile::with_clock(
        scheduler,
        Arc::new(FixedClock(now)),
    ));
    let http = Arc::new(HttpResourceProfile::new());

    let mut registry = ProfileRegistry::new();
    registry.register(Box::new(SharedProfile::new(kv.clone())));
    registry.register(Box::new(SharedProfile::new(timer.clone())));
    registry.register(Box::new(SharedProfile::new(http.clone())));

    let audit = Arc::new(VecAuditSink::new());
    let substrate = Substrate::new(registry).with_audit(audit.clone());

    Site {
        kv,
        timer,
        http,
        substrate,
        audit,
    }
}

fn transport(envelope: &ContinuityEnvelope) -> ContinuityEnvelope {
    let bytes = serde_json::to_vec(envelope).expect("envelope serializes");
    serde_json::from_slice(&bytes).expect("envelope deserializes")
}

fn ok_response(status: u16, body: &[u8]) -> HttpResponse {
    HttpResponse {
        status,
        headers: Vec::new(),
        body: body.to_vec(),
    }
}

fn get_request(url: &str) -> HttpRequest {
    HttpRequest {
        method: HttpMethod::Get,
        url: url.into(),
        headers: Vec::new(),
        body: Vec::new(),
    }
}

const NOW: u64 = 1_800_000_000;
const ENDPOINT: &str = "https://svc.example.com/probe";

#[test]
#[allow(clippy::too_many_lines)]
fn freeze_and_restore_across_kv_timer_and_http() {
    // --- Source ---
    let workload_id = WorkloadId::new();
    let source_fence = FenceGuard::new(workload_id, Generation::zero());
    let source = make_site(NOW);
    source.http.stub(
        |req| req.url == ENDPOINT,
        ok_response(200, b"first-response"),
    );

    let mut workload = MixedWorkload::bootstrap(
        source.kv.clone(),
        source.timer.clone(),
        source.http.clone(),
        source_fence.clone(),
    )
    .expect("bootstrap");

    assert_eq!(workload.counter(), 0);
    let source_timer_id = workload.timer_id().to_owned();
    assert!(!source_timer_id.is_empty());
    assert!(workload.pending_http_op().is_none());

    // Three counter increments.
    for _ in 0..3 {
        workload.increment().expect("increment");
    }
    assert_eq!(workload.counter(), 3);

    // First HTTP request: response arrives cleanly.
    let outcome = workload
        .dispatch_http(get_request(ENDPOINT), ENDPOINT)
        .expect("dispatch");
    assert!(matches!(outcome, HttpOpOutcome::Completed { .. }));
    assert!(workload.pending_http_op().is_none());

    // Second HTTP request: arm the failure so the client returns
    // Uncertain and a PendingHttpOp gets recorded.
    source
        .http
        .inject_failure(HttpFailurePoint::AfterDispatchBeforeAck);
    let outcome = workload
        .dispatch_http(get_request(ENDPOINT), ENDPOINT)
        .expect("dispatch (uncertain)");
    assert_eq!(outcome, HttpOpOutcome::Uncertain);
    let source_pending = workload
        .pending_http_op()
        .cloned()
        .expect("pending http op recorded");
    assert_eq!(source_pending.endpoint, ENDPOINT);

    // Snapshot: three resource handles, one indeterminate effect.
    let snapshot = workload.snapshot_for_freeze();
    assert_eq!(snapshot.resource_handles.len(), 3);
    let profiles: Vec<&str> = snapshot
        .resource_handles
        .iter()
        .map(|(p, _)| p.as_str())
        .collect();
    assert_eq!(profiles, vec![KV_PROFILE, TIMER_PROFILE, HTTP_PROFILE]);
    assert_eq!(snapshot.effects.len(), 1);
    assert_eq!(snapshot.effects[0].profile, HTTP_PROFILE);

    // Freeze + commit.
    let (envelope, handle) = source
        .substrate
        .begin_freeze(
            FreezeRequest {
                workload_id,
                source_generation: Generation::zero(),
                component: component_identity(),
                logical_state: snapshot.logical_state,
                resource_handles: snapshot.resource_handles,
                effects: snapshot.effects,
                reason: Some("cross-profile-demo".into()),
            },
            &source_fence,
        )
        .expect("begin_freeze");
    source
        .substrate
        .commit_fence(handle, &source_fence)
        .expect("commit_fence");

    // --- Transport ---
    let received = transport(&envelope);
    received.verify_integrity().expect("integrity");

    // --- Destination ---
    let destination = make_site(NOW + 1);
    let outcome = destination
        .substrate
        .restore(&received, Generation::zero(), None)
        .expect("restore");
    assert_eq!(outcome.activated_generation, Generation::new(1));

    // Exactly one reconciliation — the HTTP indeterminate effect.
    // The HTTP profile ships its journal in `freeze_resource`, and
    // the journal recorded the "uncertain" op as Completed (the
    // AfterDispatchBeforeAck injection fires *after* the journal
    // write, so the client's local record is Completed even though
    // the caller saw Uncertain). The destination's rebuilt journal
    // therefore lets `reconcile_effect` upgrade the effect to
    // Succeeded — the reconciliation contract's happy path, now
    // demonstrated end to end alongside two other profiles rebinding
    // in the same restore.
    assert_eq!(outcome.reconciliations.len(), 1);
    let (reconciled_op_id, reconciled_outcome) = &outcome.reconciliations[0];
    assert_eq!(reconciled_op_id, &source_pending.op_id);
    assert!(
        matches!(reconciled_outcome, ReconciliationOutcome::Succeeded),
        "expected Succeeded, got {reconciled_outcome:?}"
    );

    // Reconstruct the workload on the destination.
    let state: MixedWorkloadState = serde_json::from_slice(&received.body.logical_state.bytes)
        .expect("logical state deserializes");
    let dest_fence = FenceGuard::new(workload_id, outcome.activated_generation);
    let restored = MixedWorkload::hydrate(
        state,
        destination.kv.clone(),
        destination.timer.clone(),
        destination.http.clone(),
        dest_fence,
    );

    // KV state: the counter mirror survives via logical_state, and the
    // KV profile's restore rebound the destination store — a fresh
    // read confirms the write is visible on the far side.
    assert_eq!(
        restored.counter(),
        3,
        "counter mirror survived logical_state transport"
    );

    // Timer state: the destination scheduler now knows about the
    // workload's housekeeping timer under the same logical id.
    assert_eq!(restored.timer_id(), source_timer_id.as_str());
    let dest_scheduled = destination
        .timer
        .scheduler()
        .get(&source_timer_id)
        .expect("timer restored on destination scheduler");
    assert!(dest_scheduled.restore_action.is_some());

    // HTTP state: the pending op survived via logical_state, AND the
    // destination's HTTP journal knows about the op because the HTTP
    // profile ships its journal in `freeze_resource`. A `lookup_op`
    // on the destination client returns Completed — the same record
    // the source's journal held.
    let dest_pending = restored
        .pending_http_op()
        .cloned()
        .expect("pending http op preserved in logical state");
    assert_eq!(dest_pending.op_id, source_pending.op_id);
    assert_eq!(dest_pending.endpoint, source_pending.endpoint);
    assert!(
        matches!(
            destination.http.lookup_op(&source_pending.op_id),
            Some(HttpOpOutcome::Completed { .. })
        ),
        "destination journal must know the op as Completed"
    );

    // Audit sinks fired the destination-side lifecycle events for
    // every profile.
    let events = destination.audit.events();
    let rebinds: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            wasm_continuity::ContinuityEvent::ResourceRebound { profile, .. } => {
                Some(profile.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(rebinds.len(), 3, "one rebind per profile: {rebinds:?}");
    assert!(rebinds.contains(&KV_PROFILE));
    assert!(rebinds.contains(&TIMER_PROFILE));
    assert!(rebinds.contains(&HTTP_PROFILE));
}

#[test]
fn bootstrapped_workload_freezes_with_all_three_handles() {
    let workload_id = WorkloadId::new();
    let fence = FenceGuard::new(workload_id, Generation::zero());
    let site = make_site(NOW);

    let workload = MixedWorkload::bootstrap(
        site.kv.clone(),
        site.timer.clone(),
        site.http.clone(),
        fence,
    )
    .expect("bootstrap");

    let snapshot = workload.snapshot_for_freeze();
    assert_eq!(
        snapshot.resource_handles.len(),
        3,
        "cross-profile freeze must carry one handle per profile"
    );
    let profiles: Vec<&str> = snapshot
        .resource_handles
        .iter()
        .map(|(p, _)| p.as_str())
        .collect();
    assert_eq!(profiles, vec![KV_PROFILE, TIMER_PROFILE, HTTP_PROFILE]);
    assert!(
        snapshot.effects.is_empty(),
        "no dispatched HTTP op yet, so no indeterminate effect"
    );
}
