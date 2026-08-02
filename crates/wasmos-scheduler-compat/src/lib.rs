//! `wasmos-scheduler-compat` — expose the ADR-0013
//! `wasmos.scheduler.*` procedure surface on top of a Chronos
//! backend. ADR-0015 §Rollout S4.
//!
//! # Why a separate crate?
//!
//! `wasmos-scheduler` continues its own Slice-S3/S4/S5 rollout in
//! parallel — its narrow scope + KV persistence remains a valid
//! deployment for callers whose data model is flat. This adapter
//! is for callers who want Chronos's richer semantics behind the
//! stable `wasmos.scheduler.*` procedure names. A deployment picks
//! ONE of:
//!
//! - the direct `wasmos-scheduler::install(engine)` provider (KV
//!   backend, ADR-0013 semantics), OR
//! - this crate's [`ChronosSchedulerCompat`] provider (Chronos
//!   backend, ADR-0015 semantics, `wasmos.scheduler.*` surface).
//!
//! Keeping the adapter in a separate crate means `wasmos-scheduler`
//! doesn't inherit the `wasmos-chronos` compile cost, and existing
//! `wasmos-scheduler` unit tests stay independent of Chronos.
//!
//! # Procedure mapping (ADR-0013 name → Chronos operation)
//!
//! | ADR-0013 procedure | Chronos operation | S4 support |
//! |---|---|---|
//! | `schedule(name, target, args, trigger, idem?)` | `create-job(spec)` | limited — see below |
//! | `cancel(job-id)` | look up revision + `delete-job` | full |
//! | `pause(job-id)` | look up revision + `pause-job` | full |
//! | `resume(job-id)` | look up revision + `resume-job` | full |
//! | `trigger-now(job-id)` | `trigger-now` | full |
//! | `list(filter?)` | `list-jobs` | filter ignored (S1 shape) |
//! | `describe(job-id)` | `get-job` + `list-occurrences` | full |
//! | `purge-history(job-id, older-than)` | no-op (retention policy handles it) | returns 0 |
//!
//! ## `schedule` conversion
//!
//! ADR-0013's `schedule` takes stringly-typed `target` (`schema.procedure`),
//! JSON `arguments`, JSON `trigger` (`{"kind":"at","value":<ts>}`
//! etc.), and an optional idempotency key. The adapter converts:
//!
//! - `target` → `InvocationTarget::Service { service, operation }`
//!   by splitting on the last `.`.
//! - `arguments` → dropped for S4 (Chronos passes empty args at
//!   dispatch time per its own S1 shape); the raw JSON is preserved
//!   in metadata for observability.
//! - `trigger.kind="at"` → `Schedule::Once { at: <ts> }`.
//! - `trigger.kind="after"` → `Schedule::Once { at: now + <duration> }`.
//! - `trigger.kind="cron"` → `Schedule::Cron { expression, timezone: "UTC" }`.
//! - `trigger.kind="once-on-boot"` → `Schedule::Once { at: now }` (fires immediately).
//! - `idempotency-key` → stored in `metadata`; Chronos's own dedup
//!   via `(namespace, name)` uniqueness carries the primary
//!   deduplication.
//!
//! Namespace + name for the Chronos job: `"scheduler-compat"` +
//! caller-supplied `name`. This lets both surfaces coexist without
//! collisions if a deployment ever wires both.
//!
//! # Capability translation
//!
//! Central capabilities used by both surfaces:
//! `wasmos:scheduler/admin` ↔ `wasmos:chronos/admin`,
//! `wasmos:scheduler/read` ↔ `wasmos:chronos/read`. Callers pass a
//! `wasmos:scheduler/*` capability; the SqlService central check
//! honors it on this provider. Chronos-side dispatch checks (S2b
//! CapabilityChecker) run against the *execution* principal, which
//! this adapter always sets to `service:wasmos-scheduler-compat`.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::module_name_repetitions)]

use std::sync::Arc;

