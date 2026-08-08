//! ADR-0014 §S1.c — `wasmos.workflows` projection provider.
//!
//! Publishes a read-only view materialising one row per live workflow
//! across every registered [`crate::WorkflowProvider`]. Same pattern
//! ADR-0011 uses for `wasmos.grants`: CALL for mutate
//! (`wasmos.workflow.*`), SELECT for read (this projection), both
//! against the same catalog.
//!
//! ```text
//! SELECT id, provider, origin, principal, status, progress_pct
//! FROM "wasmos.workflows.workflows"
//! WHERE status = 'running';
//! ```
//!
//! # Column shape
//!
//! | Column | Type | Nullable | Semantics |
//! |---|---|---|---|
//! | `id` | String | no | Wire-form workflow id (`<provider>:<tail>`) |
//! | `provider` | String | no | Prefix half of the id (`sched`, `cm`, `auth`, `null`) |
//! | `origin` | String | no | Fully-qualified CALL that spawned the workflow |
//! | `principal` | String | no | Spawning principal (may be empty for null) |
//! | `status` | String | no | Lowercase-kebab status name |
//! | `started_at_ns` | S64 | no | Wall-clock nanos at spawn (saturating on i64 overflow) |
//! | `updated_at_ns` | S64 | no | Wall-clock nanos at most recent status change |
//! | `completed_at_ns` | S64 | yes | Wall-clock nanos at terminal transition, or NULL |
//! | `progress_pct` | S64 | yes | 0..100, or NULL if provider does not track |

use std::sync::Arc;

use wasmos_sql_types::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider, RelationDefinition,
    RelationKind, Row, RowStream, ScanRequest, SchemaDefinition,
};
use wasmos_sql_types::Value;

use crate::WorkflowSubstrate;

/// Schema this projection publishes under. Fully-qualified SQL
/// identifier is `"wasmos.workflows.workflows"` (schema `.` relation
/// per the `SqlService` naming convention). The plural `workflows`
/// schema name matches the ADR-0011 grants pattern.
pub const SCHEMA_WORKFLOWS: &str = "wasmos.workflows";
/// Relation name under [`SCHEMA_WORKFLOWS`] — one row per live
/// workflow.
pub const RELATION_WORKFLOWS: &str = "workflows";

/// [`ProjectionProvider`] over a shared [`WorkflowSubstrate`]. The
/// substrate holds the registered providers; this wrapper flattens
/// their `list_ids` + `status` output into SQL rows.
pub struct WorkflowsProjection {
    substrate: Arc<WorkflowSubstrate>,
}

impl std::fmt::Debug for WorkflowsProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowsProjection")
            .field("substrate", &self.substrate)
            .finish()
    }
}

impl WorkflowsProjection {
    /// Wrap `substrate` for SELECT-side reads. Bootstrap constructs
    /// this alongside registering the substrate as a
    /// `ProcedureProvider` — both handles share the same `Arc` so
    /// registration + queries observe the same set of providers.
    #[must_use]
    pub fn new(substrate: Arc<WorkflowSubstrate>) -> Self {
        Self { substrate }
    }

    /// Materialise one row per live workflow across every registered
    /// provider. Fans out via `substrate.each_provider(list_ids →
    /// status)` — same walk order as
    /// `WorkflowSubstrate::handle_list` so operator queries against
    /// the projection see the same rows the CALL surface returns.
    fn rows(&self) -> Vec<Row> {
        // Clone the substrate handle out so the substrate's own
        // internal Mutex isn't held across the trait method call.
        let providers = self.substrate.registered_prefixes();
        let mut rows = Vec::new();
        for prefix in providers {
            let Some(provider) = self.substrate.provider_for(&prefix) else {
                // Prefix disappeared between registered_prefixes()
                // and provider_for() — impossible under boot-time
                // registration but tolerate.
                continue;
            };
            for id in provider.list_ids(None) {
                let Ok(desc) = provider.status(&id) else {
                    // NotFound between list + hydrate — skip.
                    continue;
                };
                rows.push(Row {
                    columns: vec![
                        Value::String(desc.id.wire_form()),
                        Value::String(desc.id.provider.clone()),
                        Value::String(desc.origin.clone()),
                        Value::String(desc.principal.clone()),
                        Value::String(desc.status.as_str().to_string()),
                        Value::S64(
                            i64::try_from(desc.started_at_ns).unwrap_or(i64::MAX),
                        ),
                        Value::S64(
                            i64::try_from(desc.updated_at_ns).unwrap_or(i64::MAX),
                        ),
                        match desc.completed_at_ns {
                            Some(v) => Value::S64(i64::try_from(v).unwrap_or(i64::MAX)),
                            None => Value::Null,
                        },
                        match desc.progress_pct {
                            Some(p) => Value::S64(i64::from(p)),
                            None => Value::Null,
                        },
                    ],
                });
            }
        }
        rows
    }
}

