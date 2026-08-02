//! `wasmos.chronos.*` SELECT-visible relations via
//! [`ProjectionProvider`].
//!
//! S2g ships one relation — `wasmos.chronos.jobs` — enough to answer
//! the operator-facing "what's scheduled and when's it firing next?"
//! query through the same SQL pipeline the CALL surface uses.
//! Follow-ups add `.occurrences` and `.executions` relations when
//! callers need them (both require new store methods for
//! cross-job scans).
//!
//! # Columns (`wasmos.chronos.jobs`)
//!
//! | Column | Type | Nullable | Semantics |
//! |---|---|---|---|
//! | `job_id` | String | no | UUIDv7 |
//! | `namespace` | String | no | |
//! | `name` | String | no | |
//! | `revision` | S64 | no | |
//! | `state` | String | no | kebab-case JobState (enabled, paused, ...) |
//! | `next_fire_at_ns` | S64 | yes | Nanoseconds since Unix epoch |
//! | `created_at_ns` | S64 | no | |
//! | `updated_at_ns` | S64 | no | |
//!
//! # Row-level authorization (deferred)
//!
//! S2g exposes every row to every caller — matches wasmos-scheduler
//! + wasmos-capability-authority's Slice-S4 posture, where
//! row-level auth waits for the capability-authority S7 enforcement
//! flip. Chronos will layer own-namespace filtering here when the
//! flip lands.
//!
//! # Filter pushdown (deferred)
//!
//! `scan()` ignores `request.filter` — the SQL layer filters atop.
//! Adding pushdown for `WHERE namespace = ?` or `WHERE state = ?`
//! is trivial via `list_jobs` when a caller asks.

use std::sync::Arc;

use wasmos_sql_types::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider, RelationDefinition,
    RelationKind, Row, RowStream, ScanRequest, SchemaDefinition,
};
use wasmos_sql_types::value::Value;

use crate::store::{ChronosStore, JobsFilter};
use crate::types::{Datetime, PageRequest};

/// Fully-qualified schema for Chronos projections.
pub const SCHEMA: &str = "wasmos.chronos";
/// Relation exposing jobs.
pub const RELATION_JOBS: &str = "jobs";

/// [`ProjectionProvider`] impl for Chronos.
pub struct ChronosProjectionProvider {
    store: Arc<dyn ChronosStore>,
}

impl std::fmt::Debug for ChronosProjectionProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronosProjectionProvider").finish()
    }
}

impl ChronosProjectionProvider {
    /// Construct a projection provider over the given store.
    pub fn new(store: Arc<dyn ChronosStore>) -> Self {
        Self { store }
    }
}

impl ProjectionProvider for ChronosProjectionProvider {
    fn schemas(&self) -> Vec<SchemaDefinition> {
        vec![SchemaDefinition {
            schema_name: SCHEMA.into(),
            relations: vec![RelationDefinition {
                relation_name: RELATION_JOBS.into(),
                columns: vec![
                    ColumnDefinition::required("job_id", ColumnType::String),
                    ColumnDefinition::required("namespace", ColumnType::String),
                    ColumnDefinition::required("name", ColumnType::String),
                    ColumnDefinition::required("revision", ColumnType::S64),
                    ColumnDefinition::required("state", ColumnType::String),
                    ColumnDefinition::nullable("next_fire_at_ns", ColumnType::S64),
                    ColumnDefinition::required("created_at_ns", ColumnType::S64),
                    ColumnDefinition::required("updated_at_ns", ColumnType::S64),
                ],
                kind: RelationKind::Snapshot,
            }],
        }]
    }

    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError> {
        if request.schema_name != SCHEMA {
            return Err(ProjectionError::SchemaNotFound);
        }
        if request.relation_name != RELATION_JOBS {
            return Err(ProjectionError::RelationNotFound);
        }
        // Filter pushdown deferred — see module docs. Fetch all
        // matching rows and let the SQL layer apply `request.filter`.
        let limit = request
            .limit
            .and_then(|l| u32::try_from(l).ok())
            .unwrap_or(u32::MAX);
        let page = self
            .store
            .list_jobs(JobsFilter {
                namespace: None,
                state: None,
                page: Some(PageRequest {
                    cursor: None,
                    limit,
                }),
            })
            .map_err(|e| ProjectionError::Internal(e.to_string()))?;
        let rows = page
            .jobs
            .into_iter()
            .map(|s| Row {
                columns: vec![
                    Value::String(s.id.to_string()),
                    Value::String(s.namespace),
                    Value::String(s.name),
                    Value::S64(s.revision as i64),
                    Value::String(s.state.to_string()),
                    s.next_fire_at.map_or(Value::Null, dt_to_int_value),
                    dt_to_int_value(s.created_at),
                    dt_to_int_value(s.updated_at),
                ],
            })
            .collect();
        Ok(RowStream { rows })
    }
}

