//! `wasmos.chronos.*` procedure surface.
//!
//! Implements [`ProcedureProvider`] over a [`ChronosStore`]. The
//! S1 registration path uses this alongside the S1f2 [`Dispatcher`]
//! — the SqlService boot arrow registers the provider, an async
//! driver (S1g follow-up, not shipped this slice) periodically
//! calls `Dispatcher::tick`.
//!
//! # Procedures (per ADR-0015 §Procedure surface)
//!
//! | Procedure | Class | Capability | S1 shape |
//! |---|---|---|---|
//! | `create-job(spec-json)` | idempotent | `wasmos:chronos/admin` | real |
//! | `update-job(job-id, expected-revision, spec-json)` | atomic | `wasmos:chronos/admin` | real |
//! | `get-job(job-id)` | idempotent | `wasmos:chronos/read` | real |
//! | `list-jobs(namespace?, state?, cursor?, limit?)` | idempotent | `wasmos:chronos/read` | real |
//! | `pause-job(job-id, expected-revision)` | atomic | `wasmos:chronos/admin` | real |
//! | `resume-job(job-id, expected-revision)` | atomic | `wasmos:chronos/admin` | real |
//! | `delete-job(job-id, expected-revision)` | atomic | `wasmos:chronos/admin` | real |
//! | `trigger-now(job-id)` | workflow | `wasmos:chronos/admin` | real (materializes an immediate-eligible occurrence; dispatcher picks up on next tick) |
//! | `list-occurrences(job-id, cursor?, limit?)` | idempotent | `wasmos:chronos/read` | real |
//! | `cancel-execution(execution-id, reason?)` | atomic | `wasmos:chronos/admin` | writes the Cancelled terminal + raises a signal in the shared [`ChronosCancellationRegistry`]; a cooperating target polling the registry can bail early, and the dispatcher's post-invoke check overrides an in-flight target's Succeeded outcome with Cancelled. Best-effort at the sync boundary — a target that ignores the signal still runs to completion. |
//!
//! # Argument encoding
//!
//! Record inputs (`JobSpec`) are passed as `Value::String(json_string)`
//! — the S1 wasmos-scheduler pattern (policy-json envelope). Scalars
//! use `Value::String` for UUIDs, `Value::S64` for revisions.
//! Typed argument shapes land with the workspace-wide
//! `parameter-type` roadmap.
//!
//! # Capability enforcement
//!
//! Every procedure declares a `required_capability`. The SqlService
//! central check enforces it before `invoke` is called; this
//! provider does not re-check. Per-job capability enforcement (from
//! `execution-identity.grants`) is a dispatch-time concern and
//! lands in S2.

use std::sync::Arc;

use wasmos_audit::{AuditEvent, AuditSink, NullAuditSink, Outcome};
use wasmos_sql_types::procedures::{
    ExecutionClass, InvocationContext, ParameterDefinition, ProcedureDefinition, ProcedureError,
    ProcedureProvider, ProcedureResult, ReturnShape,
};
use wasmos_sql_types::value::Value;

use wasmos_time::Clock;

use crate::cancel::ChronosCancellationRegistry;
use crate::store::{ChronosStore, JobsFilter};
use crate::types::{
    occurrence_id, Datetime, ExecutionIdentity, JobId, JobPolicies, JobSpec, JobState, KeyValue,
    Occurrence, OccurrenceState, PageRequest, PlacementPolicy, PrincipalKind, PrincipalRef,
    SchedulerError, Schedule,
};

/// Fully-qualified schema for Chronos procedures.
pub const SCHEMA: &str = "wasmos.chronos";
/// Admin capability required for mutations.
pub const ADMIN_CAP: &str = "wasmos:chronos/admin";
/// Read capability required for queries.
pub const READ_CAP: &str = "wasmos:chronos/read";

/// [`ProcedureProvider`] impl for Chronos.
pub struct ChronosProcedureProvider {
    store: Arc<dyn ChronosStore>,
    clock: Arc<dyn Clock>,
    /// Cooperative-cancellation signal store. `cancel-execution`
    /// raises the flag here in addition to writing the Cancelled
    /// terminal state so the dispatcher's post-invoke check and any
    /// cooperating target can observe the intent.
    cancellation: Arc<ChronosCancellationRegistry>,
    /// Evidentiary audit sink. Emits `wasmos.chronos.job.{create,
    /// update,delete}` events at ADR-0015 §Consequences lifecycle
    /// points. Defaults to [`NullAuditSink`] on constructors that
    /// don't accept one; runtime bootstrap wires a real backend via
    /// [`ChronosProcedureProvider::new_with_registry_and_audit`] or
    /// through [`crate::install::install_all`] +
    /// [`crate::install::InstallOptions::audit_sink`].
    audit: Arc<dyn AuditSink>,
}

impl std::fmt::Debug for ChronosProcedureProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronosProcedureProvider").finish()
    }
}

impl ChronosProcedureProvider {
    /// Construct a provider with a fresh standalone
    /// [`ChronosCancellationRegistry`].
    ///
    /// This preserves the pre-cooperative-cancellation constructor
    /// signature so existing callers (notably `wasmos-scheduler-compat`)
    /// keep compiling. Callers that wire a dispatcher too should share
    /// the same registry via
    /// [`ChronosProcedureProvider::new_with_registry`] and
    /// [`crate::dispatcher::Dispatcher::with_cancellation_registry`];
    /// otherwise `cancel-execution` writes into one registry and the
    /// dispatcher polls another, and the cooperative path becomes a
    /// no-op.
    pub fn new(store: Arc<dyn ChronosStore>, clock: Arc<dyn Clock>) -> Self {
        Self::new_with_registry(
            store,
            clock,
            Arc::new(ChronosCancellationRegistry::new()),
        )
    }

    /// Construct a provider with an externally-owned cancellation
    /// registry. Use this when wiring a matching dispatcher so both
    /// sides observe the same signals. The audit sink defaults to
    /// [`NullAuditSink`]; call
    /// [`ChronosProcedureProvider::new_with_registry_and_audit`] to
    /// wire a real backend (production).
    pub fn new_with_registry(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        cancellation: Arc<ChronosCancellationRegistry>,
    ) -> Self {
        Self::new_with_registry_and_audit(
            store,
            clock,
            cancellation,
            Arc::new(NullAuditSink::new()),
        )
    }

    /// Construct a provider with an externally-owned cancellation
    /// registry AND an evidentiary audit sink. This is the shape
    /// [`crate::install::install_all`] uses when a caller supplies
    /// [`crate::install::InstallOptions::audit_sink`]; production
    /// boot wires a real
    /// [`wasmos_audit::AuditSink`] here so create/update/delete-job
    /// emit into the secure-log substrate per ADR-0016.
    pub fn new_with_registry_and_audit(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        cancellation: Arc<ChronosCancellationRegistry>,
        audit: Arc<dyn AuditSink>,
    ) -> Self {
        Self {
            store,
            clock,
            cancellation,
            audit,
        }
    }

