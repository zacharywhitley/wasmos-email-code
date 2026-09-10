//! [`ProjectionProvider`] impl for [`ComponentManager`] — the
//! **unblocked half** of ADR-0010 Slice-E.
//!
//! Publishes the manager's live [`crate::registry::Registry`] as two
//! read-only tables so operators can `SELECT` component + instance
//! state alongside the existing CALL-mutable surface without a
//! round-trip through `CALL wasmos.components.list()` /
//! `CALL wasmos.components.instances()`:
//!
//! | Schema (`schema_name`) | Relation (`relation_name`) | SQL identifier | Grain |
//! |---|---|---|---|
//! | `wasmos.components` | `components` | `"wasmos.components.components"` | one row per loaded [`crate::ComponentRecord`] |
//! | `wasmos.instances` | `instances` | `"wasmos.instances.instances"` | one row per live [`crate::InstanceRecord`] |
//!
//! ADR-0010 §Rollout Slice-E asks for two independent landings:
//! (1) rewire `start` onto the workflow substrate, and (2) publish a
//! `wasmos.components` projection so `SELECT *` on the same state does
//! not require a CALL round-trip. This module lands (2); (1) stays
//! deferred until the workflow substrate arrives.
//!
//! # Schema-name choice
//!
//! ADR-0010 §The procedure catalog claimed `wasmos.components` as the
//! **procedure** schema. Publishing a **projection** schema under the
//! same name would collide in a namespace-monotonic world; it does
//! not here because `SqlService` tracks procedures and projections in
//! separate namespaces (same posture the capability-authority Slice-S4
//! adopted for its `wasmos.capabilities` procedure schema vs
//! `wasmos.capabilities` projection schema —
//! `crates/wasmos-capability-authority/src/projections.rs` §Schema-name
//! choice). The shared prefix is cosmetic.
//!
//! The `wasmos.instances` schema is a sibling namespace rather than a
//! second relation under `wasmos.components` because the two tables
//! have independent lifecycles (an instance rows may exist without a
//! matching component row visible if a race between unload+SELECT ever
//! surfaces; keeping them under distinct schemas mirrors the CALL-side
//! `wasmos.components.list()` / `wasmos.components.instances()` split
//! without embedding either under the other).
//!
//! # Materialization source
//!
//! Rows are materialized from the manager's in-memory
//! [`crate::registry::Registry`] on `scan()`, not from the underlying
//! `wasmtime::Store` handles. The registry is the source of truth the
//! CALL surface's `list()` / `instances()` already read — keeping the
//! projection's freshness aligned with the CALL surface. No wasmtime
//! call happens on `scan()`; the fields the row shapes need
//! (`sha256`, `size`, `lane`, `loaded_at_ns`, `principal`, `config`,
//! `started_at_ns`) all live on the flat records and require no
//! store round-trip.
//!
//! # Snapshot kind
//!
//! Both relations are [`RelationKind::Snapshot`] — the projection is a
//! current-state view of the live registry. Same posture the
//! authority's snapshot relations take.
//!
//! # Cycle-avoidance
//!
//! Same cycle-free shape as [`crate::install`]: the caller performs
//! the actual `SqlService::register_provider(...)` call. This module
//! only vends an `Arc<dyn ProjectionProvider>` — no reference to
//! `wasmos-runtime` types crosses the boundary.

use std::sync::Arc;

use wasmos_sql_types::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider, RelationDefinition,
    RelationKind, Row, RowStream, ScanRequest, SchemaDefinition,
};
use wasmos_sql_types::Value;

use crate::provider::ComponentManager;
use crate::registry::LaneHint;

/// Schema name published by the components table.
pub const SCHEMA_COMPONENTS: &str = "wasmos.components";
/// Schema name published by the instances table.
pub const SCHEMA_INSTANCES: &str = "wasmos.instances";

/// Relation name under [`SCHEMA_COMPONENTS`].
pub const RELATION_COMPONENTS: &str = "components";
/// Relation name under [`SCHEMA_INSTANCES`].
pub const RELATION_INSTANCES: &str = "instances";