impl ProjectionProvider for WorkflowsProjection {
    fn schemas(&self) -> Vec<SchemaDefinition> {
        vec![SchemaDefinition {
            schema_name: SCHEMA_WORKFLOWS.into(),
            relations: vec![RelationDefinition {
                relation_name: RELATION_WORKFLOWS.into(),
                columns: vec![
                    ColumnDefinition::required("id", ColumnType::String),
                    ColumnDefinition::required("provider", ColumnType::String),
                    ColumnDefinition::required("origin", ColumnType::String),
                    ColumnDefinition::required("principal", ColumnType::String),
                    ColumnDefinition::required("status", ColumnType::String),
                    ColumnDefinition::required("started_at_ns", ColumnType::S64),
                    ColumnDefinition::required("updated_at_ns", ColumnType::S64),
                    ColumnDefinition::nullable("completed_at_ns", ColumnType::S64),
                    ColumnDefinition::nullable("progress_pct", ColumnType::S64),
                ],
                kind: RelationKind::Snapshot,
            }],
        }]
    }

    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError> {
        // Filter + limit pushdown deferred to a follow-up — matches
        // the DenialsProjection / AuthorityProjections /
        // ChronosProjectionProvider convention. The SQL layer
        // filters over the returned batch.
        if request.schema_name != SCHEMA_WORKFLOWS {
            return Err(ProjectionError::SchemaNotFound);
        }
        if request.relation_name != RELATION_WORKFLOWS {
            return Err(ProjectionError::RelationNotFound);
        }
        Ok(RowStream { rows: self.rows() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NullWorkflowProvider, StepRecord, WorkflowDescriptor, WorkflowError, WorkflowId,
        WorkflowProvider, WorkflowStatus,
    };

    fn scan_workflows() -> ScanRequest {
        ScanRequest {
            schema_name: SCHEMA_WORKFLOWS.into(),
            relation_name: RELATION_WORKFLOWS.into(),
            filter: None,
            limit: None,
            principal: "test".into(),
            capabilities: vec![],
        }
    }

    #[test]
    fn schemas_advertise_one_snapshot_relation_with_nine_columns() {
        let substrate = Arc::new(WorkflowSubstrate::new());
        let projection = WorkflowsProjection::new(substrate);
        let schemas = projection.schemas();
        assert_eq!(schemas.len(), 1);
        assert_eq!(schemas[0].schema_name, SCHEMA_WORKFLOWS);
        assert_eq!(schemas[0].relations.len(), 1);
        let r = &schemas[0].relations[0];
        assert_eq!(r.relation_name, RELATION_WORKFLOWS);
        assert_eq!(r.kind, RelationKind::Snapshot);
        let cols: Vec<(&str, ColumnType, bool)> = r
            .columns
            .iter()
            .map(|c| (c.column_name.as_str(), c.column_type, c.nullable))
            .collect();
        assert_eq!(
            cols,
            vec![
                ("id", ColumnType::String, false),
                ("provider", ColumnType::String, false),
                ("origin", ColumnType::String, false),
                ("principal", ColumnType::String, false),
                ("status", ColumnType::String, false),
                ("started_at_ns", ColumnType::S64, false),
                ("updated_at_ns", ColumnType::S64, false),
                ("completed_at_ns", ColumnType::S64, true),
                ("progress_pct", ColumnType::S64, true),
            ]
        );
    }

    #[test]
    fn scan_empty_substrate_returns_zero_rows() {
        // Zero providers registered.
        let substrate = Arc::new(WorkflowSubstrate::new());
        let projection = WorkflowsProjection::new(substrate);
        let out = projection.scan(&scan_workflows()).expect("scan");
        assert!(out.rows.is_empty());
    }

    #[test]
    fn scan_null_provider_only_returns_zero_rows() {
        // The ADR-0014 §S1 acceptance criterion — bare install
        // + SELECT * yields zero rows (not an error).
        let substrate = Arc::new(WorkflowSubstrate::new());
        substrate
            .install_workflow(Arc::new(NullWorkflowProvider::new()))
            .expect("register null");
        let projection = WorkflowsProjection::new(substrate);
        let out = projection.scan(&scan_workflows()).expect("scan");
        assert!(out.rows.is_empty(), "null provider must yield zero rows");
    }

    #[test]
    fn scan_wrong_schema_returns_schema_not_found() {
        let substrate = Arc::new(WorkflowSubstrate::new());
        let projection = WorkflowsProjection::new(substrate);
        let mut req = scan_workflows();
        req.schema_name = "wasmos.wrong".into();
        let err = projection.scan(&req).expect_err("wrong schema");
        assert_eq!(err, ProjectionError::SchemaNotFound);
    }

    #[test]
    fn scan_wrong_relation_returns_relation_not_found() {
        let substrate = Arc::new(WorkflowSubstrate::new());
        let projection = WorkflowsProjection::new(substrate);
        let mut req = scan_workflows();
        req.relation_name = "not-workflows".into();
        let err = projection.scan(&req).expect_err("wrong relation");
        assert_eq!(err, ProjectionError::RelationNotFound);
    }

    #[test]
    fn scan_materialises_rows_from_fixed_provider() {
        // Register a provider that surfaces one workflow so the
        // projection's row-materialiser can be observed.
        struct FixedProvider {
            id: WorkflowId,
            desc: WorkflowDescriptor,
        }
        impl WorkflowProvider for FixedProvider {
            fn provider_prefix(&self) -> &str {
                &self.id.provider
            }
            fn status(&self, id: &WorkflowId) -> Result<WorkflowDescriptor, WorkflowError> {
                if id == &self.id {
                    Ok(self.desc.clone())
                } else {
                    Err(WorkflowError::NotFound)
                }
            }
            fn describe(&self, _id: &WorkflowId) -> Result<Vec<StepRecord>, WorkflowError> {
                Ok(Vec::new())
            }
            fn cancel(&self, _id: &WorkflowId, _reason: &str) -> Result<(), WorkflowError> {
                Ok(())
            }
            fn list_ids(&self, _pf: Option<&str>) -> Vec<WorkflowId> {
                vec![self.id.clone()]
            }
        }
        let id = WorkflowId {
            provider: "fx".into(),
            tail: "abc".into(),
        };
        let desc = WorkflowDescriptor {
            id: id.clone(),
            origin: "fixture.origin".into(),
            principal: "fx-principal".into(),
            status: WorkflowStatus::Running,
            started_at_ns: 100,
            updated_at_ns: 200,
            completed_at_ns: None,
            progress_pct: Some(60),
        };
        let substrate = Arc::new(WorkflowSubstrate::new());
        substrate
            .install_workflow(Arc::new(FixedProvider {
                id: id.clone(),
                desc: desc.clone(),
            }))
            .expect("register");
        let projection = WorkflowsProjection::new(substrate);
        let out = projection.scan(&scan_workflows()).expect("scan");
        assert_eq!(out.rows.len(), 1);
        let row = &out.rows[0];
        assert_eq!(row.columns.len(), 9);
        assert_eq!(row.columns[0], Value::String("fx:abc".into()));
        assert_eq!(row.columns[1], Value::String("fx".into()));
        assert_eq!(row.columns[2], Value::String("fixture.origin".into()));
        assert_eq!(row.columns[3], Value::String("fx-principal".into()));
        assert_eq!(row.columns[4], Value::String("running".into()));
        assert_eq!(row.columns[5], Value::S64(100));
        assert_eq!(row.columns[6], Value::S64(200));
        assert_eq!(row.columns[7], Value::Null);
        assert_eq!(row.columns[8], Value::S64(60));
    }
}
