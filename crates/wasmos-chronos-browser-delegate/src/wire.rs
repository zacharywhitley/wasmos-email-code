//! JSON wire format for the browser-delegate HTTP transport
//! (ADR-0015 §Rollout S7 real-transport landing).
//!
//! The [`WasiHttpBackend`](crate::wasi_http::WasiHttpBackend) POSTs
//! one of the [`Request`] variants below to
//! `<endpoint>/<procedure>` where `<procedure>` is the kebab-case op
//! name (`create-job`, `get-job`, `list-jobs`, …). A remote WasmOS
//! node that wants to satisfy the browser-delegate contract MUST
//! accept requests in the shape defined here and MUST emit success /
//! failure responses in the shape [`Response`] describes.
//!
//! This module contains **only** serde types — no transport dep, no
//! HTTP dep. It ships regardless of the `wasi-http` feature so a
//! remote-server author writing the server side against a totally
//! different HTTP stack (hyper / axum / warp / tower / cloudflare
//! worker) can pull it in as a schema-only dep.
//!
//! # Envelope conventions
//!
//! * **Path.** `POST <endpoint>/<procedure>`. `<endpoint>` is the
//!   base URL (with or without a trailing slash); `<procedure>` is
//!   the kebab-case procedure name (`create-job`, `get-job`,
//!   `list-jobs`, …). Trailing slash on the endpoint is
//!   idempotent — the transport normalises to exactly one `/`
//!   between endpoint and procedure.
//! * **Content-Type.** Requests + responses: `application/json`.
//! * **Success.** HTTP `200 OK` (any 2xx accepted) with a JSON body
//!   holding the procedure's return value (see per-procedure
//!   `*Response` types below).
//! * **Failure.** HTTP 4xx / 5xx (see
//!   [`status_for_error`]) with a JSON body that deserialises to
//!   `wasmos_chronos::types::SchedulerError`. If the body cannot be
//!   decoded as a [`SchedulerError`], the transport surfaces a
//!   [`SchedulerError::StorageError`](wasmos_chronos::types::SchedulerError::StorageError)
//!   wrapping the raw body + status. This keeps the caller side
//!   honest even against an ill-behaved remote.
//! * **Unknown fields.** Requests and responses ignore unknown JSON
//!   fields on deserialize (via `#[serde(default)]` on optional
//!   fields; struct enums opt in via the standard serde default
//!   behaviour). Forward-compat: a server that grows a new optional
//!   argument won't break older clients that don't send it, and
//!   vice-versa.
//!
//! # HTTP status → `SchedulerError` mapping
//!
//! | Variant                                                                                | Status |
//! |---|---|
//! | `InvalidSchedule` / `InvalidTarget` / `InvalidPolicy`                                  | 400    |
//! | `Unauthorized` / `CapabilityRevoked`                                                   | 401    |
//! | `NotFound`                                                                             | 404    |
//! | `Conflict`                                                                             | 409    |
//! | `UnsupportedGuarantee` / `UnsupportedTarget` / `PlacementUnavailable` / `InterfaceHashMismatch` | 422 |
//! | `StorageError` / `InternalError`                                                       | 500    |
//!
//! The mapping is symmetric — the browser-delegate side uses it both
//! to project a wire status onto the correct
//! [`SchedulerError`](wasmos_chronos::types::SchedulerError) variant
//! *and* to tell a remote-server author which status they should
//! return for each variant. Neither side should invent a status
//! outside the table.

use serde::{Deserialize, Serialize};

use wasmos_chronos::store::JobsFilter;
use wasmos_chronos::types::{
    Datetime, Job, JobId, JobSpec, JobState, JobSummary, PageInfo, PageRequest, PrincipalRef,
    SchedulerError,
};

/// Path convention: kebab-case procedure name for `create-job`.
pub const PROC_CREATE_JOB: &str = "create-job";
/// Path convention: kebab-case procedure name for `get-job`.
pub const PROC_GET_JOB: &str = "get-job";
/// Path convention: kebab-case procedure name for `list-jobs`.
pub const PROC_LIST_JOBS: &str = "list-jobs";

