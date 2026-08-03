//! Per-procedure argument decode + dispatch for the Slice-S1
//! scheduler.
//!
//! One entry point ([`dispatch`]) fans out to eight per-CALL
//! handlers. Each handler:
//!
//! 1. Decodes positional arguments from `&[Value]` into typed
//!    parameters. Rejects with [`ProcedureError::InvalidArgument`]
//!    on shape mismatch — arity and per-slot [`Value`] variant are
//!    both checked.
//! 2. Reads / mutates the [`SchedulerStore`] via the shared
//!    [`SchedulerEngine`] handle.
//! 3. Maps [`StoreError`] to [`ProcedureError`] at the boundary so
//!    the SqlService dispatcher only sees the trait-level error
//!    taxonomy.
//!
//! Slice-S1 semantics per procedure:
//!
//! | Procedure | Behaviour |
//! |---|---|
//! | `schedule` | Decode + fabricate UUIDv7 + persist + return scalar `job-id`. |
//! | `cancel` / `pause` / `resume` | Store transition via [`SchedulerStore::transition`]. |
//! | `trigger-now` | **Stub** — return synthetic `sched:{uuid}` workflow-id (no dispatch). |
//! | `list` | Enumerate store; emit one JSON row per job. |
//! | `describe` | Emit exactly one JSON row for the requested job (firings history is empty in S1). |
//! | `purge-history` | Always return count 0 (firings persistence lands S2). |

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wasmos_sql_types::procedures::{InvocationContext, ProcedureError, ProcedureResult};
use wasmos_sql_types::Value;

use crate::engine::SchedulerEngine;
use crate::jobs::{Firing, Job, JobState, Trigger};
use crate::store::StoreError;

/// Prefix the Slice-S1 stub `trigger-now` uses for the fabricated
/// workflow-id, per ADR-0013 §Workflow-id-semantics:
///
/// > returns a `workflow-id` from `trigger-now` that is **an
/// > `operation-id` prefixed with the scheduler's namespace** (e.g.
/// > `sched:{firing-uuid}`)
///
/// Kept as a `pub const` so tests and audit consumers can match
/// the prefix without a stringly-typed sniff.
pub const WORKFLOW_ID_PREFIX: &str = "sched:";

/// Route a CALL to its per-procedure handler. Called from
/// [`crate::provider::SchedulerProcedureProvider::invoke`].
///
/// # Errors
///
/// See individual handlers; propagated verbatim.
pub fn dispatch(
    engine: &Arc<SchedulerEngine>,
    procedure: &str,
    arguments: &[Value],
    context: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    match procedure {
        "schedule" => handle_schedule(engine, arguments, context),
        "cancel" => handle_transition(engine, arguments, JobState::Cancelled),
        "pause" => handle_transition(engine, arguments, JobState::Paused),
        "resume" => handle_transition(engine, arguments, JobState::Scheduled),
        "trigger-now" => handle_trigger_now(engine, arguments),
        "list" => handle_list(engine, arguments),
        "describe" => handle_describe(engine, arguments),
        "purge-history" => handle_purge_history(engine, arguments),
        _ => {
            // Payload-free NotFound per the trait; the SqlService
            // dispatcher wraps this in a `SqlError::NotFound`
            // carrying the FQN `wasmos.scheduler.<procedure>` so
            // audit records preserve the name.
            Err(ProcedureError::NotFound)
        }
    }
}

// ---------------------------------------------------------------------
// schedule — decode + persist + return the fabricated job-id.
// ---------------------------------------------------------------------

