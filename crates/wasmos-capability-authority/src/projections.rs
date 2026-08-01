//! [`ProjectionProvider`] impl for [`CapabilityAuthority`] —
//! ADR-0011 Slice-S4.
//!
//! Publishes the authority's grant graph as three read-only tables
//! so operators can `SELECT` grant state alongside the existing
//! CALL-mutable surface:
//!
//! | Schema (`schema_name`) | Relation (`relation_name`) | SQL identifier | Grain |
//! |---|---|---|---|
//! | `wasmos.principals` | `principals` | `"wasmos.principals.principals"` | one row per distinct [`Principal`] holding at least one grant |
//! | `wasmos.capabilities` | `capabilities` | `"wasmos.capabilities.capabilities"` | one row per distinct [`CapabilityId`] with at least one grant |
//! | `wasmos.grants` | `grants` | `"wasmos.grants.grants"` | one row per [`Grant`] — live OR soft-revoked |
//!
//! # Schema-name choice
//!
//! ADR-0011 §Persistence and projections asks for "three tables
//! (`wasmos.principals`, `wasmos.capabilities`, `wasmos.grants`)".
//! The task brief for Slice-S4 upgraded that to "three schemas
//! under distinct schema names". Following the brief literally —
//! and matching the (schema, relation) → SQL-name pattern the
//! `SqlService` already uses for
//! `wasmos.system` + `info` → `"wasmos.system.info"` — the
//! resulting SQL identifiers are the (redundant but unambiguous)
//! `"wasmos.<name>.<name>"` triples the table above documents.
//! The `wasmos.capabilities` **schema** here does not collide with
//! the `wasmos.capabilities` **procedure schema** the crate's
//! [`crate::authority::CapabilityAuthority`] already publishes —
//! `SqlService` tracks procedures and projections in separate
//! namespaces, so the shared prefix is cosmetic.
//!
//! # Materialization source
//!
//! Rows are materialized from the authority's in-memory
//! [`crate::authority::GrantIndex`] on `scan()`, not from
//! [`crate::store::GrantStore`] directly. Slice-S3 landed a
//! secondary `(principal, capability) -> Vec<Uuid>` index for the
//! `check(...)` fast path; the primary `by_id: HashMap<Uuid, Grant>`
//! mirror carries every field the row shapes need (`principal`,
//! `capability`, `constraints`, `expires_at`, `granted_by`,
//! `granted_at`, `revoked_at`, `provenance`). No store round-trip is
//! required — the index is the source of truth `check()` reads too,
//! keeping projection freshness aligned with authorization freshness.
//! If a future grant field lands that the index does NOT mirror, the
//! scan path will need to reload the missing field from the store;
//! today it does not.
//!
//! # Snapshot kind
//!
//! Every relation is [`RelationKind::Snapshot`] — the projection is
//! a current-state view of the authority's live grant set. Revoked
//! rows stay visible in `wasmos.grants` with `revoked_at` stamped
//! (matches the CALL surface's `list(...)` semantics), which is
//! still snapshot behaviour: each scan returns the authoritative
//! current set of grant *records*, not an append-only log of
//! grant *events*. An event-log surface for audit history is a
//! separate concern (audit events already flow to the tamper-
//! evident sink; when they get a projection it'll live under
//! `wasmos_history.*`, per ADR-0011 §Rationale).
//!
//! # Cycle-avoidance
//!
//! Same cycle-free shape as [`crate::install`]: the caller performs
//! the actual `SqlService::register_provider(...)` call. This module
//! only vends an `Arc<dyn ProjectionProvider>` — no reference to
//! `wasmos-runtime` types crosses the boundary.

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmos_sql_types::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider,
    RelationDefinition, RelationKind, Row, RowStream, ScanRequest, SchemaDefinition,
};
use wasmos_sql_types::Value;

use crate::authority::CapabilityAuthority;
use crate::principal::PrincipalKind;

/// Schema name published by the [`principals table`](AuthorityProjections#principals-table).
pub const SCHEMA_PRINCIPALS: &str = "wasmos.principals";
/// Schema name published by the [`capabilities table`](AuthorityProjections#capabilities-table).
pub const SCHEMA_CAPABILITIES: &str = "wasmos.capabilities";
/// Schema name published by the [`grants table`](AuthorityProjections#grants-table).
pub const SCHEMA_GRANTS: &str = "wasmos.grants";

