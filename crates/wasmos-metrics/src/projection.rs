//! [`ProjectionProvider`] adapter that publishes a
//! [`DenialSnapshotProvider`] as a SELECT-visible relation.
//!
//! Schema `wasmos.system.metrics`, one relation `denials`. Operators
//! reach the denial counters through the same SQL pipeline the
//! grant catalog and chronos surfaces use:
//!
//! ```text
//! SELECT kind, tenant, capability, subject_kind, count
//! FROM "wasmos.system.metrics.denials"
//! WHERE tenant = 'default'
//! ORDER BY count DESC;
//! ```
//!
//! Row grain is one row per distinct
//! `(kind, tenant, capability, subject_kind)` bumped since boot. A
//! counter that has never been bumped for a given key does not
//! materialize a zero row — the operator query filters on
//! `WHERE count > 0` implicitly via row existence.
//!
//! # Column shape
//!
//! | Column | Type | Nullable | Semantics |
//! |---|---|---|---|
//! | `kind` | String | no | Dotted event kind (matches audit `kind`) |
//! | `tenant` | String | no | Runtime-owned tenant string |
//! | `capability` | String | no | ADR-0012 grammar capability |
//! | `subject_kind` | String | yes | `"boot"` \| `"service"` \| ... or NULL when the site did not derive one |
//! | `count` | S64 | no | Bumps observed since boot (saturating on overflow) |
//!
//! # Cycle-avoidance
//!
//! Same cycle-free shape as the audit / cap-authority projections:
//! this module vends an `Arc<dyn ProjectionProvider>` and never
//! depends on `wasmos-runtime`. The runtime bootstrap wires an
//! `Arc<InMemoryDenialCounter>` and hands it here as
//! `Arc<dyn DenialSnapshotProvider>`.

use std::sync::Arc;

use wasmos_sql_types::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider, RelationDefinition,
    RelationKind, Row, RowStream, ScanRequest, SchemaDefinition,
};
use wasmos_sql_types::Value;

use crate::DenialSnapshotProvider;

/// Schema name the [`DenialsProjection`] publishes under. Fully-
/// qualified SQL identifier is `"wasmos.system.metrics.denials"`
/// (schema `.` relation, matching the `SqlService` (schema, relation)
/// → SQL-name convention).
pub const SCHEMA_METRICS: &str = "wasmos.system.metrics";
/// Relation name under [`SCHEMA_METRICS`].
pub const RELATION_DENIALS: &str = "denials";

/// [`ProjectionProvider`] over a shared [`DenialSnapshotProvider`].
///
/// Wire at boot with `Arc::clone` of the [`crate::InMemoryDenialCounter`]
/// the runtime hands to Chronos + capability-authority + component-
/// manager so the counter the denial sites bump is exactly the
/// counter the projection reads.
pub struct DenialsProjection {
    source: Arc<dyn DenialSnapshotProvider>,
}

impl std::fmt::Debug for DenialsProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DenialsProjection")
            .field("source", &"<Arc<dyn DenialSnapshotProvider>>")
            .finish()
    }
}

impl DenialsProjection {
    /// Wrap `source` as a projection. Prefer the top-level helper in
    /// production wiring (see `wasmos-runtime`'s bootstrap module) —
    /// this constructor is the trait-level entry point.
    #[must_use]
    pub fn new(source: Arc<dyn DenialSnapshotProvider>) -> Self {
        Self { source }
    }

    fn rows(&self) -> Vec<Row> {
        self.source
            .snapshot()
            .into_iter()
            .map(|(k, count)| Row {
                columns: vec![
                    Value::String(k.kind),
                    Value::String(k.tenant),
                    Value::String(k.capability),
                    match k.subject_kind {
                        Some(s) => Value::String(s),
                        None => Value::Null,
                    },
                    // Saturate on the u64 → i64 boundary rather than
                    // wrap; a metric counter that reaches i64::MAX is
                    // pathological (about 292 years at 1 kHz), and
                    // capping is friendlier to a `WHERE count >
                    // threshold` operator query than wrapping into
                    // negatives.
                    Value::S64(i64::try_from(count).unwrap_or(i64::MAX)),
                ],
            })
            .collect()
    }
}