fn handle_schedule(
    engine: &Arc<SchedulerEngine>,
    args: &[Value],
    _ctx: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    let (name, target, arguments_json, trigger_json, _idempotency_key) =
        decode_schedule_args(args)?;

    // Trigger envelope validation — Slice S1 must reject malformed
    // envelopes at schedule time so a Slice-S2 firing engine reading
    // the row later never sees an invalid trigger.
    let trigger: Trigger = serde_json::from_str(&trigger_json).map_err(|e| {
        ProcedureError::InvalidArgument(format!(
            "trigger: expected {{\"kind\":..., \"value\":...}} envelope: {e}"
        ))
    })?;
    // Slice-S3: pre-parse cron expressions at schedule time so a
    // malformed cron never lands in the store (and so the driver
    // never has to invalidate a scheduled row on the fly). The
    // parser lives in `crate::cron_parse`; it returns
    // `ProcedureError::InvalidArgument` on any bad expression which
    // propagates as-is here.
    if let Trigger::Cron(expr) = &trigger {
        let _ = crate::cron_parse::parse_cron(expr)?;
    }

    // arguments must be a JSON array (positional argument list per
    // ADR-0013 §Decision). Slice S1 validates shape only; Slice S2
    // decodes to Value list at dispatch time.
    let arguments_value: serde_json::Value =
        serde_json::from_str(&arguments_json).map_err(|e| {
            ProcedureError::InvalidArgument(format!(
                "arguments: expected JSON array: {e}"
            ))
        })?;
    if !arguments_value.is_array() {
        return Err(ProcedureError::InvalidArgument(
            "arguments: expected JSON array (positional argument list)".into(),
        ));
    }

    let job_id = Uuid::now_v7();
    let job = Job::new(
        job_id,
        name,
        target,
        arguments_json,
        trigger,
        wall_clock_ns(),
    );
    engine.store().put_job(job).map_err(store_err)?;
    // If the async driver is running, notify it so a fresh At /
    // After / OnceOnBoot trigger arms without waiting for the next
    // driver tick. Fire-and-return — a metadata-only engine (Slice
    // S1 shape) simply has no driver, and the persisted job still
    // survives.
    engine.notify_job_registered(job_id);
    Ok(ProcedureResult::Rows(vec![Value::String(job_id.to_string())]))
}

// ---------------------------------------------------------------------
// cancel / pause / resume — parametrised over the target state.
// ---------------------------------------------------------------------

fn handle_transition(
    engine: &Arc<SchedulerEngine>,
    args: &[Value],
    target: JobState,
) -> Result<ProcedureResult, ProcedureError> {
    let id = decode_single_uuid(args, "job_id")?;
    engine.store().transition(id, target).map_err(store_err)?;
    Ok(ProcedureResult::Void)
}

// ---------------------------------------------------------------------
// trigger-now — Slice-S2 real firing path.
//
// When the engine has a driver (spawned via `SchedulerEngine::spawn`)
// this sends `Command::FireNow` through the mpsc bridge and blocks
// on the oneshot reply. The driver looks up the job, mints a
// `sched:{uuid}` workflow-id, spawns the dispatched CALL on the
// runtime, and replies with the workflow-id. The dispatched CALL
// records its own firing on the job before completing.
//
// When the engine has no driver (`SchedulerEngine::new` — metadata
// -only mode used by store-focused unit tests) the bridge returns
// `Internal("scheduler engine not spawned")`. Real production use
// goes through `spawn` and always has a driver.
// ---------------------------------------------------------------------

fn handle_trigger_now(
    engine: &Arc<SchedulerEngine>,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    let id = decode_single_uuid(args, "job_id")?;
    // Fast-path bounds-check the job exists so a missing id
    // NotFounds before the driver round-trip. The driver also
    // checks — the double-check is defence-in-depth against the
    // driver dropping between check and dispatch.
    let _ = engine.store().get_job(id).map_err(store_err)?;
    let workflow_id = engine.trigger_now(id)?;
    Ok(ProcedureResult::WorkflowId(workflow_id))
}

// ---------------------------------------------------------------------
// list — table of job rows, one JSON per row.
// ---------------------------------------------------------------------

fn handle_list(
    engine: &Arc<SchedulerEngine>,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    // `filter` is Slice-S1 permitted-but-ignored — the ADR-0013
    // definition marks it optional (`filter: policy-json?`). Slice
    // S4 wires the actual filter-JSON evaluation. Reject only shape
    // errors, not presence: accept zero args, an explicit NULL, or
    // a single string-shaped policy-JSON cell (either variant).
    match args {
        [] | [Value::Null | Value::String(_) | Value::Json(_)] => {}
        _ => {
            return Err(ProcedureError::InvalidArgument(format!(
                "list(): expected 0 or 1 argument (filter: policy-json?), got {}",
                args.len()
            )));
        }
    }
    let jobs = engine.store().list_jobs().map_err(store_err)?;
    let rows: Vec<Value> = jobs.iter().map(|j| Value::Json(job_row_json(j))).collect();
    Ok(ProcedureResult::Rows(rows))
}

// ---------------------------------------------------------------------
// describe — 1 job row + N firing rows (N == 0 in Slice S1).
// ---------------------------------------------------------------------

