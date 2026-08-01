//! Integration test — drive the component manager's seven
//! procedures through a live `wasmos_runtime::sql::SqlService`
//! `CALL` pipeline.
//!
//! Slice-A goals:
//!
//! 1. **Registration path works.** Constructing a
//!    [`ComponentManager`], upcasting it via
//!    `wasmos_component_manager::install`, and handing it to
//!    `SqlService::register_procedure_provider` is enough for
//!    `svc.procedures()` to enumerate the seven `wasmos.components.*`
//!    entries alongside the intrinsic `wasmos.system.refresh`.
//! 2. **CALL surface reaches the provider end-to-end.** A
//!    `CALL wasmos.components.list()` returns an empty row set on a
//!    fresh registry.
//! 3. **State mutation is visible on next read.** A
//!    `CALL wasmos.components.load('name', '{}', '{}')` returns a
//!    fabricated UUIDv7 id, and a subsequent
//!    `CALL wasmos.components.list()` shows one row containing that
//!    id.
//!
//! The test drives `SqlService::execute(...)` — the same entry point
//! `wasmos-runtime` embedders (and the future WIT-bindgen provider)
//! use. It deliberately does NOT touch `wasmtime` or `wasm-cm`;
//! Slice B onward exercises those.

use std::sync::Arc;

use wasmos_component_manager::{install, ComponentManager};
use wasmos_runtime::sql::SqlService;

/// Build an `SqlService` with a `ComponentManager` provider
/// registered under `wasmos.components`.
fn service_with_component_manager() -> (SqlService, Arc<ComponentManager>) {
    let manager = Arc::new(ComponentManager::default());
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(install(manager.clone()));
    (svc, manager)
}

#[test]
fn seven_procedures_enumerated_alongside_intrinsics() {
    let (svc, _mgr) = service_with_component_manager();
    let procs = svc.procedures();

    // wasmos.system.refresh (intrinsic) + 7 component-manager procs.
    let component_procs: Vec<String> = procs
        .iter()
        .filter(|p| p.schema_name == "wasmos.components")
        .map(|p| p.procedure_name.clone())
        .collect();
    assert_eq!(component_procs.len(), 7, "got: {component_procs:?}");
    for expected in [
        "list",
        "load",
        "unload",
        "instantiate",
        "instances",
        "stop",
        "start",
    ] {
        assert!(
            component_procs.iter().any(|n| n == expected),
            "missing procedure: {expected} in {component_procs:?}"
        );
    }
    // Intrinsic still there.
    assert!(procs
        .iter()
        .any(|p| p.schema_name == "wasmos.system" && p.procedure_name == "refresh"));
}

#[test]
fn required_capabilities_use_adr_0012_grammar() {
    let (svc, _mgr) = service_with_component_manager();
    let procs = svc.procedures();
    let cap = |name: &str| -> String {
        procs
            .iter()
            .find(|p| p.schema_name == "wasmos.components" && p.procedure_name == name)
            .unwrap_or_else(|| panic!("procedure not found: {name}"))
            .required_capability
            .clone()
    };
    // All seven caps follow the ADR-0012 grammar
    // `<ns>:<subsystem>/<action>`. `list` and `instances` share the
    // `read` verb per ADR-0010.
    assert_eq!(cap("list"), "wasmos:component-manager/read");
    assert_eq!(cap("instances"), "wasmos:component-manager/read");
    assert_eq!(cap("load"), "wasmos:component-manager/load");
    assert_eq!(cap("unload"), "wasmos:component-manager/unload");
    assert_eq!(cap("instantiate"), "wasmos:component-manager/instantiate");
    assert_eq!(cap("stop"), "wasmos:component-manager/stop");
    assert_eq!(cap("start"), "wasmos:component-manager/start");
}

#[test]
fn call_list_on_fresh_registry_returns_empty() {
    let (svc, _mgr) = service_with_component_manager();
    let out = svc
        .execute("CALL wasmos.components.list()")
        .expect("CALL list");
    // ProcedureResult::Rows(vec![]) surfaces as an empty rows list
    // with the single-column shape sql.rs uses.
    assert!(out.rows.is_empty(), "empty registry → empty list");
}

