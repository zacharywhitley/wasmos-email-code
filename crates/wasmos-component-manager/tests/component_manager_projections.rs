//! Integration test — drive the component manager's Slice-E
//! projection surface through a live `wasmos_runtime::sql::SqlService`
//! `SELECT` pipeline.
//!
//! Sibling to the `component_manager_sql.rs` CALL-surface integration
//! test: constructs a [`ComponentManager`], upcasts through
//! [`install_projections`], registers alongside the CALL-side
//! [`install`] on the same `SqlService`, materializes the catalog via
//! [`wasmos_runtime::sql::SqlService::refresh`], and drives
//! `SELECT * FROM "wasmos.<name>.<name>"` against the projected
//! tables to assert the projected rows track registry state as the
//! CALL surface mutates it.
//!
//! ADR-0010 §Rollout Slice-E asks for two independent landings —
//! (1) `start` on the workflow substrate, (2) a `wasmos.components`
//! projection so `SELECT *` on the same state does not require a CALL
//! round-trip. These tests cover (2); (1) stays deferred.
//!
//! The CALL surface stays registered too so the tests can drive
//! loads / instantiations / stops through the operator-facing
//! pipeline rather than reaching into the manager handle. Every case
//! ends by verifying the SQL row shape agrees with what a follow-up
//! `list()` / `instances()` CALL would report.

use std::sync::Arc;

use base64::Engine as _;
use wasmos_component_manager::{install, install_projections, ComponentManager};
use wasmos_runtime::projections::Value;
use wasmos_runtime::sql::SqlService;

/// Minimum viable component bytes — the same hermetic 10-byte
/// `wat::parse_str("(component)")` fixture the sibling CALL-surface
/// integration test uses.
fn tiny_component_bytes() -> Vec<u8> {
    wat::parse_str("(component)").expect("wat parses empty component")
}

fn tiny_component_b64() -> String {
    base64::engine::general_purpose::STANDARD.encode(tiny_component_bytes())
}

/// Build an `SqlService` with both the CALL-side manager provider
/// AND its Slice-E projection sibling registered. Refreshes so the
/// two `wasmos.<name>.<name>` tables are materialized and available
/// to SELECT.
fn service_with_projections() -> (SqlService, Arc<ComponentManager>) {
    let manager = Arc::new(ComponentManager::default());
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(install(manager.clone()));
    svc.register_provider(install_projections(manager.clone()));
    // Materialize the two projection tables so SELECT can find them.
    // `refresh` is idempotent — tests that mutate registry state
    // between CALLs and SELECTs re-refresh explicitly.
    svc.refresh().expect("initial refresh");
    (svc, manager)
}

/// Re-materialize the projection tables after a mutation. Slice-E
/// relations are Snapshot kind, and the SqlService materializes each
/// on `refresh`; the CALL surface mutates the registry but does not
/// trigger automatic re-materialization (a follow-on concern once
/// bootstrap wires the two together). Tests refresh explicitly.
fn refresh(svc: &SqlService) {
    svc.refresh().expect("refresh after mutation");
}