fn handle_describe(
    engine: &Arc<SchedulerEngine>,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    let id = decode_single_uuid(args, "job_id")?;
    let job = engine.store().get_job(id).map_err(store_err)?;
    // ADR-0013 §Procedure-surface: `describe` returns "1 row of
    // definition + N rows of firings history". Slice S2 populates
    // the firings history from the job's live `firings` vec so a
    // caller who called `trigger-now` above (or whose At/After
    // trigger already fired) sees the terminal outcome inline.
    let mut rows = Vec::with_capacity(1 + job.firings.len());
    rows.push(Value::Json(job_row_json(&job)));
    for firing in &job.firings {
        rows.push(Value::Json(firing_row_json(firing)));
    }
    Ok(ProcedureResult::Rows(rows))
}

// ---------------------------------------------------------------------
// purge-history — Slice S1 has no firings, so always returns 0.
// ---------------------------------------------------------------------

fn handle_purge_history(
    engine: &Arc<SchedulerEngine>,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    let (id, _older_than) = decode_purge_args(args)?;
    // Even in Slice S1, referential integrity: reject
    // `purge-history` for a job that does not exist. Slice-S2
    // firing-history compaction would iterate the
    // `sched/firing/{uuid}/*` prefix — the equivalent lookup here
    // is `get_job` first.
    let _job = engine.store().get_job(id).map_err(store_err)?;
    Ok(ProcedureResult::Rows(vec![Value::S64(0)]))
}

// ---------------------------------------------------------------------
// Argument decode helpers.
// ---------------------------------------------------------------------

fn decode_schedule_args(
    args: &[Value],
) -> Result<(String, String, String, String, Option<String>), ProcedureError> {
    // ADR-0013 §Procedure-surface: 4 required + 1 optional.
    let (required, optional) = match args.len() {
        4 => (&args[0..4], None),
        5 => (&args[0..4], Some(&args[4])),
        n => {
            return Err(ProcedureError::InvalidArgument(format!(
                "schedule(): expected 4 or 5 arguments (name, target, arguments, trigger[, idempotency_key]), got {n}"
            )));
        }
    };
    let name = string_arg(&required[0], "name")?;
    let target = string_arg(&required[1], "target")?;
    let arguments_json = string_arg(&required[2], "arguments")?;
    let trigger_json = string_arg(&required[3], "trigger")?;
    let idempotency_key = match optional {
        None | Some(Value::Null) => None,
        Some(v) => Some(string_arg(v, "idempotency_key")?),
    };
    Ok((name, target, arguments_json, trigger_json, idempotency_key))
}

fn decode_purge_args(args: &[Value]) -> Result<(Uuid, String), ProcedureError> {
    if args.len() != 2 {
        return Err(ProcedureError::InvalidArgument(format!(
            "purge-history(): expected 2 arguments (job_id, older_than), got {}",
            args.len()
        )));
    }
    let id = value_to_uuid(&args[0], "job_id")?;
    let older_than = string_arg(&args[1], "older_than")?;
    Ok((id, older_than))
}

fn decode_single_uuid(args: &[Value], name: &'static str) -> Result<Uuid, ProcedureError> {
    if args.len() != 1 {
        return Err(ProcedureError::InvalidArgument(format!(
            "expected 1 argument ({name}), got {}",
            args.len()
        )));
    }
    value_to_uuid(&args[0], name)
}

fn string_arg(v: &Value, name: &str) -> Result<String, ProcedureError> {
    match v {
        // JSON-cell arms accept the raw string body verbatim — the
        // scheduler's stringly-typed `arguments` / `trigger` params
        // are policy-JSON envelopes carried in either `String` or
        // `Json` cells depending on which CALL parser produced them.
        Value::String(s) | Value::Json(s) => Ok(s.clone()),
        other => Err(ProcedureError::InvalidArgument(format!(
            "{name}: expected string, got {other:?}"
        ))),
    }
}

fn value_to_uuid(v: &Value, name: &str) -> Result<Uuid, ProcedureError> {
    let s = match v {
        Value::String(s) => s.as_str(),
        other => {
            return Err(ProcedureError::InvalidArgument(format!(
                "{name}: expected uuid string, got {other:?}"
            )));
        }
    };
    Uuid::parse_str(s)
        .map_err(|e| ProcedureError::InvalidArgument(format!("{name}: bad uuid: {e}")))
}