#[test]
fn call_load_then_list_sees_fabricated_handle() {
    let (svc, _mgr) = service_with_component_manager();

    // Load a fake component. Slice A doesn't crack the envelope,
    // so we pass an empty JSON literal for both source + provenance.
    let out = svc
        .execute(
            "CALL wasmos.components.load('demo', '{}', '{}')",
        )
        .expect("CALL load");
    assert_eq!(out.rows.len(), 1, "load returns one scalar row");
    let cell = &out.rows[0][0];
    // Extract the handle string; sqlite_to_value maps
    // Value::String(...) round-trips as itself, but the SqlService
    // wraps ProcedureResult::Rows into a single "result" column and
    // never materializes to SQLite — so we get back the raw
    // Value::String we produced.
    let handle = match cell {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("expected string handle, got {other:?}"),
    };
    // UUIDv7 sanity: parse + version-7 tag.
    let uuid = uuid::Uuid::parse_str(&handle).expect("uuid parses");
    assert_eq!(uuid.get_version_num(), 7);

    // Second list must contain the row.
    let out = svc
        .execute("CALL wasmos.components.list()")
        .expect("CALL list post-load");
    assert_eq!(out.rows.len(), 1);
    let row_cell = &out.rows[0][0];
    let row_json = match row_cell {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        wasmos_runtime::projections::Value::Json(s) => s.clone(),
        other => panic!("expected string/json row, got {other:?}"),
    };
    assert!(
        row_json.contains(&handle),
        "list row must reference fabricated handle {handle}: {row_json}"
    );
    assert!(
        row_json.contains(r#""name":"demo""#),
        "list row must include the load name: {row_json}"
    );
}

#[test]
fn call_load_then_instantiate_then_instances_shows_row() {
    let (svc, _mgr) = service_with_component_manager();
    let load = svc
        .execute("CALL wasmos.components.load('c1', '{}', '{}')")
        .expect("load");
    let component_id = match &load.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("string handle expected, got {other:?}"),
    };

    // The CALL argument parser accepts single-quoted strings only,
    // so we splice the fabricated id inline.
    let inst_sql = format!(
        "CALL wasmos.components.instantiate('{component_id}', '{{}}')"
    );
    let inst = svc.execute(&inst_sql).expect("instantiate");
    assert_eq!(inst.rows.len(), 1);
    let instance_id = match &inst.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("string handle expected, got {other:?}"),
    };
    let inst_uuid = uuid::Uuid::parse_str(&instance_id).expect("uuid parses");
    assert_eq!(inst_uuid.get_version_num(), 7);

    let listed = svc
        .execute("CALL wasmos.components.instances()")
        .expect("instances");
    assert_eq!(listed.rows.len(), 1);
    let row = match &listed.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        wasmos_runtime::projections::Value::Json(s) => s.clone(),
        other => panic!("string/json expected, got {other:?}"),
    };
    assert!(
        row.contains(&instance_id),
        "instances row must reference instance {instance_id}: {row}"
    );
    assert!(
        row.contains(&component_id),
        "instances row must reference parent component {component_id}: {row}"
    );
}

#[test]
fn call_start_returns_workflow_id_column() {
    let (svc, _mgr) = service_with_component_manager();
    let out = svc
        .execute("CALL wasmos.components.start('boot', '{}', '{}')")
        .expect("start");
    // ProcedureResult::WorkflowId surfaces as a single-row single-
    // column result named "workflow_id" per
    // procedure_result_to_query_result.
    assert_eq!(out.column_names, vec!["workflow_id"]);
    assert_eq!(out.rows.len(), 1);
    let wf = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("string workflow id expected, got {other:?}"),
    };
    let wf_uuid = uuid::Uuid::parse_str(&wf).expect("workflow uuid parses");
    assert_eq!(wf_uuid.get_version_num(), 7);
}

#[test]
fn call_unknown_component_procedure_returns_not_found() {
    let (svc, _mgr) = service_with_component_manager();
    let err = svc
        .execute("CALL wasmos.components.nope()")
        .expect_err("unknown must not-found");
    // SqlService::execute_call wraps ProcedureError::NotFound as
    // SqlError::NotFound with the FQN preserved in the payload.
    assert!(
        matches!(
            err,
            wasmos_runtime::sql::SqlError::NotFound(_)
        ),
        "got {err:?}"
    );
}