/// Relation name under [`SCHEMA_PRINCIPALS`].
pub const RELATION_PRINCIPALS: &str = "principals";
/// Relation name under [`SCHEMA_CAPABILITIES`].
pub const RELATION_CAPABILITIES: &str = "capabilities";
/// Relation name under [`SCHEMA_GRANTS`].
pub const RELATION_GRANTS: &str = "grants";

/// Adapter that presents a shared [`CapabilityAuthority`] as a
/// [`ProjectionProvider`]. Sibling to the CALL-side
/// [`crate::install`] fn: the authority itself impls
/// [`wasmos_sql_types::procedures::ProcedureProvider`]; a small
/// wrapper carries the projection surface so the two traits can
/// evolve independently and the projection module's tests can
/// exercise it in isolation.
///
/// Construct via [`crate::install_projections`].
pub struct AuthorityProjections {
    authority: Arc<CapabilityAuthority>,
}

impl std::fmt::Debug for AuthorityProjections {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorityProjections")
            .field("authority", &"<Arc<CapabilityAuthority>>")
            .finish()
    }
}

impl AuthorityProjections {
    /// Wrap `authority` for publication as a
    /// [`ProjectionProvider`]. Prefer [`crate::install_projections`]
    /// at call sites — it upcasts to `Arc<dyn ProjectionProvider>` in
    /// one step.
    #[must_use]
    pub fn new(authority: Arc<CapabilityAuthority>) -> Self {
        Self { authority }
    }

    /// Materialize the current row set for the `wasmos.principals`
    /// relation. Aggregates grant counts by `(kind, id)` over every
    /// grant the index holds (live + soft-revoked, matching the
    /// CALL-side `list(...)` visibility).
    fn principals_rows(&self) -> Result<Vec<Row>, ProjectionError> {
        let index = self.authority.index.lock().map_err(poisoned)?;
        // BTreeMap keeps the row order deterministic across scans
        // — helpful for tests and operator-visible query stability.
        let mut counts: BTreeMap<(String, String), i64> = BTreeMap::new();
        for g in index.by_id.values() {
            let kind = kind_str(&g.principal.kind).to_string();
            let entry = counts.entry((kind, g.principal.id.clone())).or_insert(0);
            *entry = entry.saturating_add(1);
        }
        Ok(counts
            .into_iter()
            .map(|((kind, id), count)| Row {
                columns: vec![
                    Value::String(kind),
                    Value::String(id),
                    Value::S64(count),
                ],
            })
            .collect())
    }

    /// Materialize the current row set for the `wasmos.capabilities`
    /// relation. Aggregates grant counts by [`CapabilityId`] over
    /// every grant the index holds.
    fn capabilities_rows(&self) -> Result<Vec<Row>, ProjectionError> {
        let index = self.authority.index.lock().map_err(poisoned)?;
        let mut counts: BTreeMap<String, i64> = BTreeMap::new();
        for g in index.by_id.values() {
            let entry = counts
                .entry(g.capability.as_str().to_string())
                .or_insert(0);
            *entry = entry.saturating_add(1);
        }
        Ok(counts
            .into_iter()
            .map(|(cap, count)| Row {
                columns: vec![Value::String(cap), Value::S64(count)],
            })
            .collect())
    }