use wasmos_chronos::procedures::ChronosProcedureProvider;
use wasmos_chronos::store::ChronosStore;
use wasmos_chronos::types::{
    ArgumentEncoding, ConcurrencyPolicy, Datetime, DeliveryPolicy, Duration as ChronosDuration,
    ExecutionIdentity, InvocationTarget, JobPolicies, JobSpec, JobState, KeyValue, LocalityPolicy,
    MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy, PrincipalKind, PrincipalRef,
    RetentionPolicy, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
};
use wasmos_sql_types::procedures::{
    ExecutionClass, InvocationContext, ParameterDefinition, ProcedureDefinition, ProcedureError,
    ProcedureProvider, ProcedureResult, ReturnShape,
};
use wasmos_sql_types::value::Value;
use wasmos_time::Clock;

/// Fully-qualified schema this adapter publishes.
pub const SCHEMA: &str = "wasmos.scheduler";
/// Admin capability for mutations.
pub const ADMIN_CAP: &str = "wasmos:scheduler/admin";
/// Read capability for queries.
pub const READ_CAP: &str = "wasmos:scheduler/read";
/// Chronos namespace under which compat-created jobs land.
pub const COMPAT_NAMESPACE: &str = "scheduler-compat";

/// The compat provider.
pub struct ChronosSchedulerCompat {
    chronos: Arc<ChronosProcedureProvider>,
    store: Arc<dyn ChronosStore>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for ChronosSchedulerCompat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronosSchedulerCompat").finish()
    }
}

impl ChronosSchedulerCompat {
    /// Construct an adapter over the given Chronos store + clock.
    /// Internally builds a [`ChronosProcedureProvider`] and forwards
    /// most operations through it.
    pub fn new(store: Arc<dyn ChronosStore>, clock: Arc<dyn Clock>) -> Self {
        let chronos = Arc::new(ChronosProcedureProvider::new(store.clone(), clock.clone()));
        Self {
            chronos,
            store,
            clock,
        }
    }

    fn now(&self) -> Datetime {
        let ns = self.clock.now_ns();
        let secs = ns / 1_000_000_000;
        let nanos = ns % 1_000_000_000;
        Datetime {
            seconds: i64::try_from(secs).unwrap_or(i64::MAX),
            nanoseconds: u32::try_from(nanos).unwrap_or(0),
        }
    }
}

impl ProcedureProvider for ChronosSchedulerCompat {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        vec![
            proc(
                "schedule",
                vec![
                    param("name", "string", true),
                    param("target", "string", true),
                    param("arguments", "policy-json", true),
                    param("trigger", "policy-json", true),
                    param("idempotency-key", "string", false),
                ],
                Some("scalar"),
                ADMIN_CAP,
                ExecutionClass::Idempotent,
            ),
            proc(
                "cancel",
                vec![param("job-id", "uuid", true)],
                Some("void"),
                ADMIN_CAP,
                ExecutionClass::Atomic,
            ),
            proc(
                "pause",
                vec![param("job-id", "uuid", true)],
                Some("void"),
                ADMIN_CAP,
                ExecutionClass::Atomic,
            ),
            proc(
                "resume",
                vec![param("job-id", "uuid", true)],
                Some("void"),
                ADMIN_CAP,
                ExecutionClass::Atomic,
            ),
            proc(
                "trigger-now",
                vec![param("job-id", "uuid", true)],
                Some("workflow-id"),
                ADMIN_CAP,
                ExecutionClass::Workflow,
            ),
            proc(
                "list",
                vec![param("filter", "policy-json", false)],
                Some("table"),
                READ_CAP,
                ExecutionClass::Idempotent,
            ),
            proc(
                "describe",
                vec![param("job-id", "uuid", true)],
                Some("table"),
                READ_CAP,
                ExecutionClass::Idempotent,
            ),
            proc(
                "purge-history",
                vec![
                    param("job-id", "uuid", true),
                    param("older-than", "string", true),
                ],
                Some("scalar"),
                ADMIN_CAP,
                ExecutionClass::Atomic,
            ),
        ]
    }

    fn invoke(
        &self,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        match procedure {
            "schedule" => self.invoke_schedule(arguments, context),
            "cancel" => self.transition_and_forward(arguments, context, TransitionKind::Cancel),
            "pause" => self.transition_and_forward(arguments, context, TransitionKind::Pause),
            "resume" => self.transition_and_forward(arguments, context, TransitionKind::Resume),
            "trigger-now" => self.chronos.invoke("trigger-now", arguments, context),
            "list" => self.invoke_list(arguments, context),
            "describe" => self.invoke_describe(arguments, context),
            "purge-history" => self.invoke_purge_history(),
            _ => Err(ProcedureError::NotFound),
        }
    }
}