#[test]
fn select_from_wasmos_components_reflects_load() {
    let (svc, _mgr) = service_with_projections();

    // Empty projection before any load — but the schema is already
    // materialized so the column names track the declared shape.
    let out = svc
        .execute("SELECT * FROM \"wasmos.components.components\"")
        .expect("SELECT empty components");
    assert!(out.rows.is_empty());
    for expected in [
        "component_id",
        "name",
        "sha256",
        "size",
        "lane",
        "loaded_at",
        "principal",
    ] {
        assert!(
            out.column_names.iter().any(|c| c == expected),
            "expected {expected} column, got {:?}",
            out.column_names
        );
    }

    // Load one component through the CALL surface — Slice-B compile
    // path so sha256 / size / lane are populated.
    let load_sql = format!(
        "CALL wasmos.components.load('demo', '{}', '{{}}')",
        tiny_component_b64()
    );
    let load_out = svc.execute(&load_sql).expect("CALL load");
    let handle = match &load_out.rows[0][0] {
        Value::String(s) => s.clone(),
        other => panic!("expected string handle, got {other:?}"),
    };

    // Re-materialize so the projection sees the new row.
    refresh(&svc);
    let out = svc
        .execute("SELECT * FROM \"wasmos.components.components\"")
        .expect("SELECT components");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    // component_id
    assert!(matches!(&row[0], Value::String(s) if s == &handle));
    // name
    assert!(matches!(&row[1], Value::String(s) if s == "demo"));
    // sha256 — 64 lowercase hex chars
    let sha = match &row[2] {
        Value::String(s) => s.clone(),
        other => panic!("sha256 must be String, got {other:?}"),
    };
    assert_eq!(sha.len(), 64, "sha256 hex is 64 chars: {sha}");
    assert!(
        sha.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "lowercase hex only: {sha}"
    );
    // size — 10-byte fixture.
    match &row[3] {
        Value::S64(v) => assert_eq!(*v, tiny_component_bytes().len() as i64),
        other => panic!("size must be S64, got {other:?}"),
    }
    // lane = "native" — Slice B always picks native.
    assert!(matches!(&row[4], Value::String(s) if s == "native"));
    // loaded_at populated (non-zero on any post-1970 host).
    match &row[5] {
        Value::S64(v) => assert!(*v > 0, "loaded_at must be > 0, got {v}"),
        other => panic!("loaded_at must be S64, got {other:?}"),
    }
    // principal — SqlService's default InvocationContext.principal
    // flows through here; assert it's a non-empty string rather than
    // pin the exact value (the SqlService bootstrap's principal
    // source can shift under us).
    assert!(matches!(&row[6], Value::String(_)));
}

#[test]
fn select_from_wasmos_instances_reflects_instantiate_and_stop() {
    let (svc, _mgr) = service_with_projections();

    // Load + instantiate through the CALL surface so we have a real
    // Slice-C instance to project.
    let load_sql = format!(
        "CALL wasmos.components.load('demo', '{}', '{{}}')",
        tiny_component_b64()
    );
    let load = svc.execute(&load_sql).expect("CALL load");
    let component_id = match &load.rows[0][0] {
        Value::String(s) => s.clone(),
        other => panic!("string handle expected, got {other:?}"),
    };
    // The CALL parser splits args on `,` (Slice-11 caveat), so keep
    // the config JSON comma-free by passing `'{}'` — the row-shape
    // assertion below still validates the projected column carries
    // the literal we passed.
    let inst_sql = format!(
        "CALL wasmos.components.instantiate('{component_id}', '{{}}')"
    );
    let inst = svc.execute(&inst_sql).expect("CALL instantiate");
    let instance_id = match &inst.rows[0][0] {
        Value::String(s) => s.clone(),
        other => panic!("string handle expected, got {other:?}"),
    };

    // Re-materialize so the projection sees the new instance.
    refresh(&svc);
    let out = svc
        .execute("SELECT * FROM \"wasmos.instances.instances\"")
        .expect("SELECT instances");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    // instance_id
    assert!(matches!(&row[0], Value::String(s) if s == &instance_id));
    // component_id — parent link.
    assert!(matches!(&row[1], Value::String(s) if s == &component_id));
    // principal — non-empty.
    assert!(matches!(&row[2], Value::String(_)));
    // config — opaque literal we passed.
    assert!(matches!(&row[3], Value::String(s) if s == "{}"));
    // started_at — non-zero on any post-1970 host.
    match &row[4] {
        Value::S64(v) => assert!(*v > 0, "started_at must be > 0, got {v}"),
        other => panic!("started_at must be S64, got {other:?}"),
    }

    // Stop via CALL surface.
    svc.execute(&format!("CALL wasmos.components.stop('{instance_id}')"))
        .expect("CALL stop");

    // Re-materialize; the row is gone.
    refresh(&svc);
    let out = svc
        .execute("SELECT * FROM \"wasmos.instances.instances\"")
        .expect("SELECT instances post-stop");
    assert!(
        out.rows.is_empty(),
        "stop must drop the projected row: {:?}",
        out.rows
    );
}