/// Adapter that presents a shared [`ComponentManager`] as a
/// [`ProjectionProvider`]. Sibling to the CALL-side [`crate::install`]
/// fn: the manager itself impls
/// [`wasmos_sql_types::procedures::ProcedureProvider`]; a small
/// wrapper carries the projection surface so the two traits can
/// evolve independently and the projection module's tests can
/// exercise it in isolation.
///
/// Construct via [`crate::install_projections`].
///
/// ADR-0021 C.2b — generic on the store-data type `S` (default
/// `S = ()`) so the projections wrapper composes with any
/// [`ComponentManager<S>`] the embedder picked.
pub struct ComponentManagerProjections<S: Send + 'static = ()> {
    manager: Arc<ComponentManager<S>>,
}

impl<S: Send + 'static> std::fmt::Debug for ComponentManagerProjections<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComponentManagerProjections")
            .field("manager", &"<Arc<ComponentManager<S>>>")
            .finish()
    }
}

impl<S: Send + 'static> ComponentManagerProjections<S> {
    /// Wrap `manager` for publication as a [`ProjectionProvider`].
    /// Prefer [`crate::install_projections`] at call sites — it
    /// upcasts to `Arc<dyn ProjectionProvider>` in one step.
    #[must_use]
    pub fn new(manager: Arc<ComponentManager<S>>) -> Self {
        Self { manager }
    }

    /// Materialize the current row set for the `wasmos.components`
    /// relation. Walks every [`crate::ComponentRecord`] the registry
    /// holds; sorts by UUIDv7 id so scan output is deterministic
    /// (UUIDv7 is roughly load-time-ordered, so this also produces a
    /// loaded-at-ish order that is friendly for eyeball inspection).
    fn components_rows(&self) -> Result<Vec<Row>, ProjectionError> {
        let state = self.manager.state.lock().map_err(poisoned)?;
        let mut records: Vec<_> = state.registry.components().collect();
        records.sort_by_key(|c| c.id);
        Ok(records
            .into_iter()
            .map(|c| Row {
                columns: vec![
                    Value::String(c.id.to_string()),
                    Value::String(c.name.clone()),
                    Value::String(c.sha256.clone()),
                    Value::S64(u64_to_i64_saturating(c.size)),
                    Value::String(lane_str(c.lane).into()),
                    Value::S64(u64_to_i64_saturating(c.loaded_at_ns)),
                    Value::String(c.principal.clone()),
                ],
            })
            .collect())
    }

    /// Materialize the current row set for the `wasmos.instances`
    /// relation. One row per live [`crate::InstanceRecord`]; sorted
    /// by instance id for deterministic scan output.
    fn instances_rows(&self) -> Result<Vec<Row>, ProjectionError> {
        let state = self.manager.state.lock().map_err(poisoned)?;
        let mut records: Vec<_> = state.registry.instances(None).collect();
        records.sort_by_key(|i| i.id);
        Ok(records
            .into_iter()
            .map(|i| Row {
                columns: vec![
                    Value::String(i.id.to_string()),
                    Value::String(i.component_id.to_string()),
                    Value::String(i.principal.clone()),
                    // `config` is opaque `policy-json` per ADR-0010
                    // §Notes; column type is String not Json so the
                    // caller can inspect the literal without the SQL
                    // layer's JSON-mode reshaping. Matches the
                    // AuthorityProjections `constraints` posture.
                    Value::String(i.config.clone()),
                    Value::S64(u64_to_i64_saturating(i.started_at_ns)),
                ],
            })
            .collect())
    }
}

