//! Smoke test for the ADR-0015 §Rollout S7 browser-delegate landing.
//!
//! Mocks the "remote WasmOS node" as an in-process
//! [`InMemoryStore`], wires a [`BrowserChronosDelegate`] against it
//! through an [`InProcessBackend`], and proves that a browser-side
//! `create-job` call:
//!
//! 1. Actually crosses the delegation seam (verified by a call-counter
//!    on a wrapping backend).
//! 2. Returns exactly the [`Job`] the remote produced (same id,
//!    revision, timestamps, spec fields).
//! 3. Leaves the remote store with the expected row (the same call
//!    made directly against the remote is indistinguishable from the
//!    delegated one).

use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};

use wasmos_chronos::store::{ChronosStore, InMemoryStore};
use wasmos_chronos::types::{
    ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime, DeliveryPolicy, Duration,
    ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, JobPolicies, JobSpec,
    JobState, LocalityPolicy, MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy,
    PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule, SchedulerError,
    ServiceTarget, TimeoutPolicy,
};
use wasmos_chronos_browser_delegate::{
    BrowserChronosDelegate, InProcessBackend, RemoteChronosBackend, BROWSER_DELEGATE_ERROR_PREFIX,
};

fn sample_spec(namespace: &str, name: &str) -> JobSpec {
    JobSpec {
        namespace: namespace.into(),
        name: name.into(),
        schedule: Schedule::Once(OnceSchedule {
            at: Datetime::from_unix_secs(1_800_000_060),
        }),
        target: InvocationTarget::Service(ServiceTarget {
            service: "wasmos.components".into(),
            operation: "start".into(),
            request: vec![],
            argument_encoding: ArgumentEncoding::Json,
        }),
        identity: ExecutionIdentity {
            principal: PrincipalRef {
                kind: PrincipalKind::Service,
                id: "browser-delegate-smoke".into(),
            },
            grants: vec![],
            interface_hash: None,
        },
        policies: JobPolicies {
            misfire_grace_period: Duration::from_secs(60),
            misfire: MisfirePolicy::FireOnce,
            concurrency: ConcurrencyPolicy::ForbidOverlap,
            retry: RetryPolicy {
                maximum_attempts: 3,
                backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                    initial_delay: Duration::from_secs(1),
                    multiplier: 2.0,
                    maximum_delay: Duration::from_secs(300),
                    jitter: JitterPolicy::Full,
                }),
                retryable_errors: vec!["*".into()],
                non_retryable_errors: vec![],
            },
            timeout: TimeoutPolicy {
                start_timeout: Some(Duration::from_secs(30)),
                execution_timeout: Some(Duration::from_secs(600)),
                cancellation_grace_period: Duration::from_secs(30),
            },
            delivery: DeliveryPolicy::AtLeastOnce,
            retention: RetentionPolicy {
                successful_executions: Duration::from_secs(604_800),
                failed_executions: Duration::from_secs(2_592_000),
                maximum_executions: None,
            },
        },
        placement: PlacementPolicy {
            required_features: vec![],
            preferred_features: vec![],
            required_labels: vec![],
            preferred_labels: vec![],
            locality: LocalityPolicy::PreferLocal,
            fallback: PlacementFallback::Delegate,
        },
        metadata: vec![],
        enabled: true,
    }
}

fn caller() -> PrincipalRef {
    PrincipalRef {
        kind: PrincipalKind::User,
        id: "browser-tab-42".into(),
    }
}

fn now() -> Datetime {
    Datetime::from_unix_secs(1_800_000_000)
}

/// Wraps an inner backend and counts calls per method — used to prove
/// the delegation seam actually goes through the remote instead of
/// short-circuiting locally.
struct CountingBackend {
    inner: InProcessBackend,
    create_job_calls: AtomicU32,
}

impl CountingBackend {
    fn new(store: Arc<dyn ChronosStore>) -> Self {
        Self {
            inner: InProcessBackend::new(store),
            create_job_calls: AtomicU32::new(0),
        }
    }
}

impl RemoteChronosBackend for CountingBackend {
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<wasmos_chronos::types::Job, SchedulerError> {
        self.create_job_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.create_job(spec, created_by, now)
    }
}