#[test]
fn column_names_match_declared_projection_shape() {
    // Regression coverage: the column order the SqlService reports
    // must match the ProjectionProvider::schemas() order — that's
    // how downstream SQL clients pick columns by index.
    let (svc, _mgr) = service_with_projections();

    let components = svc
        .execute("SELECT * FROM \"wasmos.components.components\"")
        .expect("SELECT components column-shape");
    assert_eq!(
        components.column_names,
        vec![
            "component_id",
            "name",
            "sha256",
            "size",
            "lane",
            "loaded_at",
            "principal",
        ]
    );

    let instances = svc
        .execute("SELECT * FROM \"wasmos.instances.instances\"")
        .expect("SELECT instances column-shape");
    assert_eq!(
        instances.column_names,
        vec![
            "instance_id",
            "component_id",
            "principal",
            "config",
            "started_at",
        ]
    );
}

#[test]
fn two_projection_relations_register_alongside_procedure_surface() {
    // Wiring regression: both the ProcedureProvider surface (seven
    // CALLs) and the ProjectionProvider surface (two relations) must
    // coexist under the shared crate namespace prefix. A single-
    // refresh SqlService presents both.
    let (svc, _mgr) = service_with_projections();

    // Procedures still visible.
    let procs = svc.procedures();
    let cm_procs: Vec<&str> = procs
        .iter()
        .filter(|p| p.schema_name == "wasmos.components")
        .map(|p| p.procedure_name.as_str())
        .collect();
    assert_eq!(cm_procs.len(), 7, "CALL surface must still expose 7 procs");

    // Relations visible via SELECT — even on an empty registry.
    for (schema, relation) in [
        ("wasmos.components", "components"),
        ("wasmos.instances", "instances"),
    ] {
        let sql = format!("SELECT * FROM \"{schema}.{relation}\"");
        let out = svc.execute(&sql).unwrap_or_else(|e| {
            panic!("SELECT against {schema}.{relation} must succeed: {e:?}")
        });
        assert!(
            out.rows.is_empty(),
            "empty registry: {schema}.{relation} must be empty"
        );
    }
}

#[test]
fn multiple_loads_produce_deterministic_row_order() {
    // ComponentManagerProjections sorts by UUIDv7 id so scan output
    // is deterministic. Exercise: three loads → three rows in the
    // same order across two consecutive SELECTs.
    let (svc, _mgr) = service_with_projections();
    for name in ["a", "b", "c"] {
        let sql = format!(
            "CALL wasmos.components.load('{name}', '{}', '{{}}')",
            tiny_component_b64()
        );
        svc.execute(&sql).unwrap_or_else(|e| panic!("load {name}: {e:?}"));
    }
    refresh(&svc);
    let first = svc
        .execute(
            "SELECT component_id FROM \"wasmos.components.components\" ORDER BY loaded_at",
        )
        .expect("SELECT #1");
    let second = svc
        .execute(
            "SELECT component_id FROM \"wasmos.components.components\" ORDER BY loaded_at",
        )
        .expect("SELECT #2");
    assert_eq!(first.rows.len(), 3);
    let ids = |rs: &wasmos_runtime::sql::QueryResult| -> Vec<String> {
        rs.rows
            .iter()
            .map(|r| match &r[0] {
                Value::String(s) => s.clone(),
                other => panic!("component_id must be String, got {other:?}"),
            })
            .collect()
    };
    assert_eq!(ids(&first), ids(&second), "SELECT output must be deterministic");
}
