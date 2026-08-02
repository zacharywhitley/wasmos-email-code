//! wasm32-wasip2 smoke guest for `WitSqliteStore`.
//!
//! Constructs [`wasmos_chronos::store_sqlite_wit::WitSqliteStore::open_in_memory`]
//! and drives one `create_job` + `get_job` round-trip against a real
//! `sqlink:wasm@0.1.0/high-level` runtime component (composed in at
//! `wac plug` time — see `docs/design/chronos-wasm32-e2e-harness.md`).
//!
//! Returns the exact string `"smoke ok"` on success so the native
//! host `#[test]` can assert on it verbatim; on failure returns the
//! failing step + the underlying error via `Err(...)`.
//!
//! # Why everything lives under `#[cfg(target_family = "wasm")]`
//!
//! The crate is a `cdylib` whose sole output is the wasm32 component.
//! On native (`cargo check --manifest-path <this>/Cargo.toml`) the
//! `wit_bindgen::generate!` macro would still expand — but the WIT
//! world we declare exports a function whose signature only makes
//! sense in the wasm-guest ABI. Gating the whole implementation
//! surface produces a native cdylib that compiles cleanly and does
//! nothing, mirroring the pattern in
//! `examples/guest-continuity-counter/src/lib.rs` and the sibling
//! `adapter-*` crates.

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

    use exports::wasmos::chronos_e2e_smoke::smoke::Guest as SmokeGuest;

    use wasmos_capability::CapabilityId;
    // Re-exports at the authority crate root. On `wasm32-*` the
    // `SqliteGrantStore` re-export resolves to the WIT-backed impl
    // (`store::wit::SqliteGrantStore`); on native it resolves to
    // `store::native::SqliteGrantStore`. Same trait either way.
    use wasmos_capability_authority::{
        Constraint, Grant, GrantStore, Principal, SqliteGrantStore,
    };
    use wasmos_chronos::store::ChronosStore;
    use wasmos_chronos::store_sqlite_wit::WitSqliteStore;
    use wasmos_chronos::types::{
        ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime, DeliveryPolicy, Duration,
        ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, JobPolicies,
        JobSpec, LocalityPolicy, MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy,
        PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule, ServiceTarget,
        TimeoutPolicy,
    };

    struct Component;

    impl SmokeGuest for Component {
        fn run() -> Result<String, String> {
            // 1. Open the WIT-backed store. This constructs a
            //    `sqlink:wasm/high-level.connection` resource against
            //    `":memory:"`, runs SCHEMA_V1 one statement at a
            //    time, and hands back a store guarded by a mutex.
            let store = WitSqliteStore::open_in_memory()
                .map_err(|e| format!("open: {e:?}"))?;

            // 2. Insert one canned job. Shape mirrors the sample
            //    fixture in `store_sqlite.rs::tests::spec`.
            let created = store
                .create_job(sample_spec(), sample_principal(), sample_datetime())
                .map_err(|e| format!("create_job: {e:?}"))?;

            // 3. Fetch it back.
            let fetched = store
                .get_job(created.id)
                .map_err(|e| format!("get_job: {e:?}"))?
                .ok_or_else(|| "get_job: returned None for freshly-inserted id".to_string())?;

            // 4. Assert on identity + revision. Not a full struct
            //    equality because that exercises every field decoder
            //    (which is a larger surface than "the round-trip
            //    happens at all"); the sibling native test in
            //    `store_sqlite.rs::tests::create_then_get_roundtrips_through_sqlite`
            //    already asserts full structural equality against
            //    the same fixture.
            if fetched.id != created.id {
                return Err(format!(
                    "mismatch: id {} != {}",
                    fetched.id, created.id
                ));
            }
            if fetched.revision != 1 {
                return Err(format!(
                    "mismatch: revision {} != 1",
                    fetched.revision
                ));
            }
            if fetched.namespace != created.namespace || fetched.name != created.name {
                return Err(format!(
                    "mismatch: ({}, {}) != ({}, {})",
                    fetched.namespace, fetched.name, created.namespace, created.name
                ));
            }

            // 5. Capability-authority grant store round-trip. Same
            //    sqlink runtime component satisfies both stores'
            //    imports — a passing smoke proves the wasm-guest
            //    can multiplex two independent `WitConnection`
            //    resources against a single upstream component
            //    instance.
            let grants = SqliteGrantStore::open_in_memory()
                .map_err(|e| format!("grant_open: {e:?}"))?;
            let grant = sample_grant();
            grants
                .put(&grant)
                .map_err(|e| format!("grant_put: {e:?}"))?;
            let loaded = grants
                .load(grant.grant_id)
                .map_err(|e| format!("grant_load: {e:?}"))?;
            if loaded.grant_id != grant.grant_id
                || loaded.capability.as_str() != grant.capability.as_str()
            {
                return Err(format!(
                    "grant_mismatch: ({}, {}) != ({}, {})",
                    loaded.grant_id,
                    loaded.capability.as_str(),
                    grant.grant_id,
                    grant.capability.as_str()
                ));
            }

            Ok("smoke ok".to_string())
        }
    }

    export!(Component);

    // ---------------------------------------------------------------
    // Test fixture
    // ---------------------------------------------------------------

    fn sample_spec() -> JobSpec {
        JobSpec {
            namespace: "e2e".into(),
            name: "smoke".into(),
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
                principal: sample_principal(),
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

    fn sample_principal() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::Service,
            id: "wasmos-chronos-e2e".into(),
        }
    }

    /// Fixed wall-clock so the smoke is deterministic between runs.
    /// The `wasi:clocks` route is exercised by the store's UUIDv7
    /// generation inside `create_job`; the `Datetime` we pass in is
    /// the *scheduled* created-at, not a "now" read.
    fn sample_datetime() -> Datetime {
        Datetime::from_unix_secs(1_800_000_000)
    }

    fn sample_grant() -> Grant {
        Grant {
            grant_id: uuid::Uuid::now_v7(),
            principal: Principal::user("alice"),
            capability: CapabilityId::new("wasmos:capability-authority/admin")
                .expect("static capability id"),
            constraints: vec![Constraint::new(
                "scope",
                serde_json::json!("e2e-smoke"),
            )],
            expires_at: None,
            granted_by: Principal::service("wasmos-chronos-e2e"),
            granted_at: 1_700_000_000_000_000_000,
            revoked_at: None,
            provenance: Some("smoke-fixture".into()),
        }
    }
}
