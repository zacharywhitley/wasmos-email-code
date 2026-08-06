//! End-to-end smoke: boot the server on a random loopback port
//! backed by an `InMemoryStore`, POST the wire envelopes via a
//! plain reqwest client (proves the wire format is symmetric with
//! anything speaking JSON-over-HTTP, not just the
//! `WasiHttpBackend`), and assert the round-trips hold.
//!
//! The wire types come from `wasmos-chronos-browser-delegate::wire`,
//! reachable via the server's `wire` re-export — same
//! single-source-of-truth on both sides.

use std::sync::Arc;

use wasmos_chronos::store::{ChronosStore, InMemoryStore};
use wasmos_chronos::types::{
    ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime, DeliveryPolicy, Duration,
    ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, JobPolicies, JobSpec,
    LocalityPolicy, MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy,
    PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule, SchedulerError,
    ServiceTarget, TimeoutPolicy,
};

use wasmos_chronos_http_server::wire;

fn now() -> Datetime {
    Datetime::from_unix_secs(1_800_000_000)
}

fn creator() -> PrincipalRef {
    PrincipalRef {
        kind: PrincipalKind::User,
        id: "operator".into(),
    }
}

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
                id: "wasmos-chronos".into(),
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
            fallback: PlacementFallback::Wait,
        },
        metadata: vec![],
        enabled: true,
    }
}

async fn spawn_server() -> (String, Arc<InMemoryStore>) {
    let store = Arc::new(InMemoryStore::new());
    let store_dyn: Arc<dyn ChronosStore> = store.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local_addr");
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        wasmos_chronos_http_server::serve(store_dyn, listener)
            .await
            .expect("serve exited");
    });
    (base, store)
}

#[tokio::test]
async fn create_get_list_round_trip() {
    let (base, _store) = spawn_server().await;
    let client = reqwest::Client::new();

    // create-job
    let create_req = wire::CreateJobRequest {
        spec: sample_spec("http-ns", "http-job"),
        created_by: creator(),
        now: now(),
    };
    let create_resp: wire::CreateJobResponse = client
        .post(format!("{base}/create-job"))
        .json(&create_req)
        .send()
        .await
        .expect("POST /create-job")
        .error_for_status()
        .expect("create-job non-2xx")
        .json()
        .await
        .expect("decode CreateJobResponse");
    assert_eq!(create_resp.job.namespace, "http-ns");
    assert_eq!(create_resp.job.name, "http-job");
    let job_id = create_resp.job.id;

    // get-job
    let get_resp: wire::GetJobResponse = client
        .post(format!("{base}/get-job"))
        .json(&wire::GetJobRequest { id: job_id })
        .send()
        .await
        .expect("POST /get-job")
        .error_for_status()
        .expect("get-job non-2xx")
        .json()
        .await
        .expect("decode GetJobResponse");
    let fetched = get_resp.job.expect("get-job returned Some");
    assert_eq!(fetched.id, job_id);

    // list-jobs
    let list_resp: wire::ListJobsResponse = client
        .post(format!("{base}/list-jobs"))
        .json(&wire::ListJobsRequest {
            namespace: Some("http-ns".into()),
            state: None,
            page: None,
        })
        .send()
        .await
        .expect("POST /list-jobs")
        .error_for_status()
        .expect("list-jobs non-2xx")
        .json()
        .await
        .expect("decode ListJobsResponse");
    assert_eq!(list_resp.jobs.len(), 1);
    assert_eq!(list_resp.jobs[0].id, job_id);
}

#[tokio::test]
async fn create_duplicate_maps_to_409_and_conflict_variant() {
    let (base, _store) = spawn_server().await;
    let client = reqwest::Client::new();
    let req = wire::CreateJobRequest {
        spec: sample_spec("dup", "dup"),
        created_by: creator(),
        now: now(),
    };
    // First one succeeds.
    client
        .post(format!("{base}/create-job"))
        .json(&req)
        .send()
        .await
        .expect("first")
        .error_for_status()
        .expect("first non-2xx");
    // Second one fails with 409 / Conflict.
    let resp = client
        .post(format!("{base}/create-job"))
        .json(&req)
        .send()
        .await
        .expect("second");
    assert_eq!(resp.status().as_u16(), 409);
    let err: SchedulerError = resp.json().await.expect("decode SchedulerError");
    assert!(
        matches!(err, SchedulerError::Conflict(_)),
        "expected Conflict variant, got {err:?}"
    );
    // Status-mapping table must round-trip: err → status → err class.
    assert_eq!(wire::status_for_error(&err), 409);
}

#[tokio::test]
async fn unimplemented_procedure_returns_422_unsupported_guarantee() {
    let (base, _store) = spawn_server().await;
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("{base}/pause-job"))
        .json(&serde_json::json!({ "id": "00000000-0000-7000-8000-000000000000" }))
        .send()
        .await
        .expect("POST /pause-job");
    assert_eq!(resp.status().as_u16(), 422);
    let err: SchedulerError = resp.json().await.expect("decode SchedulerError");
    assert!(matches!(err, SchedulerError::UnsupportedGuarantee(_)));
}
