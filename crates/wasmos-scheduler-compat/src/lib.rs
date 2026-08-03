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
    Execution, ExecutionIdentity, ExecutionState, InvocationTarget, JobPolicies, JobSpec, JobState,
    KeyValue, LocalityPolicy, MisfirePolicy, OnceSchedule, PageRequest, PlacementFallback,
    PlacementPolicy, PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule,
    ServiceTarget, TimeoutPolicy,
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

/// Convert an inbound `sched:{uuid}` workflow-id (ADR-0013 shape)
/// back to Chronos's `chronos:{uuid}` form for internal lookups.
/// Returns None if the input doesn't start with `sched:` or the
/// remainder isn't a UUID.
///
/// Currently unused — this is preemptive symmetry for the outbound
/// `chronos:` → `sched:` mapping added in ae30c1b. Add callers here
/// when compat procedures accept a workflow-id parameter (e.g. a
/// future `wasmos.scheduler.cancel-workflow(workflow-id)`).
#[must_use]
pub fn sched_workflow_id_to_chronos(id: &str) -> Option<String> {
    let uuid = id.strip_prefix("sched:")?;
    // Validate the remainder is a real UUID; reject anything that
    // isn't since a compat consumer that received a Chronos-native
    // chronos:{uuid} back would land here and MUST NOT be silently
    // re-prefixed.
    uuid::Uuid::parse_str(uuid).ok()?;
    Some(format!("chronos:{uuid}"))
}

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
            "trigger-now" => self.invoke_trigger_now(arguments, context),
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

    /// Forward `trigger-now` to Chronos, then rewrite the returned
    /// workflow-id from Chronos's native `chronos:{execution-uuid}`
    /// form to ADR-0013's `sched:{firing-uuid}` form. External
    /// `wasmos:scheduler/admin` callers parse the `sched:` prefix,
    /// so the compat surface must speak their vocabulary. Other
    /// result variants pass through unchanged as a defensive default.
    fn invoke_trigger_now(
        &self,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        let result = self.chronos.invoke("trigger-now", arguments, context)?;
        match result {
            ProcedureResult::WorkflowId(s) => {
                let remapped = if let Some(rest) = s.strip_prefix("chronos:") {
                    format!("sched:{rest}")
                } else {
                    s
                };
                Ok(ProcedureResult::WorkflowId(remapped))
            }
            other => Ok(other),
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
        // ADR-0013 `describe` shape: 1 job-detail row + N firing rows.
        //
        // Step 1: forward to Chronos `get-job` to get the job-detail
        //   row (also gives us NotFound for free when the job is
        //   unknown, before we walk the occurrence graph).
        // Step 2: enumerate the job's occurrences via
        //   `list_occurrences` — each Chronos Occurrence groups the
        //   retries of one logical firing.
        // Step 3: for each occurrence, walk `list_executions_for_occurrence`
        //   — each Chronos Execution ≈ one wasmos-scheduler Firing
        //   (the retry-level object the ADR-0013 surface exposes).
        // Step 4: emit one row per Execution matching
        //   `wasmos-scheduler::jobs::Firing`'s JSON shape.
        let job_row = self.chronos.invoke("get-job", args, context)?;
        let mut rows = match job_row {
            ProcedureResult::Rows(r) => r,
            other => {
                return Err(ProcedureError::Internal(format!(
                    "get-job returned unexpected shape: {other:?}"
                )))
            }
        };

        let job_id = expect_uuid(args, 0, "job-id")?;
        let page = self
            .store
            .list_occurrences(
                job_id,
                PageRequest {
                    cursor: None,
                    limit: 100,
                },
            )
            .map_err(|e| ProcedureError::Internal(format!("list_occurrences: {e}")))?;

        for occ in &page.occurrences {
            let execs = self
                .store
                .list_executions_for_occurrence(occ.id)
                .map_err(|e| {
                    ProcedureError::Internal(format!("list_executions_for_occurrence: {e}"))
                })?;
            for exec in &execs {
                let firing_json = execution_to_firing_json(exec)?;
                rows.push(Value::String(firing_json));
            }
        }

        Ok(ProcedureResult::Rows(rows))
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
                // Compat adapter uses default DST policy (Skip
                // nonexistent, First repeated) — ADR-0013 callers
                // didn't specify DST behavior. Explicit
                // configuration lands with the Chronos-native
                // WIT surface.
                dst_policy: wasmos_chronos::types::DstPolicy::default(),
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

/// Extract seconds since Unix epoch from a Chronos [`Datetime`],
/// dropping the nanosecond component. The compat surface expresses
/// firing timestamps as unix seconds only, matching
/// `wasmos-scheduler::jobs::Firing`'s serialized shape.
fn dt_to_unix_seconds(dt: Datetime) -> i64 {
    dt.seconds
}

/// Map an [`ExecutionState`] to the `result_summary` string that
/// `wasmos-scheduler::jobs::Firing` uses. `Claimed` is projected onto
/// `"running"` because the ADR-0013 surface has no equivalent for the
/// Chronos-only claim-not-yet-started state.
fn result_summary_for_state(state: ExecutionState) -> &'static str {
    match state {
        ExecutionState::Succeeded => "succeeded",
        ExecutionState::Failed => "failed",
        ExecutionState::Cancelled => "cancelled",
        ExecutionState::Expired => "expired",
        ExecutionState::Pending => "pending",
        ExecutionState::Running | ExecutionState::Claimed => "running",
    }
}

/// Render one [`Execution`] as a Firing JSON row per the shape declared
/// in the module docs above. `workflow_id` is `chronos:{execution_id}`
/// so callers can correlate back to the Chronos execution.
fn execution_to_firing_json(exec: &Execution) -> Result<String, ProcedureError> {
    let firing = serde_json::json!({
        "job_id": exec.job_id.to_string(),
        "workflow_id": format!("chronos:{}", exec.id),
        "started_at": exec.started_at.map(dt_to_unix_seconds),
        "completed_at": exec.completed_at.map(dt_to_unix_seconds),
        "result_summary": result_summary_for_state(exec.state),
    });
    serde_json::to_string(&firing)
        .map_err(|e| ProcedureError::Internal(format!("serialize firing: {e}")))
}

fn expect_uuid(
    args: &[Value],
    idx: usize,
    name: &str,
) -> Result<uuid::Uuid, ProcedureError> {
    let s = expect_text(args, idx, name)?;
    uuid::Uuid::parse_str(s)
        .map_err(|e| ProcedureError::InvalidArgument(format!("{name}: {e}")))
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
    use wasmos_chronos::types::{
        occurrence_id, ExecutionResult, Occurrence, OccurrenceState,
    };
    use wasmos_time::VirtualClock;

    fn ctx() -> InvocationContext {
        InvocationContext {
            principal: "operator".into(),
            capabilities: vec![ADMIN_CAP.into(), READ_CAP.into()],
            correlation_id: "corr-1".into(),
            operation_id: None,
            cancel: Default::default(),
        }
    }

    fn make_adapter() -> (Arc<InMemoryStore>, ChronosSchedulerCompat) {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let clock: Arc<dyn Clock> = Arc::new(VirtualClock::new());
        let adapter = ChronosSchedulerCompat::new(store, clock);
        (inmem, adapter)
    }

    /// S7 audit Recommendation 3 — extends the intrinsics-only
    /// grammar test in `wasmos-runtime` (commit ddd408c) so drift on
    /// a compat-owned `required_capability` string is caught at
    /// authorship in this crate's own test suite, before it ever
    /// reaches the SqlService central `CapabilityId::new` sink.
    ///
    /// Asserts two independent invariants on every
    /// [`ProcedureDefinition`] this adapter publishes:
    ///
    /// 1. `wasmos_capability::CapabilityId::new(&s)` accepts the
    ///    string (the parser is intentionally loose — rejects only
    ///    empty / whitespace — so this is the weakest half).
    /// 2. The string matches the ADR-0012 grammar regex
    ///    `^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$`
    ///    — the strong half that would have caught H-1
    ///    (`wasmos.system.admin`) the moment it was authored.
    #[test]
    fn every_required_capability_matches_adr_0012_grammar() {
        use regex::Regex;
        use wasmos_capability::CapabilityId;

        let (_, adapter) = make_adapter();
        let re = Regex::new(
            r"^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$",
        )
        .expect("grammar regex compiles");

        for def in adapter.procedures() {
            assert!(
                CapabilityId::new(&def.required_capability).is_ok(),
                "{}.{}: required_capability {:?} failed CapabilityId::new parse",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
            assert!(
                re.is_match(&def.required_capability),
                "{}.{}: required_capability {:?} does not match ADR-0012 \
                 grammar `<namespace>:<subsystem>/<action>[@<version>]`",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
        }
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
            ProcedureResult::WorkflowId(s) => {
                assert!(
                    s.starts_with("sched:"),
                    "workflow-id should carry ADR-0013 sched: prefix, got {s}"
                );
                let rest = s.strip_prefix("sched:").unwrap();
                uuid::Uuid::parse_str(rest).unwrap_or_else(|e| {
                    panic!("sched:{rest} — expected valid UUID, got {e}")
                });
            }
            other => panic!("expected WorkflowId, got {other:?}"),
        }
    }

    #[test]
    fn trigger_now_workflow_id_matches_sched_uuid_grammar() {
        let (_, adapter) = make_adapter();
        let scheduled = adapter
            .invoke(
                "schedule",
                &[
                    Value::String("grammar-check".into()),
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
        let workflow_id = match triggered {
            ProcedureResult::WorkflowId(s) => s,
            other => panic!("expected WorkflowId, got {other:?}"),
        };
        // Exact ADR-0013 shape: "sched:" + 36-char UUID.
        assert_eq!(workflow_id.len(), "sched:".len() + 36, "{workflow_id}");
        assert!(workflow_id.starts_with("sched:"), "{workflow_id}");
        let uuid_part = &workflow_id["sched:".len()..];
        uuid::Uuid::parse_str(uuid_part).expect("uuid portion must parse");
        // And explicitly does NOT leak the Chronos prefix.
        assert!(!workflow_id.starts_with("chronos:"), "{workflow_id}");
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

    /// Helper: schedule a job via the adapter and return its UUID.
    fn schedule_via_adapter(adapter: &ChronosSchedulerCompat, name: &str) -> uuid::Uuid {
        let scheduled = adapter
            .invoke(
                "schedule",
                &[
                    Value::String(name.into()),
                    Value::String("wasmos.components.start".into()),
                    Value::String("[]".into()),
                    Value::String(r#"{"kind":"at","value":1800000060}"#.into()),
                    Value::String(String::new()),
                ],
                &ctx(),
            )
            .unwrap();
        match scheduled {
            ProcedureResult::Rows(mut rows) => match rows.remove(0) {
                Value::String(s) => uuid::Uuid::parse_str(&s).unwrap(),
                other => panic!("expected UUID string, got {other:?}"),
            },
            other => panic!("expected Rows, got {other:?}"),
        }
    }

    #[test]
    fn describe_returns_job_row_first_then_firing_rows() {
        let (inmem, adapter) = make_adapter();
        let job_id = schedule_via_adapter(&adapter, "describe-me");

        // Materialize one occurrence + drive one execution to Succeeded
        // so describe has a firing to render.
        let scheduled_at = Datetime::from_unix_secs(1_800_000_060);
        let occ = Occurrence {
            id: occurrence_id(job_id, 1, scheduled_at),
            job_id,
            job_revision: 1,
            scheduled_at,
            eligible_at: scheduled_at,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: Datetime::from_unix_secs(1_800_000_000),
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job_id, 1, vec![occ.clone()], Some(scheduled_at))
            .unwrap();
        let exec = inmem
            .create_execution(occ.id, job_id, 1, None, Datetime::from_unix_secs(1_800_000_060))
            .unwrap();
        let started_at = Datetime::from_unix_secs(1_800_000_070);
        inmem.mark_execution_running(exec.id, started_at).unwrap();
        let completed_at = Datetime::from_unix_secs(1_800_000_080);
        inmem
            .complete_execution(
                exec.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(b"ok".to_vec()),
                completed_at,
            )
            .unwrap();

        let result = adapter
            .invoke("describe", &[Value::String(job_id.to_string())], &ctx())
            .unwrap();
        let rows = match result {
            ProcedureResult::Rows(r) => r,
            other => panic!("expected Rows, got {other:?}"),
        };
        assert!(rows.len() >= 2, "expected job row + at least one firing row");

        // Row 0 is the job-detail JSON (parses; has a "summary" key
        // per JobDetail's shape).
        let job_json = match &rows[0] {
            Value::String(s) => s,
            other => panic!("expected String, got {other:?}"),
        };
        let job_val: serde_json::Value = serde_json::from_str(job_json).unwrap();
        assert!(job_val.get("summary").is_some());

        // Row 1 is a firing JSON with the compat shape.
        let firing_json = match &rows[1] {
            Value::String(s) => s,
            other => panic!("expected String, got {other:?}"),
        };
        let firing_val: serde_json::Value = serde_json::from_str(firing_json).unwrap();
        let workflow_id = firing_val
            .get("workflow_id")
            .and_then(serde_json::Value::as_str)
            .unwrap();
        assert!(workflow_id.starts_with("chronos:"), "workflow_id: {workflow_id}");
        assert_eq!(
            firing_val
                .get("result_summary")
                .and_then(serde_json::Value::as_str),
            Some("succeeded"),
        );
        assert_eq!(
            firing_val.get("job_id").and_then(serde_json::Value::as_str),
            Some(job_id.to_string().as_str()),
        );
        assert_eq!(
            firing_val.get("started_at").and_then(serde_json::Value::as_i64),
            Some(started_at.seconds),
        );
        assert_eq!(
            firing_val
                .get("completed_at")
                .and_then(serde_json::Value::as_i64),
            Some(completed_at.seconds),
        );
    }

    #[test]
    fn describe_returns_only_job_row_when_no_firings() {
        let (_, adapter) = make_adapter();
        let job_id = schedule_via_adapter(&adapter, "no-firings");
        let result = adapter
            .invoke("describe", &[Value::String(job_id.to_string())], &ctx())
            .unwrap();
        match result {
            ProcedureResult::Rows(rows) => assert_eq!(rows.len(), 1),
            other => panic!("expected Rows, got {other:?}"),
        }
    }

    #[test]
    fn describe_returns_not_found_for_unknown_job() {
        let (_, adapter) = make_adapter();
        let missing = uuid::Uuid::now_v7();
        let err = adapter
            .invoke("describe", &[Value::String(missing.to_string())], &ctx())
            .unwrap_err();
        assert_eq!(err, ProcedureError::NotFound);
    }

    // -----------------------------------------------------------------
    // Reverse workflow-id mapping (sched: -> chronos:)
    //
    // Preemptive symmetry for the outbound remap performed inside
    // `invoke_trigger_now`. See the doc-comment on
    // `sched_workflow_id_to_chronos` for background.
    // -----------------------------------------------------------------

    #[test]
    fn sched_workflow_id_to_chronos_strips_and_reprefixes() {
        let uuid = uuid::Uuid::now_v7();
        let sched = format!("sched:{uuid}");
        let got = sched_workflow_id_to_chronos(&sched).expect("should remap");
        assert_eq!(got, format!("chronos:{uuid}"));
    }

    #[test]
    fn sched_workflow_id_to_chronos_returns_none_for_non_sched_prefix() {
        let uuid = uuid::Uuid::now_v7();
        // A Chronos-native workflow-id round-tripping through this
        // helper must be rejected — silently re-prefixing would
        // corrupt callers that already speak the internal vocabulary.
        assert!(sched_workflow_id_to_chronos(&format!("chronos:{uuid}")).is_none());
        assert!(sched_workflow_id_to_chronos(&uuid.to_string()).is_none());
        assert!(sched_workflow_id_to_chronos("").is_none());
        assert!(sched_workflow_id_to_chronos("SCHED:0").is_none());
    }

    #[test]
    fn sched_workflow_id_to_chronos_returns_none_for_invalid_uuid_tail() {
        assert!(sched_workflow_id_to_chronos("sched:").is_none());
        assert!(sched_workflow_id_to_chronos("sched:not-a-uuid").is_none());
        assert!(sched_workflow_id_to_chronos("sched:12345").is_none());
    }

    #[test]
    fn sched_workflow_id_to_chronos_round_trips_with_outbound_mapping() {
        // Drive the outbound remap through `invoke_trigger_now` and
        // then round-trip through the reverse helper to verify the
        // two halves are exact inverses.
        let (_, adapter) = make_adapter();
        let job_id = schedule_via_adapter(&adapter, "roundtrip");
        let triggered = adapter
            .invoke("trigger-now", &[Value::String(job_id.to_string())], &ctx())
            .unwrap();
        let sched_id = match triggered {
            ProcedureResult::WorkflowId(s) => s,
            other => panic!("expected WorkflowId, got {other:?}"),
        };
        assert!(sched_id.starts_with("sched:"), "{sched_id}");

        let chronos_id = sched_workflow_id_to_chronos(&sched_id)
            .expect("outbound-remapped id must reverse-map");
        assert!(chronos_id.starts_with("chronos:"), "{chronos_id}");

        // The UUID payload is stable across both halves.
        let sched_uuid = sched_id.strip_prefix("sched:").unwrap();
        let chronos_uuid = chronos_id.strip_prefix("chronos:").unwrap();
        assert_eq!(sched_uuid, chronos_uuid);
    }
}
