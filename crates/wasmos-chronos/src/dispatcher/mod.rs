//! Dispatcher — invokes targets for eligible occurrences and
//! retry-ready executions.
//!
//! S1 keeps the dispatcher **synchronous**. `ProcedureDispatcher`
//! from `wasmos-sql-types` is itself sync (its own sync↔async
//! bridge lives inside the SqlService impl, mirroring
//! wasmos-scheduler §Sync-invoke → async-tokio). The async driver
//! that periodically calls [`Dispatcher::tick`] lands in S1g
//! alongside the `ProcedureProvider` wiring.
//!
//! # Per-tick flow
//!
//! 1. Scan eligible occurrences (`state = Pending`, `eligible_at <=
//!    now`). For each: fetch the owning job, create the first
//!    [`Execution`], transition the occurrence to `Running`, invoke
//!    the target, record the terminal state.
//! 2. Scan ready executions (`state = Pending`, `next_attempt_at
//!    <= now`) — these are retries created in a prior tick. Same
//!    invoke path; the occurrence is already in `RetryWait` and
//!    transitions back through `Running` here.
//!
//! # Retry classification
//!
//! Structured errors returned by targets carry `retryable: bool`.
//! Chronos honors that flag, then consults
//! [`crate::types::RetryPolicy::maximum_attempts`] via
//! [`crate::core::retry_delay`]. Retryable failures within budget
//! create a fresh [`Execution`] with `next_attempt_at = now +
//! delay`; retryable-but-exhausted or non-retryable failures
//! terminate the occurrence.
//!
//! # Argument encoding (S1)
//!
//! Service-target invocation is stub-simple: Chronos passes an
//! **empty** argument list to `ProcedureDispatcher::dispatch`
//! regardless of the target's `argument_encoding`. S2 wires proper
//! argument decoding (JSON → `Vec<Value>` conversion, WIT value
//! marshalling, etc.). S1 tests exercise no-arg service targets,
//! which are sufficient for the S1 exit criterion.
//!
//! # Capability enforcement
//!
//! S2b wires the dispatch-time check via a [`CapabilityChecker`]
//! trait. Dispatcher accepts an optional
//! `Arc<dyn CapabilityChecker>` on construction; when set, the
//! dispatcher calls `check_dispatch(&principal, &capability)` before
//! invoking each target. Deny transitions the Occurrence to
//! `Blocked` (spec §18); Permit proceeds.
//!
//! The trait is deliberately local to Chronos rather than depending
//! on `wasmos-capability-authority` directly — keeps this crate's
//! dep tree light. A production adapter that wraps
//! `wasmos_capability_authority::CapabilityAuthority` lives outside
//! this crate (e.g. in `wasmos-chronos-e2e` or wherever the boot
//! wiring assembles the dispatcher).
//!
//! Per-attempt re-checking (spec §Capability enforcement D7) is
//! implicit: each retry creates a new Execution and flows through
//! `run_execution` again, which re-invokes the checker. A running
//! execution cannot detect a mid-flight revocation without push
//! notifications from the authority (a filed follow-up).
//!
//! # Jitter
//!
//! Retry backoff jitter uses a per-dispatcher SplitMix64 PRNG
//! seeded once at construction. Deterministic per-dispatcher-instance
//! (good for tests), non-deterministic across instances (adequate
//! avoidance of retry-storm thundering herd — real system-random is
//! a follow-up when the workspace picks a `rand` dep).
//!
//! # Timeout enforcement
//!
//! Spec §15 defines three timeout fields on
//! [`crate::types::TimeoutPolicy`]:
//!
//! - `start_timeout` — max wait between dispatch and start-report.
//!   **No-op in S1.** [`Dispatcher::run_execution`] calls
//!   `mark_execution_running` synchronously right before invoking
//!   the target, so the gap between dispatch and "started" is
//!   effectively zero. Wiring returns once the dispatcher grows a
//!   separate claim → run pipeline (worker fleet, S3+).
//! - `execution_timeout` — max wall-clock runtime for a single
//!   attempt. **Enforced here on native targets.** When `Some(d)`
//!   and a multi-thread tokio runtime is present,
//!   [`Dispatcher::invoke_target`] wraps the sync
//!   `ProcedureDispatcher::dispatch` call in
//!   [`tokio::task::block_in_place`] + [`tokio::time::timeout`]
//!   over a [`tokio::task::spawn_blocking`] closure. On elapse the
//!   execution transitions to `Expired` and the occurrence to
//!   `Expired` — retries are **not** scheduled (the target could
//!   still be running server-side; a fresh attempt racing that is
//!   not what "timed out" semantics wants). Sync-only test paths
//!   without an ambient runtime fall through to a direct call and
//!   log a warning — the timeout is effectively disabled there.
//!   On `wasm32-*` targets the fallback is *always* taken: tokio's
//!   `rt-multi-thread` feature is unavailable there (no OS threads,
//!   no `block_in_place`, no `spawn_blocking`), and there is no way
//!   to preempt a synchronous dispatch on a single-threaded guest
//!   world regardless. See `docs/design/chronos-wasm32-status.md`.
//! - `cancellation_grace_period` — grace after cancellation before
//!   forcible stop. **Not enforced directly.** Chronos's synchronous
//!   invocation cannot forcibly stop an in-flight target; only
//!   cooperative cancellation via revocation notifications from the
//!   capability authority can, and that lands with the push-based
//!   revocation follow-up documented above.
//!
//! # Cooperative cancellation (spec §15.3)
//!
//! The dispatcher consults a [`ChronosCancellationRegistry`] at two
//! points around each invocation:
//!
//! 1. **Pre-invoke** — if the flag is already set (because
//!    `cancel-execution` raced ahead of `run_execution`), the
//!    dispatcher records `Cancelled` immediately and does not invoke
//!    the target.
//! 2. **Post-invoke** — if the flag was raised during the invocation,
//!    the dispatcher overrides a `Success` outcome with `Cancelled`.
//!    The target's side effects may have committed, but Chronos's
//!    bookkeeping reflects the caller's intent.
//!
//! Targets that opt into cooperation can poll the registry directly
//! (via a Chronos-side handle keyed off `execution-id`) and bail
//! early. Targets that ignore the flag still finish their current
//! call — the dispatcher's post-invoke check is the safety net.
//!
//! The registry entry is cleared at end-of-execution to prevent
//! unbounded HashSet growth. See [`crate::cancel`] for the store.