    /// Materialize the current row set for the `wasmos.grants`
    /// relation. One row per grant the index holds; soft-revoked
    /// rows appear with `revoked_at` populated (never null).
    fn grants_rows(&self) -> Result<Vec<Row>, ProjectionError> {
        let index = self.authority.index.lock().map_err(poisoned)?;
        // Sort by grant_id so scan output is deterministic; UUIDv7 is
        // roughly time-ordered so this also produces a granted-at-ish
        // order, which is friendly for eyeball inspection.
        let mut grants: Vec<_> = index.by_id.values().collect();
        grants.sort_by_key(|g| g.grant_id);
        Ok(grants
            .into_iter()
            .map(|g| {
                let constraints_json = serde_json::to_string(&g.constraints)
                    .unwrap_or_else(|_| "[]".to_string());
                Row {
                    columns: vec![
                        Value::String(g.grant_id.to_string()),
                        Value::String(kind_str(&g.principal.kind).into()),
                        Value::String(g.principal.id.clone()),
                        Value::String(g.capability.as_str().to_string()),
                        Value::String(constraints_json),
                        // Nullable: `Value::Null` for None. Matches
                        // the SystemProjections nullable-column
                        // pattern (src/projections.rs::system_info_row).
                        match g.expires_at {
                            Some(v) => Value::S64(u64_to_i64_saturating(v)),
                            None => Value::Null,
                        },
                        Value::String(kind_str(&g.granted_by.kind).into()),
                        Value::String(g.granted_by.id.clone()),
                        Value::S64(u64_to_i64_saturating(g.granted_at)),
                        match g.revoked_at {
                            Some(v) => Value::S64(u64_to_i64_saturating(v)),
                            None => Value::Null,
                        },
                        match &g.provenance {
                            Some(p) => Value::String(p.clone()),
                            None => Value::Null,
                        },
                    ],
                }
            })
            .collect())
    }
}

impl ProjectionProvider for AuthorityProjections {
    fn schemas(&self) -> Vec<SchemaDefinition> {
        vec![
            SchemaDefinition {
                schema_name: SCHEMA_PRINCIPALS.into(),
                relations: vec![RelationDefinition {
                    relation_name: RELATION_PRINCIPALS.into(),
                    columns: vec![
                        ColumnDefinition::required("principal_kind", ColumnType::String),
                        ColumnDefinition::required("principal_id", ColumnType::String),
                        ColumnDefinition::required("grant_count", ColumnType::S64),
                    ],
                    kind: RelationKind::Snapshot,
                }],
            },
            SchemaDefinition {
                schema_name: SCHEMA_CAPABILITIES.into(),
                relations: vec![RelationDefinition {
                    relation_name: RELATION_CAPABILITIES.into(),
                    columns: vec![
                        ColumnDefinition::required("capability_id", ColumnType::String),
                        ColumnDefinition::required("grant_count", ColumnType::S64),
                    ],
                    kind: RelationKind::Snapshot,
                }],
            },
            SchemaDefinition {
                schema_name: SCHEMA_GRANTS.into(),
                relations: vec![RelationDefinition {
                    relation_name: RELATION_GRANTS.into(),
                    columns: vec![
                        ColumnDefinition::required("grant_id", ColumnType::String),
                        ColumnDefinition::required("principal_kind", ColumnType::String),
                        ColumnDefinition::required("principal_id", ColumnType::String),
                        ColumnDefinition::required("capability_id", ColumnType::String),
                        // JSON blob — flat string column so the
                        // SQLite materialization stays engine-neutral.
                        // `SqlService::materialize_sqlite` maps
                        // `ColumnType::Json` and `ColumnType::String`
                        // to the same underlying TEXT storage; using
                        // `String` here is deliberate (the value is
                        // already a serialized JSON literal).
                        ColumnDefinition::required("constraints", ColumnType::String),
                        ColumnDefinition::nullable("expires_at", ColumnType::S64),
                        ColumnDefinition::required("granted_by_kind", ColumnType::String),
                        ColumnDefinition::required("granted_by_id", ColumnType::String),
                        ColumnDefinition::required("granted_at", ColumnType::S64),
                        ColumnDefinition::nullable("revoked_at", ColumnType::S64),
                        ColumnDefinition::nullable("provenance", ColumnType::String),
                    ],
                    kind: RelationKind::Snapshot,
                }],
            },
        ]
    }

    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError> {
        // Filter + limit are ignored — SQL layer filters atop the
        // returned batch. Matches the SystemProjections /
        // AnalyticsProjections shape; per-provider pushdown lands
        // when the SQL planner learns to hand across structured
        // predicates.
        match (request.schema_name.as_str(), request.relation_name.as_str()) {
            (SCHEMA_PRINCIPALS, RELATION_PRINCIPALS) => {
                Ok(RowStream { rows: self.principals_rows()? })
            }
            (SCHEMA_CAPABILITIES, RELATION_CAPABILITIES) => {
                Ok(RowStream { rows: self.capabilities_rows()? })
            }
            (SCHEMA_GRANTS, RELATION_GRANTS) => {
                Ok(RowStream { rows: self.grants_rows()? })
            }
            // Unknown schema — surface `SchemaNotFound`. Order of
            // the guards matters: unknown schemas are reported before
            // wrong relations, matching SystemProjections /
            // AnalyticsProjections conventions.
            (schema, _)
                if !matches!(
                    schema,
                    SCHEMA_PRINCIPALS | SCHEMA_CAPABILITIES | SCHEMA_GRANTS
                ) =>
            {
                Err(ProjectionError::SchemaNotFound)
            }
            _ => Err(ProjectionError::RelationNotFound),
        }
    }
}

