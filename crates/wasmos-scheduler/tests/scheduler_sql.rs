//! Integration test — drive the scheduler's eight procedures
//! through a live `wasmos_runtime::sql::SqlService` `CALL` pipeline.
//!
//! Slice-S1 goals:
//!
//! 1. **Registration path works.** Constructing an
//!    [`InMemoryStore`], wrapping it in a [`SchedulerEngine`],
//!    upcasting via `wasmos_scheduler::install`, and handing to
//!    `SqlService::register_procedure_provider` is enough for
//!    `svc.procedures()` to enumerate the eight `wasmos.scheduler.*`
//!    entries alongside the intrinsic `wasmos.system.refresh`.
//! 2. **CALL surface reaches the provider end-to-end.** A
//!    `CALL wasmos.scheduler.list()` returns an empty row set on a
//!    fresh store.
//! 3. **State mutation is visible on next read.** A
//!    `CALL wasmos.scheduler.schedule(...)` returns a fabricated
//!    UUIDv7 id, and a subsequent `CALL wasmos.scheduler.list()`
//!    shows one row containing that id.
//! 4. **State transitions round-trip.** `pause` / `resume` / `cancel`
//!    all reach the store; the JobState changes are visible via
//!    `describe`.
//! 5. **`trigger-now` returns the ADR-0013 workflow-id shape
//!    (`sched:{uuid}`).**
//!
//! The test drives `SqlService::execute(...)` — the same entry point
//! `wasmos-runtime` embedders (and the future WIT-bindgen provider)
//! use. It deliberately does NOT touch any tokio timer / dispatch
//! task; those land with Slice S2.
//!
//! ## CALL parser limitation
//!
//! The Slice-11 CALL argument parser splits on `,` without honouring
//! string quoting, so trigger JSON with commas (`{"kind":"cron",
//! "value":"..."}`) cannot be passed through `SqlService::execute`
//! yet. This suite uses `{"kind":"once-on-boot"}` for the schedule
//! call — comma-free — and covers the multi-field triggers in the
//! unit tests, which drive `provider.invoke(...)` directly.

use std::sync::Arc;

use wasmos_runtime::sql::SqlService;
use wasmos_scheduler::{install, InMemoryStore, SchedulerEngine, SchedulerStore};

/// Build an `SqlService` with a `SchedulerProcedureProvider`
/// registered under `wasmos.scheduler`. Returns the service and the
/// underlying store so tests can assert on store state directly
/// where the CALL surface is too lossy (e.g. verifying JobState
/// without threading it through the row JSON).
fn service_with_scheduler() -> (SqlService, Arc<dyn SchedulerStore>) {
    let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
    let engine = Arc::new(SchedulerEngine::new(store.clone()));
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(install(engine));
    (svc, store)
}

/// Extract the fabricated job-id string returned by `schedule`. The
/// `SqlService` wraps `ProcedureResult::Rows(vec![Value::String])`
/// into a single-cell result row with the raw `Value::String`
/// preserved (never round-trips through SQLite because it's
/// procedure output, not a SELECT).
fn schedule_job(svc: &SqlService, name: &str) -> String {
    let call = format!(
        "CALL wasmos.scheduler.schedule('{name}', 'wasmos.system.refresh', '[]', '{{\"kind\":\"once-on-boot\"}}')"
    );
    let out = svc.execute(&call).expect("schedule");
    assert_eq!(out.rows.len(), 1, "schedule returns one scalar row");
    match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("expected string handle, got {other:?}"),
    }
}

#[test]
fn eight_procedures_enumerated_alongside_intrinsics() {
    let (svc, _store) = service_with_scheduler();
    let procs = svc.procedures();

    // wasmos.system.refresh (intrinsic) + 8 scheduler procs.
    let scheduler_procs: Vec<String> = procs
        .iter()
        .filter(|p| p.schema_name == "wasmos.scheduler")
        .map(|p| p.procedure_name.clone())
        .collect();
    assert_eq!(scheduler_procs.len(), 8, "got: {scheduler_procs:?}");
    for expected in [
        "schedule",
        "cancel",
        "pause",
        "resume",
        "trigger-now",
        "list",
        "describe",
        "purge-history",
    ] {
        assert!(
            scheduler_procs.iter().any(|n| n == expected),
            "missing procedure: {expected} in {scheduler_procs:?}"
        );
    }
    // Intrinsic still there.
    assert!(procs
        .iter()
        .any(|p| p.schema_name == "wasmos.system" && p.procedure_name == "refresh"));
}

#[test]
fn required_capabilities_use_adr_0012_grammar() {
    let (svc, _store) = service_with_scheduler();
    let procs = svc.procedures();
    let cap = |name: &str| -> String {
        procs
            .iter()
            .find(|p| p.schema_name == "wasmos.scheduler" && p.procedure_name == name)
            .unwrap_or_else(|| panic!("procedure not found: {name}"))
            .required_capability
            .clone()
    };
    // Admin cap on every mutating CALL.
    for admin in [
        "schedule",
        "cancel",
        "pause",
        "resume",
        "trigger-now",
        "purge-history",
    ] {
        assert_eq!(
            cap(admin),
            "wasmos:scheduler/admin",
            "{admin} should be gated by admin cap"
        );
    }
    // Read cap on read-only CALLs.
    assert_eq!(cap("list"), "wasmos:scheduler/read");
    assert_eq!(cap("describe"), "wasmos:scheduler/read");
}