use std::sync::{Arc, Mutex};

use wasmos_audit::{AuditEvent, AuditSink, NullAuditSink, Outcome};
use wasmos_metrics::{DenialCounter, NullDenialCounter};
use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::ProcedureResult;
use wasmos_sql_types::CancelToken;

use wasmos_time::Clock;

use crate::cancel::ChronosCancellationRegistry;
use crate::store::{ChronosStore, InsertResult};
use crate::types::{
    ConcurrencyPolicy, Datetime, Execution, ExecutionError, ExecutionId, ExecutionResult,
    ExecutionState, InvocationTarget, Job, JobId, Occurrence, OccurrenceId, OccurrenceState,
    PageRequest, PrincipalRef, QueueOverflowPolicy, QueuePolicy, SchedulerError,
};

/// Capability-authority gate consulted before each dispatch.
///
/// Chronos supplies the delegated principal from `execution-identity`
/// and a capability derived from the job's target (typically
/// `wasmos:chronos/dispatch@target=<schema>/<procedure>`). The
/// implementor returns `Ok(())` on permit or `Err(reason)` on deny.
///
/// The trait is intentionally minimal — Chronos owns everything
/// above `check_dispatch` (deriving the capability string, mapping
/// PrincipalRef, transitioning state on deny). Production wraps
/// `wasmos_capability_authority::CapabilityAuthority` in an adapter
/// that lives outside this crate to keep the dep tree light.
pub trait CapabilityChecker: Send + Sync {
    /// Check whether `principal` may dispatch `capability`. On deny
    /// the returned reason is stapled onto the Occurrence's
    /// `blocked_reason` and logged.
    fn check_dispatch(
        &self,
        principal: &PrincipalRef,
        capability: &str,
    ) -> Result<(), String>;
}

/// Dispatcher configuration.
#[derive(Debug, Clone, Copy)]
pub struct DispatcherConfig {
    /// Max eligible occurrences to process per tick.
    pub occurrence_batch: u32,
    /// Max ready executions (retries) to process per tick.
    pub execution_batch: u32,
}

impl Default for DispatcherConfig {
    fn default() -> Self {
        Self {
            occurrence_batch: 100,
            execution_batch: 100,
        }
    }
}

/// Internal outcome of one [`Dispatcher::invoke_target`] call.
///
/// Distinguishes a `TimedOut` failure from a plain `Failed` failure so
/// [`Dispatcher::run_execution`] can route the two down different
/// terminal transitions (spec §15: timeouts route to `Expired`, not
/// `Failed`, and never retry).
enum DispatchOutcome {
    /// Target returned a successful [`ProcedureResult`].
    Success(ProcedureResult),
    /// Target returned an error (or the target kind was
    /// unsupported); classified per the retry policy by
    /// [`Dispatcher::handle_failure`].
    Failed(ExecutionError),
    /// `execution_timeout` elapsed before the target returned.
    /// Terminal — no retry, occurrence → `Expired`.
    ///
    /// Only constructed on native targets — wasm32 cannot enforce
    /// the timeout (no OS threads to bound a sync dispatch) so the
    /// variant is unreachable there, and `#[allow(dead_code)]` is
    /// applied conditionally to silence the resulting dead-code
    /// warning without hiding it on native where the variant is
    /// meaningfully live.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    TimedOut(ExecutionError),
}

/// Portable payload the destination-side [`Dispatcher::resume_from_migration`]
/// accepts to materialise a migrated [`Execution`] without minting a
/// fresh row.
///
/// Mirrors the field set that
/// `wasmos_chronos_continuity::ChronosExecutionMigration` carries across
/// the substrate boundary — that crate's `ChronosExecutionMigration::
/// to_resume_request` and `ChronosContinuityBridge::restore_and_resume`
/// translate their own record into this type before handing it in here.
/// Kept native to `wasmos-chronos` so the dispatcher's accept path does
/// not pull the `wasm-continuity` dep tree into this crate (the same
/// isolation reason `wasmos-chronos-continuity` lives in its own
/// workspace).
///
/// Every field here is preserved verbatim onto the destination's
/// [`Execution`] row:
///
/// - `execution_id` — the SAME UUID the source assigned; the load-
///   bearing invariant of the migration protocol.
/// - `attempt_number` — 1-based; **not** reset on migration.
/// - `state` — must **not** be terminal. A terminal-state migration is
///   a bug on the source side (nothing to resume) and is rejected with
///   [`SchedulerError::InvalidPolicy`].
/// - `next_attempt_at` — retry-backoff cursor; the destination gates
///   dispatch on it just as it would for a locally-scheduled retry.
/// - `cancel_requested` — the live cancel flag; seeded into the
///   destination's [`ChronosCancellationRegistry`] before dispatch so
///   an in-flight cancel is not lost across the boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionResumeRequest {
    /// Chronos-side execution identifier — same UUID on both sides of
    /// the boundary.
    pub execution_id: ExecutionId,
    /// Parent occurrence — the destination must already have this
    /// occurrence (materialised by the same job on both replicas).
    pub occurrence_id: OccurrenceId,
    /// Parent job — the destination must already have this job.
    pub job_id: JobId,
    /// 1-based Chronos attempt count — preserved verbatim.
    pub attempt_number: u32,
    /// Chronos [`ExecutionState`] at source freeze time. Typically
    /// [`ExecutionState::Running`] (mid-flight migration) or
    /// [`ExecutionState::Pending`] (planned move of a retry-waiting
    /// execution). Terminal states are rejected.
    pub state: ExecutionState,
    /// Retry-backoff cursor. `None` = ready immediately; `Some(t)` =
    /// the destination leaves the execution `Pending` and the next
    /// regular dispatcher tick picks it up when `t` elapses.
    pub next_attempt_at: Option<Datetime>,
    /// Whether a cancel was in flight at freeze time.
    pub cancel_requested: bool,
}

