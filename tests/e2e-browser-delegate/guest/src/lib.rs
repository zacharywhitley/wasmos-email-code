//! wasm32-wasip2 smoke guest for
//! `wasmos_chronos_browser_delegate::WasiHttpBackend`.
//!
//! Constructs `WasiHttpBackend::new(base)` (where `base` is the
//! `http://127.0.0.1:<port>` root of a live
//! `wasmos-chronos-http-server` the native host spun up on a random
//! loopback port), wraps it in `BrowserChronosDelegate`, and drives
//! one `create_job` → `get_job` → `list_jobs` round-trip.
//!
//! Returns the exact string `"smoke ok"` on success so the native
//! host `#[test]` can assert on it verbatim; on failure returns the
//! failing step + the underlying error via `Err(...)`.
//!
//! # Why everything lives under `#[cfg(target_family = "wasm")]`
//!
//! The crate is a `cdylib` whose sole output is the wasm32
//! component. On native (`cargo check --manifest-path <this>/
//! Cargo.toml`) the `wit_bindgen::generate!` macro would still
//! expand — but the WIT world we declare exports a function whose
//! signature only makes sense in the wasm-guest ABI, and the `wasi`
//! crate's `wasi:http/outgoing-handler.handle` traps immediately on
//! non-wasm targets. Gating the whole implementation surface
//! produces a native cdylib that compiles cleanly and does nothing,
//! mirroring the pattern in `tests/e2e-wasm32/guest/src/lib.rs`.

#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

// Native no-op — see the module-level rustdoc.
#[cfg(not(target_family = "wasm"))]
mod component {}

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        path: "wit",
        world: "smoke-world",
    });

    use std::sync::Arc;

    use exports::wasmos::chronos_browser_delegate_smoke::smoke::Guest as SmokeGuest;

    use wasmos_chronos::store::JobsFilter;
    use wasmos_chronos::types::{
        ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime, DeliveryPolicy, Duration,
        ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, JobPolicies,
        JobSpec, LocalityPolicy, MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy,
        PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule, ServiceTarget,
        TimeoutPolicy,
    };
    use wasmos_chronos_browser_delegate::{
        BrowserChronosDelegate, RemoteChronosBackend, WasiHttpBackend,
    };

    /// Namespace + name the fixture creates; the host asserts on
    /// these in its post-smoke `list_jobs` check against the local
    /// `InMemoryStore`.
    const FIXTURE_NAMESPACE: &str = "e2e-browser-delegate";
    const FIXTURE_JOB_NAME: &str = "smoke";

    struct Component;

    impl SmokeGuest for Component {
        fn run(base: String) -> Result<String, String> {
            // 1. Construct the real HTTP transport pointing at the
            //    axum server the host spun up. Constructor is
            //    infallible; parse errors surface at the first RPC.
            let backend: Arc<dyn RemoteChronosBackend> = Arc::new(WasiHttpBackend::new(base));
            let delegate = BrowserChronosDelegate::new(backend);

            // 2. create-job — post the canonical fixture spec.
            let created = delegate
                .create_job(sample_spec(), creator(), now())
                .map_err(|e| format!("create-job: {e:?}"))?;

            if created.namespace != FIXTURE_NAMESPACE || created.name != FIXTURE_JOB_NAME {
                return Err(format!(
                    "mismatch: create-job returned ({}, {}) but fixture is ({}, {})",
                    created.namespace, created.name, FIXTURE_NAMESPACE, FIXTURE_JOB_NAME
                ));
            }

            // 3. get-job — round-trip the id we just got.
            let fetched = delegate
                .get_job(created.id)
                .map_err(|e| format!("get-job: {e:?}"))?
                .ok_or_else(|| "get-job: returned None for freshly-inserted id".to_string())?;

            if fetched.id != created.id {
                return Err(format!(
                    "mismatch: get-job id {} != create id {}",
                    fetched.id, created.id
                ));
            }
            if fetched.revision != 1 {
                return Err(format!(
                    "mismatch: get-job revision {} != 1",
                    fetched.revision
                ));
            }
            if fetched.namespace != created.namespace || fetched.name != created.name {
                return Err(format!(
                    "mismatch: get-job ({}, {}) != create ({}, {})",
                    fetched.namespace, fetched.name, created.namespace, created.name
                ));
            }

            // 4. list-jobs — filter by the fixture namespace, expect
            //    exactly one summary matching the id we created.
            let page = delegate
                .list_jobs(JobsFilter {
                    namespace: Some(FIXTURE_NAMESPACE.into()),
                    state: None,
                    page: None,
                })
                .map_err(|e| format!("list-jobs: {e:?}"))?;

            if page.jobs.len() != 1 {
                return Err(format!(
                    "list-empty: expected exactly 1 job in namespace {FIXTURE_NAMESPACE:?}, \
                     got {} — page: {:?}",
                    page.jobs.len(),
                    page.jobs
                ));
            }
            if page.jobs[0].id != created.id {
                return Err(format!(
                    "mismatch: list-jobs id {} != create id {}",
                    page.jobs[0].id, created.id
                ));
            }

            Ok("smoke ok".to_string())
        }
    }

    export!(Component);

    // ---------------------------------------------------------------
    // Test fixture — canonical shape shared with the server-side
    // roundtrip test (`crates/wasmos-chronos-http-server/tests/
    // roundtrip.rs`).
    // ---------------------------------------------------------------

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    /// Fixed wall-clock so the smoke is deterministic between runs.
    fn now() -> Datetime {
        Datetime::from_unix_secs(1_800_000_000)
    }

    fn sample_spec() -> JobSpec {
        JobSpec {
            namespace: FIXTURE_NAMESPACE.into(),
            name: FIXTURE_JOB_NAME.into(),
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
}