#[test]
fn create_job_round_trips_through_the_delegation_seam() {
    // The "remote" is an InMemoryStore. In production, this is a
    // real wasmos node reachable over the browser transport.
    let remote: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::default());
    let backend = Arc::new(CountingBackend::new(Arc::clone(&remote)));
    let delegate = BrowserChronosDelegate::new(backend.clone());

    let spec = sample_spec("prod", "delegated-job");
    let ts = now();

    // Browser-side call — hits the delegate, which ships to the backend.
    let delegated_job = delegate
        .create_job(spec.clone(), caller(), ts)
        .expect("delegated create_job should succeed");

    // (1) The seam was actually exercised.
    assert_eq!(
        backend.create_job_calls.load(Ordering::SeqCst),
        1,
        "delegate must forward exactly one create_job call to the backend",
    );

    // (2) The delegated job matches what the remote store persisted —
    // same id, same revision, same starting state.
    let remote_fetched = remote
        .get_job(delegated_job.id)
        .expect("remote lookup")
        .expect("row must exist on the remote");
    assert_eq!(
        delegated_job, remote_fetched,
        "browser-side result must equal the row the remote persisted",
    );

    // Basic shape sanity — the row is what create_job normally produces.
    assert_eq!(delegated_job.namespace, "prod");
    assert_eq!(delegated_job.name, "delegated-job");
    assert_eq!(delegated_job.revision, 1);
    assert_eq!(delegated_job.state, JobState::Enabled);
    assert_eq!(delegated_job.created_by, caller());
    assert_eq!(delegated_job.created_at, ts);
}

#[test]
fn browser_delegate_result_equals_direct_remote_call() {
    // The stronger version of (2): a create_job going through the
    // delegate is INDISTINGUISHABLE from a create_job called directly
    // against the remote (modulo the freshly-assigned UUID). This is
    // the load-bearing correctness property — the browser flavour
    // cannot silently mutate the call en route.
    let remote_direct: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::default());
    let remote_via_delegate: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::default());
    let delegate = BrowserChronosDelegate::new(Arc::new(InProcessBackend::new(Arc::clone(
        &remote_via_delegate,
    ))));

    let spec = sample_spec("prod", "parity-check");
    let ts = now();

    let direct = remote_direct
        .create_job(spec.clone(), caller(), ts)
        .expect("direct");
    let delegated = delegate
        .create_job(spec, caller(), ts)
        .expect("delegated");

    // Both rows carry the same shape (namespace, name, revision,
    // state, timestamps, created_by). The `id` differs because
    // create_job assigns a fresh UUID per call.
    assert_eq!(direct.namespace, delegated.namespace);
    assert_eq!(direct.name, delegated.name);
    assert_eq!(direct.revision, delegated.revision);
    assert_eq!(direct.state, delegated.state);
    assert_eq!(direct.created_at, delegated.created_at);
    assert_eq!(direct.created_by, delegated.created_by);
    assert_eq!(direct.updated_at, delegated.updated_at);
    assert_eq!(direct.updated_by, delegated.updated_by);
    assert_eq!(direct.schedule, delegated.schedule);
    assert_eq!(direct.target, delegated.target);
    assert_eq!(direct.identity, delegated.identity);
    assert_eq!(direct.policies, delegated.policies);
    assert_eq!(direct.placement, delegated.placement);
    assert_eq!(direct.metadata, delegated.metadata);
    assert_ne!(
        direct.id, delegated.id,
        "the two calls minted independent job UUIDs",
    );
}

#[test]
fn browser_delegate_surfaces_remote_error_verbatim() {
    // A conflict on the remote (duplicate namespace/name) must surface
    // to the browser caller as the same SchedulerError::Conflict the
    // remote produced — not wrapped in a delegation-specific error.
    let remote: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::default());
    let backend = Arc::new(InProcessBackend::new(Arc::clone(&remote)));
    let delegate = BrowserChronosDelegate::new(backend);

    let spec = sample_spec("prod", "will-conflict");
    delegate
        .create_job(spec.clone(), caller(), now())
        .expect("first should succeed");
    let err = delegate
        .create_job(spec, caller(), now())
        .expect_err("second should conflict");

    match err {
        SchedulerError::Conflict(_) => {}
        other => panic!("expected SchedulerError::Conflict, got {other:?}"),
    }
}

#[test]
fn shape_baseline_ops_error_surface_is_stable() {
    // Any not-yet-wired op must return SchedulerError::UnsupportedGuarantee
    // with the browser-delegate prefix. Guards against a future edit that
    // silently swaps the error variant on us.
    let remote: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::default());
    let backend = Arc::new(InProcessBackend::new(remote));
    let delegate = BrowserChronosDelegate::new(backend);

    let dummy = uuid::Uuid::now_v7();
    let err = delegate
        .delete_job(dummy, 1)
        .expect_err("delete-job is shape-baseline-deferred");
    match err {
        SchedulerError::UnsupportedGuarantee(msg) => {
            assert!(msg.contains(BROWSER_DELEGATE_ERROR_PREFIX));
            assert!(msg.contains("delete-job"));
        }
        other => panic!("expected UnsupportedGuarantee, got {other:?}"),
    }
}