/// Summary of one dispatcher tick.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DispatcherReport {
    /// Occurrences transitioned from Pending → dispatch.
    pub occurrences_dispatched: usize,
    /// New executions started (first attempts + retries).
    pub executions_started: usize,
    /// Executions completed successfully.
    pub executions_succeeded: usize,
    /// Executions completed with a non-retryable or budget-exhausted
    /// failure.
    pub executions_failed: usize,
    /// New retry executions created because a prior attempt failed
    /// retryably within budget.
    pub retries_scheduled: usize,
    /// Per-item errors captured without stopping the tick.
    pub errors: Vec<(uuid::Uuid, SchedulerError)>,
}

mod procedure_slot;
pub use procedure_slot::{
    new_procedure_dispatcher_slot, BootStubDispatcher, ProcedureDispatcherSlot,
};

mod target_seams;
pub use target_seams::{
    new_actor_target_dispatcher_slot, new_component_target_dispatcher_slot,
    ActorTargetDispatcher, ActorTargetDispatcherSlot, ComponentTargetDispatcher,
    ComponentTargetDispatcherSlot, NullActorTargetDispatcher, NullComponentTargetDispatcher,
    ACTOR_RUNTIME_UNAVAILABLE_CODE, COMPONENT_RUNTIME_UNAVAILABLE_CODE,
};

mod helpers;
use helpers::{build_context, derive_dispatch_capability, principal_subject};

mod prng;
use prng::SplitMix64;

mod invoke;

#[cfg(test)]
mod tests;

/// The dispatcher.
pub struct Dispatcher {
    store: Arc<dyn ChronosStore>,
    clock: Arc<dyn Clock>,
    procedure_dispatcher: ProcedureDispatcherSlot,
    config: DispatcherConfig,
    jitter: Mutex<SplitMix64>,
    checker: Option<Arc<dyn CapabilityChecker>>,
    /// Cooperative-cancellation signal store. Consulted before and
    /// after each invocation; see the module docs' "Cooperative
    /// cancellation" section.
    cancellation: Arc<ChronosCancellationRegistry>,
    /// Evidentiary audit sink. Emits
    /// `wasmos.chronos.execution.blocked` when a dispatch-time
    /// capability check denies — the revocation-triggered-blocking
    /// event committed by ADR-0015 §Consequences. Defaults to
    /// [`NullAuditSink`]; production wiring installs a real backend
    /// via [`Dispatcher::with_audit_sink`] or through
    /// [`crate::install::install_all`].
    audit: Arc<dyn AuditSink>,
    /// ADR-0016 companion — aggregate denial counter. Bumped
    /// alongside the audit emission above, keyed by
    /// `(kind = "wasmos.chronos.execution.blocked", tenant,
    /// capability = derived-dispatch-cap,
    /// subject_kind = job.identity.principal.kind)`. Defaults to
    /// [`NullDenialCounter`]; production wiring installs the shared
    /// [`wasmos_metrics::InMemoryDenialCounter`] via
    /// [`Dispatcher::with_metrics`] or through
    /// [`crate::install::install_all`] +
    /// [`crate::install::InstallOptions::metrics`].
    metrics: Arc<dyn DenialCounter>,
    /// Runtime-owned tenant string stamped onto every metric bump. The
    /// runtime bootstrap resolves this from `audit.tenant` +
    /// env-var fallbacks (see `wasmos-runtime`'s `audit_boot`) so
    /// the same tenant identity flows through audit and metrics.
    /// Empty string on the default-constructor path; production
    /// wiring sets a real value via [`Dispatcher::with_metrics`].
    tenant: String,
    /// Slot for the `actor`-target dispatcher (ADR-0015 §Rollout S5).
    /// Defaults to [`NullActorTargetDispatcher`]; production wiring
    /// installs an embedder-supplied backend (e.g. a girder-backed
    /// impl once girder's runtime is composed into the deployment)
    /// via [`Dispatcher::with_actor_dispatcher`] or through
    /// [`crate::install::install_all`] +
    /// [`crate::install::InstallOptions::actor_dispatcher`].
    actor_dispatcher: ActorTargetDispatcherSlot,
    /// Slot for the `component`-target dispatcher (ADR-0015 §Rollout
    /// S5). Symmetric with [`Self::actor_dispatcher`]. Defaults to
    /// [`NullComponentTargetDispatcher`].
    component_dispatcher: ComponentTargetDispatcherSlot,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dispatcher")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Dispatcher {
    /// Construct a dispatcher.
    ///
    /// The dispatcher gets a fresh, standalone
    /// [`ChronosCancellationRegistry`]. Callers that also wire a
    /// procedure provider — where `cancel-execution` needs to signal
    /// into the *same* registry — should construct one explicitly and
    /// pass it via [`Dispatcher::with_cancellation_registry`].
    pub fn new(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        procedure_dispatcher: Arc<dyn ProcedureDispatcher>,
        config: DispatcherConfig,
    ) -> Self {
        Self::new_with_slot(
            store,
            clock,
            new_procedure_dispatcher_slot(procedure_dispatcher),
            config,
        )
    }