fn kind_str(kind: &PrincipalKind) -> &'static str {
    // Kebab-case; matches the serde tag on PrincipalKind and the
    // `crate::procedures::decode_principal` wire form so a row from
    // this projection can be round-tripped back through a CALL.
    match kind {
        PrincipalKind::Boot => "boot",
        PrincipalKind::Component => "component",
        PrincipalKind::Session => "session",
        PrincipalKind::Service => "service",
        PrincipalKind::User => "user",
    }
}

fn u64_to_i64_saturating(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn poisoned<T>(_e: std::sync::PoisonError<T>) -> ProjectionError {
    // Same posture as the CALL-side helpers: a poisoned index means
    // a prior mutator panicked, so we refuse to vend a projection
    // built from possibly-partial state.
    ProjectionError::Internal(
        "capability-authority: index mutex poisoned (a prior invoke panicked)".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authority::{CapabilityAuthority, GenesisPolicy};
    use crate::grant::{Constraint, Grant};
    use crate::principal::Principal;
    use crate::store::{GrantStore, SqliteGrantStore};
    use uuid::Uuid;
    use wasmos_capability::CapabilityId;

    fn open_authority() -> Arc<CapabilityAuthority> {
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        Arc::new(CapabilityAuthority::open(store, GenesisPolicy::None).unwrap())
    }

    /// Insert a grant directly into store + index, bypassing the
    /// CALL surface. Same helper the authority-module tests use.
    fn seed_grant(
        auth: &CapabilityAuthority,
        principal: Principal,
        capability: &str,
        constraints: Vec<Constraint>,
        expires_at: Option<u64>,
        provenance: Option<&str>,
    ) -> Grant {
        let g = Grant {
            grant_id: Uuid::now_v7(),
            principal,
            capability: CapabilityId::new(capability).unwrap(),
            constraints,
            expires_at,
            granted_by: Principal::service("wasmos-runtime"),
            granted_at: 1_700_000_000_000_000_000,
            revoked_at: None,
            provenance: provenance.map(std::string::ToString::to_string),
        };
        // Mirror what handle_grant does: persist + index.
        crate::store::GrantStore::put(auth.store().as_ref(), &g).expect("put seed");
        auth.index.lock().unwrap().insert(g.clone());
        g
    }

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

    #[test]
    fn schemas_advertise_three_snapshot_relations() {
        let projections = AuthorityProjections::new(open_authority());
        let schemas = projections.schemas();
        let names: Vec<_> = schemas.iter().map(|s| s.schema_name.as_str()).collect();
        assert_eq!(
            names,
            vec![SCHEMA_PRINCIPALS, SCHEMA_CAPABILITIES, SCHEMA_GRANTS]
        );
        for s in &schemas {
            assert_eq!(s.relations.len(), 1, "one relation per schema");
            assert_eq!(s.relations[0].kind, RelationKind::Snapshot);
        }

        // Column shape spot-check — grants row order and types.
        let grants = &schemas[2].relations[0];
        assert_eq!(grants.relation_name, RELATION_GRANTS);
        let cols: Vec<(&str, ColumnType, bool)> = grants
            .columns
            .iter()
            .map(|c| (c.column_name.as_str(), c.column_type, c.nullable))
            .collect();
        assert_eq!(
            cols,
            vec![
                ("grant_id", ColumnType::String, false),
                ("principal_kind", ColumnType::String, false),
                ("principal_id", ColumnType::String, false),
                ("capability_id", ColumnType::String, false),
                ("constraints", ColumnType::String, false),
                ("expires_at", ColumnType::S64, true),
                ("granted_by_kind", ColumnType::String, false),
                ("granted_by_id", ColumnType::String, false),
                ("granted_at", ColumnType::S64, false),
                ("revoked_at", ColumnType::S64, true),
                ("provenance", ColumnType::String, true),
            ]
        );

        // Principals + capabilities column-shape sanity.
        assert_eq!(schemas[0].relations[0].columns.len(), 3);
        assert_eq!(schemas[1].relations[0].columns.len(), 2);
    }

    #[test]
    fn scan_empty_authority_returns_zero_rows_for_all_three() {
        let projections = AuthorityProjections::new(open_authority());
        for (schema, relation) in [
            (SCHEMA_PRINCIPALS, RELATION_PRINCIPALS),
            (SCHEMA_CAPABILITIES, RELATION_CAPABILITIES),
            (SCHEMA_GRANTS, RELATION_GRANTS),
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
        let projections = AuthorityProjections::new(open_authority());
        let err = projections
            .scan(&empty_scan("nope.nada", RELATION_GRANTS))
            .expect_err("must fail");
        assert_eq!(err, ProjectionError::SchemaNotFound);
    }

    #[test]
    fn scan_unknown_relation_returns_relation_not_found() {
        let projections = AuthorityProjections::new(open_authority());
        let err = projections
            .scan(&empty_scan(SCHEMA_GRANTS, "not_a_real_relation"))
            .expect_err("must fail");
        assert_eq!(err, ProjectionError::RelationNotFound);
    }

    #[test]
    fn grants_row_shape_matches_declared_columns() {
        let auth = open_authority();
        let g = seed_grant(
            &auth,
            Principal::user("alice"),
            "wasmos:component-manager/load",
            vec![Constraint::new("env", serde_json::json!("prod"))],
            Some(1_800_000_000_000_000_000),
            Some("configuration://sha256:cafe"),
        );
        let projections = AuthorityProjections::new(auth);
        let out = projections
            .scan(&empty_scan(SCHEMA_GRANTS, RELATION_GRANTS))
            .expect("scan grants");
        assert_eq!(out.rows.len(), 1);
        let row = &out.rows[0];
        // 11 columns per the schema definition above.
        assert_eq!(row.columns.len(), 11);

        // Column-by-column shape assertions.
        match &row.columns[0] {
            Value::String(s) => assert_eq!(s, &g.grant_id.to_string()),
            other => panic!("grant_id must be String, got {other:?}"),
        }
        match &row.columns[1] {
            Value::String(s) => assert_eq!(s, "user"),
            other => panic!("principal_kind must be String, got {other:?}"),
        }
        match &row.columns[2] {
            Value::String(s) => assert_eq!(s, "alice"),
            other => panic!("principal_id must be String, got {other:?}"),
        }
        match &row.columns[3] {
            Value::String(s) => assert_eq!(s, "wasmos:component-manager/load"),
            other => panic!("capability_id must be String, got {other:?}"),
        }
        match &row.columns[4] {
            Value::String(s) => {
                assert!(s.contains("\"key\":\"env\""), "constraints JSON: {s}");
                assert!(s.contains("\"value\":\"prod\""), "constraints JSON: {s}");
            }
            other => panic!("constraints must be String(JSON), got {other:?}"),
        }
        // expires_at populated → non-null S64.
        match &row.columns[5] {
            Value::S64(v) => assert_eq!(*v, 1_800_000_000_000_000_000i64),
            other => panic!("expires_at must be S64, got {other:?}"),
        }
        match &row.columns[6] {
            Value::String(s) => assert_eq!(s, "service"),
            other => panic!("granted_by_kind must be String, got {other:?}"),
        }
        match &row.columns[7] {
            Value::String(s) => assert_eq!(s, "wasmos-runtime"),
            other => panic!("granted_by_id must be String, got {other:?}"),
        }
        match &row.columns[8] {
            Value::S64(v) => assert_eq!(*v, 1_700_000_000_000_000_000i64),
            other => panic!("granted_at must be S64, got {other:?}"),
        }
        // Not revoked → Null.
        assert!(matches!(&row.columns[9], Value::Null));
        // Provenance populated.
        match &row.columns[10] {
            Value::String(s) => assert_eq!(s, "configuration://sha256:cafe"),
            other => panic!("provenance must be String, got {other:?}"),
        }
    }

    #[test]
    fn revoked_grants_surface_with_revoked_at_populated() {
        let auth = open_authority();
        let g = seed_grant(
            &auth,
            Principal::user("carol"),
            "wasmos:scheduler/read",
            vec![],
            None,
            None,
        );
        // Soft-revoke via the index (mirrors handle_revoke's action).
        auth.index.lock().unwrap().revoke(g.grant_id, 12_345);

        let projections = AuthorityProjections::new(auth);
        let out = projections
            .scan(&empty_scan(SCHEMA_GRANTS, RELATION_GRANTS))
            .unwrap();
        assert_eq!(out.rows.len(), 1);
        // revoked_at is the 10th column (index 9).
        match &out.rows[0].columns[9] {
            Value::S64(v) => assert_eq!(*v, 12_345i64),
            other => panic!("revoked_at must be S64 after revoke, got {other:?}"),
        }
    }

    #[test]
    fn principals_row_aggregates_grant_count_by_principal() {
        let auth = open_authority();
        // Two grants to the same principal (different capabilities).
        seed_grant(
            &auth,
            Principal::user("alice"),
            "wasmos:component-manager/load",
            vec![],
            None,
            None,
        );
        seed_grant(
            &auth,
            Principal::user("alice"),
            "wasmos:capability-authority/read",
            vec![],
            None,
            None,
        );
        // One grant to a different principal.
        seed_grant(
            &auth,
            Principal::user("bob"),
            "wasmos:component-manager/load",
            vec![],
            None,
            None,
        );

        let projections = AuthorityProjections::new(auth);
        let out = projections
            .scan(&empty_scan(SCHEMA_PRINCIPALS, RELATION_PRINCIPALS))
            .unwrap();
        assert_eq!(out.rows.len(), 2, "two distinct principals");
        // BTreeMap order: (user, alice) < (user, bob).
        assert!(matches!(&out.rows[0].columns[0], Value::String(s) if s == "user"));
        assert!(matches!(&out.rows[0].columns[1], Value::String(s) if s == "alice"));
        assert!(matches!(&out.rows[0].columns[2], Value::S64(2)));
        assert!(matches!(&out.rows[1].columns[1], Value::String(s) if s == "bob"));
        assert!(matches!(&out.rows[1].columns[2], Value::S64(1)));
    }

    #[test]
    fn capabilities_row_aggregates_grant_count_by_capability() {
        let auth = open_authority();
        // Two grants for the same capability (different principals).
        seed_grant(
            &auth,
            Principal::user("alice"),
            "wasmos:component-manager/load",
            vec![],
            None,
            None,
        );
        seed_grant(
            &auth,
            Principal::user("bob"),
            "wasmos:component-manager/load",
            vec![],
            None,
            None,
        );
        // One grant for a different capability.
        seed_grant(
            &auth,
            Principal::user("alice"),
            "wasmos:capability-authority/read",
            vec![],
            None,
            None,
        );

        let projections = AuthorityProjections::new(auth);
        let out = projections
            .scan(&empty_scan(SCHEMA_CAPABILITIES, RELATION_CAPABILITIES))
            .unwrap();
        assert_eq!(out.rows.len(), 2, "two distinct capabilities");
        // BTreeMap order sorts capability strings alphabetically.
        assert!(matches!(
            &out.rows[0].columns[0],
            Value::String(s) if s == "wasmos:capability-authority/read"
        ));
        assert!(matches!(&out.rows[0].columns[1], Value::S64(1)));
        assert!(matches!(
            &out.rows[1].columns[0],
            Value::String(s) if s == "wasmos:component-manager/load"
        ));
        assert!(matches!(&out.rows[1].columns[1], Value::S64(2)));
    }
}