#[test]
fn call_list_on_fresh_store_returns_empty() {
    let (svc, _store) = service_with_scheduler();
    let out = svc
        .execute("CALL wasmos.scheduler.list()")
        .expect("CALL list");
    // ProcedureResult::Rows(vec![]) surfaces as an empty rows list
    // with the single-column shape sql.rs uses.
    assert!(out.rows.is_empty(), "empty store -> empty list");
}

#[test]
fn call_schedule_then_list_sees_fabricated_handle() {
    let (svc, _store) = service_with_scheduler();
    let handle = schedule_job(&svc, "nightly-refresh");

    // UUIDv7 sanity.
    let uuid = uuid::Uuid::parse_str(&handle).expect("uuid parses");
    assert_eq!(uuid.get_version_num(), 7);

    // A subsequent list must see the row.
    let out = svc
        .execute("CALL wasmos.scheduler.list()")
        .expect("CALL list post-schedule");
    assert_eq!(out.rows.len(), 1);
    let row_json = match &out.rows[0][0] {
        // `list` emits rows as `Value::Json`; the fallback string
        // arm exists so a future serializer change surfaces here
        // rather than silently panicking.
        wasmos_runtime::projections::Value::String(s)
        | wasmos_runtime::projections::Value::Json(s) => s.clone(),
        other => panic!("expected string/json row, got {other:?}"),
    };
    assert!(
        row_json.contains(&handle),
        "list row must reference fabricated handle {handle}: {row_json}"
    );
    assert!(
        row_json.contains(r#""name":"nightly-refresh""#),
        "list row must include the schedule name: {row_json}"
    );
    assert!(
        row_json.contains(r#""state":"scheduled""#),
        "fresh row must be in Scheduled state: {row_json}"
    );
}

#[test]
fn call_describe_returns_the_job_row() {
    let (svc, _store) = service_with_scheduler();
    let handle = schedule_job(&svc, "describe-me");
    let out = svc
        .execute(&format!("CALL wasmos.scheduler.describe('{handle}')"))
        .expect("describe");
    // Slice S1: exactly one row (the job definition; firings
    // history is empty until Slice S2 arms triggers).
    assert_eq!(out.rows.len(), 1);
    let row_json = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s)
        | wasmos_runtime::projections::Value::Json(s) => s.clone(),
        other => panic!("expected json row, got {other:?}"),
    };
    assert!(row_json.contains(&handle));
    assert!(row_json.contains(r#""name":"describe-me""#));
}

#[test]
fn call_pause_and_resume_and_cancel_transition_state() {
    let (svc, store) = service_with_scheduler();
    let handle = schedule_job(&svc, "cycle");
    let id = uuid::Uuid::parse_str(&handle).unwrap();

    // pause
    svc.execute(&format!("CALL wasmos.scheduler.pause('{handle}')"))
        .expect("pause");
    let paused = store.get_job(id).unwrap();
    assert_eq!(paused.state, wasmos_scheduler::JobState::Paused);

    // resume
    svc.execute(&format!("CALL wasmos.scheduler.resume('{handle}')"))
        .expect("resume");
    let resumed = store.get_job(id).unwrap();
    assert_eq!(resumed.state, wasmos_scheduler::JobState::Scheduled);

    // cancel
    svc.execute(&format!("CALL wasmos.scheduler.cancel('{handle}')"))
        .expect("cancel");
    let cancelled = store.get_job(id).unwrap();
    assert_eq!(cancelled.state, wasmos_scheduler::JobState::Cancelled);
}

#[test]
fn call_trigger_now_returns_prefixed_workflow_id_column() {
    let (svc, _store) = service_with_scheduler();
    let handle = schedule_job(&svc, "wf");
    let out = svc
        .execute(&format!(
            "CALL wasmos.scheduler.trigger-now('{handle}')"
        ))
        .expect("trigger-now");
    // ProcedureResult::WorkflowId surfaces as a single-row single-
    // column result named "workflow_id" per
    // procedure_result_to_query_result.
    assert_eq!(out.column_names, vec!["workflow_id"]);
    assert_eq!(out.rows.len(), 1);
    let wf = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("string workflow id expected, got {other:?}"),
    };
    assert!(
        wf.starts_with("sched:"),
        "workflow id must carry the scheduler namespace prefix: {wf}"
    );
    let tail = wf.strip_prefix("sched:").unwrap();
    let firing = uuid::Uuid::parse_str(tail).expect("firing uuid parses");
    assert_eq!(firing.get_version_num(), 7);
}

#[test]
fn call_purge_history_returns_zero_scalar() {
    let (svc, _store) = service_with_scheduler();
    let handle = schedule_job(&svc, "p");
    let out = svc
        .execute(&format!(
            "CALL wasmos.scheduler.purge-history('{handle}', 'PT1H')"
        ))
        .expect("purge-history");
    // Slice S1 has no firings; the scalar count is always 0.
    assert_eq!(out.rows.len(), 1);
    let cell = &out.rows[0][0];
    match cell {
        wasmos_runtime::projections::Value::S64(n) => assert_eq!(*n, 0),
        other => panic!("expected S64(0) scalar, got {other:?}"),
    }
}

#[test]
fn call_unknown_scheduler_procedure_returns_not_found() {
    let (svc, _store) = service_with_scheduler();
    let err = svc
        .execute("CALL wasmos.scheduler.nope()")
        .expect_err("unknown must not-found");
    // SqlService::execute_call wraps ProcedureError::NotFound as
    // SqlError::NotFound with the FQN preserved in the payload.
    assert!(
        matches!(err, wasmos_runtime::sql::SqlError::NotFound(_)),
        "got {err:?}"
    );
}