    /// Handle onto this provider's cancellation registry — mostly
    /// useful in tests to assert `cancel-execution` set the flag.
    #[must_use]
    pub fn cancellation_registry(&self) -> Arc<ChronosCancellationRegistry> {
        Arc::clone(&self.cancellation)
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

    fn caller_principal(context: &InvocationContext) -> PrincipalRef {
        // S1 lifts the SqlService's stringified principal into a
        // Chronos PrincipalRef with `kind = Service`. S2 wires
        // wasmos-capability-authority's structured Principal through.
        PrincipalRef {
            kind: PrincipalKind::Service,
            id: context.principal.clone(),
        }
    }
}

/// Stringify a [`PrincipalRef`] into an audit `subject` per ADR-0016
/// §Field conventions (e.g. `"service:wasmos-chronos"`,
/// `"user:alice"`). Kept module-local; if another emitter site needs
/// the same shape it lifts to a shared `types::PrincipalRef` method.
fn principal_subject(p: &PrincipalRef) -> String {
    let kind = match p.kind {
        PrincipalKind::Boot => "boot",
        PrincipalKind::Component => "component",
        PrincipalKind::Session => "session",
        PrincipalKind::Service => "service",
        PrincipalKind::User => "user",
    };
    format!("{kind}:{}", p.id)
}

impl ProcedureProvider for ChronosProcedureProvider {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        vec![
            proc(
                "create-job",
                vec![param("spec-json", "policy-json", true)],
                Some("scalar"),
                ADMIN_CAP,
                ExecutionClass::Idempotent,
            ),
            proc(
                "update-job",
                vec![
                    param("job-id", "uuid", true),
                    param("expected-revision", "integer", true),
                    param("spec-json", "policy-json", true),
                ],
                Some("scalar"),
                ADMIN_CAP,
                ExecutionClass::Atomic,
            ),
            proc(
                "get-job",
                vec![param("job-id", "uuid", true)],
                Some("table"),
                READ_CAP,
                ExecutionClass::Idempotent,
            ),
            proc(
                "list-jobs",
                vec![
                    param("namespace", "string", false),
                    param("state", "string", false),
                    param("cursor", "string", false),
                    param("limit", "integer", false),
                ],
                Some("table"),
                READ_CAP,
                ExecutionClass::Idempotent,
            ),
            proc(
                "pause-job",
                vec![
                    param("job-id", "uuid", true),
                    param("expected-revision", "integer", true),
                ],
                Some("scalar"),
                ADMIN_CAP,
                ExecutionClass::Atomic,
            ),
            proc(
                "resume-job",
                vec![
                    param("job-id", "uuid", true),
                    param("expected-revision", "integer", true),
                ],
                Some("scalar"),
                ADMIN_CAP,
                ExecutionClass::Atomic,
            ),
            proc(
                "delete-job",
                vec![
                    param("job-id", "uuid", true),
                    param("expected-revision", "integer", true),
                ],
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
                "list-occurrences",
                vec![
                    param("job-id", "uuid", true),
                    param("cursor", "string", false),
                    param("limit", "integer", false),
                ],
                Some("table"),
                READ_CAP,
                ExecutionClass::Idempotent,
            ),
            proc(
                "cancel-execution",
                vec![
                    param("execution-id", "uuid", true),
                    param("reason", "string", false),
                ],
                Some("void"),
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
            "create-job" => self.invoke_create_job(arguments, context),
            "update-job" => self.invoke_update_job(arguments, context),
            "get-job" => self.invoke_get_job(arguments),
            "list-jobs" => self.invoke_list_jobs(arguments),
            "pause-job" => self.invoke_pause_job(arguments, context),
            "resume-job" => self.invoke_resume_job(arguments, context),
            "delete-job" => self.invoke_delete_job(arguments, context),
            "trigger-now" => self.invoke_trigger_now(arguments),
            "list-occurrences" => self.invoke_list_occurrences(arguments),
            "cancel-execution" => self.invoke_cancel_execution(arguments),
            _ => Err(ProcedureError::NotFound),
        }
    }
}

// ---------------------------------------------------------------------
// Per-procedure implementations
// ---------------------------------------------------------------------

impl ChronosProcedureProvider {
    fn invoke_create_job(
        &self,
        args: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        let created_by = Self::caller_principal(context);
        let subject = principal_subject(&created_by);
        // Argument-decode / schedule-validate failures are recorded as
        // Outcome::Failure with a stable resource shape (we don't have
        // a job id yet — the resource identifies the attempted target
        // by `namespace/name` when parsable, `<unparsed>` otherwise).
        let spec_json = match expect_text(args, 0, "spec-json") {
            Ok(s) => s,
            Err(e) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.create",
                        "create-job",
                        Outcome::Failure,
                    )
                    .with_subject(subject.clone())
                    .with_resource("job:<unparsed>")
                    .with_field("error", format!("{e:?}")),
                );
                return Err(e);
            }
        };
        let spec: JobSpec = match serde_json::from_str(spec_json) {
            Ok(s) => s,
            Err(e) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.create",
                        "create-job",
                        Outcome::Failure,
                    )
                    .with_subject(subject.clone())
                    .with_resource("job:<unparsed>")
                    .with_field("error", format!("spec-json: {e}")),
                );
                return Err(ProcedureError::InvalidArgument(format!("spec-json: {e}")));
            }
        };
        // Validate the schedule by probing next_fire once. Rejects bad
        // cron expressions + unknown IANA timezones at create-job time
        // instead of failing later at planner tick.
        if let Err(e) = crate::calendar::next_fire(&spec.schedule, self.now(), self.now()) {
            self.audit.record(
                AuditEvent::new(
                    "wasmos.chronos.job.create",
                    "create-job",
                    Outcome::Failure,
                )
                .with_subject(subject)
                .with_resource(format!("job:{}/{}", spec.namespace, spec.name))
                .with_field("error", format!("schedule: {e}")),
            );
            return Err(ProcedureError::InvalidArgument(format!("schedule: {e}")));
        }
        let attempted_resource = format!("job:{}/{}", spec.namespace, spec.name);
        match self
            .store
            .create_job(spec, created_by.clone(), self.now())
        {
            Ok(job) => {
                // Success — one event per successful lifecycle
                // mutation, per ADR-0015 §Consequences. Fail-closed
                // per ADR-0016 §Load-bearing invariants: if the sink
                // cannot commit, its `record` panics/traps and this
                // invocation fails with it. We do not swallow.
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.create",
                        "create-job",
                        Outcome::Success,
                    )
                    .with_subject(subject)
                    .with_resource(format!("job:{}/{}", job.namespace, job.name))
                    .with_field("job-id", job.id.to_string())
                    .with_field("revision", job.revision.to_string()),
                );
                Ok(ProcedureResult::Rows(vec![Value::String(job.id.to_string())]))
            }
            Err(e) => {
                let mapped = scheduler_err_to_procedure_err(e);
                // Route Unauthorized to Outcome::Denied per ADR-0016
                // — evidentiary distinction between "system tried and
                // broke" and "policy said no" is exactly what
                // auditors filter on.
                let outcome = if matches!(mapped, ProcedureError::Unauthorized) {
                    Outcome::Denied
                } else {
                    Outcome::Failure
                };
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.create",
                        "create-job",
                        outcome,
                    )
                    .with_subject(subject)
                    .with_resource(attempted_resource)
                    .with_field("error", format!("{mapped:?}")),
                );
                Err(mapped)
            }
        }
    }

    fn invoke_update_job(
        &self,
        args: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        let updated_by = Self::caller_principal(context);
        let subject = principal_subject(&updated_by);
        // Argument decoding: on failure, emit against a best-effort
        // resource shape so auditors still see the attempt.
        let id = match expect_uuid(args, 0, "job-id") {
            Ok(v) => v,
            Err(e) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.update",
                        "update-job",
                        Outcome::Failure,
                    )
                    .with_subject(subject.clone())
                    .with_resource("job:<unparsed>")
                    .with_field("error", format!("{e:?}")),
                );
                return Err(e);
            }
        };
        let expected_revision = match expect_u64(args, 1, "expected-revision") {
            Ok(v) => v,
            Err(e) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.update",
                        "update-job",
                        Outcome::Failure,
                    )
                    .with_subject(subject.clone())
                    .with_resource(format!("job:{id}"))
                    .with_field("error", format!("{e:?}")),
                );
                return Err(e);
            }
        };
        let spec_json = match expect_text(args, 2, "spec-json") {
            Ok(v) => v,
            Err(e) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.update",
                        "update-job",
                        Outcome::Failure,
                    )
                    .with_subject(subject.clone())
                    .with_resource(format!("job:{id}"))
                    .with_field("expected-revision", expected_revision.to_string())
                    .with_field("error", format!("{e:?}")),
                );
                return Err(e);
            }
        };
        let spec: JobSpec = match serde_json::from_str(spec_json) {
            Ok(v) => v,
            Err(e) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.update",
                        "update-job",
                        Outcome::Failure,
                    )
                    .with_subject(subject.clone())
                    .with_resource(format!("job:{id}"))
                    .with_field("expected-revision", expected_revision.to_string())
                    .with_field("error", format!("spec-json: {e}")),
                );
                return Err(ProcedureError::InvalidArgument(format!("spec-json: {e}")));
            }
        };
        // Validate the schedule on the new spec — mirror the
        // create-job check so an update cannot slip a bad cron or
        // unknown timezone past the planner tick.
        if let Err(e) = crate::calendar::next_fire(&spec.schedule, self.now(), self.now()) {
            self.audit.record(
                AuditEvent::new(
                    "wasmos.chronos.job.update",
                    "update-job",
                    Outcome::Failure,
                )
                .with_subject(subject)
                .with_resource(format!("job:{}/{}", spec.namespace, spec.name))
                .with_field("job-id", id.to_string())
                .with_field("expected-revision", expected_revision.to_string())
                .with_field("error", format!("schedule: {e}")),
            );
            return Err(ProcedureError::InvalidArgument(format!("schedule: {e}")));
        }
        let attempted_resource = format!("job:{}/{}", spec.namespace, spec.name);
        match self
            .store
            .update_job(id, expected_revision, spec, updated_by.clone(), self.now())
        {
            Ok(job) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.update",
                        "update-job",
                        Outcome::Success,
                    )
                    .with_subject(subject)
                    .with_resource(format!("job:{}/{}", job.namespace, job.name))
                    .with_field("job-id", job.id.to_string())
                    .with_field("expected-revision", expected_revision.to_string())
                    .with_field("new-revision", job.revision.to_string()),
                );
                Ok(ProcedureResult::Rows(vec![Value::S64(job.revision as i64)]))
            }
            Err(e) => {
                let mapped = scheduler_err_to_procedure_err(e);
                let outcome = if matches!(mapped, ProcedureError::Unauthorized) {
                    Outcome::Denied
                } else {
                    Outcome::Failure
                };
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.update",
                        "update-job",
                        outcome,
                    )
                    .with_subject(subject)
                    .with_resource(attempted_resource)
                    .with_field("job-id", id.to_string())
                    .with_field("expected-revision", expected_revision.to_string())
                    .with_field("error", format!("{mapped:?}")),
                );
                Err(mapped)
            }
        }
    }

    fn invoke_get_job(&self, args: &[Value]) -> Result<ProcedureResult, ProcedureError> {
        let id = expect_uuid(args, 0, "job-id")?;
        let detail = self
            .store
            .get_job_detail(id)
            .map_err(scheduler_err_to_procedure_err)?
            .ok_or(ProcedureError::NotFound)?;
        let json = serde_json::to_string(&detail)
            .map_err(|e| ProcedureError::Internal(format!("serialize job-detail: {e}")))?;
        Ok(ProcedureResult::Rows(vec![Value::String(json)]))
    }

    fn invoke_list_jobs(&self, args: &[Value]) -> Result<ProcedureResult, ProcedureError> {
        let namespace = opt_text(args, 0).map(str::to_owned);
        let state = opt_text(args, 1)
            .map(parse_job_state)
            .transpose()?;
        let cursor = opt_text(args, 2).map(str::to_owned);
        let limit = opt_integer(args, 3).unwrap_or(50);
        let filter = JobsFilter {
            namespace,
            state,
            page: Some(PageRequest {
                cursor,
                limit: u32::try_from(limit).unwrap_or(50),
            }),
        };
        let page = self
            .store
            .list_jobs(filter)
            .map_err(scheduler_err_to_procedure_err)?;
        let rows: Result<Vec<Value>, _> = page
            .jobs
            .iter()
            .map(|s| {
                serde_json::to_string(s)
                    .map(Value::String)
                    .map_err(|e| ProcedureError::Internal(format!("serialize summary: {e}")))
            })
            .collect();
        Ok(ProcedureResult::Rows(rows?))
    }

    fn invoke_pause_job(
        &self,
        args: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        self.transition_state(args, context, JobState::Paused)
    }

    fn invoke_resume_job(
        &self,
        args: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        self.transition_state(args, context, JobState::Enabled)
    }

    fn transition_state(
        &self,
        args: &[Value],
        context: &InvocationContext,
        new_state: JobState,
    ) -> Result<ProcedureResult, ProcedureError> {
        let id = expect_uuid(args, 0, "job-id")?;
        let expected_revision = expect_u64(args, 1, "expected-revision")?;
        let updated_by = Self::caller_principal(context);
        let job = self
            .store
            .set_job_state(id, expected_revision, new_state, updated_by, self.now())
            .map_err(scheduler_err_to_procedure_err)?;
        Ok(ProcedureResult::Rows(vec![Value::S64(job.revision as i64)]))
    }

    fn invoke_delete_job(
        &self,
        args: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        let deleted_by = Self::caller_principal(context);
        let subject = principal_subject(&deleted_by);
        // Argument decoding: emit Failure and return.
        let id = match expect_uuid(args, 0, "job-id") {
            Ok(v) => v,
            Err(e) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.delete",
                        "delete-job",
                        Outcome::Failure,
                    )
                    .with_subject(subject.clone())
                    .with_resource("job:<unparsed>")
                    .with_field("error", format!("{e:?}")),
                );
                return Err(e);
            }
        };
        let expected_revision = match expect_u64(args, 1, "expected-revision") {
            Ok(v) => v,
            Err(e) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.delete",
                        "delete-job",
                        Outcome::Failure,
                    )
                    .with_subject(subject.clone())
                    .with_resource(format!("job:{id}"))
                    .with_field("error", format!("{e:?}")),
                );
                return Err(e);
            }
        };
        // Note: namespace/name are unreadable after a successful
        // delete, so `resource` uses `job:{id}` unconditionally here.
        // ADR-0016 §Field conventions permits this — resource is
        // application-defined.
        match self.store.delete_job(id, expected_revision) {
            Ok(()) => {
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.delete",
                        "delete-job",
                        Outcome::Success,
                    )
                    .with_subject(subject)
                    .with_resource(format!("job:{id}"))
                    .with_field("job-id", id.to_string())
                    .with_field("expected-revision", expected_revision.to_string()),
                );
                Ok(ProcedureResult::Void)
            }
            Err(e) => {
                let mapped = scheduler_err_to_procedure_err(e);
                let outcome = if matches!(mapped, ProcedureError::Unauthorized) {
                    Outcome::Denied
                } else {
                    Outcome::Failure
                };
                self.audit.record(
                    AuditEvent::new(
                        "wasmos.chronos.job.delete",
                        "delete-job",
                        outcome,
                    )
                    .with_subject(subject)
                    .with_resource(format!("job:{id}"))
                    .with_field("job-id", id.to_string())
                    .with_field("expected-revision", expected_revision.to_string())
                    .with_field("error", format!("{mapped:?}")),
                );
                Err(mapped)
            }
        }
    }

    fn invoke_trigger_now(&self, args: &[Value]) -> Result<ProcedureResult, ProcedureError> {
        let id = expect_uuid(args, 0, "job-id")?;
        let job = self
            .store
            .get_job(id)
            .map_err(scheduler_err_to_procedure_err)?
            .ok_or(ProcedureError::NotFound)?;
        if !matches!(job.state, JobState::Enabled | JobState::Paused) {
            return Err(ProcedureError::Conflict(format!(
                "cannot trigger job in state {}",
                job.state
            )));
        }
        // Materialize an immediate-eligible occurrence at `now`. The
        // deterministic occurrence-id keeps this idempotent — repeated
        // trigger-now calls at the same clock instant produce the
        // same id, and the store dedups via InsertResult.
        let now = self.now();
        let occ = Occurrence {
            id: occurrence_id(job.id, job.revision, now),
            job_id: job.id,
            job_revision: job.revision,
            scheduled_at: now,
            eligible_at: now,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        self.store
            .materialize_occurrences(job.id, job.revision, vec![occ.clone()], job.next_fire_at)
            .map_err(scheduler_err_to_procedure_err)?;
        // Workflow-id per ADR-0015 §Procedure surface: `chronos:{...}`.
        // For S1 the id references the occurrence; when the dispatcher
        // picks it up it creates the actual Execution.
        Ok(ProcedureResult::WorkflowId(format!("chronos:{}", occ.id)))
    }

    fn invoke_list_occurrences(&self, args: &[Value]) -> Result<ProcedureResult, ProcedureError> {
        let job_id = expect_uuid(args, 0, "job-id")?;
        let cursor = opt_text(args, 1).map(str::to_owned);
        let limit = opt_integer(args, 2).unwrap_or(50);
        let page = self
            .store
            .list_occurrences(
                job_id,
                PageRequest {
                    cursor,
                    limit: u32::try_from(limit).unwrap_or(50),
                },
            )
            .map_err(scheduler_err_to_procedure_err)?;
        let rows: Result<Vec<Value>, _> = page
            .occurrences
            .iter()
            .map(|s| {
                serde_json::to_string(s)
                    .map(Value::String)
                    .map_err(|e| ProcedureError::Internal(format!("serialize occurrence: {e}")))
            })
            .collect();
        Ok(ProcedureResult::Rows(rows?))
    }

    fn invoke_cancel_execution(&self, args: &[Value]) -> Result<ProcedureResult, ProcedureError> {
        let exec_id = expect_uuid(args, 0, "execution-id")?;
        let exec = self
            .store
            .get_execution(exec_id)
            .map_err(scheduler_err_to_procedure_err)?
            .ok_or(ProcedureError::NotFound)?;
        // Terminal executions cannot be cancelled — return Conflict
        // so callers can distinguish "already done" from "cancelled
        // on request".
        if matches!(
            exec.state,
            crate::types::ExecutionState::Succeeded
                | crate::types::ExecutionState::Failed
                | crate::types::ExecutionState::Cancelled
                | crate::types::ExecutionState::Expired
        ) {
            return Err(ProcedureError::Conflict(format!(
                "execution {} is already terminal ({:?})",
                exec_id, exec.state
            )));
        }
        // Raise the cooperative-cancellation signal *before* writing
        // any terminal state. This ordering matters:
        // - A Running execution's in-flight target polling the
        //   registry sees the flag on its next yield and can bail
        //   early.
        // - The dispatcher's post-invoke check catches the flag and
        //   overrides a would-be Succeeded outcome with Cancelled —
        //   the safety net for targets that don't cooperate.
        // Signalling before the store write also means a concurrent
        // dispatcher tick that fetches the execution *after* the
        // state flip cannot miss the cooperative flag: the flag was
        // there first.
        self.cancellation.signal(exec_id);
        // Pending is fully cancellable — the dispatcher will notice
        // the state on its next scan and skip. Running is
        // best-effort at the level of the current in-flight sync
        // call: the cooperative registry lets a cooperating target
        // exit early, and the dispatcher's post-invoke check flips
        // the terminal to Cancelled even if the target ignored the
        // signal. Both cases stamp the execution as Cancelled +
        // transition the owning occurrence here so callers see the
        // requested state on read even if the dispatcher hasn't run
        // yet.
        self.store
            .complete_execution(
                exec_id,
                crate::types::ExecutionState::Cancelled,
                crate::types::ExecutionResult::Failure(crate::types::ExecutionError {
                    domain: "chronos.cancel".into(),
                    code: "cancelled-by-request".into(),
                    message: "cancelled via wasmos.chronos.cancel-execution".into(),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                self.now(),
            )
            .map_err(scheduler_err_to_procedure_err)?;
        self.store
            .set_occurrence_state(exec.occurrence_id, OccurrenceState::Cancelled)
            .map_err(scheduler_err_to_procedure_err)?;
        Ok(ProcedureResult::Void)
    }
}

// ---------------------------------------------------------------------
// Argument decoders
// ---------------------------------------------------------------------

fn expect_text<'a>(
    args: &'a [Value],
    idx: usize,
    name: &str,
) -> Result<&'a str, ProcedureError> {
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
        Some(Value::Null) => None,
        _ => None,
    }
}