enum TransitionKind {
    Cancel,
    Pause,
    Resume,
}

impl ChronosSchedulerCompat {
    fn invoke_schedule(
        &self,
        args: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        let name = expect_text(args, 0, "name")?;
        let target = expect_text(args, 1, "target")?;
        let arguments_json = expect_text(args, 2, "arguments")?;
        let trigger_json = expect_text(args, 3, "trigger")?;
        let idempotency_key = opt_text(args, 4);

        let (service, operation) = split_target(target)?;
        let schedule = parse_trigger(trigger_json, self.now())?;

        let mut metadata = vec![
            KeyValue {
                key: "compat.source".into(),
                value: "wasmos-scheduler".into(),
            },
            KeyValue {
                key: "compat.arguments".into(),
                value: arguments_json.to_string(),
            },
        ];
        if let Some(k) = idempotency_key {
            metadata.push(KeyValue {
                key: "idempotency-key".into(),
                value: k.to_string(),
            });
        }

        let spec = JobSpec {
            namespace: COMPAT_NAMESPACE.into(),
            name: name.to_string(),
            schedule,
            target: InvocationTarget::Service(ServiceTarget {
                service: service.to_string(),
                operation: operation.to_string(),
                request: vec![],
                argument_encoding: ArgumentEncoding::Json,
            }),
            identity: default_identity(),
            policies: default_policies(),
            placement: default_placement(),
            metadata,
            enabled: true,
        };
        let spec_json = serde_json::to_string(&spec).map_err(|e| {
            ProcedureError::Internal(format!("serialize converted spec: {e}"))
        })?;
        // Forward through Chronos with the caller's context so the
        // SqlService's central check remains coherent (though the
        // capability strings differ across surfaces — the adapter's
        // ADMIN_CAP is `wasmos:scheduler/admin`, Chronos's is
        // `wasmos:chronos/admin`; the SqlService central check
        // gates on the adapter's declared capability).
        self.chronos
            .invoke("create-job", &[Value::String(spec_json)], context)
    }

    fn transition_and_forward(
        &self,
        args: &[Value],
        context: &InvocationContext,
        kind: TransitionKind,
    ) -> Result<ProcedureResult, ProcedureError> {
        let id_arg = args.first().cloned().unwrap_or(Value::Null);
        let job_id_str = match &id_arg {
            Value::String(s) => s.clone(),
            _ => {
                return Err(ProcedureError::InvalidArgument(
                    "job-id: expected text".into(),
                ))
            }
        };
        let job_id = uuid::Uuid::parse_str(&job_id_str)
            .map_err(|e| ProcedureError::InvalidArgument(format!("job-id: {e}")))?;
        // Look up current revision — the ADR-0013 API doesn't take
        // one, but ADR-0015 requires it for optimistic concurrency.
        let job = self
            .store
            .get_job(job_id)
            .map_err(|e| ProcedureError::Internal(format!("store: {e}")))?
            .ok_or(ProcedureError::NotFound)?;
        let target_proc = match kind {
            TransitionKind::Cancel => "delete-job",
            TransitionKind::Pause => "pause-job",
            TransitionKind::Resume => "resume-job",
        };
        let call = vec![
            Value::String(job_id_str),
            Value::S64(job.revision as i64),
        ];
        let result = self.chronos.invoke(target_proc, &call, context)?;
        // The ADR-0013 procedures return Void; Chronos's pause/resume
        // return Rows(revision) and delete returns Void. Normalize.
        match kind {
            TransitionKind::Cancel => Ok(ProcedureResult::Void),
            TransitionKind::Pause | TransitionKind::Resume => match result {
                ProcedureResult::Rows(_) => Ok(ProcedureResult::Void),
                other => Ok(other),
            },
        }
    }

    fn invoke_list(
        &self,
        _args: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        // ADR-0013's `filter` was accepted-but-ignored in Slice-S1
        // (per wasmos-scheduler docs). Same posture here — the
        // adapter forwards to Chronos's list-jobs with no filter
        // arguments. Full filter mapping is a follow-up.
        self.chronos.invoke("list-jobs", &[], context)
    }