impl<S: Send + 'static> ProjectionProvider for ComponentManagerProjections<S> {
    fn schemas(&self) -> Vec<SchemaDefinition> {
        vec![
            SchemaDefinition {
                schema_name: SCHEMA_COMPONENTS.into(),
                relations: vec![RelationDefinition {
                    relation_name: RELATION_COMPONENTS.into(),
                    columns: vec![
                        ColumnDefinition::required("component_id", ColumnType::String),
                        ColumnDefinition::required("name", ColumnType::String),
                        // Lowercase hex sha256 of the resolved source
                        // bytes; empty string on the Slice-A stub
                        // path (still used by `start`). Kept as
                        // String not Bytes so operators can eyeball
                        // the digest without a decode step.
                        ColumnDefinition::required("sha256", ColumnType::String),
                        ColumnDefinition::required("size", ColumnType::S64),
                        // LaneHint rendered as `"unresolved"` /
                        // `"native"` / `"wasmcm"` — matches the JSON
                        // `lane` field the CALL-side `list()` row
                        // publishes so the two surfaces agree.
                        ColumnDefinition::required("lane", ColumnType::String),
                        ColumnDefinition::required("loaded_at", ColumnType::S64),
                        ColumnDefinition::required("principal", ColumnType::String),
                    ],
                    kind: RelationKind::Snapshot,
                }],
            },
            SchemaDefinition {
                schema_name: SCHEMA_INSTANCES.into(),
                relations: vec![RelationDefinition {
                    relation_name: RELATION_INSTANCES.into(),
                    columns: vec![
                        ColumnDefinition::required("instance_id", ColumnType::String),
                        ColumnDefinition::required("component_id", ColumnType::String),
                        ColumnDefinition::required("principal", ColumnType::String),
                        // Opaque `policy-json` blob — flat String
                        // column so the SQLite materialization stays
                        // engine-neutral (the value is already a
                        // serialized JSON literal). Same posture the
                        // authority projections' `constraints`
                        // column takes.
                        ColumnDefinition::required("config", ColumnType::String),
                        ColumnDefinition::required("started_at", ColumnType::S64),
                    ],
                    kind: RelationKind::Snapshot,
                }],
            },
        ]
    }

    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError> {
        // Filter + limit are ignored — SQL layer filters atop the
        // returned batch. Matches AuthorityProjections /
        // SystemProjections posture; per-provider pushdown lands when
        // the SQL planner learns to hand across structured predicates.
        match (request.schema_name.as_str(), request.relation_name.as_str()) {
            (SCHEMA_COMPONENTS, RELATION_COMPONENTS) => Ok(RowStream {
                rows: self.components_rows()?,
            }),
            (SCHEMA_INSTANCES, RELATION_INSTANCES) => Ok(RowStream {
                rows: self.instances_rows()?,
            }),
            // Unknown schema — surface `SchemaNotFound`. Order of
            // the guards matters: unknown schemas are reported before
            // wrong relations, matching AuthorityProjections /
            // SystemProjections conventions.
            (schema, _) if !matches!(schema, SCHEMA_COMPONENTS | SCHEMA_INSTANCES) => {
                Err(ProjectionError::SchemaNotFound)
            }
            _ => Err(ProjectionError::RelationNotFound),
        }
    }
}

fn lane_str(lane: LaneHint) -> &'static str {
    // Match the JSON `lane` field the CALL-side `list()` row prints
    // (crate::procedures::component_row_json) so the two surfaces
    // agree byte-for-byte on the lane label.
    match lane {
        LaneHint::Unresolved => "unresolved",
        LaneHint::Native => "native",
        LaneHint::WasmCm => "wasmcm",
    }
}