    /// Construct a dispatcher over an already-shared procedure-
    /// dispatcher slot. Used by [`crate::install::install_all`] so
    /// wasmos-runtime bootstrap can late-swap the reach-back
    /// dispatcher after the SqlService is built. Direct callers
    /// typically prefer [`Dispatcher::new`].
    pub fn new_with_slot(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        procedure_dispatcher: ProcedureDispatcherSlot,
        config: DispatcherConfig,
    ) -> Self {
        // Seed from monotonic clock — deterministic-per-instance but
        // varied across instances / restarts.
        let seed = clock.monotonic_ns() ^ 0xDEADBEEFCAFEBABE_u64;
        Self {
            store,
            clock,
            procedure_dispatcher,
            config,
            jitter: Mutex::new(SplitMix64::new(seed)),
            checker: None,
            cancellation: Arc::new(ChronosCancellationRegistry::new()),
            audit: Arc::new(NullAuditSink::new()),
            metrics: Arc::new(NullDenialCounter::new()),
            tenant: String::new(),
            actor_dispatcher: new_actor_target_dispatcher_slot(Arc::new(
                NullActorTargetDispatcher,
            )),
            component_dispatcher: new_component_target_dispatcher_slot(Arc::new(
                NullComponentTargetDispatcher,
            )),
        }
    }

    /// Replace the reach-back [`ProcedureDispatcher`]. Called by boot
    /// code once the SqlService (or equivalent) is up and can serve
    /// as the reach-back target. Cheap — a single mutex swap.
    pub fn set_procedure_dispatcher(&self, new: Arc<dyn ProcedureDispatcher>) {
        let mut slot = self
            .procedure_dispatcher
            .lock()
            .expect("procedure dispatcher slot poisoned");
        *slot = new;
    }

    /// Handle to this dispatcher's late-swap slot. Boot code that
    /// wants to swap externally (rather than through
    /// [`Self::set_procedure_dispatcher`]) can hold the returned
    /// `Arc` and mutate it directly.
    #[must_use]
    pub fn procedure_dispatcher_slot(&self) -> ProcedureDispatcherSlot {
        Arc::clone(&self.procedure_dispatcher)
    }

    /// Install an [`ActorTargetDispatcher`] backend, overriding the
    /// default [`NullActorTargetDispatcher`]. Chainable builder.
    ///
    /// Called by embedders that have a real actor runtime available
    /// at Chronos construction time. When the runtime is only
    /// available *after* Chronos has booted (the same chicken-and-egg
    /// as [`ProcedureDispatcherSlot`]), use
    /// [`Self::set_actor_dispatcher`] or hold the returned
    /// [`Self::actor_dispatcher_slot`] handle and swap directly.
    #[must_use]
    pub fn with_actor_dispatcher(self, actor: Arc<dyn ActorTargetDispatcher>) -> Self {
        Self {
            actor_dispatcher: new_actor_target_dispatcher_slot(actor),
            ..self
        }
    }

    /// Install a [`ComponentTargetDispatcher`] backend, overriding
    /// the default [`NullComponentTargetDispatcher`]. Chainable
    /// builder. Symmetric with [`Self::with_actor_dispatcher`].
    #[must_use]
    pub fn with_component_dispatcher(
        self,
        component: Arc<dyn ComponentTargetDispatcher>,
    ) -> Self {
        Self {
            component_dispatcher: new_component_target_dispatcher_slot(component),
            ..self
        }
    }

    /// Late-swap the actor-target dispatcher. Boot code calls this
    /// once the girder runtime (or equivalent) is up. Cheap — a
    /// single mutex swap.
    pub fn set_actor_dispatcher(&self, new: Arc<dyn ActorTargetDispatcher>) {
        let mut slot = self
            .actor_dispatcher
            .lock()
            .expect("actor-target dispatcher slot poisoned");
        *slot = new;
    }

    /// Late-swap the component-target dispatcher. Symmetric with
    /// [`Self::set_actor_dispatcher`].
    pub fn set_component_dispatcher(&self, new: Arc<dyn ComponentTargetDispatcher>) {
        let mut slot = self
            .component_dispatcher
            .lock()
            .expect("component-target dispatcher slot poisoned");
        *slot = new;
    }

    /// Handle to the actor-target dispatcher's late-swap slot.
    /// Symmetric with [`Self::procedure_dispatcher_slot`].
    #[must_use]
    pub fn actor_dispatcher_slot(&self) -> ActorTargetDispatcherSlot {
        Arc::clone(&self.actor_dispatcher)
    }

    /// Handle to the component-target dispatcher's late-swap slot.
    /// Symmetric with [`Self::procedure_dispatcher_slot`].
    #[must_use]
    pub fn component_dispatcher_slot(&self) -> ComponentTargetDispatcherSlot {
        Arc::clone(&self.component_dispatcher)
    }

    /// Construct with [`DispatcherConfig::default`].
    pub fn with_default_config(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        procedure_dispatcher: Arc<dyn ProcedureDispatcher>,
    ) -> Self {
        Self::new(store, clock, procedure_dispatcher, DispatcherConfig::default())
    }

    /// Enable dispatch-time capability enforcement. Without this
    /// call the dispatcher runs without a checker — every dispatch
    /// succeeds the (missing) gate.
    #[must_use]
    pub fn with_checker(mut self, checker: Arc<dyn CapabilityChecker>) -> Self {
        self.checker = Some(checker);
        self
    }

    /// Share an externally-owned [`ChronosCancellationRegistry`] with
    /// the dispatcher. Wire the same `Arc` into
    /// [`crate::procedures::ChronosProcedureProvider::new_with_registry`]
    /// so `cancel-execution` and this dispatcher observe the same
    /// signals. Without this call the dispatcher owns a standalone
    /// registry — sufficient for tests that drive both sides directly.
    #[must_use]
    pub fn with_cancellation_registry(
        mut self,
        registry: Arc<ChronosCancellationRegistry>,
    ) -> Self {
        self.cancellation = registry;
        self
    }