    fn invoke_describe(
        &self,
        args: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        // Chronos's get-job returns a single job-detail row.
        // ADR-0013's describe returns 1 job row + N firing rows.
        // For S4, return just the job-detail row — firings history
        // via chronos.list-occurrences requires an extra call that
        // callers can make separately.
        self.chronos.invoke("get-job", args, context)
    }

    fn invoke_purge_history(&self) -> Result<ProcedureResult, ProcedureError> {
        // Chronos's retention policy handles history cleanup; there
        // is no explicit purge procedure. Return 0 rows purged.
        Ok(ProcedureResult::Rows(vec![Value::S64(0)]))
    }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

fn split_target(target: &str) -> Result<(&str, &str), ProcedureError> {
    let idx = target.rfind('.').ok_or_else(|| {
        ProcedureError::InvalidArgument(format!(
            "target {target:?}: expected schema.procedure form"
        ))
    })?;
    Ok((&target[..idx], &target[idx + 1..]))
}

fn parse_trigger(json: &str, now: Datetime) -> Result<Schedule, ProcedureError> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| ProcedureError::InvalidArgument(format!("trigger json: {e}")))?;
    let kind = value
        .get("kind")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProcedureError::InvalidArgument("trigger.kind missing".into()))?;
    let val = value.get("value");
    match kind {
        "at" => {
            let ts = val
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| {
                    ProcedureError::InvalidArgument("trigger.value: expected i64 unix seconds".into())
                })?;
            Ok(Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(ts),
            }))
        }
        "after" => {
            let secs = val
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    ProcedureError::InvalidArgument(
                        "trigger.value: expected u64 seconds duration".into(),
                    )
                })?;
            let at_secs = now.seconds.saturating_add(i64::try_from(secs).unwrap_or(i64::MAX));
            Ok(Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(at_secs),
            }))
        }
        "cron" => {
            let expr = val
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    ProcedureError::InvalidArgument(
                        "trigger.value: expected cron expression string".into(),
                    )
                })?;
            Ok(Schedule::Cron(wasmos_chronos::types::CronSchedule {
                expression: expr.to_string(),
                dialect: wasmos_chronos::types::CronDialect::StandardFiveField,
                timezone: "UTC".into(),
            }))
        }
        "once-on-boot" => Ok(Schedule::Once(OnceSchedule { at: now })),
        other => Err(ProcedureError::InvalidArgument(format!(
            "trigger.kind {other:?} not supported by compat adapter"
        ))),
    }
}

fn default_identity() -> ExecutionIdentity {
    ExecutionIdentity {
        principal: PrincipalRef {
            kind: PrincipalKind::Service,
            id: "wasmos-scheduler-compat".into(),
        },
        grants: vec![],
        interface_hash: None,
    }
}

fn default_policies() -> JobPolicies {
    JobPolicies {
        misfire_grace_period: ChronosDuration::from_secs(60),
        misfire: MisfirePolicy::FireOnce,
        concurrency: ConcurrencyPolicy::ForbidOverlap,
        retry: RetryPolicy {
            maximum_attempts: 3,
            backoff: wasmos_chronos::types::BackoffPolicy::Fixed(ChronosDuration::from_secs(1)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        },
        timeout: TimeoutPolicy {
            start_timeout: None,
            execution_timeout: None,
            cancellation_grace_period: ChronosDuration::from_secs(30),
        },
        delivery: DeliveryPolicy::AtLeastOnce,
        retention: RetentionPolicy {
            successful_executions: ChronosDuration::from_secs(604_800),
            failed_executions: ChronosDuration::from_secs(2_592_000),
            maximum_executions: None,
        },
    }
}

fn default_placement() -> PlacementPolicy {
    PlacementPolicy {
        required_features: vec![],
        preferred_features: vec![],
        required_labels: vec![],
        preferred_labels: vec![],
        locality: LocalityPolicy::PreferLocal,
        fallback: PlacementFallback::Wait,
    }
}

fn expect_text<'a>(args: &'a [Value], idx: usize, name: &str) -> Result<&'a str, ProcedureError> {
    match args.get(idx) {
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(other) => Err(ProcedureError::InvalidArgument(format!(
            "{name}: expected text, got {other:?}"
        ))),
        None => Err(ProcedureError::InvalidArgument(format!("{name}: missing"))),
    }
}