// ---------------------------------------------------------------------
// Request envelopes
// ---------------------------------------------------------------------

/// Wire request for `POST <endpoint>/create-job`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateJobRequest {
    /// The job spec to insert. Full [`JobSpec`] tree (schedule,
    /// target, identity, policies, placement, metadata, enabled).
    pub spec: JobSpec,
    /// Principal creating the job — recorded in the resulting
    /// [`Job::created_by`](wasmos_chronos::types::Job::created_by).
    pub created_by: PrincipalRef,
    /// Wall-clock instant the remote should treat as "now" for
    /// audit + `created_at` / `updated_at` stamping. Passed
    /// explicitly rather than resolved server-side so a replayable
    /// test carries the same timestamps deterministically.
    pub now: Datetime,
}

/// Wire request for `POST <endpoint>/get-job`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetJobRequest {
    /// The [`JobId`] to fetch.
    pub id: JobId,
}

/// Wire request for `POST <endpoint>/list-jobs`.
///
/// Mirrors the fields of [`wasmos_chronos::store::JobsFilter`]. Not a
/// re-export because `JobsFilter` doesn't derive `Serialize` —
/// keeping the wire type local means the wire schema stays owned by
/// this crate rather than accidentally driven by a shape change in
/// the persistence-layer filter type.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ListJobsRequest {
    /// If set, restrict to jobs in this namespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// If set, restrict to jobs in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<JobState>,
    /// Page cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<PageRequest>,
}

impl From<JobsFilter> for ListJobsRequest {
    fn from(f: JobsFilter) -> Self {
        Self {
            namespace: f.namespace,
            state: f.state,
            page: f.page,
        }
    }
}

impl From<ListJobsRequest> for JobsFilter {
    fn from(r: ListJobsRequest) -> Self {
        Self {
            namespace: r.namespace,
            state: r.state,
            page: r.page,
        }
    }
}

// ---------------------------------------------------------------------
// Response envelopes
// ---------------------------------------------------------------------

/// Wire response for `POST <endpoint>/create-job` on success.
///
/// Wrapping [`Job`] in a struct (rather than serialising it at the
/// document root) leaves headroom for the response to grow additional
/// fields — e.g. an `audit_id` reference in a later revision — without
/// a wire-format break for existing clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateJobResponse {
    /// The row the remote persisted.
    pub job: Job,
}

/// Wire response for `POST <endpoint>/get-job` on success.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GetJobResponse {
    /// The row if found, or `None` if the id is unknown.
    #[serde(default)]
    pub job: Option<Job>,
}

/// Wire response for `POST <endpoint>/list-jobs` on success.
///
/// Mirrors the fields of [`wasmos_chronos::store::JobPage`]. Not a
/// re-export because `JobPage` doesn't derive `Serialize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListJobsResponse {
    /// The matched rows on this page.
    pub jobs: Vec<JobSummary>,
    /// Cursor for the next page.
    pub page: PageInfo,
}

// ---------------------------------------------------------------------
// Status mapping
// ---------------------------------------------------------------------

/// Standard HTTP status a remote-server author SHOULD return for
/// `err`. Used symmetrically on the client side (see
/// [`WasiHttpBackend`](crate::wasi_http::WasiHttpBackend)) to project
/// a received status back onto the right
/// [`SchedulerError`](wasmos_chronos::types::SchedulerError) variant
/// when the body is missing / malformed.
#[must_use]
pub fn status_for_error(err: &SchedulerError) -> u16 {
    match err {
        SchedulerError::InvalidSchedule(_)
        | SchedulerError::InvalidTarget(_)
        | SchedulerError::InvalidPolicy(_) => 400,
        SchedulerError::Unauthorized(_) | SchedulerError::CapabilityRevoked(_) => 401,
        SchedulerError::NotFound(_) => 404,
        SchedulerError::Conflict(_) => 409,
        SchedulerError::UnsupportedGuarantee(_)
        | SchedulerError::UnsupportedTarget(_)
        | SchedulerError::PlacementUnavailable(_)
        | SchedulerError::InterfaceHashMismatch(_) => 422,
        SchedulerError::StorageError(_) | SchedulerError::InternalError(_) => 500,
    }
}