    /// Handle onto this dispatcher's cancellation registry. Callers
    /// that constructed the dispatcher with
    /// [`Dispatcher::new`] / [`Dispatcher::with_default_config`] (i.e.
    /// with the auto-generated registry) use this to hand the same
    /// registry to a matching procedure provider without re-wiring.
    #[must_use]
    pub fn cancellation_registry(&self) -> Arc<ChronosCancellationRegistry> {
        Arc::clone(&self.cancellation)
    }

    /// Wire an evidentiary audit sink into this dispatcher. Emits
    /// `wasmos.chronos.execution.blocked` with `Outcome::Denied` when
    /// [`CapabilityChecker::check_dispatch`] denies — the
    /// revocation-triggered-blocking event committed by ADR-0015
    /// §Consequences. Without this call the dispatcher records into
    /// a [`NullAuditSink`] (test/pre-provision shape).
    #[must_use]
    pub fn with_audit_sink(mut self, audit: Arc<dyn AuditSink>) -> Self {
        self.audit = audit;
        self
    }

    /// Wire an aggregate denial counter + the runtime-owned tenant
    /// string into this dispatcher. Bumps
    /// `wasmos.chronos.execution.blocked` on the same denial path
    /// [`Dispatcher::with_audit_sink`] emits the audit event on; the
    /// two are complementary (audit for per-event evidence, metrics
    /// for per-tenant/per-capability aggregates operators alert on).
    /// Without this call the dispatcher bumps a
    /// [`NullDenialCounter`] (test/pre-provision shape).
    #[must_use]
    pub fn with_metrics(
        mut self,
        metrics: Arc<dyn DenialCounter>,
        tenant: impl Into<String>,
    ) -> Self {
        self.metrics = metrics;
        self.tenant = tenant.into();
        self
    }