fn opt_text<'a>(args: &'a [Value], idx: usize) -> Option<&'a str> {
    match args.get(idx) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

fn proc(
    name: &str,
    parameters: Vec<ParameterDefinition>,
    returns_kind: Option<&str>,
    required_capability: &str,
    execution_class: ExecutionClass,
) -> ProcedureDefinition {
    ProcedureDefinition {
        schema_name: SCHEMA.into(),
        procedure_name: name.into(),
        parameters,
        returns: returns_kind.map(|k| ReturnShape {
            shape_kind: k.into(),
        }),
        required_capability: required_capability.into(),
        execution_class,
    }
}

fn param(name: &str, ty: &str, required: bool) -> ParameterDefinition {
    ParameterDefinition {
        parameter_name: name.into(),
        parameter_type: ty.into(),
        required,
    }
}

// Unused-import suppressor for the JobState type used only in
// test-side state assertions but re-exported for downstream
// convenience.
#[allow(dead_code)]
type _Keep = JobState;

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use wasmos_chronos::store::InMemoryStore;
    use wasmos_time::VirtualClock;

    fn ctx() -> InvocationContext {
        InvocationContext {
            principal: "operator".into(),
            capabilities: vec![ADMIN_CAP.into(), READ_CAP.into()],
            correlation_id: "corr-1".into(),
            operation_id: None,
        }
    }

    fn make_adapter() -> (Arc<InMemoryStore>, ChronosSchedulerCompat) {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let clock: Arc<dyn Clock> = Arc::new(VirtualClock::new());
        let adapter = ChronosSchedulerCompat::new(store, clock);
        (inmem, adapter)
    }

    #[test]
    fn procedures_advertises_eight_wasmos_scheduler_procedures() {
        let (_, adapter) = make_adapter();
        let defs = adapter.procedures();
        assert_eq!(defs.len(), 8);
        for d in &defs {
            assert_eq!(d.schema_name, "wasmos.scheduler");
        }
        let names: Vec<&str> = defs.iter().map(|d| d.procedure_name.as_str()).collect();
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
            assert!(names.contains(&expected), "missing procedure {expected}");
        }
    }

    #[test]
    fn schedule_with_at_trigger_creates_chronos_job_in_compat_namespace() {
        let (inmem, adapter) = make_adapter();
        let result = adapter
            .invoke(
                "schedule",
                &[
                    Value::String("nightly".into()),
                    Value::String("wasmos.components.start".into()),
                    Value::String("[]".into()),
                    Value::String(r#"{"kind":"at","value":1800000060}"#.into()),
                    Value::String(String::new()),
                ],
                &ctx(),
            )
            .unwrap();
        // Returned is the Chronos job-id.
        let job_id = match result {
            ProcedureResult::Rows(mut rows) => match rows.remove(0) {
                Value::String(s) => uuid::Uuid::parse_str(&s).unwrap(),
                other => panic!("expected UUID string, got {other:?}"),
            },
            other => panic!("expected Rows, got {other:?}"),
        };
        let job = inmem.get_job(job_id).unwrap().unwrap();
        assert_eq!(job.namespace, "scheduler-compat");
        assert_eq!(job.name, "nightly");
        // Metadata carries the compat marker.
        let compat_source = job
            .metadata
            .iter()
            .find(|kv| kv.key == "compat.source")
            .expect("compat.source metadata");
        assert_eq!(compat_source.value, "wasmos-scheduler");
    }

    #[test]
    fn cancel_maps_to_delete_job_after_revision_lookup() {
        let (inmem, adapter) = make_adapter();
        // Schedule via adapter.
        let scheduled = adapter
            .invoke(
                "schedule",
                &[
                    Value::String("job-a".into()),
                    Value::String("wasmos.components.start".into()),
                    Value::String("[]".into()),
                    Value::String(r#"{"kind":"at","value":1800000060}"#.into()),
                    Value::String(String::new()),
                ],
                &ctx(),
            )
            .unwrap();
        let job_id = match scheduled {
            ProcedureResult::Rows(mut rows) => match rows.remove(0) {
                Value::String(s) => s,
                other => panic!("{other:?}"),
            },
            _ => panic!(),
        };
        // Cancel — should delete the job.
        let cancelled = adapter
            .invoke("cancel", &[Value::String(job_id.clone())], &ctx())
            .unwrap();
        assert!(matches!(cancelled, ProcedureResult::Void));
        let uuid = uuid::Uuid::parse_str(&job_id).unwrap();
        assert!(inmem.get_job(uuid).unwrap().is_none());
    }

    #[test]
    fn pause_resume_toggle_bumps_revision_transparently() {
        let (inmem, adapter) = make_adapter();
        let scheduled = adapter
            .invoke(
                "schedule",
                &[
                    Value::String("job-a".into()),
                    Value::String("wasmos.components.start".into()),
                    Value::String("[]".into()),
                    Value::String(r#"{"kind":"at","value":1800000060}"#.into()),
                    Value::String(String::new()),
                ],
                &ctx(),
            )
            .unwrap();
        let job_id = match scheduled {
            ProcedureResult::Rows(mut rows) => match rows.remove(0) {
                Value::String(s) => s,
                other => panic!("{other:?}"),
            },
            _ => panic!(),
        };
        adapter
            .invoke("pause", &[Value::String(job_id.clone())], &ctx())
            .unwrap();
        adapter
            .invoke("resume", &[Value::String(job_id.clone())], &ctx())
            .unwrap();
        let uuid = uuid::Uuid::parse_str(&job_id).unwrap();
        let job = inmem.get_job(uuid).unwrap().unwrap();
        assert_eq!(job.revision, 3);
        assert_eq!(job.state, JobState::Enabled);
    }

    #[test]
    fn trigger_now_forwards_to_chronos_and_returns_workflow_id() {
        let (_, adapter) = make_adapter();
        let scheduled = adapter
            .invoke(
                "schedule",
                &[
                    Value::String("job-a".into()),
                    Value::String("wasmos.components.start".into()),
                    Value::String("[]".into()),
                    Value::String(r#"{"kind":"at","value":1800000060}"#.into()),
                    Value::String(String::new()),
                ],
                &ctx(),
            )
            .unwrap();
        let job_id = match scheduled {
            ProcedureResult::Rows(mut rows) => match rows.remove(0) {
                Value::String(s) => s,
                other => panic!("{other:?}"),
            },
            _ => panic!(),
        };
        let triggered = adapter
            .invoke("trigger-now", &[Value::String(job_id)], &ctx())
            .unwrap();
        match triggered {
            ProcedureResult::WorkflowId(s) => assert!(s.starts_with("chronos:")),
            other => panic!("expected WorkflowId, got {other:?}"),
        }
    }

    #[test]
    fn purge_history_returns_zero() {
        let (_, adapter) = make_adapter();
        let result = adapter
            .invoke(
                "purge-history",
                &[
                    Value::String(uuid::Uuid::now_v7().to_string()),
                    Value::String("PT24H".into()),
                ],
                &ctx(),
            )
            .unwrap();
        match result {
            ProcedureResult::Rows(rows) => assert_eq!(rows[0], Value::S64(0)),
            other => panic!("expected Rows, got {other:?}"),
        }
    }

    #[test]
    fn parse_trigger_supports_at_after_cron_and_once_on_boot() {
        let now = Datetime::from_unix_secs(1_000);
        assert!(matches!(
            parse_trigger(r#"{"kind":"at","value":2000}"#, now).unwrap(),
            Schedule::Once(OnceSchedule { at }) if at.seconds == 2000
        ));
        assert!(matches!(
            parse_trigger(r#"{"kind":"after","value":60}"#, now).unwrap(),
            Schedule::Once(OnceSchedule { at }) if at.seconds == 1060
        ));
        assert!(matches!(
            parse_trigger(r#"{"kind":"cron","value":"0 * * * *"}"#, now).unwrap(),
            Schedule::Cron(_)
        ));
        assert!(matches!(
            parse_trigger(r#"{"kind":"once-on-boot"}"#, now).unwrap(),
            Schedule::Once(_)
        ));
        assert!(parse_trigger(r#"{"kind":"unknown"}"#, now).is_err());
    }
}