impl ProjectionProvider for DenialsProjection {
    fn schemas(&self) -> Vec<SchemaDefinition> {
        vec![SchemaDefinition {
            schema_name: SCHEMA_METRICS.into(),
            relations: vec![RelationDefinition {
                relation_name: RELATION_DENIALS.into(),
                columns: vec![
                    ColumnDefinition::required("kind", ColumnType::String),
                    ColumnDefinition::required("tenant", ColumnType::String),
                    ColumnDefinition::required("capability", ColumnType::String),
                    ColumnDefinition::nullable("subject_kind", ColumnType::String),
                    ColumnDefinition::required("count", ColumnType::S64),
                ],
                kind: RelationKind::Snapshot,
            }],
        }]
    }

    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError> {
        // Filter + limit ignored — the SQL layer filters atop the
        // returned batch. Matches the AuthorityProjections /
        // ChronosProjectionProvider pattern; per-provider pushdown is
        // future work.
        if request.schema_name != SCHEMA_METRICS {
            return Err(ProjectionError::SchemaNotFound);
        }
        if request.relation_name != RELATION_DENIALS {
            return Err(ProjectionError::RelationNotFound);
        }
        Ok(RowStream { rows: self.rows() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DenialCounter, DenialKey, InMemoryDenialCounter};

    fn scan_denials() -> ScanRequest {
        ScanRequest {
            schema_name: SCHEMA_METRICS.into(),
            relation_name: RELATION_DENIALS.into(),
            filter: None,
            limit: None,
            principal: "test".into(),
            capabilities: vec![],
        }
    }

    #[test]
    fn schemas_advertise_one_snapshot_relation_with_five_columns() {
        let counter = Arc::new(InMemoryDenialCounter::new());
        let projection = DenialsProjection::new(counter as Arc<dyn DenialSnapshotProvider>);
        let schemas = projection.schemas();
        assert_eq!(schemas.len(), 1);
        assert_eq!(schemas[0].schema_name, SCHEMA_METRICS);
        assert_eq!(schemas[0].relations.len(), 1);
        let r = &schemas[0].relations[0];
        assert_eq!(r.relation_name, RELATION_DENIALS);
        assert_eq!(r.kind, RelationKind::Snapshot);
        let cols: Vec<(&str, ColumnType, bool)> = r
            .columns
            .iter()
            .map(|c| (c.column_name.as_str(), c.column_type, c.nullable))
            .collect();
        assert_eq!(
            cols,
            vec![
                ("kind", ColumnType::String, false),
                ("tenant", ColumnType::String, false),
                ("capability", ColumnType::String, false),
                ("subject_kind", ColumnType::String, true),
                ("count", ColumnType::S64, false),
            ]
        );
    }

    #[test]
    fn scan_empty_counter_returns_zero_rows() {
        let counter = Arc::new(InMemoryDenialCounter::new());
        let projection = DenialsProjection::new(counter as Arc<dyn DenialSnapshotProvider>);
        let out = projection.scan(&scan_denials()).expect("scan");
        assert!(out.rows.is_empty());
    }

    #[test]
    fn scan_returns_bumped_rows_with_expected_shape() {
        let counter = Arc::new(InMemoryDenialCounter::new());
        counter.bump(DenialKey::new(
            "wasmos.chronos.execution.blocked",
            "default",
            "wasmos:chronos/dispatch@target=x/y",
            Some("service".into()),
        ));
        counter.bump(DenialKey::new(
            "wasmos.chronos.execution.blocked",
            "default",
            "wasmos:chronos/dispatch@target=x/y",
            Some("service".into()),
        ));
        counter.bump(DenialKey::new(
            "wasmos.capabilities.check.denied",
            "default",
            "wasmos:component-manager/load",
            None,
        ));
        let projection = DenialsProjection::new(
            Arc::clone(&counter) as Arc<dyn DenialSnapshotProvider>,
        );
        let out = projection.scan(&scan_denials()).expect("scan");
        assert_eq!(out.rows.len(), 2);
        // Sorted by (kind, tenant, capability, subject_kind).
        // "wasmos.capabilities..." < "wasmos.chronos..." lexicographically.
        let r0 = &out.rows[0];
        assert!(matches!(
            &r0.columns[0], Value::String(s) if s == "wasmos.capabilities.check.denied"
        ));
        assert!(matches!(&r0.columns[3], Value::Null));
        assert!(matches!(&r0.columns[4], Value::S64(1)));

        let r1 = &out.rows[1];
        assert!(matches!(
            &r1.columns[0], Value::String(s) if s == "wasmos.chronos.execution.blocked"
        ));
        assert!(matches!(&r1.columns[3], Value::String(s) if s == "service"));
        assert!(matches!(&r1.columns[4], Value::S64(2)));
    }

    #[test]
    fn scan_unknown_schema_returns_schema_not_found() {
        let counter = Arc::new(InMemoryDenialCounter::new());
        let projection = DenialsProjection::new(counter as Arc<dyn DenialSnapshotProvider>);
        let mut req = scan_denials();
        req.schema_name = "wasmos.system.other".into();
        let err = projection.scan(&req).expect_err("unknown schema");
        assert_eq!(err, ProjectionError::SchemaNotFound);
    }

    #[test]
    fn scan_unknown_relation_returns_relation_not_found() {
        let counter = Arc::new(InMemoryDenialCounter::new());
        let projection = DenialsProjection::new(counter as Arc<dyn DenialSnapshotProvider>);
        let mut req = scan_denials();
        req.relation_name = "not_a_real_relation".into();
        let err = projection.scan(&req).expect_err("unknown relation");
        assert_eq!(err, ProjectionError::RelationNotFound);
    }
}