    /// Accept a migrated [`Execution`] on the destination side
    /// (ADR-0015 §Rollout S7 continuity-migration accept path).
    ///
    /// Reconciles the destination store with the migration payload:
    ///
    /// 1. If no execution with the payload's `execution_id` exists
    ///    locally, insert one carrying the migrated `attempt_number`,
    ///    `next_attempt_at`, and (Pending) state via
    ///    [`ChronosStore::insert_execution`]. The store MUST honour
    ///    the supplied `id` — that is the entire point of the
    ///    migration protocol.
    /// 2. If an execution with that id already exists and its
    ///    `attempt_count` matches the payload, treat this as a
    ///    duplicate delivery: emit the resume audit event with
    ///    `duplicate = true` and return without a second dispatch.
    ///    Mismatched attempts return [`SchedulerError::Conflict`]
    ///    rather than overwrite silently.
    /// 3. Seed the [`ChronosCancellationRegistry`] with
    ///    `cancel_requested` so an in-flight cancel is not lost across
    ///    the boundary. The dispatcher's usual `bind_token` fold-in
    ///    then propagates the flag onto the fresh token the run loop
    ///    mints.
    /// 4. Emit an evidentiary `wasmos.chronos.execution.resumed` audit
    ///    event distinguishing this from a fresh dispatch — operators
    ///    can pivot dashboards on the event kind to see cross-node
    ///    ownership movement without diffing store rows.
    /// 5. If `next_attempt_at` is in the future, stop here: the
    ///    execution is inserted in Pending state and the regular
    ///    dispatcher tick will pick it up via
    ///    [`ChronosStore::scan_ready_executions`] once the retry
    ///    backoff elapses. Otherwise fall through to the shared
    ///    [`Self::run_execution`] pipeline that fresh-first-attempts
    ///    also traverse: capability gate → pre-invoke cancel check →
    ///    `mark_execution_running` → invoke target → complete +
    ///    occurrence terminal.
    ///
    /// # Fresh-vs-resume distinction
    ///
    /// The fresh-first-attempt path
    /// ([`Self::dispatch_new_occurrence`]) calls
    /// [`ChronosStore::create_execution`] which mints a new UUID; the
    /// resume path here calls [`ChronosStore::insert_execution`] which
    /// honours the supplied UUID. That is the ONLY divergence up to
    /// the dispatch pipeline — from `mark_execution_running` onward
    /// both paths share [`Self::run_execution`]. The audit event kind
    /// (`.resumed` vs. silent — fresh dispatch emits none), the
    /// idempotency shield (dup-detection on `execution_id`), and the
    /// cancel-flag seeding are the accept-path-specific arms.
    ///
    /// # Errors
    ///
    /// - [`SchedulerError::InvalidPolicy`] if the migration carries a
    ///   terminal `state` (there is nothing to resume).
    /// - [`SchedulerError::Conflict`] if the destination already has a
    ///   row for `execution_id` at a different `attempt_number`.
    /// - [`SchedulerError::NotFound`] surfaced through the returned
    ///   [`DispatcherReport::errors`] slot if the parent occurrence or
    ///   job are missing on the destination (source + destination
    ///   stores out of sync).
    /// - Any [`SchedulerError`] the underlying store returns from
    ///   `insert_execution`, `mark_execution_running`, or terminal
    ///   transitions.
    pub fn resume_from_migration(
        &self,
        request: ExecutionResumeRequest,
    ) -> Result<DispatcherReport, SchedulerError> {
        let mut report = DispatcherReport::default();
        let now = self.now_datetime();

        // Reject terminal-state migrations up front — the source
        // should never freeze a terminal execution (there's nothing
        // to resume). Kept as InvalidPolicy so callers can distinguish
        // this from a store / network failure.
        if matches!(
            request.state,
            ExecutionState::Succeeded
                | ExecutionState::Failed
                | ExecutionState::Cancelled
                | ExecutionState::Expired
        ) {
            return Err(SchedulerError::InvalidPolicy(format!(
                "resume_from_migration: refusing terminal-state migration \
                 (execution {}, state {:?}) — the source should not have frozen this",
                request.execution_id, request.state,
            )));
        }

        // Look up parent occurrence + job on the destination. Missing
        // either means source + destination stores are out of sync;
        // record on report.errors and return without dispatching.
        let Some(occ) = self.store.get_occurrence(request.occurrence_id)? else {
            report.errors.push((
                request.execution_id,
                SchedulerError::NotFound(format!(
                    "resume_from_migration: occurrence {} missing on destination \
                     (source + destination stores out of sync for execution {})",
                    request.occurrence_id, request.execution_id,
                )),
            ));
            return Ok(report);
        };
        let Some(job) = self.store.get_job(request.job_id)? else {
            report.errors.push((
                request.execution_id,
                SchedulerError::NotFound(format!(
                    "resume_from_migration: job {} missing on destination \
                     (needed to dispatch execution {})",
                    request.job_id, request.execution_id,
                )),
            ));
            return Ok(report);
        };

        // Idempotency shield — a duplicate delivery of the same
        // migration is not an error. Compare attempt_number on the
        // existing row; mismatch is a genuine conflict (something
        // else took ownership).
        let existing = self.store.get_execution(request.execution_id)?;
        let (exec, is_duplicate) = match existing {
            Some(existing) => {
                if existing.attempt_count != request.attempt_number {
                    return Err(SchedulerError::Conflict(format!(
                        "resume_from_migration: destination has execution {} at attempt {}, \
                         migration carries attempt {} — refusing to overwrite",
                        request.execution_id,
                        existing.attempt_count,
                        request.attempt_number,
                    )));
                }
                (existing, true)
            }
            None => {
                // Fresh insert — build the row from the request. Seed
                // state = Pending; `run_execution` transitions to
                // Running immediately if we dispatch below. Preserving
                // the source's Running state directly would leave the
                // destination believing it had already started when the
                // dispatch loop had not yet claimed it.
                let exec = Execution {
                    id: request.execution_id,
                    occurrence_id: request.occurrence_id,
                    job_id: request.job_id,
                    state: ExecutionState::Pending,
                    attempt_count: request.attempt_number,
                    assigned_worker: None,
                    claim_id: None,
                    started_at: None,
                    completed_at: None,
                    next_attempt_at: request.next_attempt_at,
                    result: None,
                };
                match self.store.insert_execution(exec.clone())? {
                    InsertResult::Inserted => (exec, false),
                    // Raced with a peer accept path — treat as
                    // duplicate. Re-fetch so we return the row the
                    // store actually holds.
                    InsertResult::AlreadyExists => {
                        let existing = self
                            .store
                            .get_execution(request.execution_id)?
                            .ok_or_else(|| {
                                SchedulerError::InternalError(format!(
                                    "resume_from_migration: insert reported AlreadyExists \
                                     but the row is now missing (execution {})",
                                    request.execution_id,
                                ))
                            })?;
                        (existing, true)
                    }
                }
            }
        };

        // Seed the cancellation registry BEFORE `run_execution` calls
        // `bind_token`. `mark_cancel` on a fresh id pre-inserts a
        // cancelled placeholder token; the subsequent `bind_token`
        // detects the placeholder and folds the cancelled state onto
        // the dispatcher's fresh token — so the callee's context reads
        // cancelled from its very first poll. Only bump on a first
        // resume; a duplicate delivery would double-cancel harmlessly
        // but the audit trail cleaner without the extra bump.
        if request.cancel_requested && !is_duplicate {
            self.cancellation.mark_cancel(request.execution_id);
        }

        // Emit the resume audit event. Kind is
        // `wasmos.chronos.execution.resumed`, distinct from the fresh
        // dispatch path which emits no lifecycle event today (fresh
        // dispatches surface via the execution row + occurrence state
        // transitions only). Operators grepping the audit chain for
        // `resumed` see exactly the cross-node ownership handoffs.
        self.audit.record(
            AuditEvent::new(
                "wasmos.chronos.execution.resumed",
                "resume-execution-from-migration",
                Outcome::Success,
            )
            .with_subject(principal_subject(&job.identity.principal))
            .with_resource(format!("job:{}/{}", job.namespace, job.name))
            .with_field("execution-id", exec.id.to_string())
            .with_field("occurrence-id", exec.occurrence_id.to_string())
            .with_field("attempt-number", exec.attempt_count.to_string())
            .with_field("duplicate", is_duplicate.to_string())
            .with_field("cancel-requested", request.cancel_requested.to_string()),
        );

        // Duplicate-delivery no-op: the earlier resume already
        // dispatched (or scheduled the retry). Return the report
        // showing zero fresh dispatches; the caller can still see the
        // audit event to confirm the duplicate was recognised.
        if is_duplicate {
            return Ok(report);
        }

        // Retry-waiting migration: leave the execution Pending and let
        // the normal dispatcher tick pick it up when `next_attempt_at`
        // elapses. The accept path is an ingestion path — it does not
        // force early-fire.
        if let Some(next_at) = request.next_attempt_at {
            let ready = next_at.seconds < now.seconds
                || (next_at.seconds == now.seconds && next_at.nanoseconds <= now.nanoseconds);
            if !ready {
                return Ok(report);
            }
        }

        // Ready-now migration → shared dispatch pipeline. Mirror the
        // occurrence-state transition the fresh-first-attempt path
        // does before invoking `run_execution`.
        self.store
            .set_occurrence_state(occ.id, OccurrenceState::Running)?;
        report.executions_started += 1;
        self.run_execution(&exec, &occ, &job, now, &mut report)?;
        Ok(report)
    }

