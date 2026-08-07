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
//! ## CALL parser
//!
//! Slice-12 rewrote the CALL argument parser to honour SQL single-
//! quoted string literals (with `''` for embedded quotes), so trigger
//! JSON that carries commas — e.g. `{"kind":"cron","value":"..."}` —
//! now round-trips through `SqlService::execute` unchanged. The
//! once-on-boot helper below stays because the S1 tests rely on its
//! deterministic no-fire semantics, and
//! `trigger_now_fires_via_dispatcher_and_records_firing` exercises
//! the multi-field cron shape end-to-end via CALL.

use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use wasmos_runtime::sql::SqlService;
use wasmos_scheduler::{
    install, Firing, InMemoryStore, SchedulerEngine, SchedulerStore,
};
use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureError, ProcedureResult,
};
use wasmos_sql_types::Value;

/// Build an `SqlService` with a `SchedulerProcedureProvider`
/// registered under `wasmos.scheduler`. Returns the service and the
/// underlying store so tests can assert on store state directly
/// where the CALL surface is too lossy (e.g. verifying JobState
/// without threading it through the row JSON).
///
/// **Metadata-only** — no tokio driver is spawned. Tests that need
/// the S2 firing path use [`service_with_driver`] instead. The
/// metadata-only shape keeps the S1 tests (`list`, `schedule`,
/// `pause`/`resume`/`cancel`, `describe`, `purge-history`)
/// deterministic even for once-on-boot triggers, which would
/// otherwise fire immediately under a live driver and transition to
/// Completed mid-test.
fn service_with_scheduler() -> (SqlService, Arc<dyn SchedulerStore>) {
    let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
    let engine = Arc::new(SchedulerEngine::new(store.clone()));
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(install(engine));
    (svc, store)
}

/// Test-only [`ProcedureDispatcher`] that captures every dispatch
/// call. Distinct from the metadata-only path — this is what the
/// `trigger-now` + driver-task tests hand to
/// [`SchedulerEngine::spawn`] to observe firings.
#[derive(Debug, Default)]
struct CapturingDispatcher {
    calls: StdMutex<Vec<(String, String, Vec<Value>)>>,
}
impl CapturingDispatcher {
    fn calls(&self) -> Vec<(String, String, Vec<Value>)> {
        self.calls.lock().unwrap().clone()
    }
}
impl ProcedureDispatcher for CapturingDispatcher {
    fn dispatch(
        &self,
        schema: &str,
        procedure: &str,
        arguments: &[Value],
        _context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        self.calls.lock().unwrap().push((
            schema.into(),
            procedure.into(),
            arguments.to_vec(),
        ));
        Ok(ProcedureResult::Void)
    }
}

/// Build an `SqlService` with a **live** scheduler driver spawned on
/// the current tokio runtime, plus a [`CapturingDispatcher`] the
/// caller can assert against. Used by Slice-S2 firing-path tests.
fn service_with_driver() -> (
    SqlService,
    Arc<dyn SchedulerStore>,
    Arc<CapturingDispatcher>,
    SchedulerEngine,
) {
    let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
    let dispatcher: Arc<CapturingDispatcher> = Arc::new(CapturingDispatcher::default());
    let engine = SchedulerEngine::spawn(
        tokio::runtime::Handle::current(),
        store.clone(),
        Arc::clone(&dispatcher) as Arc<dyn ProcedureDispatcher>,
    );
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(install(Arc::new(engine.clone())));
    (svc, store, dispatcher, engine)
}