/// Project an HTTP status + optional body-derived message onto the
/// appropriate [`SchedulerError`] variant when the body could not be
/// decoded as a full `SchedulerError` (i.e. the remote didn't emit
/// the standard error envelope). The caller — typically the
/// [`WasiHttpBackend`](crate::wasi_http::WasiHttpBackend) — falls
/// back to this path so a misbehaving remote still produces a stable,
/// operator-greppable error rather than an opaque decode failure.
///
/// The returned variant carries a `browser-delegate:` prefix so the
/// error is greppable to this crate.
#[must_use]
pub fn error_from_status(status: u16, message: &str) -> SchedulerError {
    let msg = format!("browser-delegate: remote returned HTTP {status}: {message}");
    match status {
        400 => SchedulerError::InvalidPolicy(msg),
        401 => SchedulerError::Unauthorized(msg),
        404 => SchedulerError::NotFound(msg),
        409 => SchedulerError::Conflict(msg),
        422 => SchedulerError::UnsupportedGuarantee(msg),
        s if (500..600).contains(&s) => SchedulerError::InternalError(msg),
        // 2xx / 3xx / oddballs — should never reach this path in
        // normal use; still map to StorageError so the browser
        // caller has SOMETHING to log rather than a panic.
        _ => SchedulerError::StorageError(msg),
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    use wasmos_chronos::types::{
        ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy, Duration,
        ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, Job, JobPolicies,
        JobSpec, JobState, JobSummary, LocalityPolicy, MisfirePolicy, OnceSchedule, PageInfo,
        PlacementFallback, PlacementPolicy, PrincipalKind, RetentionPolicy, RetryPolicy,
        Schedule, SchedulerError, ServiceTarget, TimeoutPolicy,
    };

    fn sample_spec() -> JobSpec {
        JobSpec {
            namespace: "prod".into(),
            name: "wire-roundtrip".into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_800_000_000),
            }),
            target: InvocationTarget::Service(ServiceTarget {
                service: "wasmos.example".into(),
                operation: "noop".into(),
                request: b"{}".to_vec(),
                argument_encoding: ArgumentEncoding::Json,
            }),
            identity: ExecutionIdentity {
                principal: PrincipalRef {
                    kind: PrincipalKind::Service,
                    id: "wire-test".into(),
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

    #[allow(clippy::needless_pass_by_value)]
    fn sample_job(spec: JobSpec) -> Job {
        Job {
            id: Uuid::now_v7(),
            namespace: spec.namespace.clone(),
            name: spec.name.clone(),
            revision: 1,
            state: JobState::Enabled,
            schedule: spec.schedule.clone(),
            target: spec.target.clone(),
            identity: spec.identity.clone(),
            policies: spec.policies.clone(),
            placement: spec.placement.clone(),
            metadata: spec.metadata.clone(),
            created_at: Datetime::from_unix_secs(1_800_000_000),
            created_by: spec.identity.principal.clone(),
            updated_at: Datetime::from_unix_secs(1_800_000_000),
            updated_by: spec.identity.principal.clone(),
            next_fire_at: Some(Datetime::from_unix_secs(1_800_000_060)),
        }
    }

    #[test]
    fn create_job_request_round_trips() {
        let req = CreateJobRequest {
            spec: sample_spec(),
            created_by: PrincipalRef {
                kind: PrincipalKind::User,
                id: "alice".into(),
            },
            now: Datetime::from_unix_secs(1_800_000_000),
        };
        let json = serde_json::to_string(&req).expect("serialize");
        let back: CreateJobRequest = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(req, back);
    }

    #[test]
    fn create_job_response_round_trips() {
        let resp = CreateJobResponse {
            job: sample_job(sample_spec()),
        };
        let json = serde_json::to_string(&resp).expect("serialize");
        let back: CreateJobResponse = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(resp, back);
    }

    #[test]
    fn get_job_request_and_response_round_trip() {
        let req = GetJobRequest { id: Uuid::now_v7() };
        let json = serde_json::to_string(&req).expect("serialize");
        let back: GetJobRequest = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(req, back);

        for job in [None, Some(sample_job(sample_spec()))] {
            let resp = GetJobResponse { job: job.clone() };
            let json = serde_json::to_string(&resp).expect("serialize");
            let back: GetJobResponse = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(resp, back);
        }
    }

    #[test]
    fn list_jobs_request_default_round_trips_and_omits_none_fields() {
        let req = ListJobsRequest::default();
        let json = serde_json::to_string(&req).expect("serialize");
        // With skip_serializing_if on every field, an all-`None`
        // request must serialise to the empty object — so a caller
        // that wants to say "everything" doesn't have to spell out
        // the null fields.
        assert_eq!(json, "{}");
        let back: ListJobsRequest = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(req, back);

        let populated = ListJobsRequest {
            namespace: Some("prod".into()),
            state: Some(JobState::Enabled),
            page: Some(PageRequest {
                cursor: Some("opaque".into()),
                limit: 50,
            }),
        };
        let json = serde_json::to_string(&populated).expect("serialize");
        let back: ListJobsRequest = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(populated, back);
    }

    #[test]
    fn list_jobs_response_round_trips() {
        let resp = ListJobsResponse {
            jobs: vec![
                JobSummary {
                    id: Uuid::now_v7(),
                    namespace: "prod".into(),
                    name: "job-a".into(),
                    revision: 1,
                    state: JobState::Enabled,
                    next_fire_at: Some(Datetime::from_unix_secs(1_800_000_060)),
                    created_at: Datetime::from_unix_secs(1_800_000_000),
                    updated_at: Datetime::from_unix_secs(1_800_000_000),
                },
                JobSummary {
                    id: Uuid::now_v7(),
                    namespace: "prod".into(),
                    name: "job-b".into(),
                    revision: 4,
                    state: JobState::Paused,
                    next_fire_at: None,
                    created_at: Datetime::from_unix_secs(1_800_000_100),
                    updated_at: Datetime::from_unix_secs(1_800_000_200),
                },
            ],
            page: PageInfo {
                next_cursor: Some("cursor-a".into()),
            },
        };
        let json = serde_json::to_string(&resp).expect("serialize");
        let back: ListJobsResponse = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(resp, back);
    }

    #[test]
    fn unknown_fields_are_ignored_on_deserialize() {
        // Forward-compat: a server that grows a new optional field
        // in its response must not break older clients that don't
        // know about it. Serde's default behaviour is to ignore
        // unknown fields; this test pins that behaviour so a
        // future edit that adds `#[serde(deny_unknown_fields)]`
        // fails loudly rather than silently breaking the contract.
        let raw = r#"{
            "job": null,
            "future_field": "server grew this in the next revision",
            "another_new_field": 42
        }"#;
        let back: GetJobResponse = serde_json::from_str(raw).expect("must accept unknown fields");
        assert_eq!(back.job, None);

        // Same for requests going the other way: an OLD server must
        // accept a client that grew a new optional field. Simulate
        // with a request-shaped payload carrying an extra key.
        let raw = r#"{
            "id": "01906d18-0000-7000-8000-000000000001",
            "reserved_for_future": true
        }"#;
        let back: GetJobRequest =
            serde_json::from_str(raw).expect("must accept unknown request fields");
        assert_eq!(
            back.id.to_string(),
            "01906d18-0000-7000-8000-000000000001"
        );
    }

    #[test]
    fn scheduler_error_round_trips_through_json_body() {
        // The wire uses the existing `SchedulerError` serde derive
        // as the failure body — this test pins that a Chronos error
        // can travel across the wire and come back structurally
        // equal. A server implementation should build the JSON body
        // by serialising a `SchedulerError` directly; no envelope
        // wrapper is required.
        for err in [
            SchedulerError::NotFound("job/missing".into()),
            SchedulerError::Conflict("revision 3 != 4".into()),
            SchedulerError::Unauthorized("principal lacks admin".into()),
            SchedulerError::InvalidSchedule("cron parse failure".into()),
            SchedulerError::UnsupportedGuarantee("cluster-durable requires quorum".into()),
            SchedulerError::InternalError("out of memory".into()),
        ] {
            let json = serde_json::to_string(&err).expect("serialize err");
            let back: SchedulerError = serde_json::from_str(&json).expect("deserialize err");
            assert_eq!(err, back, "err {err:?} did not round-trip");
        }
    }

    #[test]
    fn status_mapping_covers_every_scheduler_error_variant() {
        // Every variant must map to a canonical HTTP status the
        // client + server can agree on. Failing this test means the
        // wire contract grew a new error variant without a documented
        // status — fix by extending `status_for_error` AND updating
        // the crate + README table.
        for (err, expected) in [
            (SchedulerError::InvalidSchedule("x".into()), 400),
            (SchedulerError::InvalidTarget("x".into()), 400),
            (SchedulerError::InvalidPolicy("x".into()), 400),
            (SchedulerError::Unauthorized("x".into()), 401),
            (SchedulerError::CapabilityRevoked("x".into()), 401),
            (SchedulerError::NotFound("x".into()), 404),
            (SchedulerError::Conflict("x".into()), 409),
            (SchedulerError::UnsupportedGuarantee("x".into()), 422),
            (SchedulerError::UnsupportedTarget("x".into()), 422),
            (SchedulerError::PlacementUnavailable("x".into()), 422),
            (SchedulerError::InterfaceHashMismatch("x".into()), 422),
            (SchedulerError::StorageError("x".into()), 500),
            (SchedulerError::InternalError("x".into()), 500),
        ] {
            assert_eq!(status_for_error(&err), expected, "wrong status for {err:?}");
        }
    }

    #[test]
    fn error_from_status_projects_status_back_onto_the_right_variant() {
        assert!(matches!(
            error_from_status(400, "bad"),
            SchedulerError::InvalidPolicy(_)
        ));
        assert!(matches!(
            error_from_status(401, "nope"),
            SchedulerError::Unauthorized(_)
        ));
        assert!(matches!(
            error_from_status(404, "gone"),
            SchedulerError::NotFound(_)
        ));
        assert!(matches!(
            error_from_status(409, "collide"),
            SchedulerError::Conflict(_)
        ));
        assert!(matches!(
            error_from_status(422, "unsupported"),
            SchedulerError::UnsupportedGuarantee(_)
        ));
        assert!(matches!(
            error_from_status(503, "gateway down"),
            SchedulerError::InternalError(_)
        ));
        assert!(matches!(
            error_from_status(299, "weird"),
            SchedulerError::StorageError(_)
        ));
    }

    #[test]
    fn jobs_filter_round_trip_via_list_jobs_request() {
        // The wire type must be a lossless projection of `JobsFilter`
        // so a caller can hand off a filter, the transport encodes,
        // the server decodes, and the semantics are identical to a
        // direct in-process call.
        let filter = JobsFilter {
            namespace: Some("prod".into()),
            state: Some(JobState::Enabled),
            page: Some(PageRequest {
                cursor: Some("abc".into()),
                limit: 25,
            }),
        };
        let wire: ListJobsRequest = filter.clone().into();
        let recovered: JobsFilter = wire.clone().into();
        assert_eq!(recovered.namespace, filter.namespace);
        assert_eq!(recovered.state, filter.state);
        assert_eq!(recovered.page, filter.page);

        // Round-trip through JSON in the middle proves the whole
        // encode-transport-decode chain preserves shape.
        let json = serde_json::to_string(&wire).expect("serialize");
        let back: ListJobsRequest = serde_json::from_str(&json).expect("deserialize");
        let back_filter: JobsFilter = back.into();
        assert_eq!(back_filter.namespace, filter.namespace);
        assert_eq!(back_filter.state, filter.state);
        assert_eq!(back_filter.page, filter.page);
    }
}