fn opt_integer(args: &[Value], idx: usize) -> Option<i64> {
    match args.get(idx) {
        Some(Value::S64(i)) => Some(*i),
        _ => None,
    }
}

fn expect_uuid(args: &[Value], idx: usize, name: &str) -> Result<JobId, ProcedureError> {
    let s = expect_text(args, idx, name)?;
    uuid::Uuid::parse_str(s)
        .map_err(|e| ProcedureError::InvalidArgument(format!("{name}: {e}")))
}

fn expect_u64(args: &[Value], idx: usize, name: &str) -> Result<u64, ProcedureError> {
    match args.get(idx) {
        Some(Value::S64(i)) if *i >= 0 => Ok(*i as u64),
        Some(Value::S64(i)) => Err(ProcedureError::InvalidArgument(format!(
            "{name}: expected non-negative integer, got {i}"
        ))),
        Some(other) => Err(ProcedureError::InvalidArgument(format!(
            "{name}: expected integer, got {other:?}"
        ))),
        None => Err(ProcedureError::InvalidArgument(format!("{name}: missing"))),
    }
}

fn parse_job_state(s: &str) -> Result<JobState, ProcedureError> {
    match s {
        "enabled" => Ok(JobState::Enabled),
        "paused" => Ok(JobState::Paused),
        "blocked" => Ok(JobState::Blocked),
        "exhausted" => Ok(JobState::Exhausted),
        "completed" => Ok(JobState::Completed),
        "failed" => Ok(JobState::Failed),
        "deleted" => Ok(JobState::Deleted),
        _ => Err(ProcedureError::InvalidArgument(format!(
            "unknown job state '{s}'"
        ))),
    }
}