fn u64_to_i64_saturating(v: u64) -> i64 {
    // Same helper the AuthorityProjections module uses. `loaded_at_ns`
    // and `started_at_ns` are wall-clock ns since epoch; i64::MAX in
    // ns is ~292 years past epoch, so real timestamps never saturate.
    // The `size` column is byte-length; a component that would
    // saturate i64 is many exabytes — the wasmtime parse would fail
    // long before we got here. Either way the saturating path is
    // strictly safer than a panic.
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn poisoned<T>(_e: std::sync::PoisonError<T>) -> ProjectionError {
    // Same posture as the CALL-side helpers: a poisoned mutex means
    // a prior mutator panicked, so we refuse to vend a projection
    // built from possibly-partial state.
    ProjectionError::Internal(
        "component-manager: registry mutex poisoned (a prior invoke panicked)".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ComponentManager;
    use wasmos_sql_types::procedures::{InvocationContext, ProcedureProvider};

    fn empty_scan(schema: &str, relation: &str) -> ScanRequest {
        ScanRequest {
            schema_name: schema.into(),
            relation_name: relation.into(),
            filter: None,
            limit: None,
            principal: "test".into(),
            capabilities: vec![],
        }
    }

    fn ctx() -> InvocationContext {
        InvocationContext {
            principal: "test-principal".into(),
            capabilities: vec!["wasmos:component-manager/load".into()],
            correlation_id: "corr-projections".into(),
            operation_id: None,
            cancel: Default::default(),
        }
    }

    /// Minimum viable component bytes — same hermetic 10-byte
    /// `wat::parse_str("(component)")` fixture the loader unit tests
    /// use.
    fn tiny_component_bytes() -> Vec<u8> {
        wat::parse_str("(component)").expect("wat parses empty component")
    }

    fn tiny_component_b64() -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(tiny_component_bytes())
    }

    #[test]
    fn schemas_advertise_two_snapshot_relations() {
        let projections =
            ComponentManagerProjections::new(Arc::new(ComponentManager::<()>::default()));
        let schemas = projections.schemas();
        let names: Vec<_> = schemas.iter().map(|s| s.schema_name.as_str()).collect();
        assert_eq!(names, vec![SCHEMA_COMPONENTS, SCHEMA_INSTANCES]);
        for s in &schemas {
            assert_eq!(s.relations.len(), 1, "one relation per schema");
            assert_eq!(s.relations[0].kind, RelationKind::Snapshot);
        }

        // Components column shape — 7 columns per the doc.
        let components = &schemas[0].relations[0];
        assert_eq!(components.relation_name, RELATION_COMPONENTS);
        let cols: Vec<(&str, ColumnType, bool)> = components
            .columns
            .iter()
            .map(|c| (c.column_name.as_str(), c.column_type, c.nullable))
            .collect();
        assert_eq!(
            cols,
            vec![
                ("component_id", ColumnType::String, false),
                ("name", ColumnType::String, false),
                ("sha256", ColumnType::String, false),
                ("size", ColumnType::S64, false),
                ("lane", ColumnType::String, false),
                ("loaded_at", ColumnType::S64, false),
                ("principal", ColumnType::String, false),
            ]
        );

        // Instances column shape — 5 columns.
        let instances = &schemas[1].relations[0];
        assert_eq!(instances.relation_name, RELATION_INSTANCES);
        let cols: Vec<(&str, ColumnType, bool)> = instances
            .columns
            .iter()
            .map(|c| (c.column_name.as_str(), c.column_type, c.nullable))
            .collect();
        assert_eq!(
            cols,
            vec![
                ("instance_id", ColumnType::String, false),
                ("component_id", ColumnType::String, false),
                ("principal", ColumnType::String, false),
                ("config", ColumnType::String, false),
                ("started_at", ColumnType::S64, false),
            ]
        );
    }

    #[test]
    fn scan_empty_registry_returns_zero_rows_for_both() {
        let projections =
            ComponentManagerProjections::new(Arc::new(ComponentManager::<()>::default()));
        for (schema, relation) in [
            (SCHEMA_COMPONENTS, RELATION_COMPONENTS),
            (SCHEMA_INSTANCES, RELATION_INSTANCES),
        ] {
            let out = projections
                .scan(&empty_scan(schema, relation))
                .expect("scan must succeed");
            assert!(
                out.rows.is_empty(),
                "expected 0 rows for {schema}.{relation}, got {}",
                out.rows.len()
            );
        }
    }

    #[test]
    fn scan_unknown_schema_returns_schema_not_found() {
        let projections =
            ComponentManagerProjections::new(Arc::new(ComponentManager::<()>::default()));
        let err = projections
            .scan(&empty_scan("nope.nada", RELATION_COMPONENTS))
            .expect_err("must fail");
        assert_eq!(err, ProjectionError::SchemaNotFound);
    }

    #[test]
    fn scan_unknown_relation_returns_relation_not_found() {
        let projections =
            ComponentManagerProjections::new(Arc::new(ComponentManager::<()>::default()));
        let err = projections
            .scan(&empty_scan(SCHEMA_COMPONENTS, "not_a_real_relation"))
            .expect_err("must fail");
        assert_eq!(err, ProjectionError::RelationNotFound);
    }

    #[test]
    fn components_row_shape_matches_declared_columns() {
        let manager = Arc::new(ComponentManager::<()>::default());
        // Drive the manager's own CALL surface so the row we
        // materialize reflects a real Slice-B compile (sha256 +
        // size populated, lane = "native").
        let handle = match manager
            .invoke(
                "load",
                &[
                    Value::String("demo".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(),
            )
            .expect("load")
        {
            wasmos_sql_types::procedures::ProcedureResult::Rows(mut rows) => {
                let Value::String(s) = rows.remove(0) else {
                    panic!("string handle expected")
                };
                s
            }
            other => panic!("Rows expected, got {other:?}"),
        };

        let projections = ComponentManagerProjections::new(manager);
        let out = projections
            .scan(&empty_scan(SCHEMA_COMPONENTS, RELATION_COMPONENTS))
            .expect("scan components");
        assert_eq!(out.rows.len(), 1);
        let row = &out.rows[0];
        assert_eq!(row.columns.len(), 7);

        // component_id
        match &row.columns[0] {
            Value::String(s) => assert_eq!(s, &handle),
            other => panic!("component_id must be String, got {other:?}"),
        }
        // name
        match &row.columns[1] {
            Value::String(s) => assert_eq!(s, "demo"),
            other => panic!("name must be String, got {other:?}"),
        }
        // sha256 — 64 lowercase hex chars.
        match &row.columns[2] {
            Value::String(s) => {
                assert_eq!(s.len(), 64, "sha256 hex is 64 chars: {s}");
                assert!(
                    s.chars()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                    "lowercase hex only: {s}"
                );
            }
            other => panic!("sha256 must be String, got {other:?}"),
        }
        // size — byte length of the 10-byte fixture.
        match &row.columns[3] {
            Value::S64(v) => {
                assert_eq!(*v, tiny_component_bytes().len() as i64);
            }
            other => panic!("size must be S64, got {other:?}"),
        }
        // lane — Slice B always picks native.
        match &row.columns[4] {
            Value::String(s) => assert_eq!(s, "native"),
            other => panic!("lane must be String, got {other:?}"),
        }
        // loaded_at — non-zero on any post-1970 host.
        match &row.columns[5] {
            Value::S64(v) => assert!(*v > 0, "loaded_at must be > 0, got {v}"),
            other => panic!("loaded_at must be S64, got {other:?}"),
        }
        // principal — from InvocationContext.
        match &row.columns[6] {
            Value::String(s) => assert_eq!(s, "test-principal"),
            other => panic!("principal must be String, got {other:?}"),
        }
    }

    #[test]
    fn instances_row_shape_matches_declared_columns() {
        let manager = Arc::new(ComponentManager::<()>::default());
        // Load then instantiate through the CALL surface.
        let component_id = match manager
            .invoke(
                "load",
                &[
                    Value::String("c".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(),
            )
            .expect("load")
        {
            wasmos_sql_types::procedures::ProcedureResult::Rows(mut rows) => {
                let Value::String(s) = rows.remove(0) else {
                    panic!()
                };
                s
            }
            other => panic!("Rows expected, got {other:?}"),
        };
        let instance_id = match manager
            .invoke(
                "instantiate",
                &[
                    Value::String(component_id.clone()),
                    Value::String("{\"cfg\":true}".into()),
                ],
                &ctx(),
            )
            .expect("instantiate")
        {
            wasmos_sql_types::procedures::ProcedureResult::Rows(mut rows) => {
                let Value::String(s) = rows.remove(0) else {
                    panic!()
                };
                s
            }
            other => panic!("Rows expected, got {other:?}"),
        };

        let projections = ComponentManagerProjections::new(manager);
        let out = projections
            .scan(&empty_scan(SCHEMA_INSTANCES, RELATION_INSTANCES))
            .expect("scan instances");
        assert_eq!(out.rows.len(), 1);
        let row = &out.rows[0];
        assert_eq!(row.columns.len(), 5);

        match &row.columns[0] {
            Value::String(s) => assert_eq!(s, &instance_id),
            other => panic!("instance_id must be String, got {other:?}"),
        }
        match &row.columns[1] {
            Value::String(s) => assert_eq!(s, &component_id),
            other => panic!("component_id must be String, got {other:?}"),
        }
        match &row.columns[2] {
            Value::String(s) => assert_eq!(s, "test-principal"),
            other => panic!("principal must be String, got {other:?}"),
        }
        match &row.columns[3] {
            Value::String(s) => assert_eq!(s, "{\"cfg\":true}"),
            other => panic!("config must be String, got {other:?}"),
        }
        match &row.columns[4] {
            Value::S64(v) => assert!(*v > 0, "started_at must be > 0, got {v}"),
            other => panic!("started_at must be S64, got {other:?}"),
        }
    }

    #[test]
    fn stop_drops_instance_from_projection() {
        // Slice-C stop chain must be visible on the projection: after
        // a stop CALL, the `wasmos.instances.instances` scan returns
        // zero rows for the just-stopped instance.
        let manager = Arc::new(ComponentManager::<()>::default());
        let component_id = match manager
            .invoke(
                "load",
                &[
                    Value::String("c".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(),
            )
            .expect("load")
        {
            wasmos_sql_types::procedures::ProcedureResult::Rows(mut rows) => {
                let Value::String(s) = rows.remove(0) else {
                    panic!()
                };
                s
            }
            other => panic!("{other:?}"),
        };
        let instance_id = match manager
            .invoke(
                "instantiate",
                &[Value::String(component_id), Value::String("{}".into())],
                &ctx(),
            )
            .expect("instantiate")
        {
            wasmos_sql_types::procedures::ProcedureResult::Rows(mut rows) => {
                let Value::String(s) = rows.remove(0) else {
                    panic!()
                };
                s
            }
            other => panic!("{other:?}"),
        };

        let projections = ComponentManagerProjections::new(manager.clone());
        // Pre-stop: one row.
        let pre = projections
            .scan(&empty_scan(SCHEMA_INSTANCES, RELATION_INSTANCES))
            .unwrap();
        assert_eq!(pre.rows.len(), 1);

        // Stop via CALL surface.
        manager
            .invoke("stop", &[Value::String(instance_id)], &ctx())
            .expect("stop");

        // Post-stop: zero rows.
        let post = projections
            .scan(&empty_scan(SCHEMA_INSTANCES, RELATION_INSTANCES))
            .unwrap();
        assert!(
            post.rows.is_empty(),
            "stop must drop the row: {:?}",
            post.rows
        );
    }

    #[test]
    fn components_rows_sorted_by_id_deterministic() {
        // UUIDv7 is roughly time-ordered so sort-by-id also gives a
        // loaded-at-ish order friendly for eyeball inspection.
        // Regression coverage: two loads produce two rows in a
        // deterministic order across scans.
        let manager = Arc::new(ComponentManager::<()>::default());
        for name in ["a", "b", "c"] {
            manager
                .invoke(
                    "load",
                    &[
                        Value::String(name.into()),
                        Value::String(tiny_component_b64()),
                        Value::String("{}".into()),
                    ],
                    &ctx(),
                )
                .expect("load");
        }
        let projections = ComponentManagerProjections::new(manager);
        let first = projections
            .scan(&empty_scan(SCHEMA_COMPONENTS, RELATION_COMPONENTS))
            .unwrap();
        let second = projections
            .scan(&empty_scan(SCHEMA_COMPONENTS, RELATION_COMPONENTS))
            .unwrap();
        assert_eq!(first.rows.len(), 3);
        // Two consecutive scans must return the same row order.
        let ids = |rs: &RowStream| -> Vec<String> {
            rs.rows
                .iter()
                .map(|r| match &r.columns[0] {
                    Value::String(s) => s.clone(),
                    _ => unreachable!(),
                })
                .collect()
        };
        assert_eq!(
            ids(&first),
            ids(&second),
            "scan output must be deterministic"
        );
    }
}