// ---------------------------------------------------------------------
// Row serialization.
// ---------------------------------------------------------------------

/// Row shape published by `list()` / `describe()`. Matches the
/// ADR-0013 §Procedure-surface `list` column list (`job_id, name,
/// target, next_fire, state, last_op`) with Slice-S1 stubs for the
/// fields the firing engine will populate later.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct JobRow<'a> {
    job_id: String,
    name: &'a str,
    target: &'a str,
    /// Serde-tagged copy of the [`Trigger`] the job carries.
    /// Slice-S1 exposes this rather than a computed `next_fire`
    /// because Slice-S1 has no timer — a `next_fire` field would
    /// be a lie until Slice S2 arms triggers.
    trigger: Trigger,
    state: JobState,
    created_at: u64,
    last_firing_at: Option<u64>,
}

fn job_row_json(job: &Job) -> String {
    let row = JobRow {
        job_id: job.id.to_string(),
        name: &job.name,
        target: &job.target,
        trigger: job.trigger.clone(),
        state: job.state,
        created_at: job.created_at,
        last_firing_at: job.last_firing_at,
    };
    // serde_json::to_string over this struct only fails on non-
    // string map keys / non-finite floats — this struct has
    // neither, so the fallback is defence-in-depth: never panic a
    // `list()` / `describe()` call.
    serde_json::to_string(&row).unwrap_or_else(|_| "{}".into())
}

/// One firing row shape published by `describe()`. Kept in sync
/// with [`Firing`] but distinct so future firing-row fields (e.g.
/// duration_ns, dispatcher-side correlation id) can land without
/// bumping [`Firing`]'s wire shape.
#[derive(Debug, Clone, Serialize)]
struct FiringRow<'a> {
    kind: &'static str,
    job_id: String,
    workflow_id: &'a str,
    started_at: u64,
    completed_at: u64,
    result_summary: &'a str,
}

fn firing_row_json(f: &Firing) -> String {
    let row = FiringRow {
        kind: "firing",
        job_id: f.job_id.to_string(),
        workflow_id: &f.workflow_id,
        started_at: f.started_at,
        completed_at: f.completed_at,
        result_summary: &f.result_summary,
    };
    serde_json::to_string(&row).unwrap_or_else(|_| "{}".into())
}

// ---------------------------------------------------------------------
// Error mapping.
// ---------------------------------------------------------------------

fn store_err(e: StoreError) -> ProcedureError {
    match e {
        StoreError::NotFound(_) => ProcedureError::NotFound,
        StoreError::IllegalTransition { from, to } => ProcedureError::Conflict(format!(
            "illegal state transition: {from:?} -> {to:?}"
        )),
        StoreError::Internal(msg) => ProcedureError::Internal(msg),
    }
}