fn scheduler_err_to_procedure_err(e: SchedulerError) -> ProcedureError {
    use SchedulerError as SE;
    match e {
        SE::NotFound(_) => ProcedureError::NotFound,
        SE::Unauthorized(_) => ProcedureError::Unauthorized,
        SE::Conflict(_) | SE::CapabilityRevoked(_) => ProcedureError::Conflict(e.to_string()),
        SE::InvalidSchedule(_)
        | SE::InvalidTarget(_)
        | SE::InvalidPolicy(_)
        | SE::UnsupportedGuarantee(_)
        | SE::UnsupportedTarget(_)
        | SE::PlacementUnavailable(_)
        | SE::InterfaceHashMismatch(_) => ProcedureError::InvalidArgument(e.to_string()),
        SE::StorageError(_) | SE::InternalError(_) => ProcedureError::Internal(e.to_string()),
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

// Suppress unused-import warnings — kept for future use.
#[allow(dead_code)]
type _Keep = (JobPolicies, PlacementPolicy, Schedule, ExecutionIdentity, KeyValue);

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use wasmos_time::VirtualClock;

    use crate::store::InMemoryStore;
    use crate::types::{
        ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, CronDialect, CronSchedule,
        DeliveryPolicy, DstPolicy, ExecutionIdentity, InvocationTarget, JobPolicies, JobSpec,
        LocalityPolicy, MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy,
        RetentionPolicy, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
    };

    fn ctx() -> InvocationContext {
        InvocationContext {
            principal: "operator".into(),
            capabilities: vec![ADMIN_CAP.into(), READ_CAP.into()],
            correlation_id: "corr-1".into(),
            operation_id: None,
            cancel: Default::default(),
        }
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn make_provider() -> (Arc<InMemoryStore>, Arc<VirtualClock>, ChronosProcedureProvider) {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let provider = ChronosProcedureProvider::new(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
        );
        (inmem, vclock, provider)
    }

    fn valid_spec() -> JobSpec {
        JobSpec {
            namespace: "prod".into(),
            name: "nightly".into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_800_000_060),
            }),
            target: InvocationTarget::Service(ServiceTarget {
                service: "wasmos.components".into(),
                operation: "start".into(),
                request: vec![],
                argument_encoding: ArgumentEncoding::Json,
            }),
            identity: ExecutionIdentity {
                principal: PrincipalRef {
                    kind: PrincipalKind::Service,
                    id: "wasmos-chronos".into(),
                },
                grants: vec![],
                interface_hash: None,
            },
            policies: JobPolicies {
                misfire_grace_period: crate::types::Duration::from_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                },
                timeout: TimeoutPolicy {
                    start_timeout: None,
                    execution_timeout: None,
                    cancellation_grace_period: crate::types::Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: crate::types::Duration::from_secs(604_800),
                    failed_executions: crate::types::Duration::from_secs(2_592_000),
                    maximum_executions: None,
                },
            },
            placement: PlacementPolicy {
                required_features: vec![],
                preferred_features: vec![],
                required_labels: vec![],
                preferred_labels: vec![],
                locality: LocalityPolicy::PreferLocal,
                fallback: PlacementFallback::Wait,
            },
            metadata: vec![],
            enabled: true,
        }
    }

    /// S7 audit Recommendation 3 — extends the intrinsics-only
    /// grammar test in `wasmos-runtime` (commit ddd408c) so drift on
    /// a Chronos-owned `required_capability` string is caught at
    /// authorship in this crate's own test suite, before it ever
    /// reaches the SqlService central `CapabilityId::new` sink.
    ///
    /// Asserts two independent invariants on every
    /// [`ProcedureDefinition`] this provider publishes:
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

        let (_, _, provider) = make_provider();
        let re = Regex::new(
            r"^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$",
        )
        .expect("grammar regex compiles");

        for def in provider.procedures() {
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
    fn procedures_returns_ten_definitions_under_wasmos_chronos_schema() {
        let (_, _, provider) = make_provider();
        let defs = provider.procedures();
        assert_eq!(defs.len(), 10);
        for d in &defs {
            assert_eq!(d.schema_name, "wasmos.chronos");
        }
        let names: Vec<&str> = defs.iter().map(|d| d.procedure_name.as_str()).collect();
        for expected in [
            "create-job",
            "update-job",
            "get-job",
            "list-jobs",
            "pause-job",
            "resume-job",
            "delete-job",
            "trigger-now",
            "list-occurrences",
            "cancel-execution",
        ] {
            assert!(names.contains(&expected), "missing procedure {expected}");
        }
    }

    #[test]
    fn create_job_then_get_job_round_trips_through_provider() {
        let (_, _, provider) = make_provider();
        let spec_json = serde_json::to_string(&valid_spec()).unwrap();
        let created = provider
            .invoke("create-job", &[Value::String(spec_json)], &ctx())
            .unwrap();
        let job_id_str = match created {
            ProcedureResult::Rows(mut rows) => match rows.remove(0) {
                Value::String(s) => s,
                other => panic!("expected Text, got {other:?}"),
            },
            other => panic!("expected Rows, got {other:?}"),
        };
        let got = provider
            .invoke("get-job", &[Value::String(job_id_str.clone())], &ctx())
            .unwrap();
        match got {
            ProcedureResult::Rows(rows) => assert_eq!(rows.len(), 1),
            other => panic!("expected Rows, got {other:?}"),
        }
    }

    #[test]
    fn pause_resume_toggle_bumps_revision_via_procedures() {
        let (_, _, provider) = make_provider();
        let spec_json = serde_json::to_string(&valid_spec()).unwrap();
        let created = provider
            .invoke("create-job", &[Value::String(spec_json)], &ctx())
            .unwrap();
        let job_id = match created {
            ProcedureResult::Rows(mut rows) => rows.remove(0),
            other => panic!("expected Rows, got {other:?}"),
        };
        let paused = provider
            .invoke("pause-job", &[job_id.clone(), Value::S64(1)], &ctx())
            .unwrap();
        assert!(matches!(paused, ProcedureResult::Rows(_)));
        let resumed = provider
            .invoke("resume-job", &[job_id, Value::S64(2)], &ctx())
            .unwrap();
        if let ProcedureResult::Rows(rows) = resumed {
            assert_eq!(rows[0], Value::S64(3));
        } else {
            panic!("expected Rows");
        }
    }

    #[test]
    fn delete_with_stale_revision_returns_conflict() {
        let (_, _, provider) = make_provider();
        let spec_json = serde_json::to_string(&valid_spec()).unwrap();
        let created = provider
            .invoke("create-job", &[Value::String(spec_json)], &ctx())
            .unwrap();
        let job_id = match created {
            ProcedureResult::Rows(mut rows) => rows.remove(0),
            other => panic!("expected Rows, got {other:?}"),
        };
        let err = provider
            .invoke("delete-job", &[job_id, Value::S64(999)], &ctx())
            .unwrap_err();
        assert!(matches!(err, ProcedureError::Conflict(_)));
    }

    #[test]
    fn trigger_now_returns_workflow_id_prefixed_with_chronos() {
        let (_, _, provider) = make_provider();
        let spec_json = serde_json::to_string(&valid_spec()).unwrap();
        let created = provider
            .invoke("create-job", &[Value::String(spec_json)], &ctx())
            .unwrap();
        let job_id = match created {
            ProcedureResult::Rows(mut rows) => rows.remove(0),
            other => panic!("expected Rows, got {other:?}"),
        };
        let triggered = provider.invoke("trigger-now", &[job_id], &ctx()).unwrap();
        match triggered {
            ProcedureResult::WorkflowId(s) => assert!(s.starts_with("chronos:")),
            other => panic!("expected WorkflowId, got {other:?}"),
        }
    }

    #[test]
    fn list_jobs_filters_by_state() {
        let (_, _, provider) = make_provider();
        let mut spec1 = valid_spec();
        spec1.name = "job-1".into();
        let mut spec2 = valid_spec();
        spec2.name = "job-2".into();
        spec2.enabled = false;
        provider
            .invoke(
                "create-job",
                &[Value::String(serde_json::to_string(&spec1).unwrap())],
                &ctx(),
            )
            .unwrap();
        provider
            .invoke(
                "create-job",
                &[Value::String(serde_json::to_string(&spec2).unwrap())],
                &ctx(),
            )
            .unwrap();
        let listed = provider
            .invoke(
                "list-jobs",
                &[
                    Value::String(String::new()), // namespace: any
                    Value::String("enabled".into()),
                ],
                &ctx(),
            )
            .unwrap();
        if let ProcedureResult::Rows(rows) = listed {
            assert_eq!(rows.len(), 1);
        } else {
            panic!("expected Rows");
        }
    }

    #[test]
    fn unknown_procedure_returns_not_found() {
        let (_, _, provider) = make_provider();
        let err = provider.invoke("does-not-exist", &[], &ctx()).unwrap_err();
        assert!(matches!(err, ProcedureError::NotFound));
    }

    #[test]
    fn cancel_execution_transitions_pending_to_cancelled() {
        let (inmem, _, provider) = make_provider();
        let job_id = uuid::Uuid::now_v7();
        let occ_id = uuid::Uuid::now_v7();
        let exec = inmem
            .create_execution(occ_id, job_id, 1, None, Datetime::from_unix_secs(1_000))
            .unwrap();
        // Materialize the owning occurrence so set_occurrence_state
        // can find it (cancel-execution transitions both).
        let (job, _) = {
            let job = inmem
                .create_job(valid_spec(), creator(), Datetime::from_unix_secs(1_000))
                .unwrap();
            let occ = crate::types::Occurrence {
                id: occ_id,
                job_id,
                job_revision: 1,
                scheduled_at: Datetime::from_unix_secs(1_050),
                eligible_at: Datetime::from_unix_secs(1_050),
                deadline_at: None,
                state: crate::types::OccurrenceState::Pending,
                created_at: Datetime::from_unix_secs(1_000),
                coalesced_count: 1,
            };
            inmem
                .materialize_occurrences(job.id, job.revision, vec![occ.clone()], None)
                .unwrap();
            (job, occ)
        };
        let _ = job;

        let result = provider
            .invoke(
                "cancel-execution",
                &[Value::String(exec.id.to_string())],
                &ctx(),
            )
            .unwrap();
        assert!(matches!(result, ProcedureResult::Void));
        let after = inmem.get_execution(exec.id).unwrap().unwrap();
        assert_eq!(after.state, crate::types::ExecutionState::Cancelled);
    }

    #[test]
    fn cancel_execution_returns_conflict_when_already_terminal() {
        let (inmem, _, provider) = make_provider();
        let job_id = uuid::Uuid::now_v7();
        let occ_id = uuid::Uuid::now_v7();
        let exec = inmem
            .create_execution(occ_id, job_id, 1, None, Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .complete_execution(
                exec.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(vec![]),
                Datetime::from_unix_secs(1_050),
            )
            .unwrap();
        let err = provider
            .invoke(
                "cancel-execution",
                &[Value::String(exec.id.to_string())],
                &ctx(),
            )
            .unwrap_err();
        assert!(matches!(err, ProcedureError::Conflict(_)));
    }

    #[test]
    fn create_job_with_invalid_spec_returns_invalid_argument() {
        let (_, _, provider) = make_provider();
        let err = provider
            .invoke("create-job", &[Value::String("not json".into())], &ctx())
            .unwrap_err();
        assert!(matches!(err, ProcedureError::InvalidArgument(_)));
    }

    fn cron_spec(expression: &str, timezone: &str) -> JobSpec {
        let mut spec = valid_spec();
        spec.schedule = Schedule::Cron(CronSchedule {
            expression: expression.into(),
            dialect: CronDialect::StandardFiveField,
            timezone: timezone.into(),
            dst_policy: DstPolicy::default(),
        });
        spec
    }

    #[test]
    fn create_job_with_invalid_cron_expression_returns_invalid_argument() {
        // Bad cron used to persist and only fail later at planner
        // tick — validate at create-job time and surface the
        // schedule error as InvalidArgument to the caller.
        let (_, _, provider) = make_provider();
        let spec_json = serde_json::to_string(&cron_spec("not a valid cron", "UTC")).unwrap();
        let err = provider
            .invoke("create-job", &[Value::String(spec_json)], &ctx())
            .unwrap_err();
        match err {
            ProcedureError::InvalidArgument(msg) => {
                assert!(msg.contains("schedule"), "unexpected message: {msg}");
            }
            other => panic!("expected InvalidArgument, got {other:?}"),
        }
    }

    #[test]
    fn create_job_with_unknown_timezone_returns_invalid_argument() {
        // Expression parses fine but the IANA timezone is bogus —
        // must be rejected at create-job time.
        let (_, _, provider) = make_provider();
        let spec_json =
            serde_json::to_string(&cron_spec("0 * * * *", "Not/A_Real_Timezone")).unwrap();
        let err = provider
            .invoke("create-job", &[Value::String(spec_json)], &ctx())
            .unwrap_err();
        match err {
            ProcedureError::InvalidArgument(msg) => {
                assert!(msg.contains("schedule"), "unexpected message: {msg}");
            }
            other => panic!("expected InvalidArgument, got {other:?}"),
        }
    }

    #[test]
    fn create_job_with_valid_cron_succeeds() {
        // Positive case for the cron validation path: a valid
        // expression + IANA zone must round-trip through create-job.
        let (_, _, provider) = make_provider();
        let spec_json =
            serde_json::to_string(&cron_spec("0 * * * *", "America/New_York")).unwrap();
        let created = provider
            .invoke("create-job", &[Value::String(spec_json)], &ctx())
            .expect("valid cron must be accepted");
        match created {
            ProcedureResult::Rows(rows) => assert_eq!(rows.len(), 1),
            other => panic!("expected Rows, got {other:?}"),
        }
    }

    #[test]
    fn update_job_with_invalid_cron_returns_invalid_argument() {
        // update-job must apply the same schedule validation as
        // create-job so a bad cron cannot slip in via an update.
        let (_, _, provider) = make_provider();
        let created = provider
            .invoke(
                "create-job",
                &[Value::String(serde_json::to_string(&valid_spec()).unwrap())],
                &ctx(),
            )
            .unwrap();
        let job_id = match created {
            ProcedureResult::Rows(mut rows) => rows.remove(0),
            other => panic!("expected Rows, got {other:?}"),
        };
        let bad_spec_json =
            serde_json::to_string(&cron_spec("not a valid cron", "UTC")).unwrap();
        let err = provider
            .invoke(
                "update-job",
                &[job_id, Value::S64(1), Value::String(bad_spec_json)],
                &ctx(),
            )
            .unwrap_err();
        match err {
            ProcedureError::InvalidArgument(msg) => {
                assert!(msg.contains("schedule"), "unexpected message: {msg}");
            }
            other => panic!("expected InvalidArgument, got {other:?}"),
        }
    }

    #[test]
    fn cancel_execution_signals_registry_for_running_execution() {
        // cancel-execution must raise the cooperative-cancellation
        // flag in addition to writing the Cancelled terminal state.
        // A Running execution's in-flight target — or the dispatcher's
        // post-invoke check — polls this flag to bail early. If we
        // only wrote the terminal state (as before), the sync
        // invocation would complete and record Succeeded, silently
        // ignoring the caller's intent.
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let registry = Arc::new(crate::cancel::ChronosCancellationRegistry::new());
        let provider = ChronosProcedureProvider::new_with_registry(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            Arc::clone(&registry),
        );

        // Seed a Running execution + owning occurrence + job so
        // cancel-execution's occurrence-transition also succeeds.
        let job = inmem
            .create_job(valid_spec(), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let occ_id = uuid::Uuid::now_v7();
        let occ = crate::types::Occurrence {
            id: occ_id,
            job_id: job.id,
            job_revision: 1,
            scheduled_at: Datetime::from_unix_secs(1_050),
            eligible_at: Datetime::from_unix_secs(1_050),
            deadline_at: None,
            state: crate::types::OccurrenceState::Running,
            created_at: Datetime::from_unix_secs(1_000),
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ], None)
            .unwrap();
        let exec = inmem
            .create_execution(occ_id, job.id, 1, None, Datetime::from_unix_secs(1_050))
            .unwrap();
        // Transition to Running to model an in-flight invocation.
        inmem
            .mark_execution_running(exec.id, Datetime::from_unix_secs(1_060))
            .unwrap();

        // Pre-condition: flag not set.
        assert!(!registry.is_cancelled(exec.id));

        provider
            .invoke(
                "cancel-execution",
                &[Value::String(exec.id.to_string())],
                &ctx(),
            )
            .unwrap();

        // Post-condition: flag set (in addition to the terminal write
        // — that behavior is covered by the pre-existing
        // `cancel_execution_transitions_pending_to_cancelled` test).
        assert!(
            registry.is_cancelled(exec.id),
            "cancel-execution must raise the cooperative cancellation flag",
        );
        // Provider's registry handle should point at the same
        // underlying set — sanity-check the accessor.
        assert!(provider.cancellation_registry().is_cancelled(exec.id));
    }

    // -----------------------------------------------------------------
    // Audit emission — ADR-0015 §Consequences lifecycle events 1-3.
    // Event 4 (execution.blocked) lives in `dispatcher.rs::tests`.
    // -----------------------------------------------------------------

    /// In-memory [`AuditSink`] that records every event it receives.
    /// Used by the audit-emission tests to assert kind / action /
    /// outcome / subject / resource / field shapes without pulling
    /// the real secure-log backend.
    #[derive(Debug, Default)]
    struct RecorderSink(std::sync::Mutex<Vec<AuditEvent>>);

    impl AuditSink for RecorderSink {
        fn record(&self, event: AuditEvent) -> wasmos_audit::AuditId {
            self.0.lock().unwrap().push(event);
            vec![0u8; 32]
        }
    }

    impl RecorderSink {
        fn events(&self) -> Vec<AuditEvent> {
            self.0.lock().unwrap().clone()
        }
    }

    fn make_provider_with_audit() -> (
        Arc<InMemoryStore>,
        Arc<VirtualClock>,
        Arc<RecorderSink>,
        ChronosProcedureProvider,
    ) {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let sink = Arc::new(RecorderSink::default());
        let provider = ChronosProcedureProvider::new_with_registry_and_audit(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            Arc::new(crate::cancel::ChronosCancellationRegistry::new()),
            Arc::clone(&sink) as Arc<dyn AuditSink>,
        );
        (inmem, vclock, sink, provider)
    }

    #[test]
    fn create_job_emits_success_audit_event_with_expected_shape() {
        let (_, _, sink, provider) = make_provider_with_audit();
        let spec = valid_spec();
        let spec_json = serde_json::to_string(&spec).unwrap();
        let result = provider
            .invoke("create-job", &[Value::String(spec_json)], &ctx())
            .unwrap();
        let job_id_str = match result {
            ProcedureResult::Rows(mut rows) => match rows.remove(0) {
                Value::String(s) => s,
                other => panic!("expected job id string, got {other:?}"),
            },
            other => panic!("expected Rows, got {other:?}"),
        };

        let events = sink.events();
        assert_eq!(events.len(), 1, "one audit event per create-job success");
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.chronos.job.create");
        assert_eq!(e.action, "create-job");
        assert_eq!(e.outcome, Outcome::Success);
        // Caller principal is stringified per ADR-0016 §Field
        // conventions. `ctx()`'s principal is "operator" and Chronos
        // lifts it to PrincipalKind::Service in S1.
        assert_eq!(e.subject.as_deref(), Some("service:operator"));
        assert_eq!(
            e.resource.as_deref(),
            Some("job:prod/nightly"),
            "resource must be `job:{{namespace}}/{{name}}`",
        );
        // Required fields per the emission-site contract.
        let job_id_field = e.fields.iter().find(|f| f.key == "job-id").unwrap();
        assert_eq!(job_id_field.value, job_id_str);
        let rev_field = e.fields.iter().find(|f| f.key == "revision").unwrap();
        assert_eq!(rev_field.value, "1");
    }

    #[test]
    fn update_job_on_nonexistent_emits_failure_audit_event() {
        let (_, _, sink, provider) = make_provider_with_audit();
        let bogus_id = uuid::Uuid::now_v7().to_string();
        let spec_json = serde_json::to_string(&valid_spec()).unwrap();
        let err = provider
            .invoke(
                "update-job",
                &[
                    Value::String(bogus_id.clone()),
                    Value::S64(1),
                    Value::String(spec_json),
                ],
                &ctx(),
            )
            .unwrap_err();
        assert!(matches!(err, ProcedureError::NotFound));

        let events = sink.events();
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.chronos.job.update");
        assert_eq!(e.action, "update-job");
        assert_eq!(
            e.outcome,
            Outcome::Failure,
            "NotFound from the store is a system Failure, not a Denied — \
             capability denial is a distinct outcome per ADR-0016",
        );
        assert_eq!(e.subject.as_deref(), Some("service:operator"));
        assert_eq!(e.resource.as_deref(), Some("job:prod/nightly"));
        let job_id_field = e.fields.iter().find(|f| f.key == "job-id").unwrap();
        assert_eq!(job_id_field.value, bogus_id);
        let exp = e
            .fields
            .iter()
            .find(|f| f.key == "expected-revision")
            .unwrap();
        assert_eq!(exp.value, "1");
    }

    #[test]
    fn update_job_success_emits_new_revision_field() {
        // Ensures the update-job Success path records both
        // `expected-revision` and `new-revision` fields for conflict
        // debugging — the emission-site contract on
        // `wasmos.chronos.job.update`.
        let (_, _, sink, provider) = make_provider_with_audit();
        let spec_json = serde_json::to_string(&valid_spec()).unwrap();
        let created = provider
            .invoke("create-job", &[Value::String(spec_json.clone())], &ctx())
            .unwrap();
        let job_id = match created {
            ProcedureResult::Rows(mut rows) => match rows.remove(0) {
                Value::String(s) => s,
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        // Clear the create event so we assert only the update.
        sink.0.lock().unwrap().clear();

        provider
            .invoke(
                "update-job",
                &[
                    Value::String(job_id.clone()),
                    Value::S64(1),
                    Value::String(spec_json),
                ],
                &ctx(),
            )
            .unwrap();

        let events = sink.events();
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.chronos.job.update");
        assert_eq!(e.outcome, Outcome::Success);
        assert_eq!(
            e.fields
                .iter()
                .find(|f| f.key == "expected-revision")
                .unwrap()
                .value,
            "1",
        );
        assert_eq!(
            e.fields.iter().find(|f| f.key == "new-revision").unwrap().value,
            "2",
            "successful update bumps revision by 1",
        );
    }

    #[test]
    fn delete_job_success_emits_audit_event_with_id_only_resource() {
        // Delete records the resource as `job:{id}` since namespace/name
        // are unreadable after a successful delete — matches the
        // emission-site contract in the module docs.
        let (_, _, sink, provider) = make_provider_with_audit();
        let spec_json = serde_json::to_string(&valid_spec()).unwrap();
        let created = provider
            .invoke("create-job", &[Value::String(spec_json)], &ctx())
            .unwrap();
        let job_id = match created {
            ProcedureResult::Rows(mut rows) => match rows.remove(0) {
                Value::String(s) => s,
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        sink.0.lock().unwrap().clear();

        provider
            .invoke(
                "delete-job",
                &[Value::String(job_id.clone()), Value::S64(1)],
                &ctx(),
            )
            .unwrap();

        let events = sink.events();
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.chronos.job.delete");
        assert_eq!(e.action, "delete-job");
        assert_eq!(e.outcome, Outcome::Success);
        assert_eq!(e.subject.as_deref(), Some("service:operator"));
        assert_eq!(
            e.resource.as_deref(),
            Some(format!("job:{job_id}").as_str()),
            "delete records id-only resource per the emission contract",
        );
        assert_eq!(
            e.fields.iter().find(|f| f.key == "job-id").unwrap().value,
            job_id,
        );
    }

    #[test]
    fn ten_procedures_still_present_after_audit_wiring() {
        // Guardrail: the audit refactor must not have dropped any of
        // the ten procedures — the S7 procedure_names test only asserts
        // the count, but this file has its own equivalent
        // (`procedures_returns_ten_definitions_under_wasmos_chronos_schema`)
        // and we mirror the count here so a regression in
        // `new_with_registry_and_audit` wiring is caught locally.
        let (_, _, _, provider) = make_provider_with_audit();
        assert_eq!(provider.procedures().len(), 10);
    }
}