fn dt_to_int_value(dt: Datetime) -> Value {
    let ns = dt
        .seconds
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(dt.nanoseconds));
    Value::S64(ns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::store::InMemoryStore;
    use crate::types::{
        ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy, ExecutionIdentity,
        InvocationTarget, JobPolicies, JobSpec, LocalityPolicy, MisfirePolicy, OnceSchedule,
        PlacementFallback, PlacementPolicy, PrincipalKind, PrincipalRef, RetentionPolicy,
        RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
    };

    fn scan_ctx(schema: &str, relation: &str) -> ScanRequest {
        ScanRequest {
            schema_name: schema.into(),
            relation_name: relation.into(),
            filter: None,
            limit: None,
            principal: "operator".into(),
            capabilities: vec!["wasmos:chronos/read".into()],
        }
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn sample_spec(name: &str) -> JobSpec {
        JobSpec {
            namespace: "prod".into(),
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
                misfire_grace_period: crate::types::Duration::from_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                },
                timeout: TimeoutPolicy {
                    start_timeout: None,
                    execution_timeout: None,
                    cancellation_grace_period: crate::types::Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: crate::types::Duration::from_secs(604_800),
                    failed_executions: crate::types::Duration::from_secs(2_592_000),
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

    #[test]
    fn schemas_advertises_wasmos_chronos_jobs_with_expected_columns() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let schemas = projections.schemas();
        assert_eq!(schemas.len(), 1);
        assert_eq!(schemas[0].schema_name, "wasmos.chronos");
        assert_eq!(schemas[0].relations.len(), 1);
        let jobs = &schemas[0].relations[0];
        assert_eq!(jobs.relation_name, "jobs");
        assert_eq!(jobs.kind, RelationKind::Snapshot);
        let names: Vec<&str> = jobs.columns.iter().map(|c| c.column_name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "job_id",
                "namespace",
                "name",
                "revision",
                "state",
                "next_fire_at_ns",
                "created_at_ns",
                "updated_at_ns",
            ]
        );
    }

    #[test]
    fn scan_returns_empty_on_fresh_store() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "jobs"))
            .unwrap();
        assert!(rows.rows.is_empty());
    }

    #[test]
    fn scan_returns_a_row_per_job() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .create_job(sample_spec("b"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "jobs"))
            .unwrap();
        assert_eq!(rows.rows.len(), 2);
        // First column is job_id (UUIDv7 string).
        for row in &rows.rows {
            match &row.columns[0] {
                Value::String(s) => assert!(uuid::Uuid::parse_str(s).is_ok()),
                other => panic!("expected UUID string in column 0, got {other:?}"),
            }
        }
    }

    #[test]
    fn scan_unknown_schema_returns_schema_not_found() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let err = projections
            .scan(&scan_ctx("wasmos.other", "jobs"))
            .unwrap_err();
        assert_eq!(err, ProjectionError::SchemaNotFound);
    }

    #[test]
    fn scan_unknown_relation_returns_relation_not_found() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let err = projections
            .scan(&scan_ctx("wasmos.chronos", "not_a_relation"))
            .unwrap_err();
        assert_eq!(err, ProjectionError::RelationNotFound);
    }
}