fn wall_clock_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{InMemoryStore, SchedulerStore};
    use wasmos_sql_types::procedures::ProcedureProvider;

    fn ctx() -> InvocationContext {
        InvocationContext {
            principal: "test-principal".into(),
            capabilities: vec!["wasmos:scheduler/admin".into()],
            correlation_id: "corr-unit".into(),
            operation_id: None,
            cancel: Default::default(),
        }
    }

    fn provider() -> Arc<crate::provider::SchedulerProcedureProvider> {
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let engine = Arc::new(SchedulerEngine::new(store));
        Arc::new(crate::provider::SchedulerProcedureProvider::new(
            engine,
            crate::provider::Config::default(),
        ))
    }

    fn schedule_once(
        p: &crate::provider::SchedulerProcedureProvider,
        name: &str,
    ) -> Uuid {
        let out = p
            .invoke(
                "schedule",
                &[
                    Value::String(name.into()),
                    Value::String("wasmos.system.refresh".into()),
                    Value::String("[]".into()),
                    Value::String(r#"{"kind":"once-on-boot"}"#.into()),
                ],
                &ctx(),
            )
            .expect("schedule");
        let ProcedureResult::Rows(rows) = out else {
            panic!("expected Rows");
        };
        assert_eq!(rows.len(), 1);
        let Value::String(id_str) = &rows[0] else {
            panic!("expected string handle");
        };
        Uuid::parse_str(id_str).expect("parseable uuid")
    }

    #[test]
    fn schedule_returns_uuid_v7_and_list_sees_it() {
        let p = provider();
        let id = schedule_once(&p, "nightly");
        assert_eq!(id.get_version_num(), 7);

        let listed = p.invoke("list", &[], &ctx()).expect("list");
        let ProcedureResult::Rows(rows) = listed else {
            panic!("expected Rows");
        };
        assert_eq!(rows.len(), 1);
        let Value::Json(row) = &rows[0] else {
            panic!("expected Json cell");
        };
        assert!(row.contains(&id.to_string()));
        assert!(row.contains(r#""name":"nightly""#));
    }

    #[test]
    fn schedule_rejects_malformed_trigger() {
        let p = provider();
        let err = p
            .invoke(
                "schedule",
                &[
                    Value::String("n".into()),
                    Value::String("t".into()),
                    Value::String("[]".into()),
                    // wrong shape — not the {kind, value} envelope.
                    Value::String(r#"{"nope":true}"#.into()),
                ],
                &ctx(),
            )
            .expect_err("must reject malformed trigger");
        assert!(matches!(err, ProcedureError::InvalidArgument(_)), "{err:?}");
    }

    #[test]
    fn schedule_rejects_invalid_cron_expression() {
        // Slice-S3 gate: a malformed cron never lands in the store.
        // The parser is exercised standalone in `cron_parse::tests`;
        // this test proves the parser is actually invoked by the
        // procedure handler (regression against a future edit that
        // drops the gate).
        let p = provider();
        let err = p
            .invoke(
                "schedule",
                &[
                    Value::String("n".into()),
                    Value::String("wasmos.system.refresh".into()),
                    Value::String("[]".into()),
                    // trigger envelope with a garbage cron body.
                    Value::String(r#"{"kind":"cron","value":"not-a-cron"}"#.into()),
                ],
                &ctx(),
            )
            .expect_err("garbage cron must reject");
        assert!(
            matches!(err, ProcedureError::InvalidArgument(_)),
            "want InvalidArgument, got {err:?}"
        );
    }

    #[test]
    fn schedule_accepts_valid_classic_5_field_cron() {
        // Positive side of the cron gate — the classic 5-field
        // shape callers actually write (`"0 0 * * *"` — every
        // midnight) must be accepted by the parser, or a whole
        // class of ADR-0013 workloads breaks.
        let p = provider();
        p.invoke(
            "schedule",
            &[
                Value::String("nightly".into()),
                Value::String("wasmos.system.refresh".into()),
                Value::String("[]".into()),
                Value::String(r#"{"kind":"cron","value":"0 0 * * *"}"#.into()),
            ],
            &ctx(),
        )
        .expect("classic 5-field cron must succeed");
    }

    #[test]
    fn schedule_rejects_non_array_arguments() {
        let p = provider();
        let err = p
            .invoke(
                "schedule",
                &[
                    Value::String("n".into()),
                    Value::String("t".into()),
                    // wrong shape — not a JSON array.
                    Value::String(r#"{"k":1}"#.into()),
                    Value::String(r#"{"kind":"once-on-boot"}"#.into()),
                ],
                &ctx(),
            )
            .expect_err("must reject non-array arguments");
        assert!(matches!(err, ProcedureError::InvalidArgument(_)), "{err:?}");
    }

    #[test]
    fn schedule_accepts_optional_idempotency_key() {
        // Slice S1 stores nothing extra for the key, but the arg
        // shape must be accepted — Slice S3 wires the actual
        // idempotency semantics through the store.
        let p = provider();
        p.invoke(
            "schedule",
            &[
                Value::String("n".into()),
                Value::String("wasmos.system.refresh".into()),
                Value::String("[]".into()),
                Value::String(r#"{"kind":"once-on-boot"}"#.into()),
                Value::String("idem-1".into()),
            ],
            &ctx(),
        )
        .expect("schedule w/ idempotency_key must succeed");
    }

    #[test]
    fn pause_then_resume_then_cancel_transitions() {
        let p = provider();
        let id = schedule_once(&p, "j");

        // pause
        let out = p
            .invoke("pause", &[Value::String(id.to_string())], &ctx())
            .expect("pause");
        assert!(matches!(out, ProcedureResult::Void));

        // second pause rejected (illegal Paused -> Paused).
        let err = p
            .invoke("pause", &[Value::String(id.to_string())], &ctx())
            .expect_err("second pause must conflict");
        assert!(matches!(err, ProcedureError::Conflict(_)), "{err:?}");

        // resume
        p.invoke("resume", &[Value::String(id.to_string())], &ctx())
            .expect("resume");

        // cancel from Scheduled
        p.invoke("cancel", &[Value::String(id.to_string())], &ctx())
            .expect("cancel");

        // second cancel rejected (Cancelled is terminal).
        let err = p
            .invoke("cancel", &[Value::String(id.to_string())], &ctx())
            .expect_err("cancel after cancel must conflict");
        assert!(matches!(err, ProcedureError::Conflict(_)), "{err:?}");
    }

    #[test]
    fn transition_on_missing_job_reports_not_found() {
        let p = provider();
        let bogus = Uuid::now_v7();
        let err = p
            .invoke("pause", &[Value::String(bogus.to_string())], &ctx())
            .expect_err("missing must not-found");
        assert_eq!(err, ProcedureError::NotFound);
    }

    #[test]
    fn trigger_now_metadata_only_engine_errors_internal() {
        // Slice-S1 provider (metadata-only engine, no driver spawned)
        // no longer stubs trigger-now — the S2 contract requires a
        // driver. See the tokio integration test in
        // `tests/scheduler_sql.rs` for the real firing path.
        let p = provider();
        let id = schedule_once(&p, "wf");
        let err = p
            .invoke("trigger-now", &[Value::String(id.to_string())], &ctx())
            .expect_err("trigger-now without driver must fail");
        match err {
            ProcedureError::Internal(msg) => {
                assert!(msg.contains("not spawned"), "{msg}");
            }
            other => panic!("expected Internal, got {other:?}"),
        }
    }

    #[test]
    fn trigger_now_missing_job_reports_not_found() {
        // Job-existence check fires BEFORE the driver round-trip so
        // this NotFound path works on metadata-only engines too.
        let p = provider();
        let bogus = Uuid::now_v7();
        let err = p
            .invoke("trigger-now", &[Value::String(bogus.to_string())], &ctx())
            .expect_err("missing must not-found");
        assert_eq!(err, ProcedureError::NotFound);
    }

    #[test]
    fn describe_returns_the_job_row() {
        let p = provider();
        let id = schedule_once(&p, "d");
        let out = p
            .invoke("describe", &[Value::String(id.to_string())], &ctx())
            .expect("describe");
        let ProcedureResult::Rows(rows) = out else {
            panic!("expected Rows");
        };
        // Slice S1: exactly one row (the job definition).
        assert_eq!(rows.len(), 1);
        let Value::Json(row) = &rows[0] else {
            panic!("expected Json cell");
        };
        assert!(row.contains(&id.to_string()));
        assert!(row.contains(r#""name":"d""#));
    }

    #[test]
    fn list_filter_accepted_but_ignored_in_slice_s1() {
        let p = provider();
        schedule_once(&p, "a");
        schedule_once(&p, "b");
        // With filter — same row count (Slice S1 does not evaluate).
        let out = p
            .invoke(
                "list",
                &[Value::Json(r#"{"state":"scheduled"}"#.into())],
                &ctx(),
            )
            .expect("list w/ filter");
        let ProcedureResult::Rows(rows) = out else {
            panic!("expected Rows");
        };
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn purge_history_returns_zero_and_requires_existing_job() {
        let p = provider();
        let id = schedule_once(&p, "p");
        let out = p
            .invoke(
                "purge-history",
                &[
                    Value::String(id.to_string()),
                    Value::String("PT1H".into()),
                ],
                &ctx(),
            )
            .expect("purge-history");
        let ProcedureResult::Rows(rows) = out else {
            panic!("expected Rows");
        };
        assert_eq!(rows.len(), 1);
        assert!(matches!(rows[0], Value::S64(0)));

        // Non-existent job → NotFound.
        let bogus = Uuid::now_v7();
        let err = p
            .invoke(
                "purge-history",
                &[
                    Value::String(bogus.to_string()),
                    Value::String("PT1H".into()),
                ],
                &ctx(),
            )
            .expect_err("purge on missing must not-found");
        assert_eq!(err, ProcedureError::NotFound);
    }

    #[test]
    fn unknown_procedure_returns_not_found() {
        let p = provider();
        let err = p
            .invoke("nope", &[], &ctx())
            .expect_err("unknown must not-found");
        assert_eq!(err, ProcedureError::NotFound);
    }
}