    /// Run one dispatcher tick.
    pub fn tick(&self) -> Result<DispatcherReport, SchedulerError> {
        let now = self.now_datetime();
        let mut report = DispatcherReport::default();

        // Phase 1: eligible occurrences — first-attempt path.
        let eligible = self
            .store
            .scan_eligible_occurrences(now, self.config.occurrence_batch)?;
        for occ in eligible {
            match self.dispatch_new_occurrence(&occ, now, &mut report) {
                Ok(()) => {}
                Err(e) => report.errors.push((occ.id, e)),
            }
        }

        // Phase 2: retry-ready executions.
        let ready = self
            .store
            .scan_ready_executions(now, self.config.execution_batch)?;
        for exec in ready {
            match self.dispatch_ready_execution(&exec, now, &mut report) {
                Ok(()) => {}
                Err(e) => report.errors.push((exec.id, e)),
            }
        }

        Ok(report)
    }

    fn dispatch_new_occurrence(
        &self,
        occ: &Occurrence,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        let Some(job) = self.store.get_job(occ.job_id)? else {
            // Job deleted between planner and dispatcher — skip the
            // occurrence rather than pretending to run.
            self.store
                .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
            return Ok(());
        };
        // Concurrency policy gate — spec §13.
        //
        // - `AllowOverlap` proceeds unconditionally.
        // - `ForbidOverlap` skips when the job has an active execution.
        // - `Replace` cancels the current active execution(s) and then
        //   dispatches the new occurrence.
        // - `Queue` compares active-execution count against
        //   `maximum_depth`, dispatching if there's room and applying
        //   the overflow policy (RejectNewest / DropOldest / Coalesce)
        //   if not.
        match &job.policies.concurrency {
            ConcurrencyPolicy::AllowOverlap => {}
            ConcurrencyPolicy::ForbidOverlap => {
                if self.store.has_active_execution_for_job(job.id)? {
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                    return Ok(());
                }
            }
            ConcurrencyPolicy::Replace => {
                self.apply_replace_policy(&job, now)?;
            }
            ConcurrencyPolicy::Queue(qp) => {
                let dispatched =
                    self.apply_queue_policy(&job, occ, qp, now)?;
                if !dispatched {
                    // Overflow policy handled the occurrence (marked
                    // Skipped or otherwise); nothing more to do here.
                    return Ok(());
                }
            }
        }
        // Create the first execution.
        let exec = self
            .store
            .create_execution(occ.id, job.id, 1, None, now)?;
        report.executions_started += 1;
        report.occurrences_dispatched += 1;
        self.store.set_occurrence_state(occ.id, OccurrenceState::Running)?;
        self.run_execution(&exec, occ, &job, now, report)
    }

