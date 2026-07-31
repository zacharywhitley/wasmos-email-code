//! Analytics projection provider — slice 8 of the SQL-system-
//! interface arc.
//!
//! Publishes the `wasmos_history.*` and `telemetry.*` schemas that
//! spec §24 reserves for global-eventual analytical data (audit
//! history, telemetry aggregations, distributed event logs). Slice 8
//! ships the schemas + column shape but leaves rows empty — this is
//! the surface the DuckLink integration will plug into.
//!
//! ## Why a separate provider from SystemProjections
//!
//! Spec §30's design is per-service projection providers, aggregated
//! into one virtual catalog by the SqlService. Slice 3-7 collapsed
//! everything into `SystemProjections` because there was one service
//! (the runtime itself). Slice 8 splits out analytics as a proof
//! point that multi-provider registration works — refresh iterates
//! every registered provider, materializes each's relations
//! independently, tables coexist in the same in-memory SQLite. When
//! the component manager service, capability authority, scheduler,
//! etc. get real crates, each publishes its own projection provider
//! the same way.
//!
//! ## DuckLink integration point
//!
//! The rows this provider serves are the analytical / historical
//! shape (append-only, potentially very large, cross-node). SQLite
//! materialization via `SystemProjections`'s pattern would not
//! scale. When DuckLink lands, one option is to swap
//! `AnalyticsProjections` for a DuckLink-backed provider that:
//!
//! - implements the same `ProjectionProvider` trait,
//! - lazily loads from Parquet / R2 / object storage on scan,
//! - registers scalar / table functions authored as wasm
//!   components via DuckLink's extension-loader.
//!
//! The SqlService boundary doesn't move — it still sees a
//! `ProjectionProvider` per registered service.
//!
//! Alternate option: DuckLink runs as a distinct SQL execution
//! engine alongside the SQLite one, and the SqlService routes
//! queries by schema prefix (`wasmos.*` → SQLite; `wasmos_history.*`
//! → DuckDB via DuckLink). That reshapes the SqlService and would
//! land as slice 9+ with explicit "dual-engine" plumbing.

use crate::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider, RelationDefinition,
    RelationKind, RowStream, ScanRequest, SchemaDefinition,
};

/// Analytical projections — the shape DuckLink will publish under.
/// Slice 8 rows are always empty; the point of the type existing
/// today is to reserve the schemas + column names so downstream
/// callers don't have to guess the shape.
pub struct AnalyticsProjections;

impl AnalyticsProjections {
    pub fn new() -> Self {
        Self
    }
}

impl Default for AnalyticsProjections {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectionProvider for AnalyticsProjections {
    fn schemas(&self) -> Vec<SchemaDefinition> {
        vec![
            SchemaDefinition {
                schema_name: "wasmos_history".into(),
                relations: vec![
                    // Audit history — spec §16.7 shape. EventLog
                    // kind reflects the append-only reality: even
                    // the placeholder cares about the semantic
                    // freshness model so the query planner treats
                    // it correctly when DuckLink plugs in.
                    RelationDefinition {
                        relation_name: "audit_events".into(),
                        columns: vec![
                            ColumnDefinition::required("event_id", ColumnType::String),
                            ColumnDefinition::required(
                                "timestamp",
                                ColumnType::TimestampNs,
                            ),
                            ColumnDefinition::required("principal", ColumnType::String),
                            ColumnDefinition::required("action", ColumnType::String),
                            ColumnDefinition::required("resource", ColumnType::String),
                            ColumnDefinition::required("decision", ColumnType::String),
                            ColumnDefinition::required("result", ColumnType::String),
                            ColumnDefinition::nullable(
                                "correlation_id",
                                ColumnType::String,
                            ),
                            // details_digest is a content hash of a
                            // separately-retrievable detail blob;
                            // access to the blob itself gates on a
                            // distinct capability per spec §16.7.
                            ColumnDefinition::nullable(
                                "details_digest",
                                ColumnType::String,
                            ),
                        ],
                        kind: RelationKind::EventLog,
                    },
                    // Component-lifecycle events — populated by the
                    // component manager service when it grows a
                    // projection. Empty placeholder for slice 8.
                    RelationDefinition {
                        relation_name: "instance_events".into(),
                        columns: vec![
                            ColumnDefinition::required("event_id", ColumnType::String),
                            ColumnDefinition::required(
                                "timestamp",
                                ColumnType::TimestampNs,
                            ),
                            ColumnDefinition::required(
                                "instance_id",
                                ColumnType::String,
                            ),
                            ColumnDefinition::required("event_type", ColumnType::String),
                            ColumnDefinition::nullable(
                                "details",
                                ColumnType::Json,
                            ),
                        ],
                        kind: RelationKind::EventLog,
                    },
                ],
            },
            SchemaDefinition {
                schema_name: "telemetry".into(),
                relations: vec![RelationDefinition {
                    relation_name: "metrics".into(),
                    columns: vec![
                        ColumnDefinition::required("timestamp", ColumnType::TimestampNs),
                        ColumnDefinition::required("metric_name", ColumnType::String),
                        ColumnDefinition::required("value", ColumnType::F64),
                        // dimensions is a JSON blob of {key: value}
                        // tags; the analytical engine (DuckDB via
                        // DuckLink) uses JSON functions to filter /
                        // group by dimension.
                        ColumnDefinition::nullable("dimensions", ColumnType::Json),
                    ],
                    kind: RelationKind::EventLog,
                }],
            },
        ]
    }

    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError> {
        match (request.schema_name.as_str(), request.relation_name.as_str()) {
            ("wasmos_history", "audit_events") => Ok(RowStream { rows: Vec::new() }),
            ("wasmos_history", "instance_events") => Ok(RowStream { rows: Vec::new() }),
            ("telemetry", "metrics") => Ok(RowStream { rows: Vec::new() }),
            (schema, _) if !matches!(schema, "wasmos_history" | "telemetry") => {
                Err(ProjectionError::SchemaNotFound)
            }
            _ => Err(ProjectionError::RelationNotFound),
        }
    }
}