/// Poll `f` every 10ms up to 3s. Returns the closure's `Some(_)`
/// when it lands; panics on timeout. Used to synchronise on the
/// off-thread dispatch task the driver spawns.
async fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(
            tokio::time::Instant::now() <= deadline,
            "wait_for: timed out"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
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

/// Slice-S2: trigger-now under a live driver actually dispatches
/// through the `ProcedureDispatcher` and records a firing on the
/// job.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trigger_now_fires_via_dispatcher_and_records_firing() {
    let (svc, _store, dispatcher, engine) = service_with_driver();
    // Schedule under a cron trigger so the driver's timer path does
    // NOT fire it — this test only exercises the trigger-now path.
    // Slice-12 upgrade: the schedule step now routes through CALL,
    // proving the parser handles a multi-field cron trigger JSON
    // envelope end-to-end (Slice-11 had to bypass with a direct
    // `store.put_job` because the parser split on the comma between
    // `"kind"` and `"value"`).
    let out = svc
        .execute(
            "CALL wasmos.scheduler.schedule('trigger-me', 'test.echo', '[\"hi\", 1]', '{\"kind\":\"cron\",\"value\":\"* * * * *\"}')",
        )
        .expect("CALL schedule with cron trigger");
    let handle_str = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("string handle expected, got {other:?}"),
    };
    let id = uuid::Uuid::parse_str(&handle_str).expect("uuid parses");

    // CALL trigger-now through the SQL surface — the sync provider
    // bridge exercises `block_in_place` internally to park the
    // worker while the driver task services the FireNow command.
    // `#[tokio::test(flavor = "multi_thread")]` gives us the
    // multi-thread flavor `block_in_place` requires.
    let out = svc
        .execute(&format!(
            "CALL wasmos.scheduler.trigger-now('{handle_str}')"
        ))
        .expect("trigger-now");
    // Result shape: single "workflow_id" column, one row.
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

    // Wait for the off-thread dispatch task to record the firing.
    let calls = wait_for(|| {
        let c = dispatcher.calls();
        if c.is_empty() { None } else { Some(c) }
    })
    .await;
    assert_eq!(calls.len(), 1, "dispatcher must be called once");
    assert_eq!(calls[0].0, "test", "target schema");
    assert_eq!(calls[0].1, "echo", "target procedure");
    // Argument decode: `["hi", 1]` → String, S64
    assert!(matches!(&calls[0].2[0], Value::String(s) if s == "hi"));
    assert!(matches!(&calls[0].2[1], Value::S64(1)));

    // The firing must show up in `describe`.
    // Expect at least 2 rows once the firing lands: the job def +
    // the one firing row. Race-tolerant: poll until the append
    // lands (dispatch runs off-thread).
    let (job_row, firing_row) = wait_for(|| {
        let out = svc
            .execute(&format!("CALL wasmos.scheduler.describe('{id}')"))
            .ok()?;
        if out.rows.len() < 2 {
            return None;
        }
        let job_row = match &out.rows[0][0] {
            wasmos_runtime::projections::Value::String(s)
            | wasmos_runtime::projections::Value::Json(s) => s.clone(),
            _ => return None,
        };
        let firing_row = match &out.rows[1][0] {
            wasmos_runtime::projections::Value::String(s)
            | wasmos_runtime::projections::Value::Json(s) => s.clone(),
            _ => return None,
        };
        Some((job_row, firing_row))
    })
    .await;
    assert!(
        job_row.contains(&id.to_string()),
        "job row must reference id: {job_row}"
    );
    assert!(
        firing_row.contains(&wf),
        "firing row must reference the returned workflow id {wf}: {firing_row}"
    );
    assert!(
        firing_row.contains(r#""result_summary":"ok:void""#),
        "firing row must carry the ok summary: {firing_row}"
    );

    engine.shutdown(Duration::from_secs(2)).unwrap();
}

/// Slice-S2: an `at`-trigger job wired to fire imminently is
/// dispatched by the driver's timer path without the caller having
/// to invoke `trigger-now`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_with_at_trigger_fires_at_time_via_driver_task() {
    let (svc, store, dispatcher, engine) = service_with_driver();
    let _ = svc; // driver-task test doesn't need the CALL surface

    // now + 1 second. Job::new uses created_at = 0 by default when
    // the caller does not pass wall-clock ns; we DO pass an
    // explicit created_at so `After` semantics stay deterministic.
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let id = uuid::Uuid::now_v7();
    let job = wasmos_scheduler::Job::new(
        id,
        "at-timer".into(),
        "test.timer".into(),
        "[]".into(),
        wasmos_scheduler::Trigger::At(now_unix + 1),
        now_unix * 1_000_000_000,
    );
    store.put_job(job).unwrap();
    // Notify the driver so it arms the timer without waiting for
    // the next rebuild-heap tick (which currently only fires on
    // startup or explicit register).
    engine.notify_and_wait(id).expect("notify");

    // Wait up to 3s for the driver's timer to trip and the
    // dispatched task to complete.
    let calls = wait_for(|| {
        let c = dispatcher.calls();
        if c.is_empty() { None } else { Some(c) }
    })
    .await;
    assert_eq!(calls.len(), 1, "driver must fire the at-trigger once");
    assert_eq!(calls[0].0, "test");
    assert_eq!(calls[0].1, "timer");

    // The firing must be recorded on the job.
    let firings: Vec<Firing> = wait_for(|| {
        let f = store.list_firings(id).unwrap();
        if f.is_empty() { None } else { Some(f) }
    })
    .await;
    assert_eq!(firings.len(), 1);
    assert!(firings[0].workflow_id.starts_with("sched:"));
    assert_eq!(firings[0].result_summary, "ok:void");

    engine.shutdown(Duration::from_secs(2)).unwrap();
}

/// Slice-S2: shutdown drains the driver task and is idempotent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_stops_driver_task() {
    let (_svc, _store, _dispatcher, engine) = service_with_driver();
    engine.shutdown(Duration::from_secs(2)).unwrap();
    // A second shutdown is a no-op (Ok).
    engine.shutdown(Duration::from_secs(1)).unwrap();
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