    /// Implement the `Replace` concurrency policy: cancel every
    /// currently active execution for this job (Pending / Claimed /
    /// Running) and set the corresponding occurrence to `Cancelled`,
    /// so the caller can then dispatch the incoming occurrence
    /// normally.
    ///
    /// Cancellation is **best-effort**, matching the rest of
    /// Chronos's cancellation semantics: a synchronously-invoked
    /// Running execution finishes its current in-flight invocation
    /// regardless — only future retries are prevented (the terminal
    /// transition to `Cancelled` here inhibits `dispatch_ready_execution`
    /// from picking that execution up on a later tick, and the
    /// synchronous invocation itself has already committed any target
    /// side-effects it was going to). Real cooperative cancellation
    /// waits for push-based revocation notifications from the
    /// capability authority — a filed follow-up.
    fn apply_replace_policy(
        &self,
        job: &Job,
        now: Datetime,
    ) -> Result<(), SchedulerError> {
        let active = self.store.list_active_executions_for_job(job.id)?;
        for exec in active {
            // Best-effort: an execution that raced to terminal state
            // between the list scan and the complete call returns a
            // NotFound or InvalidPolicy; swallow those and continue —
            // the newer state is already what Replace wants.
            let cancel_result = self.store.complete_execution(
                exec.id,
                ExecutionState::Cancelled,
                ExecutionResult::Failure(ExecutionError {
                    domain: "chronos.concurrency".into(),
                    code: "replaced".into(),
                    message: "execution cancelled by Replace concurrency policy".into(),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                now,
            );
            match cancel_result {
                Ok(_) => {
                    // Also transition the underlying occurrence to
                    // Cancelled so status views reflect the replacement.
                    // Ignore NotFound in case retention has already
                    // pruned it.
                    if let Err(SchedulerError::NotFound(_)) = self
                        .store
                        .set_occurrence_state(exec.occurrence_id, OccurrenceState::Cancelled)
                    {
                        // fall through
                    } else if let Err(e) = self
                        .store
                        .set_occurrence_state(exec.occurrence_id, OccurrenceState::Cancelled)
                    {
                        return Err(e);
                    }
                }
                Err(SchedulerError::NotFound(_))
                | Err(SchedulerError::InvalidPolicy(_)) => {
                    // Raced to terminal — nothing to do.
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Implement the `Queue` concurrency policy: check the active
    /// execution count against `maximum_depth`. Returns `Ok(true)` if
    /// the caller should proceed with dispatch, `Ok(false)` if the
    /// overflow branch handled the occurrence (skipping / coalescing).
    ///
    /// Overflow handling:
    /// - `RejectNewest` — mark the new occurrence `Skipped`.
    /// - `DropOldest` — cancel the earliest still-pending occurrence
    ///   (walking `list_occurrences` — sorted DESC — from the tail
    ///   back to the oldest Pending row), then dispatch the new one.
    /// - `Coalesce` — fold the incoming occurrence into the oldest
    ///   still-Pending occurrence in the queue by bumping that row's
    ///   `coalesced_count`, then mark the incoming occurrence
    ///   `Skipped` (it was absorbed — the queued row will fire on
    ///   schedule carrying the merged count). If no Pending peer
    ///   exists (e.g. the queue is full of already-Running executions
    ///   only), falls back to the RejectNewest shape and skips the
    ///   incoming occurrence. Spec §13 defines Coalesce as "create
    ///   one occurrence representing multiple missed firings".
    fn apply_queue_policy(
        &self,
        job: &Job,
        occ: &Occurrence,
        qp: &QueuePolicy,
        _now: Datetime,
    ) -> Result<bool, SchedulerError> {
        let active = self.store.count_active_executions_for_job(job.id)?;
        let max = usize::try_from(qp.maximum_depth).unwrap_or(usize::MAX);
        if active < max {
            return Ok(true);
        }
        match qp.overflow {
            QueueOverflowPolicy::RejectNewest => {
                self.store
                    .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                Ok(false)
            }
            QueueOverflowPolicy::DropOldest => {
                // list_occurrences returns rows sorted by scheduled_at
                // DESC — walk back through the page to find the
                // earliest Pending occurrence (other than the incoming
                // one). We fetch a generous page — Queue depths are
                // small in practice, and any occurrence beyond the
                // active window is stale enough to skip cleanly.
                let page = self.store.list_occurrences(
                    job.id,
                    PageRequest {
                        cursor: None,
                        limit: 256,
                    },
                )?;
                let oldest_pending = page
                    .occurrences
                    .iter()
                    .rev()
                    .find(|o| o.state == OccurrenceState::Pending && o.id != occ.id);
                if let Some(target) = oldest_pending {
                    self.store
                        .set_occurrence_state(target.id, OccurrenceState::Cancelled)?;
                }
                // Regardless of whether we found something to drop,
                // proceed with the new dispatch — DropOldest's intent
                // is "make room for the newest".
                Ok(true)
            }
            QueueOverflowPolicy::Coalesce => {
                // Real Coalesce (spec §13): fold the incoming
                // occurrence into the oldest queued Pending occurrence
                // by bumping that row's `coalesced_count`, then mark
                // the incoming occurrence Skipped ("absorbed"). The
                // queued row will fire on its own schedule carrying
                // the merged count, and the caller sees exactly one
                // firing that represents both missed firings.
                //
                // `list_occurrences` sorts DESC by scheduled_at, so
                // re-sort ASC to hunt from the earliest scheduled row
                // forward. Excluding `occ.id` matters: the incoming
                // occurrence has already been materialized into the
                // store (that's how it reached this dispatcher path),
                // so it may itself appear in the list.
                let mut list = self
                    .store
                    .list_occurrences(
                        job.id,
                        PageRequest {
                            cursor: None,
                            limit: 100,
                        },
                    )?
                    .occurrences;
                list.sort_by(|a, b| a.scheduled_at.cmp(&b.scheduled_at));
                let target = list
                    .iter()
                    .find(|o| o.state == OccurrenceState::Pending && o.id != occ.id);
                if let Some(target) = target {
                    // `coalesced_count` from a freshly-materialized
                    // planner occurrence is usually 1; use max(1) so a
                    // pathological zero-count row still contributes at
                    // least one missed firing.
                    let delta = occ.coalesced_count.max(1);
                    let updated = self.store.coalesce_occurrence(target.id, delta)?;
                    log::info!(
                        "chronos dispatcher: coalesced occurrence {} into {} \
                         (queue overflow, coalesced_count now {})",
                        occ.id, target.id, updated.coalesced_count,
                    );
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                } else {
                    // No Pending peer to absorb into — shouldn't
                    // happen in the normal "queue full of Pending
                    // waiters" shape, but the queue can be full of
                    // Running executions with no queued Pending
                    // sibling (all executions are already active).
                    // Fall back to the RejectNewest behaviour: drop
                    // the newest and let the running executions
                    // finish.
                    log::info!(
                        "chronos dispatcher: coalesce overflow found no Pending peer for job {}; \
                         skipping occurrence {}",
                        job.id, occ.id,
                    );
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                }
                Ok(false)
            }
        }
    }

    fn dispatch_ready_execution(
        &self,
        exec: &crate::types::Execution,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        // Re-fetch the execution — it may have been cancelled between
        // scan and dispatch. cancel-execution transitions state
        // synchronously, so seeing anything but Pending here means
        // the pickup is stale and we skip.
        let current = self.store.get_execution(exec.id)?;
        if !matches!(current, Some(ref e) if e.state == ExecutionState::Pending) {
            return Ok(());
        }
        let Some(job) = self.store.get_job(exec.job_id)? else {
            self.store
                .complete_execution(
                    exec.id,
                    ExecutionState::Cancelled,
                    ExecutionResult::Failure(ExecutionError {
                        domain: "chronos.dispatch".into(),
                        code: "job-missing".into(),
                        message: "job deleted while execution was pending".into(),
                        retryable: false,
                        retry_after: None,
                        details: vec![],
                    }),
                    now,
                )?;
            return Ok(());
        };
        let Some(occ) = self.store.get_occurrence(exec.occurrence_id)? else {
            // Should not happen — occurrences are retained until
            // retention compaction. Log and give up.
            self.store
                .complete_execution(
                    exec.id,
                    ExecutionState::Cancelled,
                    ExecutionResult::Failure(ExecutionError {
                        domain: "chronos.dispatch".into(),
                        code: "occurrence-missing".into(),
                        message: "occurrence missing for pending execution".into(),
                        retryable: false,
                        retry_after: None,
                        details: vec![],
                    }),
                    now,
                )?;
            return Ok(());
        };
        report.executions_started += 1;
        self.store
            .set_occurrence_state(occ.id, OccurrenceState::Running)?;
        self.run_execution(exec, &occ, &job, now, report)
    }

    pub(super) fn now_datetime(&self) -> Datetime {
        let ns = self.clock.now_ns();
        let secs = ns / 1_000_000_000;
        let nanos = ns % 1_000_000_000;
        Datetime {
            seconds: i64::try_from(secs).unwrap_or(i64::MAX),
            nanoseconds: u32::try_from(nanos).unwrap_or(0),
        }
    }
}
